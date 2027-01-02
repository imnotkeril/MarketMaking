//! API + WS of the `terminal` binary (F2-03, :8086, BLUEPRINT ADR-P7).
//! PAPER ONLY: commands go to the in-process paper engine, never to a venue.
//!
//! Same Host / Origin guard, CORS policy and JWT as the main API. Trading
//! needs a second, short-lived token: `POST /api/tm/unlock {pin}` with the
//! dashboard JWT returns a trade token (subject `trade`, default 4 h). Orders
//! and reversals carry it in the body; cancels and close-position need only
//! the JWT, so an expired trade token never traps the owner in a position.
//!
//! - `GET /api/health` (open)
//! - `GET /api/tm/{instruments,account,orders?limit=,fills?hours=}`
//! - `GET /api/tm/journal?days=1..90`, `POST /api/tm/journal {trip_id, tag, notes, if_then, better, emotion, risk, snapshot_url}` (F2-15)
//! - `GET /api/tm/day_stats`: closed round trips of the UTC day (F2-14)
//! - `GET /api/tm/klines?symbol=&interval=1m&limit=500`: venue public klines (F2-05)
//! - `GET /api/tm/footprint?symbol=&bar=1m|t500|r20&step=0&minutes=60&reset=day`: footprint bars + CVD (F2-08)
//! - `GET /api/tm/profile?symbol=&step=0&minutes=60` or `&from=&to=` (ms): volume profile (F2-08)
//! - `GET /api/tm/clusters?symbol=&bar=1m|5m|15m|1h&days=1..7&metric=volume|delta&top=1|5|10|20&dir=any|up|down&from_h=0&to_h=24` (F2-11)
//! - `POST /api/tm/watch {symbol, step?, density?: {mode, big, huge, ice_mult?, ice_min?}}`: stream this symbol + its deep book at `step` ticks (idle ones drop after 5 min);
//!   429 `{ok: false, reason}` above the `watch` limits of `config/terminal.yaml` (S-04)
//! - `POST /api/tm/unlock {pin}`
//! - `POST /api/tm/lock`: revokes every trade token issued so far (S-03)
//! - `POST /api/tm/order {trade_token, client_id, symbol, side, qty, kind, price?, trigger?, tif?, reduce_only?, stop?}`;
//!   `stop`: price of the protecting stop, else the server sets it at the default distance (TERM-01)
//! - `POST /api/tm/stop {trade_token, symbol, price}`: moves the protecting stop of a position (TERM-01)
//! - `POST /api/tm/reverse {trade_token, symbol, client_id}`
//! - `POST /api/tm/{cancel {client_id}, cancel_all {symbol?}, close {symbol, client_id}}`
//! - `GET /api/tm/layouts`, `POST /api/tm/layouts {name, body}`, `POST /api/tm/layouts/delete {name}` (F2-12)
//! - `GET /api/tm/symbol_settings?symbol=`, `POST /api/tm/symbol_settings {symbol, body}` (F2-12, JWT only)
//! - `GET /api/tm/alerts`, `POST /api/tm/alerts {id, symbol, kind, price?, ticks?, pct?, huge_only?, secs?, step?, density?, note?}`,
//!   `POST /api/tm/alerts/{arm,delete} {id}` (TERM-04): JWT only, an alert never sends an order
//! - `GET /api/tm/scan`: density screener, large resting orders over many symbols (TERM-05)
//! - `GET /ws?token=`: msgpack `tm_book`, `tm_trades`, `tm_market`, `tm_account`, `tm_exec`, `tm_alerts`

use std::collections::VecDeque;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::str::FromStr;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use jsonwebtoken::{decode, encode, DecodingKey, EncodingKey, Header, Validation};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use shared_core::market::{InstrumentId, Kind, OrderKind, OrderRequest, Tif, VenueId};
use shared_core::types::Side;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tracing::{info, warn};

use crate::auth::{self, Claims};
use crate::serializers::{TmAccountDto, TmAlertDto, TmAlertResultDto, TmDayStatsDto, TmScanDto, TmJournalNoteDto, TmJournalRowDto, TmSettingDto, TmFillDto, TmClustersDto, TmFootprintDto, TmInstrumentDto, TmKlineDto, TmOrderDto, TmOrderResultDto, TmProfileDto, TmUnlockDto, TmWsOut};
use crate::storage::Storage;
use crate::{check_host_origin, cors_layer, rest_handlers, ws_handler, ApiConfig};

const TRADE_SUBJECT: &str = "trade";
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);
/// Wrong PINs tolerated per minute before `429`.
const MAX_PIN_FAILURES: usize = 5;
/// Wrong passwords tolerated per minute before `429` (its own counter).
const MAX_LOGIN_FAILURES: usize = 5;

/// Reply channel of a command.
pub type Reply<T> = oneshot::Sender<T>;

/// Why a symbol is not streamed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchError {
    /// Too many watched symbols, or too many new ones a minute (429).
    Limit(String),
    /// Unknown symbol or a connector failure (400).
    Other(String),
}

/// A command for the engine task (`bot_core` binary `terminal`).
#[derive(Debug)]
pub enum TmCommand {
    /// `stop`: price of the protecting stop (TERM-01), `None` for the default.
    Submit { req: OrderRequest, stop: Option<Decimal>, reply: Reply<TmOrderResultDto> },
    /// Moves the protecting stop of a position (TERM-01).
    SetStop { symbol: String, price: Decimal, reply: Reply<TmOrderResultDto> },
    Cancel { client_id: String, reply: Reply<TmOrderResultDto> },
    CancelAll { symbol: Option<String>, reply: Reply<TmOrderResultDto> },
    Close { symbol: String, client_id: String, reply: Reply<TmOrderResultDto> },
    Reverse { symbol: String, client_id: String, reply: Reply<TmOrderResultDto> },
    Watch { symbol: String, step: Option<u32>, density: Option<DensityParams>, reply: Reply<Result<(), WatchError>> },
    Orders { limit: i64, reply: Reply<Vec<TmOrderDto>> },
    Fills { hours: i64, reply: Reply<Vec<TmFillDto>> },
    /// Closed round trips of the UTC day (F2-14).
    DayStats { reply: Reply<TmDayStatsDto> },
    /// Alerts (TERM-04). `id` comes from the client: a repeated request does not make a second alert.
    Alerts { reply: Reply<Vec<TmAlertDto>> },
    AddAlert { id: String, symbol: String, rule: AlertRule, note: String, reply: Reply<TmAlertResultDto> },
    ArmAlert { id: String, reply: Reply<TmAlertResultDto> },
    DeleteAlert { id: String, reply: Reply<TmAlertResultDto> },
}

/// How near a level counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Near {
    Ticks(u32),
    Pct(Decimal),
}

/// What an alert waits for (TERM-04); stored as JSON in `tm_alerts.rule`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AlertRule {
    /// The last trade reaches or crosses `price`.
    Price { price: Decimal },
    /// The last trade comes near `price`.
    Level { price: Decimal, near: Near },
    /// A big (or only a huge) density within `within_pct` of the price has stood for `secs`. Step and thresholds
    /// belong to the alert, so that it does not change with what a page shows.
    Density { within_pct: Decimal, huge_only: bool, secs: u32, step: u32, mode: String, big: Decimal, huge: Decimal },
}

/// Fetches public klines `(symbol, interval, limit)`; lives in `bot_core`.
pub type KlinesFn =
    Arc<dyn Fn(String, String, u16) -> Pin<Box<dyn Future<Output = Result<Vec<TmKlineDto>, String>> + Send>> + Send + Sync>;

/// Candle intervals the chart may ask for.
pub const KLINE_INTERVALS: [&str; 8] = ["1m", "3m", "5m", "15m", "30m", "1h", "4h", "1d"];

/// Order-flow request, validated by the API, computed in `bot_core`.
#[derive(Debug, Clone, PartialEq)]
pub struct FlowQuery {
    pub symbol: String,
    /// Instrument tick (decimal string).
    pub tick: String,
    /// Footprint bar: `1m`/`5m`/`15m`/`1h` (time), `t<N>` (prints), `r<N>` (range in ticks).
    pub bar: String,
    /// Price bucket in ticks; 0 = auto.
    pub step_ticks: u32,
    pub from_ms: i64,
    pub to_ms: i64,
    /// Restart the CVD at each UTC day.
    pub cvd_reset_day: bool,
}

type BoxFut<T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send>>;
/// Computes footprint bars for a query; lives in `bot_core`.
pub type FootprintFn = Arc<dyn Fn(FlowQuery) -> BoxFut<TmFootprintDto> + Send + Sync>;
/// Computes a volume profile for a query; lives in `bot_core`.
pub type ProfileFn = Arc<dyn Fn(FlowQuery) -> BoxFut<TmProfileDto> + Send + Sync>;

/// Cluster-search request (validated).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClusterQuery {
    pub symbol: String,
    /// `1m` / `5m` / `15m` / `1h`.
    pub bar: String,
    pub days: u32,
    /// `volume` / `delta`.
    pub metric: String,
    pub top: u32,
    /// `any` / `up` / `down`.
    pub dir: String,
    pub from_h: u32,
    pub to_h: u32,
}

/// Runs a cluster search; lives in `bot_core`.
pub type ClustersFn = Arc<dyn Fn(ClusterQuery) -> BoxFut<TmClustersDto> + Send + Sync>;

/// Saved-settings operation (F2-12); runs in `bot_core` against `tm_layouts` / `tm_symbol_settings`.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingsOp {
    Layouts,
    PutLayout { name: String, body: serde_json::Value },
    DeleteLayout { name: String },
    /// `Ok(vec![])` when the symbol has no saved settings.
    Symbol { symbol: String },
    PutSymbol { symbol: String, body: serde_json::Value },
}

/// Runs a settings operation; returns the rows it read (empty for writes).
pub type SettingsFn = Arc<dyn Fn(SettingsOp) -> BoxFut<Vec<TmSettingDto>> + Send + Sync>;

/// Journal operation (F2-15); runs in `bot_core` (`tm_fills` -> trips, `pf_trades` -> MAE/MFE, `tm_journal`).
#[derive(Debug, Clone, PartialEq)]
pub enum JournalOp {
    /// Trips with an open or close time in the last `days` days.
    List { days: u32 },
    Put(TmJournalNoteDto),
}

/// Runs a journal operation; `Put` returns an empty list.
pub type JournalFn = Arc<dyn Fn(JournalOp) -> BoxFut<Vec<TmJournalRowDto>> + Send + Sync>;

/// The density screener's table as of now; lives in `bot_core` (TERM-05).
pub type ScanFn = Arc<dyn Fn() -> TmScanDto + Send + Sync>;

/// Setup tags of the journal (empty = untagged).
pub const SETUP_TAGS: [&str; 6] = ["", "density_bounce", "breakout", "false_breakout", "cvd_divergence", "other"];

/// Checks a journal note from the UI.
///
/// # Errors
/// The first field that is out of bounds.
pub fn check_note(n: &TmJournalNoteDto) -> Result<(), &'static str> {
    let long = |s: &str, max: usize| s.chars().count() > max;
    if n.trip_id.is_empty() || long(&n.trip_id, 200) {
        return Err("trip_id");
    }
    if !SETUP_TAGS.contains(&n.tag.as_str()) {
        return Err("tag");
    }
    if long(&n.notes, 4000) || long(&n.if_then, 1000) || long(&n.better, 1000) || long(&n.emotion, 40) {
        return Err("text too long");
    }
    if n.risk.is_some_and(|r| !r.is_finite() || r < 0.0) {
        return Err("risk");
    }
    let u = n.snapshot_url.as_str();
    if long(u, 500) || !(u.is_empty() || u.starts_with("https://") || local_http(u)) {
        return Err("snapshot_url: https:// or localhost");
    }
    Ok(())
}

/// Largest settings body (serialized JSON bytes).
pub const SETTINGS_MAX_BYTES: usize = 64 * 1024;

/// `true` for a layout name: 1-40 chars of letters, digits, space, `_-.`.
#[must_use]
pub fn valid_layout_name(name: &str) -> bool {
    (1..=40).contains(&name.chars().count())
        && name.trim() == name
        && name.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-' | '.'))
}

/// Longest order-flow window.
pub const FLOW_MAX_MINUTES: i64 = 360;

/// `true` for a bar spec the footprint understands.
#[must_use]
pub fn valid_bar(bar: &str) -> bool {
    let n = |s: &str| s.parse::<u32>().is_ok_and(|n| (1..=100_000).contains(&n));
    matches!(bar, "1m" | "5m" | "15m" | "30m" | "1h") || bar.strip_prefix('t').is_some_and(n) || bar.strip_prefix('r').is_some_and(n)
}

pub struct TmApiDeps {
    pub cfg: ApiConfig,
    /// Database state; `/api/health` answers 503 while it is missing (OPS-02).
    pub storage: Storage,
    pub venue: VenueId,
    pub instruments: Arc<Vec<TmInstrumentDto>>,
    pub account: watch::Receiver<Arc<TmAccountDto>>,
    pub cmd_tx: mpsc::Sender<TmCommand>,
    /// Encoded msgpack frames for WS clients.
    pub out_tx: broadcast::Sender<Arc<Vec<u8>>>,
    pub trade_token_secs: u64,
    pub pin_failures: Mutex<VecDeque<chrono::DateTime<Utc>>>,
    /// Wrong or unfinished password checks of the last minute.
    pub login_failures: Mutex<VecDeque<chrono::DateTime<Utc>>>,
    /// Trade tokens issued at or before this second (unix) are revoked by a lock (S-03).
    pub trade_floor: AtomicI64,
    /// `None`: klines endpoint answers 503.
    pub klines: Option<KlinesFn>,
    /// `None`: footprint / profile endpoints answer 503.
    pub footprint: Option<FootprintFn>,
    pub profile: Option<ProfileFn>,
    /// `None`: clusters endpoint answers 503.
    pub clusters: Option<ClustersFn>,
    /// `None`: layout / symbol-settings endpoints answer 503.
    pub settings: Option<SettingsFn>,
    /// `None`: journal endpoints answer 503.
    pub journal: Option<JournalFn>,
    /// `None`: the density screener is off and says so.
    pub scan: Option<ScanFn>,
}

/// Encodes a WS message as the dashboard decodes it (named msgpack map).
#[must_use]
pub fn encode_ws(msg: &TmWsOut) -> Option<Arc<Vec<u8>>> {
    rmp_serde::to_vec_named(msg).ok().map(Arc::new)
}

/// Issues a trade token.
///
/// # Errors
/// When JWT encoding fails.
pub fn issue_trade_token(secret: &str, secs: u64) -> Result<TmUnlockDto, String> {
    issue_trade_token_after(secret, secs, 0)
}

/// Issues a trade token that is newer than a lock at second `floor` (its `iat` is above it).
///
/// # Errors
/// When JWT encoding fails.
pub fn issue_trade_token_after(secret: &str, secs: u64, floor: i64) -> Result<TmUnlockDto, String> {
    let now = Utc::now();
    let exp = now + chrono::Duration::seconds(i64::try_from(secs).unwrap_or(i64::MAX / 2));
    let claims = Claims { sub: TRADE_SUBJECT.into(), exp: exp.timestamp(), iat: now.timestamp().max(floor.saturating_add(1)) };
    let token = encode(&Header::default(), &claims, &EncodingKey::from_secret(secret.as_bytes())).map_err(|e| e.to_string())?;
    Ok(TmUnlockDto { trade_token: token, expires_at: exp.timestamp_millis() })
}

/// `true` for a valid, unexpired token with the trade subject.
#[must_use]
pub fn valid_trade_token(token: &str, secret: &str) -> bool {
    valid_trade_token_after(token, secret, 0)
}

/// Like [`valid_trade_token`], and issued after the lock at second `floor` (S-03).
#[must_use]
pub fn valid_trade_token_after(token: &str, secret: &str, floor: i64) -> bool {
    decode::<Claims>(token, &DecodingKey::from_secret(secret.as_bytes()), &Validation::default())
        .is_ok_and(|d| d.claims.sub == TRADE_SUBJECT && d.claims.iat > floor)
}

fn trade_ok(deps: &TmApiDeps, token: &str) -> bool {
    valid_trade_token_after(token, &deps.cfg.jwt_secret, deps.trade_floor.load(Ordering::Relaxed))
}

/// `POST /api/tm/lock`: every trade token issued so far stops working.
async fn lock(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap) -> Response {
    if let Err(s) = require_jwt(&deps, &headers) {
        return s.into_response();
    }
    deps.trade_floor.fetch_max(Utc::now().timestamp(), Ordering::Relaxed);
    info!("terminal locked: trade tokens revoked");
    Json(serde_json::json!({ "ok": true })).into_response()
}

async fn guard(State(deps): State<Arc<TmApiDeps>>, req: Request, next: Next) -> Response {
    if let Err(status) = check_host_origin(&deps.cfg, &req) {
        return status.into_response();
    }
    next.run(req).await
}

fn require_jwt(deps: &TmApiDeps, headers: &HeaderMap) -> Result<(), StatusCode> {
    let token = rest_handlers::bearer_token(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    auth::validate_token(token, &deps.cfg.jwt_secret).map(|_| ()).map_err(|_| StatusCode::UNAUTHORIZED)
}

fn refused(reason: impl Into<String>) -> Json<TmOrderResultDto> {
    Json(TmOrderResultDto { ok: false, reason: Some(reason.into()), ..TmOrderResultDto::default() })
}

async fn ask<T>(deps: &TmApiDeps, make: impl FnOnce(Reply<T>) -> TmCommand) -> Result<T, StatusCode> {
    let (tx, rx) = oneshot::channel();
    deps.cmd_tx.send(make(tx)).await.map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    tokio::time::timeout(REPLY_TIMEOUT, rx)
        .await
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)
}

async fn health(State(deps): State<Arc<TmApiDeps>>) -> (StatusCode, Json<serde_json::Value>) {
    let a = deps.account.borrow().clone();
    deps.storage.health(serde_json::json!({
        "service": "terminal", "paper_only": true, "account": a.account,
        "instruments": deps.instruments.len(), "watched": a.watched,
    }))
}

async fn instruments(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap) -> Result<Json<Vec<TmInstrumentDto>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    Ok(Json(deps.instruments.as_ref().clone()))
}

async fn account(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap) -> Result<Json<TmAccountDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let a = deps.account.borrow().clone();
    Ok(Json((*a).clone()))
}

#[derive(Debug, Default, Deserialize)]
pub struct ListQuery {
    pub limit: Option<i64>,
    pub hours: Option<i64>,
}

async fn orders(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Query(q): Query<ListQuery>) -> Result<Json<Vec<TmOrderDto>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let limit = q.limit.unwrap_or(100).clamp(1, 1000);
    Ok(Json(ask(&deps, |reply| TmCommand::Orders { limit, reply }).await?))
}

async fn fills(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Query(q): Query<ListQuery>) -> Result<Json<Vec<TmFillDto>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let hours = q.hours.unwrap_or(24).clamp(1, 24 * 90);
    Ok(Json(ask(&deps, |reply| TmCommand::Fills { hours, reply }).await?))
}

async fn day_stats(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap) -> Result<Json<TmDayStatsDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    Ok(Json(ask(&deps, |reply| TmCommand::DayStats { reply }).await?))
}

async fn scan(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap) -> Result<Json<TmScanDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    Ok(Json(deps.scan.as_ref().map(|f| f()).unwrap_or_default()))
}

#[derive(Debug, Default, Deserialize)]
pub struct KlinesQuery {
    pub symbol: String,
    pub interval: Option<String>,
    pub limit: Option<u16>,
}

async fn klines(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Query(q): Query<KlinesQuery>) -> Response {
    if let Err(s) = require_jwt(&deps, &headers) {
        return s.into_response();
    }
    let symbol = q.symbol.to_ascii_uppercase();
    if !deps.instruments.iter().any(|i| i.symbol == symbol) {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": "unknown symbol" }))).into_response();
    }
    let interval = q.interval.unwrap_or_else(|| "1m".into());
    if !KLINE_INTERVALS.contains(&interval.as_str()) {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": "unsupported interval" }))).into_response();
    }
    let Some(fetch) = deps.klines.clone() else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    let limit = q.limit.unwrap_or(500).clamp(1, 1500);
    match tokio::time::timeout(REPLY_TIMEOUT * 2, fetch(symbol, interval, limit)).await {
        Ok(Ok(list)) => Json(list).into_response(),
        Ok(Err(e)) => {
            warn!(error = %e, "terminal klines failed");
            (StatusCode::BAD_GATEWAY, Json(serde_json::json!({ "error": e }))).into_response()
        }
        Err(_) => StatusCode::GATEWAY_TIMEOUT.into_response(),
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct FlowParams {
    pub symbol: String,
    pub bar: Option<String>,
    pub step: Option<u32>,
    pub minutes: Option<i64>,
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub reset: Option<String>,
}

fn bad(msg: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": msg }))).into_response()
}

/// Validates the params into a query (window ends now unless `from`/`to`).
fn flow_query(deps: &TmApiDeps, q: FlowParams, now_ms: i64) -> Result<FlowQuery, &'static str> {
    let symbol = q.symbol.to_ascii_uppercase();
    let tick = deps.instruments.iter().find(|i| i.symbol == symbol).map(|i| i.tick.clone()).ok_or("unknown symbol")?;
    let bar = q.bar.unwrap_or_else(|| "1m".into());
    if !valid_bar(&bar) {
        return Err("unsupported bar");
    }
    let (from_ms, to_ms) = match (q.from, q.to) {
        (Some(f), t) => (f, t.unwrap_or(now_ms)),
        (None, _) => (now_ms - q.minutes.unwrap_or(60).clamp(1, FLOW_MAX_MINUTES) * 60_000, now_ms),
    };
    if to_ms <= from_ms || to_ms - from_ms > FLOW_MAX_MINUTES * 60_000 {
        return Err("window must be 1 ms .. 6 h");
    }
    let step_ticks = q.step.unwrap_or(0);
    if step_ticks > 100_000 {
        return Err("step too large");
    }
    Ok(FlowQuery { symbol, tick, bar, step_ticks, from_ms, to_ms, cvd_reset_day: q.reset.as_deref() == Some("day") })
}

async fn run_flow<T: serde::Serialize>(fut: BoxFut<T>) -> Response {
    match tokio::time::timeout(REPLY_TIMEOUT * 6, fut).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => {
            warn!(error = %e, "terminal order flow failed");
            (StatusCode::BAD_GATEWAY, Json(serde_json::json!({ "error": e }))).into_response()
        }
        Err(_) => StatusCode::GATEWAY_TIMEOUT.into_response(),
    }
}

async fn footprint(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Query(q): Query<FlowParams>) -> Response {
    if let Err(s) = require_jwt(&deps, &headers) {
        return s.into_response();
    }
    let q = match flow_query(&deps, q, Utc::now().timestamp_millis()) {
        Ok(q) => q,
        Err(m) => return bad(m),
    };
    let Some(f) = deps.footprint.clone() else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    run_flow(f(q)).await
}

async fn profile(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Query(q): Query<FlowParams>) -> Response {
    if let Err(s) = require_jwt(&deps, &headers) {
        return s.into_response();
    }
    let q = match flow_query(&deps, q, Utc::now().timestamp_millis()) {
        Ok(q) => q,
        Err(m) => return bad(m),
    };
    let Some(f) = deps.profile.clone() else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    run_flow(f(q)).await
}

#[derive(Debug, Default, Deserialize)]
pub struct ClusterParams {
    pub symbol: String,
    pub bar: Option<String>,
    pub days: Option<u32>,
    pub metric: Option<String>,
    pub top: Option<u32>,
    pub dir: Option<String>,
    pub from_h: Option<u32>,
    pub to_h: Option<u32>,
}

fn cluster_query(deps: &TmApiDeps, q: ClusterParams) -> Result<ClusterQuery, &'static str> {
    let symbol = q.symbol.to_ascii_uppercase();
    if !deps.instruments.iter().any(|i| i.symbol == symbol) {
        return Err("unknown symbol");
    }
    let bar = q.bar.unwrap_or_else(|| "5m".into());
    if !matches!(bar.as_str(), "1m" | "5m" | "15m" | "1h") {
        return Err("bar must be 1m, 5m, 15m or 1h");
    }
    let days = q.days.unwrap_or(1);
    if !(1..=7).contains(&days) {
        return Err("days must be 1..7");
    }
    let metric = q.metric.unwrap_or_else(|| "volume".into());
    let dir = q.dir.unwrap_or_else(|| "any".into());
    let top = q.top.unwrap_or(5);
    let (from_h, to_h) = (q.from_h.unwrap_or(0), q.to_h.unwrap_or(24));
    if !matches!(metric.as_str(), "volume" | "delta") || !matches!(dir.as_str(), "any" | "up" | "down") || !matches!(top, 1 | 5 | 10 | 20) {
        return Err("metric volume|delta, dir any|up|down, top 1|5|10|20");
    }
    if from_h > 23 || to_h > 24 {
        return Err("hours must be 0..24");
    }
    Ok(ClusterQuery { symbol, bar, days, metric, top, dir, from_h, to_h })
}

async fn clusters(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Query(q): Query<ClusterParams>) -> Response {
    if let Err(s) = require_jwt(&deps, &headers) {
        return s.into_response();
    }
    let q = match cluster_query(&deps, q) {
        Ok(q) => q,
        Err(m) => return bad(m),
    };
    let Some(f) = deps.clusters.clone() else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    run_flow(f(q)).await
}

async fn run_settings(deps: &TmApiDeps, op: SettingsOp) -> Response {
    let Some(f) = deps.settings.clone() else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    match f(op).await {
        Ok(rows) => Json(rows).into_response(),
        Err(e) => {
            warn!(error = %e, "terminal settings failed");
            (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": "settings store failed" }))).into_response()
        }
    }
}

fn body_ok(body: &serde_json::Value) -> bool {
    body.is_object() && serde_json::to_vec(body).is_ok_and(|b| b.len() <= SETTINGS_MAX_BYTES)
}

#[derive(Debug, Deserialize)]
pub struct JournalQuery {
    pub days: Option<u32>,
}

async fn run_journal(deps: &TmApiDeps, op: JournalOp) -> Response {
    let Some(f) = deps.journal.clone() else { return StatusCode::SERVICE_UNAVAILABLE.into_response() };
    match f(op).await {
        Ok(rows) => Json(rows).into_response(),
        Err(e) => {
            warn!(error = %e, "terminal journal failed");
            (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": "journal failed" }))).into_response()
        }
    }
}

async fn journal(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Query(q): Query<JournalQuery>) -> Response {
    if let Err(s) = require_jwt(&deps, &headers) {
        return s.into_response();
    }
    let days = q.days.unwrap_or(7);
    if !(1..=90).contains(&days) {
        return bad("days: 1..90");
    }
    run_journal(&deps, JournalOp::List { days }).await
}

async fn put_journal(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Json(n): Json<TmJournalNoteDto>) -> Response {
    if let Err(s) = require_jwt(&deps, &headers) {
        return s.into_response();
    }
    if let Err(e) = check_note(&n) {
        return bad(e);
    }
    run_journal(&deps, JournalOp::Put(n)).await
}

async fn layouts(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap) -> Response {
    if let Err(s) = require_jwt(&deps, &headers) {
        return s.into_response();
    }
    run_settings(&deps, SettingsOp::Layouts).await
}

#[derive(Debug, Deserialize)]
pub struct LayoutBody {
    pub name: String,
    #[serde(default)]
    pub body: serde_json::Value,
}

async fn put_layout(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Json(b): Json<LayoutBody>) -> Response {
    if let Err(s) = require_jwt(&deps, &headers) {
        return s.into_response();
    }
    if !valid_layout_name(&b.name) {
        return bad("name: 1-40 letters, digits, space, _-.");
    }
    if !body_ok(&b.body) {
        return bad("body: a JSON object up to 64 KiB");
    }
    run_settings(&deps, SettingsOp::PutLayout { name: b.name, body: b.body }).await
}

async fn delete_layout(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Json(b): Json<LayoutBody>) -> Response {
    if let Err(s) = require_jwt(&deps, &headers) {
        return s.into_response();
    }
    if !valid_layout_name(&b.name) {
        return bad("name: 1-40 letters, digits, space, _-.");
    }
    run_settings(&deps, SettingsOp::DeleteLayout { name: b.name }).await
}

#[derive(Debug, Deserialize)]
pub struct SymbolQuery {
    pub symbol: String,
}

#[derive(Debug, Deserialize)]
pub struct SymbolSettingsBody {
    pub symbol: String,
    #[serde(default)]
    pub body: serde_json::Value,
}

fn known_symbol(deps: &TmApiDeps, symbol: &str) -> Option<String> {
    let s = symbol.to_ascii_uppercase();
    deps.instruments.iter().any(|i| i.symbol == s).then_some(s)
}

async fn symbol_settings(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Query(q): Query<SymbolQuery>) -> Response {
    if let Err(s) = require_jwt(&deps, &headers) {
        return s.into_response();
    }
    let Some(symbol) = known_symbol(&deps, &q.symbol) else { return bad("unknown symbol") };
    run_settings(&deps, SettingsOp::Symbol { symbol }).await
}

async fn put_symbol_settings(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Json(b): Json<SymbolSettingsBody>) -> Response {
    if let Err(s) = require_jwt(&deps, &headers) {
        return s.into_response();
    }
    let Some(symbol) = known_symbol(&deps, &b.symbol) else { return bad("unknown symbol") };
    if !body_ok(&b.body) {
        return bad("body: a JSON object up to 64 KiB");
    }
    run_settings(&deps, SettingsOp::PutSymbol { symbol, body: b.body }).await
}

#[derive(Debug, Deserialize)]
pub struct WatchBody {
    pub symbol: String,
    /// Deep-book ladder step in ticks (1/5/10/50), F2-06.
    #[serde(default)]
    pub step: Option<u32>,
    /// Density thresholds and iceberg filter, F2-07.
    #[serde(default)]
    pub density: Option<DensityParams>,
}

/// Ladder density / iceberg settings (F2-07).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct DensityParams {
    /// `median` (k x median row size), `volume` (k x traded per minute, 5-min avg), `manual` (sizes).
    pub mode: String,
    pub big: f64,
    pub huge: f64,
    /// Iceberg: traded >= `ice_mult` x shown and >= `ice_min` (base asset).
    #[serde(default)]
    pub ice_mult: Option<f64>,
    #[serde(default)]
    pub ice_min: Option<f64>,
}

async fn watch_symbol(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Json(b): Json<WatchBody>) -> Response {
    if let Err(s) = require_jwt(&deps, &headers) {
        return s.into_response();
    }
    match ask(&deps, |reply| TmCommand::Watch { symbol: b.symbol.to_ascii_uppercase(), step: b.step, density: b.density, reply }).await {
        Ok(Ok(())) => Json(serde_json::json!({ "ok": true })).into_response(),
        Ok(Err(e)) => {
            let (status, reason) = match e {
                WatchError::Limit(r) => (StatusCode::TOO_MANY_REQUESTS, r),
                WatchError::Other(r) => (StatusCode::BAD_REQUEST, r),
            };
            (status, Json(serde_json::json!({ "ok": false, "reason": reason }))).into_response()
        }
        Err(s) => s.into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub struct UnlockBody {
    pub pin: String,
}

async fn unlock(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Json(b): Json<UnlockBody>) -> Response {
    if let Err(s) = require_jwt(&deps, &headers) {
        return s.into_response();
    }
    let now = Utc::now();
    {
        let mut f = deps.pin_failures.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while f.front().is_some_and(|t| *t < now - chrono::Duration::minutes(1)) {
            f.pop_front();
        }
        if f.len() >= MAX_PIN_FAILURES {
            return (StatusCode::TOO_MANY_REQUESTS, Json(serde_json::json!({ "error": "too many wrong PINs, wait a minute" }))).into_response();
        }
        if !auth::pin_matches(&b.pin, &deps.cfg.control_pin) {
            f.push_back(now);
            warn!("terminal unlock: wrong PIN");
            return (StatusCode::FORBIDDEN, Json(serde_json::json!({ "error": "Incorrect PIN" }))).into_response();
        }
    }
    match issue_trade_token_after(&deps.cfg.jwt_secret, deps.trade_token_secs, deps.trade_floor.load(Ordering::Relaxed)) {
        Ok(t) => {
            info!("terminal unlocked for paper trading");
            Json(t).into_response()
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

fn say(status: StatusCode, error: &str) -> Response {
    (status, Json(serde_json::json!({ "error": error }))).into_response()
}

/// `POST /api/login` (TERM-06): the login of the `bot` API, served here too so that
/// the pages open while `bot` is stopped. Same body, answer, token and secret.
async fn login(State(deps): State<Arc<TmApiDeps>>, Json(b): Json<rest_handlers::LoginRequest>) -> Response {
    let hash = deps.cfg.auth_password_hash.clone();
    if hash.trim().is_empty() {
        return say(StatusCode::SERVICE_UNAVAILABLE, "login is off on the terminal: AUTH_PASSWORD_HASH is not set");
    }
    let failures = || deps.login_failures.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let now = Utc::now();
    {
        let mut f = failures();
        while f.front().is_some_and(|t| *t < now - chrono::Duration::minutes(1)) {
            f.pop_front();
        }
        if f.len() >= MAX_LOGIN_FAILURES {
            return say(StatusCode::TOO_MANY_REQUESTS, "too many wrong passwords, wait a minute");
        }
        // Taken before the check and given back unless the password is wrong, so
        // that parallel guesses cannot outrun the limit.
        f.push_back(now);
    }
    let release = || {
        let mut f = failures();
        if let Some(i) = f.iter().rposition(|t| *t == now) {
            f.remove(i);
        }
    };
    // argon2 off the async threads: the engine runs on the same runtime.
    match tokio::task::spawn_blocking(move || auth::verify_password(&b.password, &hash)).await {
        Ok(Ok(())) => release(),
        Ok(Err(auth::AuthError::InvalidCredentials)) => {
            warn!("terminal login: wrong password");
            return say(StatusCode::UNAUTHORIZED, "invalid credentials");
        }
        _ => {
            release();
            warn!("terminal login: AUTH_PASSWORD_HASH cannot be used");
            return say(StatusCode::SERVICE_UNAVAILABLE, "login is off on the terminal: AUTH_PASSWORD_HASH is not a valid argon2 hash");
        }
    }
    match auth::issue_token(&deps.cfg.jwt_secret, deps.cfg.jwt_expiry_secs) {
        Ok((token, expires_at)) => {
            info!("terminal login: token issued");
            Json(rest_handlers::LoginResponse { token, expires_at: expires_at.to_rfc3339() }).into_response()
        }
        Err(_) => say(StatusCode::INTERNAL_SERVER_ERROR, "token could not be issued"),
    }
}

/// `http://localhost` / `http://127.0.0.1` with nothing but a port or path
/// after the host (not `http://localhost.evil.example`).
fn local_http(u: &str) -> bool {
    ["http://localhost", "http://127.0.0.1"].iter().any(|h| {
        u.strip_prefix(h).is_some_and(|rest| rest.is_empty() || rest.starts_with(':') || rest.starts_with('/'))
    })
}

/// Order command body; numbers are decimal strings.
#[derive(Debug, Deserialize)]
pub struct OrderBody {
    pub trade_token: String,
    pub client_id: String,
    pub symbol: String,
    pub side: String,
    pub qty: String,
    /// `limit` | `market` | `stop_market` | `stop_limit`
    pub kind: String,
    pub price: Option<String>,
    pub trigger: Option<String>,
    /// `gtc` (default) | `ioc` | `fok` | `post_only`
    pub tif: Option<String>,
    #[serde(default)]
    pub reduce_only: bool,
    /// Price of the protecting stop (TERM-01).
    pub stop: Option<String>,
}

/// Alert body; prices and percents are decimal strings.
#[derive(Debug, Default, Deserialize)]
pub struct AlertBody {
    pub id: String,
    pub symbol: String,
    /// `price` | `level` | `density`
    pub kind: String,
    pub price: Option<String>,
    /// `level`: either ticks or percent.
    pub ticks: Option<u32>,
    pub pct: Option<String>,
    #[serde(default)]
    pub huge_only: bool,
    pub secs: Option<u32>,
    /// Ladder step in ticks (1/5/10/50).
    pub step: Option<u32>,
    /// Default: the thresholds of the ladder (median row x 20 and x 60).
    pub density: Option<DensityParams>,
    #[serde(default)]
    pub note: String,
}

/// Longest note of an alert, characters.
const ALERT_NOTE_MAX: usize = 200;

/// Checks an alert body.
///
/// # Errors
/// The first invalid field.
pub fn parse_alert(b: &AlertBody) -> Result<AlertRule, String> {
    if !valid_client_id(&b.id) {
        return Err("id must be 1-64 chars of [A-Za-z0-9_-]".into());
    }
    if b.note.chars().count() > ALERT_NOTE_MAX {
        return Err(format!("note is longer than {ALERT_NOTE_MAX} characters"));
    }
    let price = || dec("price", b.price.as_deref()).and_then(|p| if p > Decimal::ZERO { Ok(p) } else { Err("price must be > 0".into()) });
    let pct = || {
        let p = dec("pct", b.pct.as_deref())?;
        if p > Decimal::ZERO && p <= Decimal::TEN { Ok(p) } else { Err("pct must be above 0 and at most 10".to_string()) }
    };
    match b.kind.as_str() {
        "price" => Ok(AlertRule::Price { price: price()? }),
        "level" => {
            let near = match b.ticks {
                Some(_) if b.pct.is_some() => return Err("level: ticks or pct, not both".into()),
                Some(t) if (1..=100_000).contains(&t) => Near::Ticks(t),
                Some(_) => return Err("ticks must be 1 .. 100000".into()),
                None => Near::Pct(pct()?),
            };
            Ok(AlertRule::Level { price: price()?, near })
        }
        "density" => {
            let secs = b.secs.unwrap_or(0);
            if secs > 3600 {
                return Err("secs must be 0 .. 3600".into());
            }
            let step = b.step.unwrap_or(1);
            if ![1, 5, 10, 50].contains(&step) {
                return Err("step must be 1, 5, 10 or 50".into());
            }
            let (mode, big, huge) = b.density.as_ref().map_or(("median", 20.0, 60.0), |d| (d.mode.as_str(), d.big, d.huge));
            if !matches!(mode, "median" | "volume" | "manual") {
                return Err("density mode must be median, volume or manual".into());
            }
            let size = |x: f64| Decimal::try_from(x).ok().filter(|d| *d > Decimal::ZERO).ok_or("density thresholds must be > 0");
            let (big, huge) = (size(big)?, size(huge)?);
            Ok(AlertRule::Density { within_pct: pct()?, huge_only: b.huge_only, secs, step, mode: mode.into(), big, huge })
        }
        other => Err(format!("unknown alert kind {other:?}")),
    }
}

async fn alerts(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap) -> Result<Json<Vec<TmAlertDto>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    Ok(Json(ask(&deps, |reply| TmCommand::Alerts { reply }).await?))
}

async fn add_alert(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Json(b): Json<AlertBody>) -> Result<Json<TmAlertResultDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let rule = match parse_alert(&b) {
        Ok(r) => r,
        Err(e) => return Ok(Json(TmAlertResultDto { reason: Some(e), ..TmAlertResultDto::default() })),
    };
    let symbol = b.symbol.to_ascii_uppercase();
    Ok(Json(ask(&deps, |reply| TmCommand::AddAlert { id: b.id, symbol, rule, note: b.note, reply }).await?))
}

#[derive(Debug, Deserialize)]
pub struct AlertIdBody {
    pub id: String,
}

async fn arm_alert(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Json(b): Json<AlertIdBody>) -> Result<Json<TmAlertResultDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    Ok(Json(ask(&deps, |reply| TmCommand::ArmAlert { id: b.id, reply }).await?))
}

async fn delete_alert(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Json(b): Json<AlertIdBody>) -> Result<Json<TmAlertResultDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    Ok(Json(ask(&deps, |reply| TmCommand::DeleteAlert { id: b.id, reply }).await?))
}

fn valid_client_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn dec(field: &str, v: Option<&str>) -> Result<Decimal, String> {
    let s = v.ok_or_else(|| format!("{field} is required"))?;
    Decimal::from_str(s.trim()).map_err(|_| format!("{field} is not a number: {s:?}"))
}

/// Parses an order body into an engine request.
///
/// # Errors
/// The first invalid field.
pub fn parse_order(venue: &VenueId, b: &OrderBody) -> Result<OrderRequest, String> {
    if !valid_client_id(&b.client_id) {
        return Err("client_id must be 1-64 chars of [A-Za-z0-9_-]".into());
    }
    let instrument = InstrumentId::new(venue.clone(), b.symbol.to_ascii_uppercase(), Kind::Perp).map_err(|e| e.to_string())?;
    let side = match b.side.to_ascii_uppercase().as_str() {
        "BUY" => Side::Buy,
        "SELL" => Side::Sell,
        other => return Err(format!("side must be BUY or SELL, got {other:?}")),
    };
    let kind = match b.kind.as_str() {
        "limit" => OrderKind::Limit { price: dec("price", b.price.as_deref())? },
        "market" => OrderKind::Market,
        "stop_market" => OrderKind::StopMarket { trigger: dec("trigger", b.trigger.as_deref())? },
        "stop_limit" => OrderKind::StopLimit { trigger: dec("trigger", b.trigger.as_deref())?, price: dec("price", b.price.as_deref())? },
        other => return Err(format!("kind must be limit, market, stop_market or stop_limit, got {other:?}")),
    };
    let tif = match b.tif.as_deref().unwrap_or("gtc") {
        "gtc" => Tif::Gtc,
        "ioc" => Tif::Ioc,
        "fok" => Tif::Fok,
        "post_only" => Tif::PostOnly,
        other => return Err(format!("tif must be gtc, ioc, fok or post_only, got {other:?}")),
    };
    Ok(OrderRequest { client_id: b.client_id.clone(), instrument, side, qty: dec("qty", Some(&b.qty))?, kind, tif, reduce_only: b.reduce_only })
}

async fn order(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Json(b): Json<OrderBody>) -> Result<Json<TmOrderResultDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    if !trade_ok(&deps, &b.trade_token) {
        return Err(StatusCode::FORBIDDEN);
    }
    let stop = b.stop.as_deref().map(|s| dec("stop", Some(s))).transpose();
    let (req, stop) = match parse_order(&deps.venue, &b).and_then(|r| Ok((r, stop?))) {
        Ok(r) => r,
        Err(e) => return Ok(refused(e)),
    };
    Ok(Json(ask(&deps, |reply| TmCommand::Submit { req, stop, reply }).await?))
}

#[derive(Debug, Deserialize)]
pub struct StopBody {
    pub trade_token: String,
    pub symbol: String,
    pub price: String,
}

async fn set_stop(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Json(b): Json<StopBody>) -> Result<Json<TmOrderResultDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    if !trade_ok(&deps, &b.trade_token) {
        return Err(StatusCode::FORBIDDEN);
    }
    let price = match dec("price", Some(&b.price)) {
        Ok(p) => p,
        Err(e) => return Ok(refused(e)),
    };
    let symbol = b.symbol.to_ascii_uppercase();
    Ok(Json(ask(&deps, |reply| TmCommand::SetStop { symbol, price, reply }).await?))
}

#[derive(Debug, Deserialize)]
pub struct PositionBody {
    #[serde(default)]
    pub trade_token: Option<String>,
    pub symbol: String,
    pub client_id: String,
}

async fn reverse(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Json(b): Json<PositionBody>) -> Result<Json<TmOrderResultDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    if !b.trade_token.as_deref().is_some_and(|t| trade_ok(&deps, t)) {
        return Err(StatusCode::FORBIDDEN);
    }
    if !valid_client_id(&b.client_id) {
        return Ok(refused("invalid client_id"));
    }
    let symbol = b.symbol.to_ascii_uppercase();
    Ok(Json(ask(&deps, |reply| TmCommand::Reverse { symbol, client_id: b.client_id, reply }).await?))
}

async fn close(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Json(b): Json<PositionBody>) -> Result<Json<TmOrderResultDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    if !valid_client_id(&b.client_id) {
        return Ok(refused("invalid client_id"));
    }
    let symbol = b.symbol.to_ascii_uppercase();
    Ok(Json(ask(&deps, |reply| TmCommand::Close { symbol, client_id: b.client_id, reply }).await?))
}

#[derive(Debug, Deserialize)]
pub struct CancelBody {
    pub client_id: String,
}

async fn cancel(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Json(b): Json<CancelBody>) -> Result<Json<TmOrderResultDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    Ok(Json(ask(&deps, |reply| TmCommand::Cancel { client_id: b.client_id, reply }).await?))
}

#[derive(Debug, Default, Deserialize)]
pub struct CancelAllBody {
    pub symbol: Option<String>,
}

async fn cancel_all(State(deps): State<Arc<TmApiDeps>>, headers: HeaderMap, Json(b): Json<CancelAllBody>) -> Result<Json<TmOrderResultDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let symbol = b.symbol.map(|s| s.to_ascii_uppercase());
    Ok(Json(ask(&deps, |reply| TmCommand::CancelAll { symbol, reply }).await?))
}

#[derive(Debug, Deserialize)]
pub struct WsQuery {
    pub token: Option<String>,
}

async fn ws(State(deps): State<Arc<TmApiDeps>>, Query(q): Query<WsQuery>, upgrade: WebSocketUpgrade) -> Response {
    let Some(token) = q.token else { return StatusCode::UNAUTHORIZED.into_response() };
    if auth::validate_token(&token, &deps.cfg.jwt_secret).is_err() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let rx = deps.out_tx.subscribe();
    let first = encode_ws(&TmWsOut::TmAccount((**deps.account.borrow()).clone()));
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

pub fn router(deps: Arc<TmApiDeps>) -> Router {
    let cors = cors_layer(&deps.cfg);
    Router::new()
        .route("/api/health", get(health))
        .route("/api/login", post(login))
        .route("/api/tm/instruments", get(instruments))
        .route("/api/tm/account", get(account))
        .route("/api/tm/orders", get(orders))
        .route("/api/tm/fills", get(fills))
        .route("/api/tm/day_stats", get(day_stats))
        .route("/api/tm/journal", get(journal).post(put_journal))
        .route("/api/tm/scan", get(scan))
        .route("/api/tm/klines", get(klines))
        .route("/api/tm/footprint", get(footprint))
        .route("/api/tm/profile", get(profile))
        .route("/api/tm/clusters", get(clusters))
        .route("/api/tm/layouts", get(layouts).post(put_layout))
        .route("/api/tm/layouts/delete", post(delete_layout))
        .route("/api/tm/symbol_settings", get(symbol_settings).post(put_symbol_settings))
        .route("/api/tm/watch", post(watch_symbol))
        .route("/api/tm/unlock", post(unlock))
        .route("/api/tm/lock", post(lock))
        .route("/api/tm/order", post(order))
        .route("/api/tm/stop", post(set_stop))
        .route("/api/tm/reverse", post(reverse))
        .route("/api/tm/close", post(close))
        .route("/api/tm/cancel", post(cancel))
        .route("/api/tm/cancel_all", post(cancel_all))
        .route("/api/tm/alerts", get(alerts).post(add_alert))
        .route("/api/tm/alerts/arm", post(arm_alert))
        .route("/api/tm/alerts/delete", post(delete_alert))
        .route("/ws", get(ws))
        .layer(cors)
        .layer(middleware::from_fn_with_state(Arc::clone(&deps), guard))
        .with_state(deps)
}

/// Runs the terminal API until the process exits.
///
/// # Errors
/// If the listen address is invalid or cannot be bound.
pub async fn serve(deps: Arc<TmApiDeps>) -> std::io::Result<()> {
    let addr: SocketAddr = format!("{}:{}", deps.cfg.host, deps.cfg.port)
        .parse()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    info!(%addr, "terminal api listening (paper only)");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, router(deps)).await
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{header, Method, Request, StatusCode};
    use tower::ServiceExt;

    use super::*;
    use crate::test_support::{cfg, PIN, SECRET};

    /// Deps with a fake engine that accepts every submit and echoes the client id.
    fn deps() -> Arc<TmApiDeps> {
        let (cmd_tx, mut cmd_rx) = mpsc::channel::<TmCommand>(8);
        tokio::spawn(async move {
            while let Some(c) = cmd_rx.recv().await {
                match c {
                    TmCommand::SetStop { symbol, price, reply } => {
                        let order = Some(TmOrderDto { symbol, trigger: price.try_into().ok(), ..TmOrderDto::default() });
                        let _ = reply.send(TmOrderResultDto { ok: true, order, ..TmOrderResultDto::default() });
                    }
                    TmCommand::Submit { req, stop, reply } => {
                        let _ = reply.send(TmOrderResultDto {
                            ok: true,
                            order: Some(TmOrderDto {
                                client_id: req.client_id,
                                symbol: req.instrument.symbol,
                                stop: stop.and_then(|s| s.try_into().ok()),
                                ..TmOrderDto::default()
                            }),
                            ..TmOrderResultDto::default()
                        });
                    }
                    TmCommand::Cancel { reply, .. } | TmCommand::CancelAll { reply, .. } | TmCommand::Close { reply, .. } | TmCommand::Reverse { reply, .. } => {
                        let _ = reply.send(TmOrderResultDto { ok: true, ..TmOrderResultDto::default() });
                    }
                    TmCommand::Watch { symbol, reply, .. } => {
                        let _ = reply.send(match symbol.as_str() {
                            "FULLUSDT" => Err(WatchError::Limit("20 symbols are watched".into())),
                            "NOPEUSDT" => Err(WatchError::Other("unknown symbol NOPEUSDT".into())),
                            _ => Ok(()),
                        });
                    }
                    TmCommand::Alerts { reply } => {
                        let _ = reply.send(vec![TmAlertDto { id: "a1".into(), ..TmAlertDto::default() }]);
                    }
                    TmCommand::AddAlert { id, symbol, rule, note, reply } => {
                        let alert = Some(TmAlertDto { id, symbol, note, text: Some(serde_json::to_string(&rule).expect("json")), ..TmAlertDto::default() });
                        let _ = reply.send(TmAlertResultDto { ok: true, alert, reason: None });
                    }
                    TmCommand::ArmAlert { id, reply } | TmCommand::DeleteAlert { id, reply } => {
                        let ok = id == "a1";
                        let _ = reply.send(TmAlertResultDto { ok, reason: (!ok).then(|| "unknown alert".into()), alert: None });
                    }
                    TmCommand::Orders { reply, .. } => {
                        let _ = reply.send(Vec::new());
                    }
                    TmCommand::Fills { reply, .. } => {
                        let _ = reply.send(Vec::new());
                    }
                    TmCommand::DayStats { reply } => {
                        let _ = reply.send(TmDayStatsDto { day: "2026-12-07".into(), trades: 2, ..TmDayStatsDto::default() });
                    }
                }
            }
        });
        let (_, account) = watch::channel(Arc::new(TmAccountDto { account: "owner".into(), ..TmAccountDto::default() }));
        let mut c = cfg();
        c.allowed_hosts.push("localhost:8086".into());
        Arc::new(TmApiDeps {
            cfg: c,
            storage: Storage::missing(),
            venue: VenueId::new("binance_usdm").expect("venue"),
            instruments: Arc::new(vec![TmInstrumentDto { symbol: "BTCUSDT".into(), ..TmInstrumentDto::default() }]),
            account,
            cmd_tx,
            out_tx: broadcast::channel(4).0,
            trade_token_secs: 3600,
            pin_failures: Mutex::new(VecDeque::new()),
            login_failures: Mutex::new(VecDeque::new()),
            trade_floor: AtomicI64::new(0),
            klines: Some(Arc::new(|_, _, limit| {
                Box::pin(async move { Ok((0..i64::from(limit)).map(|t| TmKlineDto { t, ..TmKlineDto::default() }).collect()) })
            })),
            footprint: Some(Arc::new(|q: FlowQuery| {
                Box::pin(async move { Ok(TmFootprintDto { symbol: q.symbol, bar: q.bar, from: q.from_ms, to: q.to_ms, ..TmFootprintDto::default() }) })
            })),
            profile: None,
            clusters: Some(Arc::new(|q: ClusterQuery| {
                Box::pin(async move { Ok(TmClustersDto { symbol: q.symbol, bar: q.bar, days: q.days, top: q.top, ..TmClustersDto::default() }) })
            })),
            settings: Some(fake_settings()),
            journal: Some(Arc::new(|op: JournalOp| {
                Box::pin(async move {
                    Ok(match op {
                        JournalOp::List { days } => vec![TmJournalRowDto { r: Some(f64::from(days)), ..TmJournalRowDto::default() }],
                        JournalOp::Put(_) => Vec::new(),
                    })
                })
            })),
            scan: None,
        })
    }

    /// In-memory settings store keyed by `l:<name>` / `s:<symbol>`.
    fn fake_settings() -> SettingsFn {
        let rows: Arc<Mutex<std::collections::BTreeMap<String, serde_json::Value>>> = Arc::default();
        Arc::new(move |op: SettingsOp| {
            let rows = Arc::clone(&rows);
            Box::pin(async move {
                let mut m = rows.lock().expect("lock");
                let row = |k: &str, v: &serde_json::Value| TmSettingDto { name: k[2..].to_owned(), body: v.clone(), updated_at: 0 };
                Ok(match op {
                    SettingsOp::Layouts => m.iter().filter(|(k, _)| k.starts_with("l:")).map(|(k, v)| row(k, v)).collect(),
                    SettingsOp::PutLayout { name, body } => {
                        m.insert(format!("l:{name}"), body);
                        Vec::new()
                    }
                    SettingsOp::DeleteLayout { name } => {
                        m.remove(&format!("l:{name}"));
                        Vec::new()
                    }
                    SettingsOp::Symbol { symbol } => m.get(&format!("s:{symbol}")).map(|v| row(&format!("s:{symbol}"), v)).into_iter().collect(),
                    SettingsOp::PutSymbol { symbol, body } => {
                        m.insert(format!("s:{symbol}"), body);
                        Vec::new()
                    }
                })
            })
        })
    }

    const PASSWORD: &str = "scratch-test-password";

    fn deps_with_hash(hash: &str) -> Arc<TmApiDeps> {
        let mut d = Arc::into_inner(deps()).expect("only handle");
        d.cfg.auth_password_hash = hash.into();
        Arc::new(d)
    }

    fn password_hash() -> String {
        use argon2::password_hash::{rand_core::OsRng, SaltString};
        use argon2::PasswordHasher;
        let salt = SaltString::generate(&mut OsRng);
        argon2::Argon2::default().hash_password(PASSWORD.as_bytes(), &salt).expect("hash").to_string()
    }

    fn login_req(password: &str) -> Request<Body> {
        req(Method::POST, "/api/login", None, Some(serde_json::json!({ "username": "operator", "password": password })))
    }

    #[tokio::test]
    async fn login_gives_a_token_that_the_terminal_accepts() {
        let d = deps_with_hash(&password_hash());
        let (s, v) = call(&d, login_req("wrong")).await;
        assert_eq!((s, v.get("token")), (StatusCode::UNAUTHORIZED, None));
        let (s, v) = call(&d, login_req(PASSWORD)).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert!(v["expires_at"].is_string());
        let token = v["token"].as_str().expect("token");
        assert!(auth::validate_token(token, SECRET).is_ok());
        assert_eq!(call(&d, req(Method::GET, "/api/tm/account", Some(token), None)).await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn wrong_passwords_are_limited_on_their_own_counter() {
        let d = deps_with_hash(&password_hash());
        // A right password does not use up the limit.
        for _ in 0..=MAX_LOGIN_FAILURES {
            assert_eq!(call(&d, login_req(PASSWORD)).await.0, StatusCode::OK);
        }
        for _ in 0..MAX_LOGIN_FAILURES {
            assert_eq!(call(&d, login_req("wrong")).await.0, StatusCode::UNAUTHORIZED);
        }
        assert_eq!(call(&d, login_req(PASSWORD)).await.0, StatusCode::TOO_MANY_REQUESTS);
        let unlock = req(Method::POST, "/api/tm/unlock", Some(&jwt()), Some(serde_json::json!({ "pin": PIN })));
        assert_eq!(call(&d, unlock).await.0, StatusCode::OK, "the PIN has its own counter");
    }

    #[tokio::test]
    async fn parallel_guesses_do_not_outrun_the_limit() {
        let d = deps_with_hash(&password_hash());
        let tries: Vec<_> = (0..MAX_LOGIN_FAILURES * 3)
            .map(|_| {
                let d = Arc::clone(&d);
                tokio::spawn(async move { call(&d, login_req("wrong")).await.0 })
            })
            .collect();
        let mut wrong = 0;
        for t in tries {
            match t.await.expect("join") {
                StatusCode::UNAUTHORIZED => wrong += 1,
                s => assert_eq!(s, StatusCode::TOO_MANY_REQUESTS),
            }
        }
        assert_eq!(wrong, MAX_LOGIN_FAILURES);
    }

    #[tokio::test]
    async fn nobody_logs_in_without_a_usable_hash() {
        for hash in ["", "  ", "not-a-hash"] {
            let d = deps_with_hash(hash);
            for password in ["", PASSWORD, "not-a-hash"] {
                let (s, v) = call(&d, login_req(password)).await;
                assert_eq!((s, v.get("token")), (StatusCode::SERVICE_UNAVAILABLE, None), "{hash:?}");
                assert!(v["error"].as_str().is_some_and(|e| e.contains("AUTH_PASSWORD_HASH")), "{v}");
            }
        }
        // A hash without its digest part parses, and must still let nobody in.
        let d = deps_with_hash("$argon2id$v=19$m=19456,t=2,p=1");
        assert_ne!(call(&d, login_req("")).await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn login_is_behind_the_host_and_origin_guard() {
        let d = deps_with_hash(&password_hash());
        for (name, value) in [(header::ORIGIN, "http://evil.example"), (header::HOST, "evil.example")] {
            let mut r = login_req(PASSWORD);
            r.headers_mut().insert(name, value.parse().expect("header"));
            assert_eq!(call(&d, r).await, (StatusCode::FORBIDDEN, serde_json::Value::Null));
        }
    }

    fn jwt() -> String {
        auth::issue_token(SECRET, 60).expect("token").0
    }

    fn req(method: Method, uri: &str, token: Option<&str>, body: Option<serde_json::Value>) -> Request<Body> {
        let mut b = Request::builder().method(method).uri(uri).header(header::HOST, "localhost:8086");
        if let Some(t) = token {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        match body {
            Some(v) => b.header(header::CONTENT_TYPE, "application/json").body(Body::from(v.to_string())).expect("req"),
            None => b.body(Body::empty()).expect("req"),
        }
    }

    async fn call(d: &Arc<TmApiDeps>, r: Request<Body>) -> (StatusCode, serde_json::Value) {
        let resp = router(Arc::clone(d)).oneshot(r).await.expect("infallible");
        let status = resp.status();
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20).await.expect("body");
        (status, serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null))
    }

    fn order_body(trade_token: &str) -> serde_json::Value {
        serde_json::json!({
            "trade_token": trade_token, "client_id": "k-1", "symbol": "btcusdt", "side": "BUY",
            "qty": "0.010", "kind": "limit", "price": "100000.1",
        })
    }

    #[tokio::test]
    async fn reads_need_a_jwt() {
        let d = deps();
        for uri in ["/api/tm/instruments", "/api/tm/account", "/api/tm/orders", "/api/tm/fills", "/api/tm/alerts"] {
            assert_eq!(call(&d, req(Method::GET, uri, None, None)).await.0, StatusCode::UNAUTHORIZED, "{uri}");
            assert_eq!(call(&d, req(Method::GET, uri, Some(&jwt()), None)).await.0, StatusCode::OK, "{uri}");
        }
        let (s, v) = call(&d, req(Method::GET, "/api/health", None, None)).await;
        assert_eq!((s, &v["storage"], &v["paper_only"]), (StatusCode::SERVICE_UNAVAILABLE, &"missing".into(), &true.into()));
        d.storage.set_up(true);
        assert_eq!(call(&d, req(Method::GET, "/api/health", None, None)).await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_refused_watch_answers_4xx_with_the_reason() {
        let d = deps();
        let watch = |symbol: &str, jwt: Option<&str>| req(Method::POST, "/api/tm/watch", jwt, Some(serde_json::json!({ "symbol": symbol })));
        let j = jwt();
        assert_eq!(call(&d, watch("BTCUSDT", None)).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&d, watch("btcusdt", Some(&j))).await, (StatusCode::OK, serde_json::json!({ "ok": true })));
        let (s, v) = call(&d, watch("FULLUSDT", Some(&j))).await;
        assert_eq!((s, v), (StatusCode::TOO_MANY_REQUESTS, serde_json::json!({ "ok": false, "reason": "20 symbols are watched" })));
        let (s, v) = call(&d, watch("NOPEUSDT", Some(&j))).await;
        assert_eq!((s, v), (StatusCode::BAD_REQUEST, serde_json::json!({ "ok": false, "reason": "unknown symbol NOPEUSDT" })));
    }

    #[tokio::test]
    async fn orders_need_a_trade_token_from_the_pin() {
        let d = deps();
        let j = jwt();
        // no JWT
        assert_eq!(call(&d, req(Method::POST, "/api/tm/order", None, Some(order_body("x")))).await.0, StatusCode::UNAUTHORIZED);
        // the dashboard token is not a trade token
        assert_eq!(call(&d, req(Method::POST, "/api/tm/order", Some(&j), Some(order_body(&j)))).await.0, StatusCode::FORBIDDEN);
        // wrong PIN
        let (s, _) = call(&d, req(Method::POST, "/api/tm/unlock", Some(&j), Some(serde_json::json!({ "pin": "000001" })))).await;
        assert_eq!(s, StatusCode::FORBIDDEN);
        let (s, v) = call(&d, req(Method::POST, "/api/tm/unlock", Some(&j), Some(serde_json::json!({ "pin": PIN })))).await;
        assert_eq!(s, StatusCode::OK);
        let tt = v["trade_token"].as_str().expect("token").to_string();
        let (s, v) = call(&d, req(Method::POST, "/api/tm/order", Some(&j), Some(order_body(&tt)))).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["ok"], true);
        assert_eq!(v["order"]["client_id"], "k-1");
        assert_eq!(v["order"]["symbol"], "BTCUSDT");
        // reverse needs the trade token, close and cancels do not
        let pos = serde_json::json!({ "symbol": "BTCUSDT", "client_id": "c-2" });
        assert_eq!(call(&d, req(Method::POST, "/api/tm/reverse", Some(&j), Some(pos.clone()))).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call(&d, req(Method::POST, "/api/tm/close", Some(&j), Some(pos))).await.0, StatusCode::OK);
        let (s, _) = call(&d, req(Method::POST, "/api/tm/cancel_all", Some(&j), Some(serde_json::json!({})))).await;
        assert_eq!(s, StatusCode::OK);
    }

    /// TERM-01.
    #[tokio::test]
    async fn an_order_carries_its_stop_and_the_stop_can_be_moved() {
        let d = deps();
        let j = jwt();
        let tt = issue_trade_token(SECRET, 60).expect("token").trade_token;
        let post = |uri: &str, body: serde_json::Value| req(Method::POST, uri, Some(&j), Some(body));
        let mut body = order_body(&tt);
        assert_eq!(call(&d, post("/api/tm/order", body.clone())).await.1["order"]["stop"], serde_json::Value::Null);
        body["stop"] = "99900.5".into();
        assert_eq!(call(&d, post("/api/tm/order", body.clone())).await.1["order"]["stop"], 99900.5);
        body["stop"] = "near".into();
        let (_, v) = call(&d, post("/api/tm/order", body)).await;
        assert_eq!((&v["ok"], &v["reason"]), (&false.into(), &"stop is not a number: \"near\"".into()));

        let stop = |token: &str, price: &str| serde_json::json!({ "trade_token": token, "symbol": "btcusdt", "price": price });
        assert_eq!(call(&d, req(Method::POST, "/api/tm/stop", None, Some(stop(&tt, "99000")))).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&d, post("/api/tm/stop", stop(&j, "99000"))).await.0, StatusCode::FORBIDDEN);
        assert_eq!(call(&d, post("/api/tm/stop", stop(&tt, ""))).await.1["ok"], false);
        let (s, v) = call(&d, post("/api/tm/stop", stop(&tt, "99000"))).await;
        assert_eq!((s, &v["order"]["symbol"], &v["order"]["trigger"]), (StatusCode::OK, &"BTCUSDT".into(), &99000.0.into()));
    }

    #[tokio::test]
    async fn the_screener_needs_the_login_and_says_when_it_is_off() {
        let d = deps();
        assert_eq!(call(&d, req(Method::GET, "/api/tm/scan", None, None)).await.0, StatusCode::UNAUTHORIZED);
        let (s, r) = call(&d, req(Method::GET, "/api/tm/scan", Some(&jwt()), None)).await;
        assert!(s == StatusCode::OK && r["enabled"] == false && r["rows"] == serde_json::json!([]), "{r}");
    }

    /// TERM-04: the login is enough, because an alert never sends an order.
    #[tokio::test]
    async fn alerts_need_the_login_and_no_trade_token() {
        let d = deps();
        let post = |uri: &str, token: Option<&str>, v: serde_json::Value| req(Method::POST, uri, token, Some(v));
        let price = serde_json::json!({ "id": "a-1", "symbol": "btcusdt", "kind": "price", "price": "100000.10", "note": "high" });
        for (uri, v) in [
            ("/api/tm/alerts", price.clone()),
            ("/api/tm/alerts/arm", serde_json::json!({ "id": "a1" })),
            ("/api/tm/alerts/delete", serde_json::json!({ "id": "a1" })),
        ] {
            assert_eq!(call(&d, post(uri, None, v.clone())).await.0, StatusCode::UNAUTHORIZED, "{uri}");
            let (s, r) = call(&d, post(uri, Some(&jwt()), v)).await;
            assert!(s == StatusCode::OK && r["ok"] == true, "{uri}: {r}");
        }
        let (_, r) = call(&d, post("/api/tm/alerts", Some(&jwt()), price)).await;
        assert_eq!((r["alert"]["symbol"].as_str(), r["alert"]["note"].as_str()), (Some("BTCUSDT"), Some("high")));
        assert_eq!(r["alert"]["text"], r#"{"kind":"price","price":"100000.10"}"#);
        let (s, r) = call(&d, post("/api/tm/alerts", Some(&jwt()), serde_json::json!({ "id": "a", "symbol": "BTCUSDT", "kind": "price" }))).await;
        assert!(s == StatusCode::OK && r["ok"] == false && r["reason"] == "price is required", "{r}");
        let (_, r) = call(&d, post("/api/tm/alerts/arm", Some(&jwt()), serde_json::json!({ "id": "x" }))).await;
        assert_eq!(r["reason"], "unknown alert");
    }

    #[test]
    fn parses_alerts_and_rejects_bad_fields() {
        let parse = |v: serde_json::Value| {
            let mut b = serde_json::json!({ "id": "a", "symbol": "BTCUSDT" });
            b.as_object_mut().unwrap().extend(v.as_object().unwrap().clone());
            parse_alert(&serde_json::from_value(b).unwrap())
        };
        let d = |s: &str| Decimal::from_str(s).unwrap();
        let level = parse(serde_json::json!({ "kind": "level", "price": "100", "ticks": 5 }));
        assert_eq!(level, Ok(AlertRule::Level { price: d("100"), near: Near::Ticks(5) }));
        let level = parse(serde_json::json!({ "kind": "level", "price": "100", "pct": "0.5" })).unwrap();
        assert_eq!(level, AlertRule::Level { price: d("100"), near: Near::Pct(d("0.5")) });
        let text = serde_json::to_string(&level).unwrap();
        assert_eq!(serde_json::from_str::<AlertRule>(&text).unwrap(), level, "{text}");
        let wall = parse(serde_json::json!({ "kind": "density", "pct": "1", "secs": 10 })).unwrap();
        let want = AlertRule::Density { within_pct: d("1"), huge_only: false, secs: 10, step: 1, mode: "median".into(), big: d("20"), huge: d("60") };
        assert_eq!(wall, want, "the thresholds of the ladder");
        let text = serde_json::to_string(&wall).unwrap();
        assert_eq!(serde_json::from_str::<AlertRule>(&text).unwrap(), wall, "{text}");
        for (bad, why) in [
            (serde_json::json!({ "kind": "nope" }), "unknown alert kind"),
            (serde_json::json!({ "kind": "price", "price": "0" }), "price must be"),
            (serde_json::json!({ "kind": "price", "price": "x" }), "not a number"),
            (serde_json::json!({ "kind": "level", "price": "1" }), "pct is required"),
            (serde_json::json!({ "kind": "level", "price": "1", "ticks": 0 }), "ticks must be"),
            (serde_json::json!({ "kind": "level", "price": "1", "ticks": 1, "pct": "1" }), "not both"),
            (serde_json::json!({ "kind": "level", "price": "1", "pct": "11" }), "pct must be"),
            (serde_json::json!({ "kind": "density", "pct": "1", "secs": 3601 }), "secs must be"),
            (serde_json::json!({ "kind": "density", "pct": "1", "step": 7 }), "step must be"),
            (serde_json::json!({ "kind": "density", "pct": "1", "density": { "mode": "x", "big": 1.0, "huge": 2.0 } }), "density mode"),
            (serde_json::json!({ "kind": "density", "pct": "1", "density": { "mode": "manual", "big": 0.0, "huge": 2.0 } }), "thresholds"),
            (serde_json::json!({ "kind": "price", "price": "1", "note": "x".repeat(201) }), "note is longer"),
            (serde_json::json!({ "kind": "price", "price": "1", "id": "a b" }), "id must be"),
        ] {
            let e = parse(bad.clone()).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
    }

    /// S-03: locking the screen revokes the trade tokens issued so far, on the server.
    #[tokio::test]
    async fn lock_revokes_the_trade_tokens_issued_before() {
        let d = deps();
        let j = jwt();
        let unlock = || req(Method::POST, "/api/tm/unlock", Some(&j), Some(serde_json::json!({ "pin": PIN })));
        let (_, v) = call(&d, unlock()).await;
        let old = v["trade_token"].as_str().expect("token").to_string();
        assert_eq!(call(&d, req(Method::POST, "/api/tm/order", Some(&j), Some(order_body(&old)))).await.0, StatusCode::OK);
        // lock needs the dashboard JWT
        assert_eq!(call(&d, req(Method::POST, "/api/tm/lock", None, Some(serde_json::json!({})))).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(call(&d, req(Method::POST, "/api/tm/lock", Some(&j), Some(serde_json::json!({})))).await.0, StatusCode::OK);
        assert_eq!(call(&d, req(Method::POST, "/api/tm/order", Some(&j), Some(order_body(&old)))).await.0, StatusCode::FORBIDDEN);
        let pos = serde_json::json!({ "symbol": "BTCUSDT", "client_id": "c-2", "trade_token": old });
        assert_eq!(call(&d, req(Method::POST, "/api/tm/reverse", Some(&j), Some(pos))).await.0, StatusCode::FORBIDDEN);
        // unlocking again right away (same second) gives a working token
        let (s, v) = call(&d, unlock()).await;
        assert_eq!(s, StatusCode::OK);
        let fresh = v["trade_token"].as_str().expect("token").to_string();
        assert_eq!(call(&d, req(Method::POST, "/api/tm/order", Some(&j), Some(order_body(&fresh)))).await.0, StatusCode::OK);
        // and the old one stays dead
        assert_eq!(call(&d, req(Method::POST, "/api/tm/order", Some(&j), Some(order_body(&old)))).await.0, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn klines_validate_symbol_interval_and_limit() {
        let d = deps();
        let j = jwt();
        assert_eq!(call(&d, req(Method::GET, "/api/tm/klines?symbol=BTCUSDT", None, None)).await.0, StatusCode::UNAUTHORIZED);
        let (s, v) = call(&d, req(Method::GET, "/api/tm/klines?symbol=btcusdt&limit=3", Some(&j), None)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v.as_array().map(Vec::len), Some(3));
        let (s, v) = call(&d, req(Method::GET, "/api/tm/klines?symbol=BTCUSDT&limit=9999", Some(&j), None)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v.as_array().map(Vec::len), Some(1500));
        assert_eq!(call(&d, req(Method::GET, "/api/tm/klines?symbol=NOPEUSDT", Some(&j), None)).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&d, req(Method::GET, "/api/tm/klines?symbol=BTCUSDT&interval=7m", Some(&j), None)).await.0, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn flow_endpoints_validate_window_bar_and_symbol() {
        let d = deps();
        let j = jwt();
        assert_eq!(call(&d, req(Method::GET, "/api/tm/footprint?symbol=BTCUSDT", None, None)).await.0, StatusCode::UNAUTHORIZED);
        let (s, v) = call(&d, req(Method::GET, "/api/tm/footprint?symbol=btcusdt&bar=t500&minutes=30", Some(&j), None)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["bar"], "t500");
        assert_eq!(v["to"].as_i64().unwrap() - v["from"].as_i64().unwrap(), 30 * 60_000);
        let (s, v) = call(&d, req(Method::GET, "/api/tm/footprint?symbol=BTCUSDT&from=1000&to=61000", Some(&j), None)).await;
        assert_eq!((s, v["from"].as_i64(), v["to"].as_i64()), (StatusCode::OK, Some(1000), Some(61_000)));
        for bad in ["bar=7m", "bar=t0", "bar=rx", "from=10&to=5", "from=0&to=99999999", "step=999999"] {
            let uri = format!("/api/tm/footprint?symbol=BTCUSDT&{bad}");
            assert_eq!(call(&d, req(Method::GET, &uri, Some(&j), None)).await.0, StatusCode::BAD_REQUEST, "{bad}");
        }
        assert_eq!(call(&d, req(Method::GET, "/api/tm/footprint?symbol=NOPEUSDT", Some(&j), None)).await.0, StatusCode::BAD_REQUEST);
        assert_eq!(call(&d, req(Method::GET, "/api/tm/profile?symbol=BTCUSDT", Some(&j), None)).await.0, StatusCode::SERVICE_UNAVAILABLE);
        assert!(valid_bar("1h") && valid_bar("r20") && !valid_bar("2m"));
    }

    #[tokio::test]
    async fn clusters_validate_params() {
        let d = deps();
        let j = jwt();
        assert_eq!(call(&d, req(Method::GET, "/api/tm/clusters?symbol=BTCUSDT", None, None)).await.0, StatusCode::UNAUTHORIZED);
        let (s, v) = call(&d, req(Method::GET, "/api/tm/clusters?symbol=btcusdt&bar=15m&days=3&top=10", Some(&j), None)).await;
        assert_eq!((s, v["bar"].as_str(), v["days"].as_u64(), v["top"].as_u64()), (StatusCode::OK, Some("15m"), Some(3), Some(10)));
        for bad in ["bar=t500", "days=0", "days=8", "top=7", "metric=oi", "dir=side", "from_h=24", "to_h=25"] {
            let uri = format!("/api/tm/clusters?symbol=BTCUSDT&{bad}");
            assert_eq!(call(&d, req(Method::GET, &uri, Some(&j), None)).await.0, StatusCode::BAD_REQUEST, "{bad}");
        }
    }

    #[tokio::test]
    async fn layouts_and_symbol_settings_round_trip() {
        let d = deps();
        let t = jwt();
        let (s, _) = call(&d, req(Method::GET, "/api/tm/layouts", None, None)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let body = serde_json::json!({ "cols": 3, "widgets": [{ "id": "w1", "kind": "chart" }] });
        let (s, _) = call(&d, req(Method::POST, "/api/tm/layouts", Some(&t), Some(serde_json::json!({ "name": "Scalp 1", "body": body })))).await;
        assert_eq!(s, StatusCode::OK);
        let (s, v) = call(&d, req(Method::GET, "/api/tm/layouts", Some(&t), None)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v[0]["name"], "Scalp 1");
        assert_eq!(v[0]["body"], body);
        for bad in [serde_json::json!({ "name": "", "body": {} }), serde_json::json!({ "name": "x/y", "body": {} }), serde_json::json!({ "name": "ok", "body": [1] })] {
            let (s, _) = call(&d, req(Method::POST, "/api/tm/layouts", Some(&t), Some(bad))).await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
        }
        let huge = serde_json::json!({ "name": "big", "body": { "x": "a".repeat(SETTINGS_MAX_BYTES) } });
        let (s, _) = call(&d, req(Method::POST, "/api/tm/layouts", Some(&t), Some(huge))).await;
        assert_ne!(s, StatusCode::OK);
        let (s, _) = call(&d, req(Method::POST, "/api/tm/layouts/delete", Some(&t), Some(serde_json::json!({ "name": "Scalp 1" })))).await;
        assert_eq!(s, StatusCode::OK);
        let (_, v) = call(&d, req(Method::GET, "/api/tm/layouts", Some(&t), None)).await;
        assert_eq!(v, serde_json::json!([]));

        let (s, _) = call(&d, req(Method::GET, "/api/tm/symbol_settings?symbol=NOPE", Some(&t), None)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let sb = serde_json::json!({ "stepMult": 5, "presets": [1, 2, 3, 4, 5] });
        let (s, _) = call(&d, req(Method::POST, "/api/tm/symbol_settings", Some(&t), Some(serde_json::json!({ "symbol": "btcusdt", "body": sb })))).await;
        assert_eq!(s, StatusCode::OK);
        let (_, v) = call(&d, req(Method::GET, "/api/tm/symbol_settings?symbol=BTCUSDT", Some(&t), None)).await;
        assert_eq!(v[0]["body"], sb);
    }

    #[tokio::test]
    async fn journal_validates_days_and_notes() {
        let d = deps();
        let t = jwt();
        let (s, _) = call(&d, req(Method::GET, "/api/tm/journal", None, None)).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
        let (s, v) = call(&d, req(Method::GET, "/api/tm/journal?days=30", Some(&t), None)).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v[0]["r"], 30.0);
        let (s, _) = call(&d, req(Method::GET, "/api/tm/journal?days=91", Some(&t), None)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let ok = serde_json::json!({ "trip_id": "BTCUSDT:1:a", "tag": "breakout", "risk": 50.0, "snapshot_url": "https://x.y/z" });
        let (s, _) = call(&d, req(Method::POST, "/api/tm/journal", Some(&t), Some(ok))).await;
        assert_eq!(s, StatusCode::OK);
        for bad in [
            serde_json::json!({ "trip_id": "", "tag": "breakout" }),
            serde_json::json!({ "trip_id": "a", "tag": "yolo" }),
            serde_json::json!({ "trip_id": "a", "risk": -1.0 }),
            serde_json::json!({ "trip_id": "a", "snapshot_url": "javascript:alert(1)" }),
            serde_json::json!({ "trip_id": "a", "emotion": "x".repeat(41) }),
        ] {
            let (s, _) = call(&d, req(Method::POST, "/api/tm/journal", Some(&t), Some(bad))).await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn pin_guessing_is_throttled() {
        let d = deps();
        let j = jwt();
        for _ in 0..MAX_PIN_FAILURES {
            let r = req(Method::POST, "/api/tm/unlock", Some(&j), Some(serde_json::json!({ "pin": "111111" })));
            assert_eq!(call(&d, r).await.0, StatusCode::FORBIDDEN);
        }
        let r = req(Method::POST, "/api/tm/unlock", Some(&j), Some(serde_json::json!({ "pin": PIN })));
        assert_eq!(call(&d, r).await.0, StatusCode::TOO_MANY_REQUESTS);
    }

    #[test]
    fn parses_orders_and_rejects_bad_fields() {
        let v = VenueId::new("binance_usdm").expect("venue");
        let body = |kind: &str, extra: serde_json::Value| -> OrderBody {
            let mut b = serde_json::json!({ "trade_token": "t", "client_id": "a_1", "symbol": "ethusdt", "side": "sell", "qty": "1.5", "kind": kind });
            if let (Some(o), Some(e)) = (b.as_object_mut(), extra.as_object()) {
                o.extend(e.clone());
            }
            serde_json::from_value(b).expect("body")
        };
        let r = parse_order(&v, &body("stop_market", serde_json::json!({ "trigger": "2500.5", "reduce_only": true }))).expect("ok");
        assert_eq!(r.instrument.to_string(), "binance_usdm:ETHUSDT:perp");
        assert_eq!(r.side, Side::Sell);
        assert!(r.reduce_only);
        assert!(matches!(r.kind, OrderKind::StopMarket { .. }));
        assert!(parse_order(&v, &body("limit", serde_json::json!({}))).unwrap_err().contains("price"));
        assert!(parse_order(&v, &body("market", serde_json::json!({ "tif": "day" }))).is_err());
        let r = parse_order(&v, &body("limit", serde_json::json!({ "price": "2500", "tif": "fok" }))).expect("ok");
        assert_eq!(r.tif, Tif::Fok);
        let r = parse_order(&v, &body("stop_limit", serde_json::json!({ "price": "2499.5", "trigger": "2500" }))).expect("ok");
        assert_eq!(r.kind, OrderKind::StopLimit { trigger: dec("t", Some("2500")).unwrap(), price: dec("p", Some("2499.5")).unwrap() });
        assert!(parse_order(&v, &body("stop_limit", serde_json::json!({ "price": "1" }))).unwrap_err().contains("trigger"));
        assert!(parse_order(&v, &body("stop_limit", serde_json::json!({ "trigger": "1" }))).unwrap_err().contains("price"));
        assert!(parse_order(&v, &body("market", serde_json::json!({ "client_id": "bad id" }))).is_err());
        assert!(parse_order(&v, &body("market", serde_json::json!({ "qty": "1e" }))).is_err());
    }

    #[test]
    fn trade_tokens_are_scoped() {
        let t = issue_trade_token(SECRET, 60).expect("issue");
        assert!(valid_trade_token(&t.trade_token, SECRET));
        assert!(!valid_trade_token(&t.trade_token, "another-secret-0123456789-abcdefghijkl"));
        assert!(!valid_trade_token(&jwt(), SECRET));
        // S-01: a trade token is not a dashboard login.
        assert!(auth::validate_token(&t.trade_token, SECRET).is_err());
        assert!(auth::validate_token(&jwt(), SECRET).is_ok());
    }
}
