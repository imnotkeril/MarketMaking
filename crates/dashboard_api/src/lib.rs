//! `dashboard_api`: Axum REST + WebSocket server for the Next.js dashboard
//! (ТЗ §10, ADR-002/ADR-004). Built as a library; `bot_core`'s `main`
//! constructs [`ApiDeps`] from its channel bus and spawns [`serve`] as a
//! task inside the same tokio runtime (single binary, no Redis hop).

pub mod auth;
pub mod halt;
pub mod history;
pub mod rest_handlers;
pub mod serializers;
pub mod state;
pub mod ws_handler;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use axum::routing::{get, post};
use axum::Router;
use shared_core::types::{
    Alert, Fill, HealthSnapshot, Orderbook, PnLState, PositionState, Quote, RegimeState, RunMode,
    SignalState, Trade, Venue,
};
use tokio::sync::{broadcast, RwLock};
use tower_http::cors::CorsLayer;
use tracing::info;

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
    /// Set by the persistence writer; surfaced on the Health page.
    pub db_connected: Arc<AtomicBool>,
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

/// Builds the Axum router (exposed separately for tests).
pub fn router(deps: Arc<ApiDeps>) -> Router {
    Router::new()
        .route("/api/login", post(rest_handlers::login))
        .route("/api/health", get(rest_handlers::health))
        .route("/api/control/{action}", post(rest_handlers::control))
        .route("/api/history/signals", get(history::history_signals))
        .route("/api/history/fills", get(history::history_fills))
        .route("/api/history/fills/today", get(history::history_fills_today))
        .route("/api/history/alerts", get(history::history_alerts))
        .route("/api/history/pnl", get(history::history_pnl))
        .route("/api/config", get(rest_handlers::config))
        .route("/ws", get(ws_handler::ws_upgrade))
        .layer(CorsLayer::permissive())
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
