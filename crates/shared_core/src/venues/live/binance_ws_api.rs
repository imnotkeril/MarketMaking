//! Binance Spot **WebSocket API** order client (LAT-06, `docs/LATENCY_PLAN.md`
//! L1-4 / L1-5).
//!
//! One WebSocket connection carries everything private:
//!
//! * `session.logon` signed with an **Ed25519** key, so later requests carry
//!   only a `timestamp` (no per-request signature);
//! * `order.place` (`LIMIT_MAKER`), `order.cancel` and `order.cancelReplace`
//!   by `orderId`, `openOrders.status`, `openOrders.cancelAll`, `myTrades`;
//! * the user data stream through `userDataStream.subscribe.signature`
//!   (replaces `POST /api/v3/userDataStream`, which answers `410 Gone`: defect
//!   D1). `executionReport` events arrive on the same socket.
//!
//! **Pipelined**: requests go out through one FIFO writer without waiting for
//! earlier answers; answers are matched by `id`, in any order.
//!
//! Failure rules (each one has a mock-server test in
//! `tests/binance_ws_api_mock.rs`):
//!
//! * **Lost ack** — no answer within `request_timeout`, or the socket drops with
//!   the request in flight: [`WsApiError::OutcomeUnknown`]. The request is never
//!   re-sent (a timed-out request still waiting in the writer queue is dropped,
//!   not sent late). The caller reconciles with `openOrders.status`.
//! * **Reconnect** — exponential backoff, then logon + resubscribe. Fills missed
//!   while the socket was down are fetched with `myTrades` from the last seen
//!   trade id. Requests while disconnected fail fast with
//!   [`WsApiError::NotConnected`] (stale quotes are not queued).
//! * **Duplicates** — a second answer for the same `id` is ignored; a fill is
//!   emitted once per `(orderId, tradeId)`, however often the venue (or the
//!   `myTrades` catch-up) repeats it.
//! * **429 / 418** — new orders and replaces are refused locally until
//!   `retryAfter`; cancels still go out on a 429 (they never add exposure). A 418
//!   ban blocks everything until it lifts.
//! * **Cancel-replace is not atomic** — every combination maps to a
//!   [`ReplaceOutcome`]; until an outcome is known the caller must count both
//!   the old and the new order as exposure.
//!
//! ## Safety
//! Compiled only with the `live` feature and constructed by no run mode. The
//! endpoint URL is always passed in explicitly; tests use a local mock server.
//! Keys are never stored in config: the caller hands in a [`Signer`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use ring::signature::{Ed25519KeyPair, KeyPair as _};
use rust_decimal::Decimal;
use serde_json::{json, Map, Value};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};

use crate::types::{BotError, Fill, OpenOrder, OrderState, Orderbook, Side, Trade, Venue};

use crate::venues::client::VenueClient;
use crate::venues::live::rate_limit::RateLimiter;
use crate::venues::live::signing::hmac_sha256_hex;
use crate::venues::live::LatencyTracker;

/// Production Spot WebSocket API. Not used by any test or run mode.
pub const PROD_WS_API_URL: &str = "wss://ws-api.binance.com:443/ws-api/v3";
/// Spot Testnet WebSocket API (needs an OWNER-issued testnet key, L1-7).
pub const TESTNET_WS_API_URL: &str = "wss://ws-api.testnet.binance.vision:443/ws-api/v3";

const CHANNEL_CAPACITY: usize = 1024;
/// How many `(orderId, tradeId)` keys the fill de-duplication remembers.
const SEEN_TRADES_CAP: usize = 4096;
/// Spot order-entry pacing (100 orders / 10 s venue limit; our own risk cap is
/// lower). Cancels are not paced: they must always be possible.
const ORDERS_PER_SEC: f64 = 10.0;
/// `myTrades` page size for the post-reconnect catch-up.
const CATCH_UP_LIMIT: u32 = 1000;

// ---------------------------------------------------------------------------
// Signing
// ---------------------------------------------------------------------------

/// Request signer. Ed25519 enables `session.logon` (one signature per
/// connection); HMAC signs every request (kept for the legacy REST client's
/// user stream).
pub enum Signer {
    Ed25519(Ed25519KeyPair),
    Hmac(Vec<u8>),
}

impl Signer {
    /// Ed25519 key from a PKCS#8 PEM (`-----BEGIN PRIVATE KEY-----`), the format
    /// Binance's key generator and `openssl genpkey -algorithm ed25519` write.
    pub fn ed25519_from_pem(pem: &str) -> Result<Self, String> {
        let body: String = pem
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with("-----"))
            .collect();
        let der = BASE64
            .decode(body)
            .map_err(|e| format!("Ed25519 PEM is not base64: {e}"))?;
        Self::ed25519_from_pkcs8_der(&der)
    }

    /// Ed25519 key from PKCS#8 DER (v1 or v2).
    pub fn ed25519_from_pkcs8_der(der: &[u8]) -> Result<Self, String> {
        Ed25519KeyPair::from_pkcs8_maybe_unchecked(der)
            .map(Self::Ed25519)
            .map_err(|e| format!("invalid Ed25519 PKCS#8 key: {e}"))
    }

    /// HMAC-SHA256 secret (hex signatures).
    #[must_use]
    pub fn hmac(secret: &[u8]) -> Self {
        Self::Hmac(secret.to_vec())
    }

    /// Signs `payload`: base64 for Ed25519, lowercase hex for HMAC.
    #[must_use]
    pub fn sign(&self, payload: &str) -> String {
        match self {
            Self::Ed25519(kp) => BASE64.encode(kp.sign(payload.as_bytes()).as_ref()),
            Self::Hmac(secret) => hmac_sha256_hex(secret, payload),
        }
    }

    /// Raw 32-byte Ed25519 public key (what the owner registers with Binance).
    #[must_use]
    pub fn ed25519_public_key(&self) -> Option<Vec<u8>> {
        match self {
            Self::Ed25519(kp) => Some(kp.public_key().as_ref().to_vec()),
            Self::Hmac(_) => None,
        }
    }

    fn supports_logon(&self) -> bool {
        matches!(self, Self::Ed25519(_))
    }
}

impl fmt::Debug for Signer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print key material.
        match self {
            Self::Ed25519(_) => f.write_str("Signer::Ed25519(<redacted>)"),
            Self::Hmac(_) => f.write_str("Signer::Hmac(<redacted>)"),
        }
    }
}

/// Text form of a JSON param inside the signature payload.
fn payload_value(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Binance signature payload: every param except `signature`, sorted by name,
/// `name=value` joined by `&`, no percent-encoding.
#[must_use]
pub fn signature_payload(params: &Map<String, Value>) -> String {
    let mut keys: Vec<&String> = params.keys().filter(|k| *k != "signature").collect();
    keys.sort();
    keys.iter()
        .map(|k| format!("{k}={}", payload_value(&params[k.as_str()])))
        .collect::<Vec<_>>()
        .join("&")
}

// ---------------------------------------------------------------------------
// Config, errors, outcomes
// ---------------------------------------------------------------------------

/// Connection settings. `url` is mandatory: there is no default endpoint.
#[derive(Debug, Clone)]
pub struct WsApiConfig {
    pub url: String,
    pub api_key: String,
    pub signer: Arc<Signer>,
    /// Binance symbol, upper-case (e.g. `ETHUSDC`).
    pub symbol: String,
    pub recv_window_ms: u64,
    /// Lost-ack timeout for one request.
    pub request_timeout: Duration,
    /// Timeout for the logon / subscribe handshake.
    pub handshake_timeout: Duration,
    pub reconnect_min: Duration,
    pub reconnect_max: Duration,
    /// Subscribe to the user data stream (fills, order updates).
    pub user_stream: bool,
    /// Value reported by [`VenueClient::pipelined`]. Off until the Spot Testnet
    /// run (L1-7) confirms the venue applies one connection's requests in send
    /// order; the client itself always pipelines.
    pub router_pipelined: bool,
}

impl WsApiConfig {
    #[must_use]
    pub fn new(url: impl Into<String>, api_key: impl Into<String>, signer: Signer, symbol: &str) -> Self {
        Self {
            url: url.into(),
            api_key: api_key.into(),
            signer: Arc::new(signer),
            symbol: symbol.to_uppercase(),
            recv_window_ms: 5_000,
            request_timeout: Duration::from_secs(10),
            handshake_timeout: Duration::from_secs(10),
            reconnect_min: Duration::from_secs(1),
            reconnect_max: Duration::from_mins(1),
            user_stream: true,
            router_pipelined: false,
        }
    }
}

/// Error of one WebSocket API request.
#[derive(Debug, Clone, PartialEq)]
pub enum WsApiError {
    /// The socket is not logged on / subscribed right now; nothing was sent.
    NotConnected,
    /// Sent (or possibly sent), but no answer: the order may or may not exist.
    OutcomeUnknown(String),
    /// 429. `retry_after_ms` is epoch ms. Nothing was done by the venue.
    RateLimited { retry_after_ms: i64 },
    /// 418 IP ban until `until_ms` (epoch ms).
    Banned { until_ms: i64 },
    /// The venue answered with an error.
    Rejected { status: u16, code: i64, msg: String, data: Option<Value> },
    /// Refused locally (e.g. an invalid order); nothing was sent.
    Invalid(String),
}

impl fmt::Display for WsApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConnected => f.write_str("not connected"),
            Self::OutcomeUnknown(why) => write!(f, "outcome unknown: {why}"),
            Self::RateLimited { retry_after_ms } => write!(f, "rate limited until {retry_after_ms}"),
            Self::Banned { until_ms } => write!(f, "IP banned until {until_ms}"),
            Self::Rejected { status, code, msg, .. } => write!(f, "rejected {status} code {code}: {msg}"),
            Self::Invalid(why) => write!(f, "invalid request: {why}"),
        }
    }
}

impl WsApiError {
    fn into_bot(self) -> BotError {
        BotError::VenueError { venue: Venue::Binance, message: self.to_string() }
    }
}

/// `cancelReplaceMode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplaceMode {
    /// New order is not tried if the cancel fails.
    StopOnFailure,
    /// New order is tried even if the cancel fails (two orders may rest).
    AllowFailure,
}

impl ReplaceMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::StopOnFailure => "STOP_ON_FAILURE",
            Self::AllowFailure => "ALLOW_FAILURE",
        }
    }
}

/// Result of `order.cancelReplace`. The call is **not atomic**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplaceOutcome {
    /// Old order cancelled, new order resting.
    Replaced { new_order_id: String },
    /// Cancel failed (old order may still rest or be filled), new order
    /// resting: up to two orders on the book.
    NewOnly { new_order_id: String, cancel_error: String },
    /// Old order cancelled, new order rejected: nothing rests.
    CancelledOnly { new_error: String },
    /// Cancel failed; the new order failed or was not attempted
    /// (`new_error == None`). The old order is as it was.
    Unchanged { cancel_error: String, new_error: Option<String> },
}

impl ReplaceOutcome {
    /// Whether the old order may still be resting after this outcome.
    #[must_use]
    pub fn old_may_rest(&self) -> bool {
        matches!(self, Self::NewOnly { .. } | Self::Unchanged { .. })
    }

    /// The new order's id, if one was placed.
    #[must_use]
    pub fn new_order_id(&self) -> Option<&str> {
        match self {
            Self::Replaced { new_order_id } | Self::NewOnly { new_order_id, .. } => Some(new_order_id),
            _ => None,
        }
    }
}

/// Order status change from an `executionReport`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderUpdate {
    pub order_id: String,
    pub client_order_id: String,
    /// `x`: NEW, CANCELED, REPLACED, REJECTED, TRADE, EXPIRED, ...
    pub exec_type: String,
    pub state: OrderState,
}

// ---------------------------------------------------------------------------
// Response parsing (pure)
// ---------------------------------------------------------------------------

/// `retryAfter` from an error answer, normalised to epoch ms. Binance sends
/// epoch ms; a small number is read as seconds from now.
fn retry_after_ms(resp: &Value, now_ms: i64) -> i64 {
    let raw = resp
        .pointer("/error/data/retryAfter")
        .or_else(|| resp.get("retryAfter"))
        .and_then(Value::as_i64);
    match raw {
        Some(v) if v > 1_000_000_000_000 => v,
        Some(v) => now_ms + v.max(1) * 1000,
        None => now_ms + 1000,
    }
}

/// Classifies one answer frame.
fn classify_response(resp: &Value, now_ms: i64) -> Result<Value, WsApiError> {
    let status = resp.get("status").and_then(Value::as_u64).unwrap_or(0);
    let status = u16::try_from(status).unwrap_or(u16::MAX);
    if status == 200 {
        return Ok(resp.get("result").cloned().unwrap_or(Value::Null));
    }
    let code = resp.pointer("/error/code").and_then(Value::as_i64).unwrap_or(0);
    let msg = resp
        .pointer("/error/msg")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    match status {
        429 => Err(WsApiError::RateLimited { retry_after_ms: retry_after_ms(resp, now_ms) }),
        418 => Err(WsApiError::Banned { until_ms: retry_after_ms(resp, now_ms) }),
        // 5xx and -1007 (engine timeout): execution status unknown.
        s if s >= 500 => Err(WsApiError::OutcomeUnknown(format!("status {s} code {code}: {msg}"))),
        _ if code == -1007 => Err(WsApiError::OutcomeUnknown(format!("code -1007: {msg}"))),
        _ => Err(WsApiError::Rejected {
            status,
            code,
            msg,
            data: resp.pointer("/error/data").cloned(),
        }),
    }
}

fn id_string(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn error_text(v: Option<&Value>) -> String {
    match v {
        Some(v) => {
            let code = v.get("code").and_then(Value::as_i64).unwrap_or(0);
            let msg = v.get("msg").and_then(Value::as_str).unwrap_or("");
            format!("code {code}: {msg}")
        }
        None => "no detail".to_string(),
    }
}

/// Maps a `order.cancelReplace` answer to a [`ReplaceOutcome`]. Errors that
/// carry no `cancelResult` (rate limit, unknown outcome, plain rejection) pass
/// through.
pub fn parse_replace(res: Result<Value, WsApiError>) -> Result<ReplaceOutcome, WsApiError> {
    let body = match res {
        Ok(v) => v,
        Err(WsApiError::Rejected { data: Some(d), .. }) if d.get("cancelResult").is_some() => d,
        Err(e) => return Err(e),
    };
    let cancel = body.get("cancelResult").and_then(Value::as_str).unwrap_or("");
    let new = body.get("newOrderResult").and_then(Value::as_str).unwrap_or("");
    let new_id = || id_string(body.pointer("/newOrderResponse/orderId"));
    let cancel_err = || error_text(body.get("cancelResponse"));
    let new_err = || error_text(body.get("newOrderResponse"));
    match (cancel, new) {
        ("SUCCESS", "SUCCESS") => new_id()
            .map(|new_order_id| ReplaceOutcome::Replaced { new_order_id })
            .ok_or_else(|| WsApiError::OutcomeUnknown(format!("replace ok without orderId: {body}"))),
        ("FAILURE", "SUCCESS") => new_id()
            .map(|new_order_id| ReplaceOutcome::NewOnly { new_order_id, cancel_error: cancel_err() })
            .ok_or_else(|| WsApiError::OutcomeUnknown(format!("new order without orderId: {body}"))),
        ("SUCCESS", "FAILURE") => Ok(ReplaceOutcome::CancelledOnly { new_error: new_err() }),
        ("FAILURE", "FAILURE") => Ok(ReplaceOutcome::Unchanged {
            cancel_error: cancel_err(),
            new_error: Some(new_err()),
        }),
        ("FAILURE", "NOT_ATTEMPTED") => Ok(ReplaceOutcome::Unchanged {
            cancel_error: cancel_err(),
            new_error: None,
        }),
        _ => Err(WsApiError::OutcomeUnknown(format!("unexpected replace answer: {body}"))),
    }
}

/// Maps a Binance order `status` to our [`OrderState`].
#[must_use]
pub fn map_order_status(status: &str) -> OrderState {
    match status {
        "PARTIALLY_FILLED" => OrderState::PartiallyFilled,
        "FILLED" => OrderState::Filled,
        "CANCELED" | "EXPIRED" | "REJECTED" | "EXPIRED_IN_MATCH" => OrderState::Cancelled,
        _ => OrderState::Ack,
    }
}

fn dec(v: &Value, key: &str) -> Option<Decimal> {
    v.get(key).and_then(Value::as_str).and_then(|s| s.parse().ok())
}

fn ts_ms(v: &Value, key: &str) -> chrono::DateTime<Utc> {
    v.get(key)
        .and_then(Value::as_i64)
        .and_then(chrono::DateTime::from_timestamp_millis)
        .unwrap_or_else(Utc::now)
}

/// Fill from an `executionReport` event object (`x == "TRADE"`, our symbol).
/// Returns the fill and its trade id.
#[must_use]
pub fn fill_from_execution_report(ev: &Value, symbol: &str) -> Option<(Fill, i64)> {
    if ev.get("e").and_then(Value::as_str)? != "executionReport"
        || ev.get("x").and_then(Value::as_str)? != "TRADE"
        || ev.get("s").and_then(Value::as_str)? != symbol
    {
        return None;
    }
    let side = match ev.get("S").and_then(Value::as_str)? {
        "BUY" => Side::Buy,
        "SELL" => Side::Sell,
        _ => return None,
    };
    let trade_id = ev.get("t").and_then(Value::as_i64)?;
    Some((
        Fill {
            fill_id: trade_id.to_string(),
            venue: Venue::Binance,
            side,
            size: dec(ev, "l")?,
            price: dec(ev, "L")?,
            fee: dec(ev, "n").unwrap_or(Decimal::ZERO),
            pnl: None,
            order_id: id_string(ev.get("i"))?,
            timestamp: ts_ms(ev, "T"),
            mid_at_quote: None,
            mid_at_fill: None,
        },
        trade_id,
    ))
}

/// Fill from one `myTrades` row (post-reconnect catch-up).
#[must_use]
pub fn fill_from_my_trade(t: &Value) -> Option<(Fill, i64)> {
    let trade_id = t.get("id").and_then(Value::as_i64)?;
    let side = if t.get("isBuyer").and_then(Value::as_bool)? { Side::Buy } else { Side::Sell };
    Some((
        Fill {
            fill_id: trade_id.to_string(),
            venue: Venue::Binance,
            side,
            size: dec(t, "qty")?,
            price: dec(t, "price")?,
            fee: dec(t, "commission").unwrap_or(Decimal::ZERO),
            pnl: None,
            order_id: id_string(t.get("orderId"))?,
            timestamp: ts_ms(t, "time"),
            mid_at_quote: None,
            mid_at_fill: None,
        },
        trade_id,
    ))
}

/// One open order from `openOrders.status`.
#[must_use]
pub fn parse_open_order(o: &Value) -> Option<OpenOrder> {
    let orig = dec(o, "origQty").unwrap_or(Decimal::ZERO);
    let executed = dec(o, "executedQty").unwrap_or(Decimal::ZERO);
    Some(OpenOrder {
        order_id: id_string(o.get("orderId"))?,
        venue: Venue::Binance,
        side: if o.get("side").and_then(Value::as_str) == Some("SELL") { Side::Sell } else { Side::Buy },
        price: dec(o, "price").unwrap_or(Decimal::ZERO),
        size: orig,
        remaining_size: (orig - executed).max(Decimal::ZERO),
        state: map_order_status(o.get("status").and_then(Value::as_str).unwrap_or("NEW")),
        created_at: ts_ms(o, "time"),
    })
}

/// Plain decimal string for Binance (no exponent).
fn fmt_decimal(d: Decimal) -> String {
    d.normalize().to_string()
}

fn side_str(side: Side) -> &'static str {
    match side {
        Side::Buy => "BUY",
        Side::Sell => "SELL",
    }
}

/// Exponential backoff between `min` and `max`: `min * 2^(attempt-1)`.
fn backoff(attempt: u32, min: Duration, max: Duration) -> Duration {
    let factor = 1u32.checked_shl(attempt.saturating_sub(1).min(16)).unwrap_or(u32::MAX);
    min.saturating_mul(factor).min(max)
}

// ---------------------------------------------------------------------------
// Session (connection task + request multiplexing)
// ---------------------------------------------------------------------------

/// What a request is, for the local rate-limit gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestKind {
    /// New exposure (`order.place`, `order.cancelReplace`): refused while
    /// rate limited or banned.
    Order,
    /// Cancels: refused only while banned.
    Cancel,
    /// Read-only queries: refused while rate limited or banned.
    Query,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ConnState {
    ready: bool,
    logged_on: bool,
    generation: u64,
}

struct Outgoing {
    id: String,
    text: String,
}

type Reply = Result<Value, WsApiError>;

/// Bounded memory of `(orderId, tradeId)` pairs already emitted.
#[derive(Default)]
struct SeenTrades {
    set: HashSet<String>,
    order: VecDeque<String>,
}

impl SeenTrades {
    /// `true` if `key` is new (and records it).
    fn insert(&mut self, key: String) -> bool {
        if self.set.contains(&key) {
            return false;
        }
        if self.order.len() >= SEEN_TRADES_CAP {
            if let Some(old) = self.order.pop_front() {
                self.set.remove(&old);
            }
        }
        self.set.insert(key.clone());
        self.order.push_back(key);
        true
    }
}

struct Shared {
    cfg: WsApiConfig,
    next_id: AtomicU64,
    pending: Mutex<HashMap<String, oneshot::Sender<Reply>>>,
    out_tx: mpsc::UnboundedSender<Outgoing>,
    state: watch::Sender<ConnState>,
    fill_tx: broadcast::Sender<Fill>,
    update_tx: broadcast::Sender<OrderUpdate>,
    seen: Mutex<SeenTrades>,
    /// Highest trade id seen, `-1` before the first fill.
    last_trade_id: AtomicI64,
    /// Epoch ms until which orders/queries are refused (429).
    limited_until_ms: AtomicI64,
    /// Epoch ms until which everything is refused (418).
    banned_until_ms: AtomicI64,
    latency: LatencyTracker,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Shared {
    fn now_ms() -> i64 {
        Utc::now().timestamp_millis()
    }

    fn gate(&self, kind: RequestKind) -> Result<(), WsApiError> {
        let now = Self::now_ms();
        let banned = self.banned_until_ms.load(Ordering::Relaxed);
        if now < banned {
            return Err(WsApiError::Banned { until_ms: banned });
        }
        let limited = self.limited_until_ms.load(Ordering::Relaxed);
        if kind != RequestKind::Cancel && now < limited {
            return Err(WsApiError::RateLimited { retry_after_ms: limited });
        }
        Ok(())
    }

    fn note_error(&self, err: &WsApiError) {
        match err {
            WsApiError::RateLimited { retry_after_ms } => {
                self.limited_until_ms.fetch_max(*retry_after_ms, Ordering::Relaxed);
            }
            WsApiError::Banned { until_ms } => {
                self.banned_until_ms.fetch_max(*until_ms, Ordering::Relaxed);
            }
            _ => {}
        }
    }

    /// Adds `timestamp` / `recvWindow`, and `apiKey` + `signature` unless the
    /// connection is logged on.
    fn sign_params(&self, params: &mut Map<String, Value>, logged_on: bool) {
        params.insert("timestamp".into(), json!(Self::now_ms()));
        params.insert("recvWindow".into(), json!(self.cfg.recv_window_ms));
        if !logged_on {
            params.insert("apiKey".into(), json!(self.cfg.api_key));
            let sig = self.cfg.signer.sign(&signature_payload(params));
            params.insert("signature".into(), json!(sig));
        }
    }

    fn next_id(&self) -> String {
        self.next_id.fetch_add(1, Ordering::Relaxed).to_string()
    }

    /// Sends one request on the live connection and waits for its answer.
    async fn request(
        &self,
        method: &str,
        mut params: Map<String, Value>,
        signed: bool,
        kind: RequestKind,
    ) -> Reply {
        let state = *self.state.borrow();
        if !state.ready {
            return Err(WsApiError::NotConnected);
        }
        self.gate(kind)?;
        if signed {
            self.sign_params(&mut params, state.logged_on);
        }
        let id = self.next_id();
        let text = json!({ "id": id, "method": method, "params": params }).to_string();
        let (tx, rx) = oneshot::channel();
        lock(&self.pending).insert(id.clone(), tx);
        if self.out_tx.send(Outgoing { id: id.clone(), text }).is_err() {
            lock(&self.pending).remove(&id);
            return Err(WsApiError::NotConnected);
        }
        let start = std::time::Instant::now();
        let res = match tokio::time::timeout(self.cfg.request_timeout, rx).await {
            Ok(Ok(reply)) => {
                self.latency.record(start.elapsed().as_millis() as u64);
                reply
            }
            Ok(Err(_)) => Err(WsApiError::OutcomeUnknown("connection lost with request in flight".into())),
            Err(_) => {
                // Removing the entry also stops the writer from sending it late.
                lock(&self.pending).remove(&id);
                Err(WsApiError::OutcomeUnknown(format!(
                    "no answer within {} ms",
                    self.cfg.request_timeout.as_millis()
                )))
            }
        };
        if let Err(e) = &res {
            self.note_error(e);
        }
        res
    }

    /// Emits a fill once per `(orderId, tradeId)`.
    fn emit_fill(&self, fill: Fill, trade_id: i64) {
        let key = format!("{}:{trade_id}", fill.order_id);
        if lock(&self.seen).insert(key) {
            self.last_trade_id.fetch_max(trade_id, Ordering::Relaxed);
            let _ = self.fill_tx.send(fill);
        }
    }

    /// Handles a pushed user-data event. Returns `false` if the stream ended
    /// and the connection must be rebuilt.
    fn on_event(&self, ev: &Value) -> bool {
        match ev.get("e").and_then(Value::as_str) {
            Some("executionReport") => {
                if ev.get("s").and_then(Value::as_str) == Some(self.cfg.symbol.as_str()) {
                    let _ = self.update_tx.send(OrderUpdate {
                        order_id: id_string(ev.get("i")).unwrap_or_default(),
                        client_order_id: ev.get("c").and_then(Value::as_str).unwrap_or("").to_string(),
                        exec_type: ev.get("x").and_then(Value::as_str).unwrap_or("").to_string(),
                        state: map_order_status(ev.get("X").and_then(Value::as_str).unwrap_or("")),
                    });
                }
                if let Some((fill, trade_id)) = fill_from_execution_report(ev, &self.cfg.symbol) {
                    self.emit_fill(fill, trade_id);
                }
                true
            }
            Some("eventStreamTerminated" | "listenKeyExpired") => {
                warn!(venue = %Venue::Binance, "user stream terminated; reconnecting");
                false
            }
            Some("serverShutdown") => {
                warn!(venue = %Venue::Binance, "server shutdown announced; reconnecting");
                false
            }
            _ => true,
        }
    }

    /// Handles one text frame. Returns `false` to force a reconnect.
    fn on_text(&self, text: &str) -> bool {
        let Ok(v) = serde_json::from_str::<Value>(text) else {
            warn!(venue = %Venue::Binance, "undecodable frame");
            return true;
        };
        if let Some(ev) = v.get("event") {
            return self.on_event(ev);
        }
        if let Some(id) = id_string(v.get("id")) {
            // A second answer for the same id finds no entry: ignored.
            if let Some(tx) = lock(&self.pending).remove(&id) {
                let _ = tx.send(classify_response(&v, Self::now_ms()));
            }
        } else {
            // id null: session-level error (e.g. 401 key revoked).
            let err = classify_response(&v, Self::now_ms());
            warn!(venue = %Venue::Binance, ?err, "session-level error");
            if let Err(e) = &err {
                self.note_error(e);
            }
        }
        true
    }

    fn fail_all_pending(&self, why: &str) {
        let drained: Vec<_> = lock(&self.pending).drain().collect();
        for (_, tx) in drained {
            let _ = tx.send(Err(WsApiError::OutcomeUnknown(why.to_string())));
        }
    }

    /// Fetches fills missed while disconnected (`myTrades` from the last seen
    /// trade id); duplicates are dropped by [`Self::emit_fill`].
    async fn catch_up_fills(&self) {
        let last = self.last_trade_id.load(Ordering::Relaxed);
        if last < 0 {
            return;
        }
        let mut params = Map::new();
        params.insert("symbol".into(), json!(self.cfg.symbol));
        params.insert("fromId".into(), json!(last + 1));
        params.insert("limit".into(), json!(CATCH_UP_LIMIT));
        match self.request("myTrades", params, true, RequestKind::Query).await {
            Ok(Value::Array(rows)) => {
                for row in &rows {
                    if let Some((fill, id)) = fill_from_my_trade(row) {
                        self.emit_fill(fill, id);
                    }
                }
            }
            Ok(other) => warn!(venue = %Venue::Binance, %other, "myTrades: unexpected answer"),
            Err(e) => warn!(venue = %Venue::Binance, error = %e, "myTrades catch-up failed"),
        }
    }
}

type WsStream = tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;

/// Sends one handshake request and reads frames until its answer arrives.
async fn handshake_call(
    shared: &Shared,
    ws: &mut WsStream,
    method: &str,
    signed_with_key: bool,
) -> Result<Value, String> {
    let mut params = Map::new();
    if signed_with_key {
        shared.sign_params(&mut params, false);
    }
    let id = format!("hs-{}", shared.next_id());
    let text = json!({ "id": id, "method": method, "params": params }).to_string();
    ws.send(Message::text(text)).await.map_err(|e| format!("{method} send: {e}"))?;
    let wait = async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(t))) => {
                    let Ok(v) = serde_json::from_str::<Value>(t.as_str()) else {
                        continue;
                    };
                    if id_string(v.get("id")).as_deref() == Some(id.as_str()) {
                        return classify_response(&v, Shared::now_ms())
                            .map_err(|e| format!("{method}: {e}"));
                    }
                    if let Some(ev) = v.get("event") {
                        shared.on_event(ev);
                    }
                }
                Some(Ok(Message::Ping(p))) => {
                    let _ = ws.send(Message::Pong(p)).await;
                }
                Some(Ok(Message::Close(_))) | None => return Err(format!("{method}: closed")),
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(format!("{method}: {e}")),
            }
        }
    };
    tokio::time::timeout(shared.cfg.handshake_timeout, wait)
        .await
        .map_err(|_| format!("{method}: handshake timeout"))?
}

/// One connection lifetime: connect, logon, subscribe, then pump frames.
/// Returns `Ok` if the connection got ready (resets the backoff).
async fn connect_once(
    shared: &Arc<Shared>,
    out_rx: &mut mpsc::UnboundedReceiver<Outgoing>,
) -> Result<(), String> {
    let (mut ws, _) = tokio_tungstenite::connect_async(shared.cfg.url.as_str())
        .await
        .map_err(|e| format!("connect: {e}"))?;

    let logged_on = shared.cfg.signer.supports_logon();
    if logged_on {
        handshake_call(shared, &mut ws, "session.logon", true).await?;
    }
    if shared.cfg.user_stream {
        handshake_call(shared, &mut ws, "userDataStream.subscribe.signature", true).await?;
    }

    // Anything queued before this connection belongs to a failed one.
    while out_rx.try_recv().is_ok() {}
    let generation = shared.state.borrow().generation + 1;
    shared.state.send_replace(ConnState { ready: true, logged_on, generation });
    info!(venue = %Venue::Binance, generation, "WebSocket API ready");
    if generation > 1 && shared.cfg.user_stream {
        let s = Arc::clone(shared);
        tokio::spawn(async move { s.catch_up_fills().await });
    }

    let (mut write, mut read) = ws.split();
    let reason = loop {
        tokio::select! {
            frame = read.next() => match frame {
                Some(Ok(Message::Text(t))) => {
                    if !shared.on_text(t.as_str()) {
                        break "user stream ended".to_string();
                    }
                }
                Some(Ok(Message::Ping(p))) => {
                    if let Err(e) = write.send(Message::Pong(p)).await {
                        break format!("pong: {e}");
                    }
                }
                Some(Ok(Message::Close(f))) => break format!("closed: {f:?}"),
                Some(Ok(_)) => {}
                Some(Err(e)) => break format!("read: {e}"),
                None => break "stream ended".to_string(),
            },
            out = out_rx.recv() => {
                let Some(out) = out else { break "client dropped".to_string() };
                // Timed out meanwhile: do not send it late.
                if !lock(&shared.pending).contains_key(&out.id) {
                    continue;
                }
                if let Err(e) = write.send(Message::text(out.text)).await {
                    break format!("write: {e}");
                }
            }
        }
    };
    info!(venue = %Venue::Binance, %reason, "WebSocket API connection ended");
    Ok(())
}

async fn run_connection(shared: Arc<Shared>, mut out_rx: mpsc::UnboundedReceiver<Outgoing>) {
    let mut attempt: u32 = 0;
    loop {
        match connect_once(&shared, &mut out_rx).await {
            Ok(()) => attempt = 1,
            Err(e) => {
                attempt = attempt.saturating_add(1);
                warn!(venue = %Venue::Binance, attempt, error = %e, "WebSocket API connect failed");
            }
        }
        shared.state.send_modify(|s| {
            s.ready = false;
            s.logged_on = false;
        });
        shared.fail_all_pending("connection lost with request in flight");
        while out_rx.try_recv().is_ok() {}
        let mut wait = backoff(attempt, shared.cfg.reconnect_min, shared.cfg.reconnect_max);
        let banned = shared.banned_until_ms.load(Ordering::Relaxed) - Shared::now_ms();
        if banned > 0 {
            wait = wait.max(Duration::from_millis(banned as u64));
        }
        tokio::time::sleep(wait).await;
    }
}

/// One WebSocket API connection with request multiplexing and a user stream.
/// Dropping it stops the connection task.
pub struct WsApiSession {
    shared: Arc<Shared>,
    task: JoinHandle<()>,
}

impl WsApiSession {
    /// Spawns the connection task (must run inside a tokio runtime).
    #[must_use]
    pub fn start(cfg: WsApiConfig) -> Self {
        let (out_tx, out_rx) = mpsc::unbounded_channel();
        let (fill_tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let (update_tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let shared = Arc::new(Shared {
            cfg,
            next_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            out_tx,
            state: watch::Sender::new(ConnState::default()),
            fill_tx,
            update_tx,
            seen: Mutex::new(SeenTrades::default()),
            last_trade_id: AtomicI64::new(-1),
            limited_until_ms: AtomicI64::new(0),
            banned_until_ms: AtomicI64::new(0),
            latency: LatencyTracker::default(),
        });
        let task = tokio::spawn(run_connection(Arc::clone(&shared), out_rx));
        Self { shared, task }
    }

    /// Waits until the connection is logged on and subscribed.
    pub async fn wait_ready(&self, timeout: Duration) -> bool {
        let mut rx = self.shared.state.subscribe();
        tokio::time::timeout(timeout, rx.wait_for(|s| s.ready)).await.is_ok_and(|r| r.is_ok())
    }

    /// Whether requests can be sent now.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.shared.state.borrow().ready
    }

    /// Increments on every successful (re)connect; the router reconciles open
    /// orders when it changes.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.shared.state.borrow().generation
    }

    /// Sends one request. `signed` adds `timestamp` (and a signature when not
    /// logged on).
    pub async fn request(
        &self,
        method: &str,
        params: Map<String, Value>,
        signed: bool,
        kind: RequestKind,
    ) -> Result<Value, WsApiError> {
        self.shared.request(method, params, signed, kind).await
    }

    #[must_use]
    pub fn subscribe_fills(&self) -> broadcast::Receiver<Fill> {
        self.shared.fill_tx.subscribe()
    }

    #[must_use]
    pub fn subscribe_order_updates(&self) -> broadcast::Receiver<OrderUpdate> {
        self.shared.update_tx.subscribe()
    }

    #[must_use]
    pub fn latency_p50_ms(&self) -> f64 {
        self.shared.latency.p50_ms()
    }
}

impl Drop for WsApiSession {
    fn drop(&mut self) {
        self.task.abort();
    }
}

// ---------------------------------------------------------------------------
// VenueClient
// ---------------------------------------------------------------------------

/// Binance Spot order client over the WebSocket API.
pub struct BinanceWsApiClient {
    session: WsApiSession,
    symbol: String,
    router_pipelined: bool,
    order_limiter: RateLimiter,
    orderbook_rx_template: broadcast::Receiver<Orderbook>,
    trade_rx_template: broadcast::Receiver<Trade>,
}

fn param_map<const N: usize>(pairs: [(&str, Value); N]) -> Map<String, Value> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

fn order_id_value(order_id: &str) -> Result<Value, WsApiError> {
    order_id
        .parse::<i64>()
        .map(Value::from)
        .map_err(|_| WsApiError::Invalid(format!("orderId is not numeric: {order_id}")))
}

impl BinanceWsApiClient {
    /// Starts the connection. Market data still comes from the shared
    /// broadcast streams, as for the paper client.
    #[must_use]
    pub fn new(
        cfg: WsApiConfig,
        orderbook_rx: &broadcast::Receiver<Orderbook>,
        trade_rx: &broadcast::Receiver<Trade>,
    ) -> Self {
        let symbol = cfg.symbol.clone();
        let router_pipelined = cfg.router_pipelined;
        Self {
            session: WsApiSession::start(cfg),
            symbol,
            router_pipelined,
            order_limiter: RateLimiter::per_second(ORDERS_PER_SEC),
            orderbook_rx_template: orderbook_rx.resubscribe(),
            trade_rx_template: trade_rx.resubscribe(),
        }
    }

    #[must_use]
    pub fn session(&self) -> &WsApiSession {
        &self.session
    }

    fn check_order(size: Decimal, price: Decimal, post_only: bool) -> Result<(), WsApiError> {
        if !post_only {
            return Err(WsApiError::Invalid("only post_only (LIMIT_MAKER) orders are supported".into()));
        }
        if size <= Decimal::ZERO || price <= Decimal::ZERO {
            return Err(WsApiError::Invalid(format!("size={size}, price={price}")));
        }
        Ok(())
    }

    /// `order.place` as `LIMIT_MAKER`; returns the venue `orderId`.
    pub async fn place(
        &self,
        client_order_id: uuid::Uuid,
        side: Side,
        size: Decimal,
        price: Decimal,
        post_only: bool,
    ) -> Result<String, WsApiError> {
        Self::check_order(size, price, post_only)?;
        self.order_limiter.acquire().await;
        let params = param_map([
            ("symbol", json!(self.symbol)),
            ("side", json!(side_str(side))),
            ("type", json!("LIMIT_MAKER")),
            ("quantity", json!(fmt_decimal(size))),
            ("price", json!(fmt_decimal(price))),
            ("newClientOrderId", json!(client_order_id.to_string())),
            ("newOrderRespType", json!("ACK")),
        ]);
        let v = self.session.request("order.place", params, true, RequestKind::Order).await?;
        id_string(v.get("orderId")).ok_or_else(|| WsApiError::OutcomeUnknown(format!("orderId missing: {v}")))
    }

    /// `order.cancel` by `orderId`.
    pub async fn cancel(&self, order_id: &str) -> Result<(), WsApiError> {
        let params = param_map([("symbol", json!(self.symbol)), ("orderId", order_id_value(order_id)?)]);
        self.session.request("order.cancel", params, true, RequestKind::Cancel).await.map(|_| ())
    }

    /// `order.cancelReplace` by `orderId`: one message, one order counted.
    /// Not atomic; see [`ReplaceOutcome`].
    #[allow(clippy::too_many_arguments)]
    pub async fn cancel_replace(
        &self,
        cancel_order_id: &str,
        client_order_id: uuid::Uuid,
        side: Side,
        size: Decimal,
        price: Decimal,
        mode: ReplaceMode,
    ) -> Result<ReplaceOutcome, WsApiError> {
        Self::check_order(size, price, true)?;
        self.order_limiter.acquire().await;
        let params = param_map([
            ("symbol", json!(self.symbol)),
            ("cancelReplaceMode", json!(mode.as_str())),
            ("cancelOrderId", order_id_value(cancel_order_id)?),
            ("side", json!(side_str(side))),
            ("type", json!("LIMIT_MAKER")),
            ("quantity", json!(fmt_decimal(size))),
            ("price", json!(fmt_decimal(price))),
            ("newClientOrderId", json!(client_order_id.to_string())),
            ("newOrderRespType", json!("ACK")),
        ]);
        parse_replace(
            self.session
                .request("order.cancelReplace", params, true, RequestKind::Order)
                .await,
        )
    }

    /// `openOrders.status` for the symbol.
    pub async fn open_orders(&self) -> Result<Vec<OpenOrder>, WsApiError> {
        let params = param_map([("symbol", json!(self.symbol))]);
        let v = self.session.request("openOrders.status", params, true, RequestKind::Query).await?;
        Ok(v.as_array().map(|a| a.iter().filter_map(parse_open_order).collect()).unwrap_or_default())
    }

    /// `openOrders.cancelAll` for the symbol; returns how many were cancelled.
    /// `-2011` (nothing open) counts as zero.
    pub async fn cancel_all_orders(&self) -> Result<usize, WsApiError> {
        let params = param_map([("symbol", json!(self.symbol))]);
        match self.session.request("openOrders.cancelAll", params, true, RequestKind::Cancel).await {
            Ok(v) => Ok(v.as_array().map_or(0, Vec::len)),
            Err(WsApiError::Rejected { code: -2011, .. }) => Ok(0),
            Err(e) => Err(e),
        }
    }
}

#[async_trait]
impl VenueClient for BinanceWsApiClient {
    async fn place_limit_order(
        &self,
        client_order_id: uuid::Uuid,
        side: Side,
        size: Decimal,
        price: Decimal,
        post_only: bool,
    ) -> Result<String, BotError> {
        self.place(client_order_id, side, size, price, post_only)
            .await
            .map_err(WsApiError::into_bot)
    }

    async fn cancel_order(&self, order_id: &str) -> Result<(), BotError> {
        match self.cancel(order_id).await {
            Ok(()) => Ok(()),
            Err(WsApiError::Rejected { code: -2011, .. }) => Err(BotError::OrderNotFound {
                venue: Venue::Binance,
                order_id: order_id.to_string(),
            }),
            Err(e) => Err(e.into_bot()),
        }
    }

    async fn cancel_all(&self) -> Result<usize, BotError> {
        self.cancel_all_orders().await.map_err(WsApiError::into_bot)
    }

    async fn get_open_orders(&self) -> Result<Vec<OpenOrder>, BotError> {
        self.open_orders().await.map_err(WsApiError::into_bot)
    }

    fn subscribe_orderbook(&self) -> broadcast::Receiver<Orderbook> {
        self.orderbook_rx_template.resubscribe()
    }

    fn subscribe_trades(&self) -> broadcast::Receiver<Trade> {
        self.trade_rx_template.resubscribe()
    }

    fn subscribe_fills(&self) -> broadcast::Receiver<Fill> {
        self.session.subscribe_fills()
    }

    fn name(&self) -> Venue {
        Venue::Binance
    }

    fn pipelined(&self) -> bool {
        self.router_pipelined
    }

    fn latency_p50_ms(&self) -> f64 {
        self.session.latency_p50_ms()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{UnparsedPublicKey, ED25519};

    fn throwaway_key() -> Signer {
        let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).expect("keygen");
        Signer::ed25519_from_pkcs8_der(doc.as_ref()).expect("parse")
    }

    #[test]
    fn payload_is_sorted_and_skips_signature() {
        let params = param_map([
            ("timestamp", json!(1_645_423_376_532_i64)),
            ("apiKey", json!("K")),
            ("symbol", json!("BTCUSDT")),
            ("signature", json!("x")),
            ("price", json!("52000.00")),
        ]);
        assert_eq!(
            signature_payload(&params),
            "apiKey=K&price=52000.00&symbol=BTCUSDT&timestamp=1645423376532"
        );
    }

    #[test]
    fn ed25519_signature_verifies_and_pem_roundtrips() {
        let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).expect("keygen");
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            BASE64.encode(doc.as_ref())
        );
        let signer = Signer::ed25519_from_pem(&pem).expect("pem");
        let sig = BASE64.decode(signer.sign("a=1&b=2")).expect("b64");
        let pk = signer.ed25519_public_key().expect("pk");
        UnparsedPublicKey::new(&ED25519, pk).verify(b"a=1&b=2", &sig).expect("verify");
        assert!(format!("{signer:?}").contains("redacted"));
        assert!(Signer::ed25519_from_pem("-----BEGIN PRIVATE KEY-----\n!!\n").is_err());
        assert!(throwaway_key().supports_logon());
        assert!(!Signer::hmac(b"s").supports_logon());
    }

    #[test]
    fn classify_maps_statuses() {
        let now = 1_700_000_000_000;
        assert_eq!(classify_response(&json!({"id":"1","status":200,"result":{"a":1}}), now), Ok(json!({"a":1})));
        assert_eq!(
            classify_response(&json!({"status":429,"error":{"code":-1003,"msg":"m","data":{"retryAfter":now + 5000}}}), now),
            Err(WsApiError::RateLimited { retry_after_ms: now + 5000 })
        );
        assert_eq!(
            classify_response(&json!({"status":429,"error":{"code":-1003,"msg":"m"}}), now),
            Err(WsApiError::RateLimited { retry_after_ms: now + 1000 })
        );
        assert!(matches!(
            classify_response(&json!({"status":418,"error":{"code":-1003,"msg":"ban","data":{"retryAfter":now + 9}}}), now),
            Err(WsApiError::Banned { .. })
        ));
        assert!(matches!(
            classify_response(&json!({"status":503,"error":{"code":-1007,"msg":"t"}}), now),
            Err(WsApiError::OutcomeUnknown(_))
        ));
        assert!(matches!(
            classify_response(&json!({"status":400,"error":{"code":-2010,"msg":"Duplicate order sent."}}), now),
            Err(WsApiError::Rejected { code: -2010, .. })
        ));
    }

    #[test]
    fn replace_outcomes_cover_every_combination() {
        let ok = |c: &str, n: &str| json!({"cancelResult":c,"newOrderResult":n,
            "cancelResponse":{"code":-2011,"msg":"Unknown order sent."},
            "newOrderResponse":{"orderId":77}});
        let rej = |status: u16, body: Value| WsApiError::Rejected { status, code: -2021, msg: String::new(), data: Some(body) };

        assert_eq!(parse_replace(Ok(ok("SUCCESS", "SUCCESS"))), Ok(ReplaceOutcome::Replaced { new_order_id: "77".into() }));
        assert!(matches!(parse_replace(Err(rej(409, ok("FAILURE", "SUCCESS")))), Ok(ReplaceOutcome::NewOnly { .. })));
        assert!(matches!(parse_replace(Err(rej(409, ok("SUCCESS", "FAILURE")))), Ok(ReplaceOutcome::CancelledOnly { .. })));
        assert!(matches!(
            parse_replace(Err(rej(400, ok("FAILURE", "FAILURE")))),
            Ok(ReplaceOutcome::Unchanged { new_error: Some(_), .. })
        ));
        assert!(matches!(
            parse_replace(Err(rej(400, ok("FAILURE", "NOT_ATTEMPTED")))),
            Ok(ReplaceOutcome::Unchanged { new_error: None, .. })
        ));
        assert!(matches!(
            parse_replace(Err(WsApiError::RateLimited { retry_after_ms: 1 })),
            Err(WsApiError::RateLimited { .. })
        ));
        let r = ReplaceOutcome::NewOnly { new_order_id: "1".into(), cancel_error: String::new() };
        assert!(r.old_may_rest());
        assert_eq!(r.new_order_id(), Some("1"));
    }

    #[test]
    fn execution_report_and_my_trade_become_fills() {
        let ev = json!({"e":"executionReport","s":"ETHUSDC","S":"BUY","x":"TRADE","X":"PARTIALLY_FILLED",
            "l":"0.5","L":"2978.40","n":"0.01","i":12345,"t":99,"T":1000});
        let (fill, tid) = fill_from_execution_report(&ev, "ETHUSDC").expect("fill");
        assert_eq!((fill.side, fill.order_id.as_str(), tid), (Side::Buy, "12345", 99));
        assert_eq!(fill.size, Decimal::new(5, 1));
        assert!(fill_from_execution_report(&ev, "BTCUSDC").is_none());

        let row = json!({"id":100,"orderId":5,"price":"10.5","qty":"2","commission":"0","time":1,"isBuyer":false});
        let (fill, tid) = fill_from_my_trade(&row).expect("fill");
        assert_eq!((fill.side, tid, fill.order_id.as_str()), (Side::Sell, 100, "5"));
    }

    #[test]
    fn seen_trades_dedupes_and_is_bounded() {
        let mut s = SeenTrades::default();
        assert!(s.insert("1:1".into()));
        assert!(!s.insert("1:1".into()));
        for i in 0..SEEN_TRADES_CAP + 10 {
            s.insert(format!("x:{i}"));
        }
        assert!(s.set.len() <= SEEN_TRADES_CAP);
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let (lo, hi) = (Duration::from_millis(100), Duration::from_secs(1));
        assert_eq!(backoff(1, lo, hi), lo);
        assert_eq!(backoff(2, lo, hi), Duration::from_millis(200));
        assert_eq!(backoff(10, lo, hi), hi);
        assert_eq!(backoff(u32::MAX, lo, hi), hi);
    }

    #[test]
    fn open_order_parses() {
        let o = json!({"orderId":7,"side":"SELL","price":"1.5","origQty":"2","executedQty":"0.5","status":"PARTIALLY_FILLED","time":5});
        let p = parse_open_order(&o).expect("order");
        assert_eq!((p.order_id.as_str(), p.side, p.state), ("7", Side::Sell, OrderState::PartiallyFilled));
        assert_eq!(p.remaining_size, Decimal::new(15, 1));
    }
}
