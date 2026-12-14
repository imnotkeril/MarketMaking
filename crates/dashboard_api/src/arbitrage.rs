//! Read-only API + WS of the live arbitrage monitor (`arb_bot`, S6-ARB).
//! Served by the `arb_bot` process on its own port (:8083) with the same
//! Host / Origin guard, CORS policy and JWT secret as the main API, so the
//! token from `POST /api/login` on :8080 works here. Nothing here mutates and
//! nothing reads the database: history lives in memory ([`ArbHistory`]).
//!
//! - `GET /api/health` (open): liveness for the compose healthcheck.
//! - `GET /api/arb/state`: the live [`ArbStateDto`].
//! - `GET /api/arb/trades?limit=&fee_case=`: would-trades, newest first.
//! - `GET /api/arb/funding_history?coin=`: settled funding prints (30 d).
//! - `GET /api/arb/basis_history?coin=&hours=`: basis / predicted funding snapshots.
//! - `GET /ws?token=`: msgpack `arb_state` (1 Hz) + `arb_trade`.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};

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

use crate::serializers::{ArbBasisPointDto, ArbFundingPrintDto, ArbStateDto, ArbTradeDto, ArbWsOut};
use crate::storage::Storage;
use crate::{auth, check_host_origin, cors_layer, rest_handlers, ws_handler, ApiConfig};

/// Rolling in-memory history written by the engine.
#[derive(Debug, Default)]
pub struct ArbHistory {
    /// Newest last.
    pub trades: VecDeque<ArbTradeDto>,
    pub funding_prints: Vec<ArbFundingPrintDto>,
    /// Oldest first.
    pub basis: VecDeque<ArbBasisPointDto>,
}

pub type SharedArbHistory = Arc<RwLock<ArbHistory>>;

pub struct ArbApiDeps {
    pub cfg: ApiConfig,
    /// Database state; `/api/health` answers 503 while it is missing (OPS-01).
    pub storage: Storage,
    pub run_id: String,
    pub state: watch::Receiver<Arc<ArbStateDto>>,
    pub history: SharedArbHistory,
    /// Encoded msgpack frames for WS clients.
    pub out_tx: broadcast::Sender<Arc<Vec<u8>>>,
}

/// Encodes a WS message as the dashboard decodes it (named msgpack map).
#[must_use]
pub fn encode(msg: &ArbWsOut) -> Option<Arc<Vec<u8>>> {
    rmp_serde::to_vec_named(msg).ok().map(Arc::new)
}

async fn guard(State(deps): State<Arc<ArbApiDeps>>, req: Request, next: Next) -> Response {
    if let Err(status) = check_host_origin(&deps.cfg, &req) {
        return status.into_response();
    }
    next.run(req).await
}

fn require_jwt(deps: &ArbApiDeps, headers: &HeaderMap) -> Result<(), StatusCode> {
    let token = rest_handlers::bearer_token(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    auth::validate_token(token, &deps.cfg.jwt_secret)
        .map(|_| ())
        .map_err(|_| StatusCode::UNAUTHORIZED)
}

async fn health(State(deps): State<Arc<ArbApiDeps>>) -> (StatusCode, Json<serde_json::Value>) {
    let s = deps.state.borrow().clone();
    let fresh = s.books.iter().filter(|b| b.fresh).count();
    deps.storage.health(serde_json::json!({ "service": "arb_bot", "paper": true, "run_id": deps.run_id, "fresh_books": fresh }))
}

async fn state(State(deps): State<Arc<ArbApiDeps>>, headers: HeaderMap) -> Result<Json<ArbStateDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let s = deps.state.borrow().clone();
    Ok(Json((*s).clone()))
}

#[derive(Debug, Deserialize)]
pub struct TradesQuery {
    pub limit: Option<usize>,
    pub fee_case: Option<String>,
}

async fn trades(
    State(deps): State<Arc<ArbApiDeps>>,
    headers: HeaderMap,
    Query(q): Query<TradesQuery>,
) -> Result<Json<Vec<ArbTradeDto>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let limit = q.limit.unwrap_or(200).clamp(1, 2000);
    let h = deps.history.read().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let out = h
        .trades
        .iter()
        .rev()
        .filter(|t| q.fee_case.as_deref().is_none_or(|c| t.fee_case == c))
        .take(limit)
        .cloned()
        .collect();
    Ok(Json(out))
}

#[derive(Debug, Deserialize)]
pub struct CoinQuery {
    pub coin: Option<String>,
    pub hours: Option<f64>,
}

async fn funding_history(
    State(deps): State<Arc<ArbApiDeps>>,
    headers: HeaderMap,
    Query(q): Query<CoinQuery>,
) -> Result<Json<Vec<ArbFundingPrintDto>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let h = deps.history.read().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let out = h
        .funding_prints
        .iter()
        .filter(|p| q.coin.as_deref().is_none_or(|c| p.coin.eq_ignore_ascii_case(c)))
        .cloned()
        .collect();
    Ok(Json(out))
}

async fn basis_history(
    State(deps): State<Arc<ArbApiDeps>>,
    headers: HeaderMap,
    Query(q): Query<CoinQuery>,
) -> Result<Json<Vec<ArbBasisPointDto>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let hours = q.hours.unwrap_or(24.0).clamp(0.1, 24.0 * 30.0);
    let since = chrono::Utc::now().timestamp() - (hours * 3600.0) as i64;
    let h = deps.history.read().map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let out = h
        .basis
        .iter()
        .filter(|p| p.time >= since && q.coin.as_deref().is_none_or(|c| p.coin.eq_ignore_ascii_case(c)))
        .cloned()
        .collect();
    Ok(Json(out))
}

#[derive(Debug, Deserialize)]
pub struct WsQuery {
    pub token: Option<String>,
}

async fn ws(State(deps): State<Arc<ArbApiDeps>>, Query(q): Query<WsQuery>, upgrade: WebSocketUpgrade) -> Response {
    let Some(token) = q.token else { return StatusCode::UNAUTHORIZED.into_response() };
    if auth::validate_token(&token, &deps.cfg.jwt_secret).is_err() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let rx = deps.out_tx.subscribe();
    let first = encode(&ArbWsOut::ArbState((**deps.state.borrow()).clone()));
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

pub fn router(deps: Arc<ArbApiDeps>) -> Router {
    let cors = cors_layer(&deps.cfg);
    Router::new()
        .route("/api/health", get(health))
        .route("/api/arb/state", get(state))
        .route("/api/arb/trades", get(trades))
        .route("/api/arb/funding_history", get(funding_history))
        .route("/api/arb/basis_history", get(basis_history))
        .route("/ws", get(ws))
        .layer(cors)
        .layer(middleware::from_fn_with_state(Arc::clone(&deps), guard))
        .with_state(deps)
}

/// Runs the `arb_bot` API until the process exits.
///
/// # Errors
/// If the listen address is invalid or cannot be bound.
pub async fn serve(deps: Arc<ArbApiDeps>) -> std::io::Result<()> {
    let addr: SocketAddr = format!("{}:{}", deps.cfg.host, deps.cfg.port)
        .parse()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    info!(%addr, "arb api listening");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, router(deps)).await
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{header, Request, StatusCode};
    use tower::ServiceExt;

    use super::*;
    use crate::test_support::{cfg, SECRET};

    fn trade(id: u64, case: &str) -> ArbTradeDto {
        ArbTradeDto {
            id,
            timestamp: String::new(),
            kind: "cross".into(),
            key: "BTC/USDT binance>kraken".into(),
            fee_case: case.into(),
            notional_usd: 1000.0,
            signal_gross_bps: 2.0,
            signal_edge_bps: 1.0,
            outcome_gross_bps: Some(0.5),
            outcome_net_bps: Some(0.5),
            pnl_usd: Some(0.05),
            delay_ms: 150,
        }
    }

    fn deps() -> Arc<ArbApiDeps> {
        let (_, rx) = watch::channel(Arc::new(ArbStateDto { run_id: "r1".into(), paper: true, ..ArbStateDto::default() }));
        let mut h = ArbHistory::default();
        h.trades.extend([trade(1, "retail"), trade(2, "zero_fee"), trade(3, "zero_fee")]);
        h.funding_prints.push(ArbFundingPrintDto { venue: "okx".into(), coin: "BTC".into(), time: 1, rate_bps: 1.0, apr_pct: 10.95 });
        Arc::new(ArbApiDeps { cfg: cfg(), run_id: "r1".into(), storage: Storage::disabled(), state: rx, history: Arc::new(RwLock::new(h)), out_tx: broadcast::channel(4).0 })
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
    async fn state_needs_a_jwt() {
        let resp = router(deps()).oneshot(get_req("/api/arb/state", None)).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        let v = json("/api/arb/state").await;
        assert_eq!(v["run_id"], "r1");
        assert_eq!(v["paper"], true);
    }

    #[tokio::test]
    async fn trades_newest_first_and_filtered() {
        let v = json("/api/arb/trades?limit=2").await;
        assert_eq!(v.as_array().map(Vec::len), Some(2));
        assert_eq!(v[0]["id"], 3);
        let r = json("/api/arb/trades?fee_case=retail").await;
        assert_eq!(r.as_array().map(Vec::len), Some(1));
        let f = json("/api/arb/funding_history?coin=btc").await;
        assert_eq!(f.as_array().map(Vec::len), Some(1));
        let b = json("/api/arb/basis_history?coin=BTC&hours=1").await;
        assert_eq!(b.as_array().map(Vec::len), Some(0));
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
        let bytes = encode(&ArbWsOut::ArbTrade(trade(7, "retail"))).expect("encode");
        let v: serde_json::Value = rmp_serde::from_slice(&bytes).expect("decode");
        assert_eq!(v["type"], "arb_trade");
        assert_eq!(v["data"]["id"], 7);
    }
}
