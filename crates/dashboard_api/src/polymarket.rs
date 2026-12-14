//! Read-only API + WS of the Polymarket paper rewards maker (`pm_bot`, S5).
//! Served by the `pm_bot` process on its own port (:8082) with the same
//! Host / Origin guard, CORS policy and JWT secret as the main API, so the
//! token from `POST /api/login` on :8080 works here. Nothing here mutates.
//!
//! - `GET /api/health` (open): liveness for the compose healthcheck.
//! - `GET /api/pm/state`: the live [`PmStateDto`].
//! - `GET /api/pm/fills?limit=`, `/api/pm/events?limit=`: this run, newest first.
//! - `GET /api/pm/pnl`: this run's per-minute totals.
//! - `GET /ws?token=`: msgpack `pm_state` (1 Hz) + `pm_fill` / `pm_event`.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use sqlx::Row;
use tokio::sync::{broadcast, watch};
use tracing::{info, warn};

use crate::serializers::{PmEventDto, PmFillDto, PmPnlPointDto, PmStateDto, PmWsOut};
use crate::storage::Storage;
use crate::{auth, check_host_origin, cors_layer, rest_handlers, ws_handler, ApiConfig};

pub struct PmApiDeps {
    pub cfg: ApiConfig,
    /// Database state; `/api/health` answers 503 while it is missing (OPS-01).
    pub storage: Storage,
    pub db: Option<sqlx::PgPool>,
    pub run_id: String,
    pub state: watch::Receiver<Arc<PmStateDto>>,
    /// Encoded msgpack frames for WS clients.
    pub out_tx: broadcast::Sender<Arc<Vec<u8>>>,
}

/// Encodes a WS message as the dashboard decodes it (named msgpack map).
#[must_use]
pub fn encode(msg: &PmWsOut) -> Option<Arc<Vec<u8>>> {
    rmp_serde::to_vec_named(msg).ok().map(Arc::new)
}

async fn guard(State(deps): State<Arc<PmApiDeps>>, req: Request, next: Next) -> Response {
    if let Err(status) = check_host_origin(&deps.cfg, &req) {
        return status.into_response();
    }
    next.run(req).await
}

fn require_jwt(deps: &PmApiDeps, headers: &HeaderMap) -> Result<(), StatusCode> {
    let token = rest_handlers::bearer_token(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    auth::validate_token(token, &deps.cfg.jwt_secret)
        .map(|_| ())
        .map_err(|_| StatusCode::UNAUTHORIZED)
}

async fn health(State(deps): State<Arc<PmApiDeps>>) -> (StatusCode, Json<serde_json::Value>) {
    let s = deps.state.borrow().clone();
    deps.storage.health(serde_json::json!({ "service": "pm_bot", "paper": true, "run_id": deps.run_id, "ws_connected": s.ws_connected }))
}

async fn state(State(deps): State<Arc<PmApiDeps>>, headers: HeaderMap) -> Result<Json<PmStateDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let s = deps.state.borrow().clone();
    Ok(Json((*s).clone()))
}

#[derive(Debug, Deserialize)]
pub struct LimitQuery {
    pub limit: Option<i64>,
}

fn clamp_limit(q: &LimitQuery) -> i64 {
    q.limit.unwrap_or(200).clamp(1, 2000)
}

fn db_err(err: &sqlx::Error) -> StatusCode {
    warn!(error = %err, "pm history query failed");
    StatusCode::SERVICE_UNAVAILABLE
}

async fn fills(
    State(deps): State<Arc<PmApiDeps>>,
    headers: HeaderMap,
    Query(q): Query<LimitQuery>,
) -> Result<Json<Vec<PmFillDto>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let Some(pool) = deps.db.as_ref() else { return Ok(Json(Vec::new())) };
    let rows = sqlx::query(
        "SELECT f.ts, f.condition_id, COALESCE(m.question, '') AS question, f.side,
                f.price::float8 AS price, f.size::float8 AS size, f.through, f.mid::float8 AS mid
         FROM pm_fills f LEFT JOIN pm_markets m USING (condition_id)
         WHERE f.run_id = $1 ORDER BY f.ts DESC LIMIT $2",
    )
    .bind(&deps.run_id)
    .bind(clamp_limit(&q))
    .fetch_all(pool)
    .await
    .map_err(|e| db_err(&e))?;
    let out = rows
        .iter()
        .map(|r| {
            Ok(PmFillDto {
                timestamp: r.try_get::<DateTime<Utc>, _>("ts")?.to_rfc3339(),
                condition_id: r.try_get("condition_id")?,
                question: r.try_get("question")?,
                side: r.try_get("side")?,
                price: r.try_get("price")?,
                size: r.try_get("size")?,
                through: r.try_get("through")?,
                mid: r.try_get("mid")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(|e| db_err(&e))?;
    Ok(Json(out))
}

async fn events(
    State(deps): State<Arc<PmApiDeps>>,
    headers: HeaderMap,
    Query(q): Query<LimitQuery>,
) -> Result<Json<Vec<PmEventDto>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let Some(pool) = deps.db.as_ref() else { return Ok(Json(Vec::new())) };
    let rows = sqlx::query(
        "SELECT e.ts, e.condition_id, COALESCE(m.question, '') AS question, e.kind, e.detail
         FROM pm_risk_events e LEFT JOIN pm_markets m USING (condition_id)
         WHERE e.run_id = $1 ORDER BY e.ts DESC LIMIT $2",
    )
    .bind(&deps.run_id)
    .bind(clamp_limit(&q))
    .fetch_all(pool)
    .await
    .map_err(|e| db_err(&e))?;
    let out = rows
        .iter()
        .map(|r| {
            Ok(PmEventDto {
                timestamp: r.try_get::<DateTime<Utc>, _>("ts")?.to_rfc3339(),
                condition_id: r.try_get("condition_id")?,
                question: r.try_get("question")?,
                kind: r.try_get("kind")?,
                detail: r.try_get("detail")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(|e| db_err(&e))?;
    Ok(Json(out))
}

async fn pnl(State(deps): State<Arc<PmApiDeps>>, headers: HeaderMap) -> Result<Json<Vec<PmPnlPointDto>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let Some(pool) = deps.db.as_ref() else { return Ok(Json(Vec::new())) };
    let rows = sqlx::query(
        "SELECT date_trunc('minute', ts) AS b, sum(rewards_usd) AS r, sum(trade_pnl) AS t, sum(worst_loss) AS w
         FROM pm_pnl WHERE run_id = $1 GROUP BY b ORDER BY b",
    )
    .bind(&deps.run_id)
    .fetch_all(pool)
    .await
    .map_err(|e| db_err(&e))?;
    let out = rows
        .iter()
        .map(|r| {
            let rewards_usd: f64 = r.try_get("r")?;
            let trade_pnl: f64 = r.try_get("t")?;
            Ok(PmPnlPointDto {
                time: r.try_get::<DateTime<Utc>, _>("b")?.timestamp(),
                rewards_usd,
                trade_pnl,
                net: rewards_usd + trade_pnl,
                worst_loss: r.try_get("w")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(|e| db_err(&e))?;
    Ok(Json(out))
}

#[derive(Debug, Deserialize)]
pub struct WsQuery {
    pub token: Option<String>,
}

async fn ws(State(deps): State<Arc<PmApiDeps>>, Query(q): Query<WsQuery>, upgrade: WebSocketUpgrade) -> Response {
    let Some(token) = q.token else { return StatusCode::UNAUTHORIZED.into_response() };
    if auth::validate_token(&token, &deps.cfg.jwt_secret).is_err() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let rx = deps.out_tx.subscribe();
    // Send the current state at once instead of waiting for the next tick.
    let first = encode(&PmWsOut::PmState((**deps.state.borrow()).clone()));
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

pub fn router(deps: Arc<PmApiDeps>) -> Router {
    let cors = cors_layer(&deps.cfg);
    Router::new()
        .route("/api/health", get(health))
        .route("/api/pm/state", get(state))
        .route("/api/pm/fills", get(fills))
        .route("/api/pm/events", get(events))
        .route("/api/pm/pnl", get(pnl))
        .route("/ws", get(ws))
        .layer(cors)
        .layer(middleware::from_fn_with_state(Arc::clone(&deps), guard))
        .with_state(deps)
}

/// Runs the `pm_bot` API until the process exits.
///
/// # Errors
/// If the listen address is invalid or cannot be bound.
pub async fn serve(deps: Arc<PmApiDeps>) -> std::io::Result<()> {
    let addr: SocketAddr = format!("{}:{}", deps.cfg.host, deps.cfg.port)
        .parse()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    info!(%addr, "pm api listening");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, router(deps)).await
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{header, Request, StatusCode};
    use tower::ServiceExt;

    use super::*;
    use crate::serializers::PmTotalsDto;
    use crate::test_support::{cfg, SECRET};

    fn empty_state() -> PmStateDto {
        PmStateDto {
            run_id: "r1".into(),
            started_at: String::new(),
            timestamp: String::new(),
            ws_connected: true,
            last_selection: None,
            markets: Vec::new(),
            candidates: Vec::new(),
            totals: PmTotalsDto {
                rewards_usd: 1.5,
                trade_pnl: -0.5,
                net: 1.0,
                worst_loss: 0.0,
                reward_rate_day: 0.0,
                capital_usd: 0.0,
                fills: 0,
                markets_quoting: 0,
            },
        }
    }

    fn deps() -> Arc<PmApiDeps> {
        // A receiver keeps the last value after the sender is dropped.
        let (_, rx) = watch::channel(Arc::new(empty_state()));
        Arc::new(PmApiDeps { cfg: cfg(), db: None, run_id: "r1".into(), storage: Storage::disabled(), state: rx, out_tx: broadcast::channel(4).0 })
    }

    fn get_req(uri: &str, token: Option<&str>) -> Request<Body> {
        let mut b = Request::builder().uri(uri).header(header::HOST, "localhost:8080");
        if let Some(t) = token {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        b.body(Body::empty()).expect("request")
    }

    #[tokio::test]
    async fn state_needs_a_jwt() {
        let resp = router(deps()).oneshot(get_req("/api/pm/state", None)).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        let (token, _) = auth::issue_token(SECRET, 60).expect("token");
        let resp = router(deps()).oneshot(get_req("/api/pm/state", Some(&token))).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20).await.expect("body");
        let v: serde_json::Value = serde_json::from_slice(&body).expect("json");
        assert_eq!(v["run_id"], "r1");
        assert!((v["totals"]["net"].as_f64().expect("net") - 1.0).abs() < 1e-12);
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
    async fn health_is_open_and_history_is_empty_without_a_db() {
        let resp = router(deps()).oneshot(get_req("/api/health", None)).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::OK);
        let (token, _) = auth::issue_token(SECRET, 60).expect("token");
        for uri in ["/api/pm/fills", "/api/pm/events?limit=5", "/api/pm/pnl"] {
            let resp = router(deps()).oneshot(get_req(uri, Some(&token))).await.expect("infallible");
            assert_eq!(resp.status(), StatusCode::OK, "{uri}");
        }
    }

    #[tokio::test]
    async fn foreign_host_is_rejected() {
        let req = Request::builder().uri("/api/health").header(header::HOST, "evil.example").body(Body::empty()).expect("req");
        let resp = router(deps()).oneshot(req).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn ws_messages_are_tagged_like_the_main_api() {
        let bytes = encode(&PmWsOut::PmState(empty_state())).expect("encode");
        let v: serde_json::Value = rmp_serde::from_slice(&bytes).expect("decode");
        assert_eq!(v["type"], "pm_state");
        assert_eq!(v["data"]["run_id"], "r1");
    }
}
