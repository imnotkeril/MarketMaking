//! `dashboard_api`: Axum REST + WebSocket server for the Next.js dashboard
//! (ТЗ §10, ADR-002/ADR-004). Built as a library; `bot_core`'s `main`
//! constructs [`ApiDeps`] from its channel bus and spawns [`serve`] as a
//! task inside the same tokio runtime (single binary, no Redis hop).

pub mod auth;
pub mod halt;
pub mod history;
pub mod lab;
pub mod markouts;
pub mod arbitrage;
pub mod platform;
pub mod terminal;
pub mod polymarket;
pub mod research;
pub mod screener;
pub mod strategies;
pub mod rest_handlers;
pub mod serializers;
pub mod state;
pub mod storage;
pub mod ws_handler;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use shared_core::types::{
    Alert, Fill, HealthSnapshot, Orderbook, PnLState, PositionState, Quote, RegimeState, RunMode,
    SignalState, Trade, Venue,
};
use tokio::sync::{broadcast, RwLock};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tracing::{info, warn};

/// Capacity of the encoded-output broadcast channel (aggregator → WS
/// clients).
const OUT_CAP: usize = 2048;

/// Capital-relative limits (H-B11) as configured: fractions of `capital_usd`.
/// `GET /api/config` derives the USD and base-unit values from these.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LimitsInfo {
    pub capital_usd: f64,
    pub quote_notional_pct: f64,
    pub max_position_pct: f64,
    pub daily_loss_pct: f64,
    /// Fraction of peak equity (`0.2` = 20%).
    pub max_drawdown_pct: f64,
}

/// Server configuration extracted from `AppConfig` + secrets by `bot_core`.
#[derive(Debug, Clone)]
pub struct ApiConfig {
    pub host: String,
    pub port: u16,
    pub jwt_secret: String,
    pub auth_password_hash: String,
    pub control_pin: String,
    pub jwt_expiry_secs: u64,
    /// Quoting cycle interval, surfaced in the `regime` WS message.
    pub quote_interval_ms: u64,
    /// Stale-data threshold, used for the `quote.stale` flag.
    pub stale_threshold_ms: u64,
    /// Active trading pair (e.g. `"ETH/USDT"`), surfaced in the `health`
    /// message so the dashboard shows the real pair instead of a hardcode.
    pub symbol: String,
    /// Capital-relative limits, surfaced (in USD and base units) by
    /// `GET /api/config`.
    pub limits: LimitsInfo,
    /// Browser origins allowed to call the API (CORS allowlist and the
    /// `Origin` check on non-preflight requests and `/ws`), e.g.
    /// `http://localhost:3300`. A request without `Origin` (curl, health
    /// checks, server-side fetches) is not subject to the origin check.
    pub allowed_origins: Vec<String>,
    /// Accepted `Host` header values (`host:port`): the DNS-rebinding guard.
    pub allowed_hosts: Vec<String>,
}

/// Counters restored from persisted fills at startup (today, UTC) that seed the
/// stream aggregator so the dashboard does not reset to zero after a restart.
#[derive(Debug, Clone, Default)]
pub struct AggSeed {
    pub fills_today: u64,
    pub fills_per_venue: HashMap<Venue, u64>,
    pub fees_per_venue: HashMap<Venue, f64>,
}

/// Everything the API server needs from the engine: broadcast senders to
/// subscribe to, shared run-state, and config. Constructed once in
/// `bot_core::main` and shared via `Arc`.
pub struct ApiDeps {
    pub orderbook_tx: broadcast::Sender<Orderbook>,
    pub trade_tx: broadcast::Sender<Trade>,
    pub signal_tx: broadcast::Sender<SignalState>,
    pub regime_tx: broadcast::Sender<RegimeState>,
    pub quote_tx: broadcast::Sender<Quote>,
    pub fill_tx: broadcast::Sender<Fill>,
    pub position_tx: broadcast::Sender<PositionState>,
    pub pnl_tx: broadcast::Sender<PnLState>,
    pub alert_tx: broadcast::Sender<Alert>,
    pub health_tx: broadcast::Sender<HealthSnapshot>,
    pub kill_switch: Arc<AtomicBool>,
    /// Why/when the kill switch halted trading (H-B12), surfaced to the UI.
    pub halt: halt::HaltState,
    pub mode: Arc<RwLock<RunMode>>,
    /// Database state: Health page, and 503 from `/api/health` while missing.
    pub storage: storage::Storage,
    /// Read-only pool for historical backfill endpoints. `None` if the DB was
    /// unreachable at startup (history endpoints then return empty).
    pub db: Option<sqlx::PgPool>,
    /// Encoded msgpack frames, aggregator → per-client WS tasks.
    pub out_tx: broadcast::Sender<Arc<Vec<u8>>>,
    pub cfg: ApiConfig,
    /// State restored from the database at startup.
    pub seed: AggSeed,
}

impl ApiDeps {
    /// Creates the output channel; all other fields come from the caller.
    #[must_use]
    pub fn out_channel() -> broadcast::Sender<Arc<Vec<u8>>> {
        broadcast::channel(OUT_CAP).0
    }
}

/// CORS layer from the configured origin allowlist: only those origins get an
/// `Access-Control-Allow-Origin`, methods GET/POST, headers
/// Authorization/Content-Type (S-01).
pub(crate) fn cors_layer(cfg: &ApiConfig) -> CorsLayer {
    let origins: Vec<HeaderValue> = cfg
        .allowed_origins
        .iter()
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();
    CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_methods([Method::GET, Method::POST])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
}

/// Control-plane guard (S-01), outermost layer. 403 unless the `Host` is on
/// the allowlist (DNS rebinding), and 403 for any non-preflight request whose
/// `Origin` is present but not allowlisted (covers POST and the `/ws`
/// upgrade). A request with no `Origin` (curl, health probes, server-side
/// fetches) passes the origin check; it still needs the JWT and PIN.
async fn guard(State(deps): State<Arc<ApiDeps>>, req: Request, next: Next) -> Response {
    if let Err(status) = check_host_origin(&deps.cfg, &req) {
        return status.into_response();
    }
    next.run(req).await
}

/// The Host / Origin allowlist check shared by every server (`guard`, and
/// `pm_bot`'s API in [`polymarket`]).
pub(crate) fn check_host_origin(cfg: &ApiConfig, req: &Request) -> Result<(), StatusCode> {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok());
    if !host.is_some_and(|h| cfg.allowed_hosts.iter().any(|a| a.eq_ignore_ascii_case(h))) {
        warn!(host = ?host, path = %req.uri().path(), "rejected request: Host not allowed");
        return Err(StatusCode::FORBIDDEN);
    }
    if req.method() != Method::OPTIONS {
        if let Some(origin) = req.headers().get(header::ORIGIN) {
            let allowed = origin
                .to_str()
                .is_ok_and(|o| cfg.allowed_origins.iter().any(|a| a == o));
            if !allowed {
                warn!(origin = ?origin, path = %req.uri().path(), "rejected request: Origin not allowed");
                return Err(StatusCode::FORBIDDEN);
            }
        }
    }
    Ok(())
}

/// Builds the Axum router (exposed separately for tests).
pub fn router(deps: Arc<ApiDeps>) -> Router {
    let cors = cors_layer(&deps.cfg);
    Router::new()
        .route("/api/login", post(rest_handlers::login))
        .route("/api/health", get(rest_handlers::health))
        .route("/api/control/{action}", post(rest_handlers::control))
        .route("/api/history/signals", get(history::history_signals))
        .route("/api/history/fills", get(history::history_fills))
        .route(
            "/api/history/fills/today",
            get(history::history_fills_today),
        )
        .route("/api/history/alerts", get(history::history_alerts))
        .route("/api/history/pnl", get(history::history_pnl))
        .route("/api/history/markouts", get(markouts::history_markouts))
        .route("/api/history/attribution", get(markouts::history_attribution))
        .route("/api/config", get(rest_handlers::config))
        .route("/api/research/{kind}", get(research::research_result))
        .merge(lab::routes())
        .route("/ws", get(ws_handler::ws_upgrade))
        .layer(cors)
        .layer(middleware::from_fn_with_state(Arc::clone(&deps), guard))
        .with_state(deps)
}

/// Spawns the stream aggregator and runs the HTTP server until the process
/// exits. Intended to be spawned as a tokio task from `bot_core::main`.
///
/// # Errors
/// Returns an [`std::io::Error`] if binding the listen address fails.
pub async fn serve(deps: Arc<ApiDeps>) -> std::io::Result<()> {
    state::spawn(Arc::clone(&deps));

    let addr: SocketAddr = format!("{}:{}", deps.cfg.host, deps.cfg.port)
        .parse()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let app = router(deps);

    info!(%addr, "dashboard api listening");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;

    pub const SECRET: &str = "unit-test-secret-0123456789-abcdefghijklmnop";
    pub const PIN: &str = "482916";

    pub fn cfg() -> ApiConfig {
        ApiConfig {
            host: "127.0.0.1".into(),
            port: 0,
            jwt_secret: SECRET.into(),
            auth_password_hash: "not-a-hash".into(),
            control_pin: PIN.into(),
            jwt_expiry_secs: 3600,
            quote_interval_ms: 500,
            stale_threshold_ms: 1000,
            symbol: "ETH/USDT".into(),
            limits: LimitsInfo::default(),
            allowed_origins: vec![
                "http://localhost:3300".into(),
                "http://127.0.0.1:3300".into(),
            ],
            allowed_hosts: vec![
                "localhost:8080".into(),
                "127.0.0.1:8080".into(),
                "bot:8080".into(),
            ],
        }
    }

    pub fn deps_with(halt: halt::HaltState) -> Arc<ApiDeps> {
        fn ch<T: Clone>() -> broadcast::Sender<T> {
            broadcast::channel(8).0
        }
        Arc::new(ApiDeps {
            orderbook_tx: ch(),
            trade_tx: ch(),
            signal_tx: ch(),
            regime_tx: ch(),
            quote_tx: ch(),
            fill_tx: ch(),
            position_tx: ch(),
            pnl_tx: ch(),
            alert_tx: ch(),
            health_tx: ch(),
            kill_switch: Arc::new(AtomicBool::new(false)),
            halt,
            mode: Arc::new(RwLock::new(RunMode::Running)),
            storage: storage::Storage::disabled(),
            db: None,
            out_tx: ApiDeps::out_channel(),
            cfg: cfg(),
            seed: AggSeed::default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{header, Method, Request, StatusCode};
    use tower::ServiceExt;

    use super::test_support::deps_with;
    use super::*;

    const EVIL: &str = "http://evil.example";

    async fn send(req: Request<Body>) -> axum::response::Response {
        router(deps_with(halt::HaltState::new()))
            .oneshot(req)
            .await
            .expect("router is infallible")
    }

    fn req(method: Method, uri: &str, host: &str, origin: Option<&str>) -> Request<Body> {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::HOST, host);
        if let Some(o) = origin {
            b = b.header(header::ORIGIN, o);
        }
        b.header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{\"pin\":\"482916\",\"password\":\"x\"}"))
            .expect("request")
    }

    #[tokio::test]
    async fn preflight_from_a_foreign_origin_gets_no_acao() {
        let mut r = req(Method::OPTIONS, "/api/login", "localhost:8080", Some(EVIL));
        r.headers_mut().insert(
            header::ACCESS_CONTROL_REQUEST_METHOD,
            "POST".parse().expect("hv"),
        );
        let resp = send(r).await;
        assert!(
            resp.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none(),
            "{:?}",
            resp.headers()
        );
    }

    #[tokio::test]
    async fn preflight_from_the_dashboard_origin_is_allowed_for_get_post_only() {
        let mut r = req(
            Method::OPTIONS,
            "/api/login",
            "localhost:8080",
            Some("http://localhost:3300"),
        );
        r.headers_mut().insert(
            header::ACCESS_CONTROL_REQUEST_METHOD,
            "POST".parse().expect("hv"),
        );
        r.headers_mut().insert(
            header::ACCESS_CONTROL_REQUEST_HEADERS,
            "authorization,content-type".parse().expect("hv"),
        );
        let resp = send(r).await;
        let h = resp.headers();
        assert_eq!(
            h.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).expect("acao"),
            "http://localhost:3300"
        );
        let methods = h
            .get(header::ACCESS_CONTROL_ALLOW_METHODS)
            .expect("methods")
            .to_str()
            .expect("str")
            .to_uppercase();
        assert!(
            methods.contains("POST") && methods.contains("GET") && !methods.contains("DELETE"),
            "{methods}"
        );
    }

    #[tokio::test]
    async fn control_post_from_a_foreign_origin_is_403() {
        let resp = send(req(
            Method::POST,
            "/api/control/kill",
            "localhost:8080",
            Some(EVIL),
        ))
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn ws_from_a_foreign_origin_is_403() {
        let resp = send(req(
            Method::GET,
            "/ws?token=x",
            "localhost:8080",
            Some(EVIL),
        ))
        .await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn foreign_host_is_403_for_every_route() {
        for (m, uri) in [
            (Method::GET, "/api/health"),
            (Method::POST, "/api/login"),
            (Method::GET, "/ws"),
        ] {
            let resp = send(req(m, uri, "evil.example", None)).await;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{uri}");
        }
        let resp = send(req(Method::GET, "/api/health", "localhost:9999", None)).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "unlisted port");
    }

    /// OPS-01: the bot that lost its database must not look healthy.
    #[tokio::test]
    async fn health_is_503_while_the_database_is_missing() {
        let mut d = Arc::into_inner(deps_with(halt::HaltState::new())).expect("only handle");
        d.storage = storage::Storage::missing();
        let app = router(Arc::new(d));
        let resp = app.oneshot(req(Method::GET, "/api/health", "localhost:8080", None)).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    #[tokio::test]
    async fn health_without_origin_works_for_curl_and_server_side_fetches() {
        for host in [
            "localhost:8080",
            "127.0.0.1:8080",
            "bot:8080",
            "LOCALHOST:8080",
        ] {
            let resp = send(req(Method::GET, "/api/health", host, None)).await;
            assert_eq!(resp.status(), StatusCode::OK, "{host}");
        }
    }

    #[tokio::test]
    async fn allowed_origin_passes_the_guard_and_reaches_the_handler() {
        let resp = send(req(
            Method::POST,
            "/api/login",
            "localhost:8080",
            Some("http://localhost:3300"),
        ))
        .await;
        // Wrong password / bad hash -> handler's 401, not the guard's 403.
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            resp.headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .expect("acao"),
            "http://localhost:3300"
        );
    }
}
