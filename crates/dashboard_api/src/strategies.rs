//! Read-only API of the `strategy_host` binary (F3, :8087, BLUEPRINT ADR-P9).
//! Same Host / Origin guard, CORS policy and JWT secret as the main API (the
//! :8080 login token works here). Paper only; nothing mutates.
//!
//! - `GET /api/health` (open): 503 once a running instance stops reporting
//! - `GET /api/st/instances`: one [`StInstanceDto`] per configured instance

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::sync::watch;
use tracing::info;

use crate::{auth, check_host_origin, cors_layer, rest_handlers, ApiConfig};

/// Instances report about once a second; silence this long means a stuck task.
const MAX_REPORT_AGE_S: i64 = 30;

/// One position of an instance.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StPositionDto {
    pub instrument: String,
    pub qty: f64,
    pub avg_entry: f64,
    /// Before fees and funding.
    pub realized: f64,
    pub fees: f64,
    pub funding: f64,
}

/// One configured instance, as its task last reported it. Counters start at
/// zero with every generation.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct StInstanceDto {
    pub id: String,
    pub strategy: String,
    pub params_hash: String,
    /// 0 = never started.
    pub generation: u64,
    /// `blocked`, `created`, `warmup`, `running` or `stopped`.
    pub state: String,
    /// Why it is blocked or stopped.
    pub reason: Option<String>,
    /// Daily loss lock of the account.
    pub locked: bool,
    pub lock_reason: Option<String>,
    pub instruments: Vec<String>,
    pub deposit: f64,
    pub equity: f64,
    pub unrealized: f64,
    pub positions: Vec<StPositionDto>,
    pub open_orders: usize,
    pub orders: u64,
    pub fills: u64,
    pub refused: u64,
    /// Times an instrument went stale.
    pub stale_events: u64,
    /// Times the instance fell behind the feed and had to resync.
    pub lags: u64,
    /// Results the database has not taken yet; new orders are refused meanwhile.
    pub unsaved_writes: usize,
    /// `off`, `on`, `done` or `failed`.
    pub capture: String,
    /// Digest of every decision so far.
    pub digest: String,
    /// Runtime clock of the instance.
    pub clock: Option<DateTime<Utc>>,
    /// Host wall clock of this report.
    pub updated_at: DateTime<Utc>,
}

pub struct StApiDeps {
    pub cfg: ApiConfig,
    /// One per configured instance, in config order.
    pub instances: Vec<watch::Receiver<Arc<StInstanceDto>>>,
}

impl StApiDeps {
    fn all(&self) -> Vec<Arc<StInstanceDto>> {
        self.instances.iter().map(|rx| Arc::clone(&rx.borrow())).collect()
    }
}

async fn guard(State(deps): State<Arc<StApiDeps>>, req: Request, next: Next) -> Response {
    if let Err(status) = check_host_origin(&deps.cfg, &req) {
        return status.into_response();
    }
    next.run(req).await
}

fn require_jwt(deps: &StApiDeps, headers: &HeaderMap) -> Result<(), StatusCode> {
    let token = rest_handlers::bearer_token(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    auth::validate_token(token, &deps.cfg.jwt_secret).map(|_| ()).map_err(|_| StatusCode::UNAUTHORIZED)
}

async fn health(State(deps): State<Arc<StApiDeps>>) -> (StatusCode, Json<serde_json::Value>) {
    let all = deps.all();
    let now = Utc::now();
    let in_state = |state: &str| all.iter().filter(|i| i.state == state).count();
    // A blocked instance has no task and reports once.
    let age_s = all.iter().filter(|i| i.state != "blocked").map(|i| (now - i.updated_at).num_seconds()).max();
    let stuck = age_s.is_some_and(|a| a > MAX_REPORT_AGE_S);
    let code = if stuck { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::OK };
    let body = serde_json::json!({
        "status": if stuck { "stuck" } else { "ok" }, "service": "strategy_host", "paper_only": true,
        "instances": all.len(), "running": in_state("running"), "blocked": in_state("blocked"), "oldest_report_s": age_s,
    });
    (code, Json(body))
}

async fn instances(State(deps): State<Arc<StApiDeps>>, headers: HeaderMap) -> Result<Json<Vec<StInstanceDto>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    Ok(Json(deps.all().iter().map(|i| i.as_ref().clone()).collect()))
}

pub fn router(deps: Arc<StApiDeps>) -> Router {
    let cors = cors_layer(&deps.cfg);
    Router::new()
        .route("/api/health", get(health))
        .route("/api/st/instances", get(instances))
        .layer(cors)
        .layer(middleware::from_fn_with_state(Arc::clone(&deps), guard))
        .with_state(deps)
}

/// Runs the API until the process exits.
///
/// # Errors
/// If the listen address is invalid or cannot be bound.
pub async fn serve(deps: Arc<StApiDeps>) -> std::io::Result<()> {
    let addr: SocketAddr = format!("{}:{}", deps.cfg.host, deps.cfg.port)
        .parse()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    info!(%addr, "strategy host api listening");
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

    fn deps(age_s: i64) -> Arc<StApiDeps> {
        let at = Utc::now() - chrono::Duration::seconds(age_s);
        let dto = |id: &str, state: &str, updated_at| {
            let dto = StInstanceDto { id: id.into(), state: state.into(), updated_at, ..StInstanceDto::default() };
            watch::channel(Arc::new(dto)).1
        };
        // The blocked one never reports again: its age must not count.
        let old = Utc::now() - chrono::Duration::hours(5);
        Arc::new(StApiDeps { cfg: cfg(), instances: vec![dto("probe-a", "running", at), dto("probe-b", "blocked", old)] })
    }

    async fn get_json(deps: Arc<StApiDeps>, uri: &str, token: Option<&str>, host: &str) -> (StatusCode, serde_json::Value) {
        let mut b = Request::builder().uri(uri).header(header::HOST, host);
        if let Some(t) = token {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let resp = router(deps).oneshot(b.body(Body::empty()).expect("request")).await.expect("infallible");
        let status = resp.status();
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20).await.expect("body");
        (status, serde_json::from_slice(&body).unwrap_or_default())
    }

    #[tokio::test]
    async fn instances_need_a_valid_jwt() {
        let uri = "/api/st/instances";
        for token in [None, Some("not-a-token")] {
            let (status, body) = get_json(deps(0), uri, token, "localhost:8080").await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            assert!(body.is_null(), "{body}");
        }
        let (token, _) = auth::issue_token(SECRET, 60).expect("token");
        let (status, body) = get_json(deps(0), uri, Some(&token), "localhost:8080").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body[0]["id"], "probe-a");
        assert_eq!(body[1]["state"], "blocked");
    }

    #[tokio::test]
    async fn health_is_open_and_fails_when_a_running_instance_is_stuck() {
        let (status, body) = get_json(deps(1), "/api/health", None, "localhost:8080").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!((&body["running"], &body["blocked"], &body["paper_only"]), (&1.into(), &1.into(), &true.into()));
        let (status, _) = get_json(deps(60), "/api/health", None, "localhost:8080").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn foreign_host_is_rejected() {
        let (status, _) = get_json(deps(0), "/api/health", None, "evil.example").await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
}
