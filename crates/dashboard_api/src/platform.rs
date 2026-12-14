//! Read-only API + WS of the `platform` binary (F1, :8085, BLUEPRINT ADR-P9).
//! Same Host / Origin guard, CORS policy and JWT secret as the main API (the
//! :8080 login token works here). Public market data only; nothing mutates.
//!
//! - `GET /api/health` (open)
//! - `GET /api/pf/state`: the live [`PfStateDto`]
//! - `GET /api/pf/catalog?venue=&kind=&class=&mode=&q=&limit=`: catalog rows,
//!   best volume first; `mode=recorded` = full + bbo
//! - `GET /api/pf/streams`: venue x stream health matrix
//! - `GET /api/pf/fees`: fee tiers x symbol groups from `config/fees`
//! - `GET /ws?token=`: msgpack `pf_state` (1 Hz)

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;
use tokio::sync::{broadcast, watch};
use tracing::info;

use crate::serializers::{PfCatalogDto, PfFeeDto, PfStateDto, PfStreamDto, PfWsOut};
use crate::storage::Storage;
use crate::{auth, check_host_origin, cors_layer, rest_handlers, ws_handler, ApiConfig};

const DEFAULT_LIMIT: usize = 300;
const MAX_LIMIT: usize = 10_000;

pub struct PfApiDeps {
    pub cfg: ApiConfig,
    /// Database state; `/api/health` answers 503 while it is missing (OPS-01).
    pub storage: Storage,
    pub run_id: String,
    pub state: watch::Receiver<Arc<PfStateDto>>,
    /// Every catalog row, best volume first (the handler filters).
    pub catalog: watch::Receiver<Arc<PfCatalogDto>>,
    pub fees: Arc<Vec<PfFeeDto>>,
    /// Encoded msgpack frames for WS clients.
    pub out_tx: broadcast::Sender<Arc<Vec<u8>>>,
}

/// Encodes a WS message as the dashboard decodes it (named msgpack map).
#[must_use]
pub fn encode(msg: &PfWsOut) -> Option<Arc<Vec<u8>>> {
    rmp_serde::to_vec_named(msg).ok().map(Arc::new)
}

async fn guard(State(deps): State<Arc<PfApiDeps>>, req: Request, next: Next) -> Response {
    if let Err(status) = check_host_origin(&deps.cfg, &req) {
        return status.into_response();
    }
    next.run(req).await
}

fn require_jwt(deps: &PfApiDeps, headers: &HeaderMap) -> Result<(), StatusCode> {
    let token = rest_handlers::bearer_token(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    auth::validate_token(token, &deps.cfg.jwt_secret)
        .map(|_| ())
        .map_err(|_| StatusCode::UNAUTHORIZED)
}

async fn health(State(deps): State<Arc<PfApiDeps>>) -> (StatusCode, Json<serde_json::Value>) {
    let s = deps.state.borrow().clone();
    let live = s.streams.iter().filter(|x| x.last_age_s.is_some_and(|a| a < 60.0)).count();
    deps.storage.health(serde_json::json!({
        "service": "platform", "public_data_only": true, "run_id": deps.run_id,
        "db": s.recorder.db, "live_streams": live,
    }))
}

async fn state(State(deps): State<Arc<PfApiDeps>>, headers: HeaderMap) -> Result<Json<PfStateDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let s = deps.state.borrow().clone();
    Ok(Json((*s).clone()))
}

async fn streams(State(deps): State<Arc<PfApiDeps>>, headers: HeaderMap) -> Result<Json<Vec<PfStreamDto>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let s = deps.state.borrow().clone();
    Ok(Json(s.streams.clone()))
}

async fn fees(State(deps): State<Arc<PfApiDeps>>, headers: HeaderMap) -> Result<Json<Vec<PfFeeDto>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    Ok(Json(deps.fees.as_ref().clone()))
}

#[derive(Debug, Default, Deserialize)]
pub struct CatalogQuery {
    pub venue: Option<String>,
    pub kind: Option<String>,
    pub class: Option<String>,
    /// full | bbo | off | recorded
    pub mode: Option<String>,
    /// Case-insensitive symbol substring.
    pub q: Option<String>,
    pub limit: Option<usize>,
}

/// Filters + limits the full catalog snapshot.
#[must_use]
pub fn filter_catalog(all: &PfCatalogDto, q: &CatalogQuery) -> PfCatalogDto {
    let needle = q.q.as_deref().map(str::to_ascii_uppercase);
    let eq = |want: &Option<String>, have: &str| want.as_deref().is_none_or(|w| w.is_empty() || w.eq_ignore_ascii_case(have));
    let matching: Vec<_> = all
        .rows
        .iter()
        .filter(|r| {
            eq(&q.venue, &r.venue)
                && eq(&q.kind, &r.kind)
                && q.class.as_deref().is_none_or(|c| c.is_empty() || r.class.as_deref().is_some_and(|rc| rc.eq_ignore_ascii_case(c)))
                && match q.mode.as_deref() {
                    None | Some("") => true,
                    Some("recorded") => r.record_mode != "off",
                    Some(m) => r.record_mode == m,
                }
                && needle.as_deref().is_none_or(|n| r.symbol.to_ascii_uppercase().contains(n))
        })
        .collect();
    let limit = q.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    PfCatalogDto {
        refreshed_at: all.refreshed_at.clone(),
        refresh_min: all.refresh_min,
        venues: all.venues.clone(),
        total: u32::try_from(matching.len()).unwrap_or(u32::MAX),
        rows: matching.into_iter().take(limit).cloned().collect(),
    }
}

async fn catalog(
    State(deps): State<Arc<PfApiDeps>>,
    headers: HeaderMap,
    Query(q): Query<CatalogQuery>,
) -> Result<Json<PfCatalogDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let all = deps.catalog.borrow().clone();
    Ok(Json(filter_catalog(&all, &q)))
}

#[derive(Debug, Deserialize)]
pub struct WsQuery {
    pub token: Option<String>,
}

async fn ws(State(deps): State<Arc<PfApiDeps>>, Query(q): Query<WsQuery>, upgrade: WebSocketUpgrade) -> Response {
    let Some(token) = q.token else { return StatusCode::UNAUTHORIZED.into_response() };
    if auth::validate_token(&token, &deps.cfg.jwt_secret).is_err() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let rx = deps.out_tx.subscribe();
    let first = encode(&PfWsOut::PfState((**deps.state.borrow()).clone()));
    upgrade.on_upgrade(move |mut socket| async move {
        if let Some(bytes) = first {
            use axum::extract::ws::Message;
            if socket.send(Message::Binary(bytes.as_ref().clone().into())).await.is_err() {
                return;
            }
        }
        ws_handler::client_task(socket, rx).await;
    })
}

pub fn router(deps: Arc<PfApiDeps>) -> Router {
    let cors = cors_layer(&deps.cfg);
    Router::new()
        .route("/api/health", get(health))
        .route("/api/pf/state", get(state))
        .route("/api/pf/catalog", get(catalog))
        .route("/api/pf/streams", get(streams))
        .route("/api/pf/fees", get(fees))
        .route("/ws", get(ws))
        .layer(cors)
        .layer(middleware::from_fn_with_state(Arc::clone(&deps), guard))
        .with_state(deps)
}

/// Runs the platform API until the process exits.
///
/// # Errors
/// If the listen address is invalid or cannot be bound.
pub async fn serve(deps: Arc<PfApiDeps>) -> std::io::Result<()> {
    let addr: SocketAddr = format!("{}:{}", deps.cfg.host, deps.cfg.port)
        .parse()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    info!(%addr, "platform api listening");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, router(deps)).await
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{header, Request, StatusCode};
    use tower::ServiceExt;

    use super::*;
    use crate::serializers::{PfInstrumentDto, PfRecorderDto};
    use crate::test_support::{cfg, SECRET};

    fn row(venue: &str, symbol: &str, class: Option<&str>, mode: &str) -> PfInstrumentDto {
        PfInstrumentDto {
            venue: venue.into(),
            symbol: symbol.into(),
            kind: if venue == "gate" { "spot" } else { "perp" }.into(),
            class: class.map(Into::into),
            record_mode: mode.into(),
            ..PfInstrumentDto::default()
        }
    }

    fn all() -> PfCatalogDto {
        PfCatalogDto {
            refreshed_at: Some("2026-12-07T00:00:00Z".into()),
            refresh_min: 30,
            venues: Vec::new(),
            rows: vec![
                row("binance_usdm", "BTCUSDT", Some("T1"), "full"),
                row("binance_usdm", "SOLUSDT", Some("T1"), "bbo"),
                row("bybit_linear", "BTCUSDT", Some("T1"), "full"),
                row("gate", "BTC_USDT", Some("T2"), "off"),
                row("gate", "ETH_BTC", None, "off"),
            ],
            total: 5,
        }
    }

    fn deps() -> Arc<PfApiDeps> {
        let (_, state) = watch::channel(Arc::new(PfStateDto {
            run_id: "r1".into(),
            public_data_only: true,
            recorder: PfRecorderDto { db: true, ..PfRecorderDto::default() },
            ..PfStateDto::default()
        }));
        let (_, catalog) = watch::channel(Arc::new(all()));
        let fee = PfFeeDto { venue: "bybit_linear".into(), tier: "retail".into(), group: "default".into(), maker_bps: 2.0, taker_bps: 5.5, ..PfFeeDto::default() };
        Arc::new(PfApiDeps { cfg: cfg(), run_id: "r1".into(), storage: Storage::disabled(), state, catalog, fees: Arc::new(vec![fee]), out_tx: broadcast::channel(4).0 })
    }

    fn get_req(uri: &str, token: Option<&str>) -> Request<Body> {
        let mut b = Request::builder().uri(uri).header(header::HOST, "localhost:8080");
        if let Some(t) = token {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        b.body(Body::empty()).expect("request")
    }

    async fn json(uri: &str) -> serde_json::Value {
        let (token, _) = auth::issue_token(SECRET, 60).expect("token");
        let resp = router(deps()).oneshot(get_req(uri, Some(&token))).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::OK, "{uri}");
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20).await.expect("body");
        serde_json::from_slice(&body).expect("json")
    }

    #[tokio::test]
    async fn endpoints_need_a_jwt() {
        for uri in ["/api/pf/state", "/api/pf/catalog", "/api/pf/streams", "/api/pf/fees"] {
            let resp = router(deps()).oneshot(get_req(uri, None)).await.expect("infallible");
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{uri}");
        }
        assert_eq!(json("/api/pf/state").await["run_id"], "r1");
        assert_eq!(json("/api/pf/fees").await[0]["taker_bps"], 5.5);
        assert!(json("/api/pf/streams").await.as_array().expect("array").is_empty());
    }

    #[tokio::test]
    async fn catalog_filters_and_limits() {
        let v = json("/api/pf/catalog?mode=recorded").await;
        assert_eq!(v["total"], 3);
        let v = json("/api/pf/catalog?venue=gate&class=t2").await;
        assert_eq!(v["total"], 1);
        assert_eq!(v["rows"][0]["symbol"], "BTC_USDT");
        let v = json("/api/pf/catalog?q=btc&limit=2").await;
        assert_eq!(v["total"], 4);
        assert_eq!(v["rows"].as_array().map(Vec::len), Some(2));
        let v = json("/api/pf/catalog?kind=spot&mode=off").await;
        assert_eq!(v["total"], 2);
        assert_eq!(v["refresh_min"], 30);
    }

    #[tokio::test]
    async fn health_is_503_while_the_database_is_missing() {
        let mut d = Arc::into_inner(deps()).expect("only handle");
        d.storage = Storage::missing();
        let storage = d.storage.clone();
        let app = router(Arc::new(d));
        let resp = app.clone().oneshot(get_req("/api/health", None)).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        storage.set_up(true);
        let resp = app.oneshot(get_req("/api/health", None)).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn health_open_and_foreign_host_rejected() {
        let resp = router(deps()).oneshot(get_req("/api/health", None)).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::OK);
        let req = Request::builder().uri("/api/health").header(header::HOST, "evil.example").body(Body::empty()).expect("req");
        let resp = router(deps()).oneshot(req).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn ws_messages_are_tagged() {
        let bytes = encode(&PfWsOut::PfState(PfStateDto { run_id: "x".into(), ..PfStateDto::default() })).expect("encode");
        let v: serde_json::Value = rmp_serde::from_slice(&bytes).expect("decode");
        assert_eq!(v["type"], "pf_state");
        assert_eq!(v["data"]["run_id"], "x");
    }
}
