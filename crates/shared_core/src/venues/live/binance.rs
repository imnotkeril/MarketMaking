//! `BinanceLiveClient` — live Binance Spot order entry + user-data fills (§7).
//!
//! Implements [`VenueClient`] against the real Binance Spot REST API and the
//! authenticated user-data WebSocket. Order entry uses `LIMIT_MAKER` orders,
//! which are inherently post-only (the venue rejects them if they would cross),
//! satisfying the §5.5 maker-only requirement.
//!
//! Market data (orderbook + tape) is NOT fetched here — it comes from
//! `MarketDataManager`'s broadcast streams, which this client re-subscribes to
//! (identical to `PaperVenueClient`). This file owns only the private surface:
//! signed REST order entry and the `executionReport` fill stream.
//!
//! Rate limits (§7.2): 10 orders/s and 10 cancels/s, enforced by token buckets.
//! Reconnection (§7.3): the user-data WS reconnects with exponential backoff.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use futures_util::StreamExt;
use reqwest::Client as HttpClient;
use rust_decimal::Decimal;
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;
use tracing::{info, warn};

use crate::types::{BotError, Fill, OpenOrder, OrderState, Orderbook, Side, Trade, Venue};

use super::super::client::VenueClient;
use super::rate_limit::RateLimiter;
use super::signing::hmac_sha256_hex;
use super::{LatencyTracker, LiveCredentials};

const REST_BASE: &str = "https://api.binance.com";
const WS_BASE: &str = "wss://stream.binance.com:9443/ws";
/// `recvWindow` sent on every signed request (ms). Binance rejects requests
/// whose `timestamp` is older than this once received.
const RECV_WINDOW_MS: u64 = 5_000;
/// User-data `listenKey` must be kept alive at least every 60min; we ping at
/// 30min for safety (§7 keepalive).
const LISTEN_KEY_KEEPALIVE_SECS: u64 = 30 * 60;
const FILL_CHANNEL_CAPACITY: usize = 1024;
const ORDERS_PER_SEC: f64 = 10.0;
const CANCELS_PER_SEC: f64 = 10.0;

/// Live Binance Spot venue client. One instance per process for ETH/USDC.
pub struct BinanceLiveClient {
    /// Binance-native symbol, upper-case (e.g. `"ETHUSDC"`).
    symbol: String,
    creds: LiveCredentials,
    http: HttpClient,
    order_limiter: RateLimiter,
    cancel_limiter: RateLimiter,
    fill_tx: broadcast::Sender<Fill>,
    orderbook_rx_template: broadcast::Receiver<Orderbook>,
    trade_rx_template: broadcast::Receiver<Trade>,
    latency: Arc<LatencyTracker>,
}

impl BinanceLiveClient {
    /// Builds the client and spawns the background user-data fill stream.
    ///
    /// `orderbook_rx` / `trade_rx` are the same market-data broadcast streams
    /// the paper client uses (produced by `MarketDataManager`).
    #[must_use]
    pub fn new(
        symbol: impl Into<String>,
        creds: LiveCredentials,
        orderbook_rx: &broadcast::Receiver<Orderbook>,
        trade_rx: &broadcast::Receiver<Trade>,
    ) -> Self {
        let (fill_tx, _) = broadcast::channel(FILL_CHANNEL_CAPACITY);
        let client = Self {
            symbol: symbol.into().to_uppercase(),
            creds,
            http: HttpClient::new(),
            order_limiter: RateLimiter::per_second(ORDERS_PER_SEC),
            cancel_limiter: RateLimiter::per_second(CANCELS_PER_SEC),
            fill_tx,
            orderbook_rx_template: orderbook_rx.resubscribe(),
            trade_rx_template: trade_rx.resubscribe(),
            latency: Arc::new(LatencyTracker::default()),
        };
        client.spawn_user_data_stream();
        client
    }

    /// Signs `query` (HMAC-SHA256) and returns it with `&signature=` appended.
    fn sign_query(&self, query: &str) -> String {
        let sig = hmac_sha256_hex(self.creds.api_secret.as_bytes(), query);
        format!("{query}&signature={sig}")
    }

    /// Builds the canonical signed query string for `params`, appending
    /// `timestamp` and `recvWindow`. `params` must already be URL-encoded
    /// `key=value` pairs (our values are numbers/enums needing no escaping).
    fn signed_query(&self, params: &str) -> String {
        let ts = Utc::now().timestamp_millis();
        let base = if params.is_empty() {
            format!("timestamp={ts}&recvWindow={RECV_WINDOW_MS}")
        } else {
            format!("{params}&timestamp={ts}&recvWindow={RECV_WINDOW_MS}")
        };
        self.sign_query(&base)
    }

    /// Sends a signed request to `path` with `method`, returning the parsed
    /// JSON body. Maps transport / non-2xx / decode failures to
    /// [`BotError::VenueError`].
    async fn signed_request(
        &self,
        method: reqwest::Method,
        path: &str,
        signed_query: String,
    ) -> Result<serde_json::Value, BotError> {
        let url = format!("{REST_BASE}{path}?{signed_query}");
        let start = std::time::Instant::now();
        let resp = self
            .http
            .request(method, &url)
            .header("X-MBX-APIKEY", &self.creds.api_key)
            .send()
            .await
            .map_err(|e| self.venue_err(format!("request: {e}")))?;

        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let elapsed_ms = start.elapsed().as_millis() as u64;
        self.latency.record(elapsed_ms);

        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| self.venue_err(format!("read body: {e}")))?;

        if !status.is_success() {
            return Err(self.venue_err(format!("HTTP {status}: {body}")));
        }
        serde_json::from_str(&body).map_err(|e| self.venue_err(format!("decode: {e} (body={body})")))
    }

    #[allow(clippy::unused_self)]
    fn venue_err(&self, message: String) -> BotError {
        BotError::VenueError {
            venue: Venue::Binance,
            message,
        }
    }

    /// Spawns the authenticated user-data stream that converts Binance
    /// `executionReport` TRADE events into [`Fill`]s, with listenKey keepalive
    /// and exponential-backoff reconnection (§7.3).
    fn spawn_user_data_stream(&self) {
        let creds = self.creds.clone();
        let http = self.http.clone();
        let fill_tx = self.fill_tx.clone();
        let symbol = self.symbol.clone();

        tokio::spawn(async move {
            let mut attempt: u32 = 0;
            loop {
                match run_user_data_once(&http, &creds, &fill_tx, &symbol).await {
                    Ok(()) => {
                        attempt = 0;
                        info!(venue = %Venue::Binance, "user-data stream ended, reconnecting");
                    }
                    Err(e) => {
                        attempt = attempt.saturating_add(1);
                        warn!(venue = %Venue::Binance, attempt, error = %e, "user-data stream error");
                    }
                }
                let backoff = backoff_secs(attempt.max(1));
                tokio::time::sleep(Duration::from_secs(backoff)).await;
            }
        });
    }
}

/// Exponential backoff capped at 60s (§7.3): `min(2^attempt, 60)`.
fn backoff_secs(attempt: u32) -> u64 {
    let shifted = 1u64.checked_shl(attempt).unwrap_or(u64::MAX);
    shifted.min(60)
}

/// One lifecycle of the user-data stream: obtain a listenKey, open the WS, and
/// pump `executionReport`s until the socket closes/errors. Runs a concurrent
/// keepalive that PUTs the listenKey periodically.
async fn run_user_data_once(
    http: &HttpClient,
    creds: &LiveCredentials,
    fill_tx: &broadcast::Sender<Fill>,
    symbol: &str,
) -> Result<(), String> {
    // 1. Create the listenKey (POST, API-key header only, no signature).
    let listen_key = create_listen_key(http, creds).await?;
    let url = format!("{WS_BASE}/{listen_key}");

    // 2. Keepalive task (PUT listenKey every 30min) lives for this connection.
    let keepalive = {
        let http = http.clone();
        let creds = creds.clone();
        let listen_key = listen_key.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(LISTEN_KEY_KEEPALIVE_SECS)).await;
                if let Err(e) = keepalive_listen_key(&http, &creds, &listen_key).await {
                    warn!(venue = %Venue::Binance, error = %e, "listenKey keepalive failed");
                }
            }
        })
    };

    let (ws, _) = tokio_tungstenite::connect_async(url.as_str())
        .await
        .map_err(|e| format!("ws connect: {e}"))?;
    info!(venue = %Venue::Binance, "user-data stream connected");
    let (_write, mut read) = ws.split();

    let result = loop {
        match read.next().await {
            Some(Ok(Message::Text(text))) => {
                if let Some(fill) = parse_execution_report(&text, symbol) {
                    let _ = fill_tx.send(fill);
                }
            }
            Some(Ok(Message::Close(frame))) => break Err(format!("ws closed: {frame:?}")),
            Some(Ok(_)) => {} // ping/pong/binary — ignore
            Some(Err(e)) => break Err(format!("ws read: {e}")),
            None => break Ok(()),
        }
    };

    keepalive.abort();
    result
}

async fn create_listen_key(http: &HttpClient, creds: &LiveCredentials) -> Result<String, String> {
    let resp = http
        .post(format!("{REST_BASE}/api/v3/userDataStream"))
        .header("X-MBX-APIKEY", &creds.api_key)
        .send()
        .await
        .map_err(|e| format!("listenKey request: {e}"))?;
    let value: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("listenKey decode: {e}"))?;
    value
        .get("listenKey")
        .and_then(serde_json::Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| format!("listenKey missing in response: {value}"))
}

async fn keepalive_listen_key(
    http: &HttpClient,
    creds: &LiveCredentials,
    listen_key: &str,
) -> Result<(), String> {
    http.put(format!(
        "{REST_BASE}/api/v3/userDataStream?listenKey={listen_key}"
    ))
    .header("X-MBX-APIKEY", &creds.api_key)
    .send()
    .await
    .map_err(|e| format!("keepalive: {e}"))?;
    Ok(())
}

/// Parses a Binance `executionReport`; emits a [`Fill`] only for actual trade
/// executions (`x == "TRADE"`) on our symbol. Other event types (NEW, CANCELED,
/// etc.) advance order state on the venue but produce no fill here.
fn parse_execution_report(text: &str, symbol: &str) -> Option<Fill> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    if v.get("e").and_then(serde_json::Value::as_str)? != "executionReport" {
        return None;
    }
    if v.get("x").and_then(serde_json::Value::as_str)? != "TRADE" {
        return None;
    }
    if v.get("s").and_then(serde_json::Value::as_str)? != symbol {
        return None;
    }

    let last_qty: Decimal = v.get("l").and_then(serde_json::Value::as_str)?.parse().ok()?;
    let last_price: Decimal = v.get("L").and_then(serde_json::Value::as_str)?.parse().ok()?;
    let commission: Decimal = v
        .get("n")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| s.parse().ok())
        .unwrap_or(Decimal::ZERO);
    let side = match v.get("S").and_then(serde_json::Value::as_str)? {
        "BUY" => Side::Buy,
        "SELL" => Side::Sell,
        _ => return None,
    };
    let order_id = v
        .get("i")
        .map(std::string::ToString::to_string)
        .unwrap_or_default();
    let ts = v
        .get("T")
        .and_then(serde_json::Value::as_i64)
        .and_then(chrono::DateTime::from_timestamp_millis)
        .unwrap_or_else(Utc::now);

    Some(Fill {
        fill_id: v
            .get("t")
            .map_or_else(|| uuid::Uuid::new_v4().to_string(), std::string::ToString::to_string),
        venue: Venue::Binance,
        side,
        size: last_qty,
        price: last_price,
        fee: commission,
        pnl: None,
        order_id,
        timestamp: ts,
        mid_at_quote: None,
        mid_at_fill: None,
    })
}

/// Maps a Binance order `status` string to our [`OrderState`].
fn map_order_status(status: &str) -> OrderState {
    match status {
        "PARTIALLY_FILLED" => OrderState::PartiallyFilled,
        "FILLED" => OrderState::Filled,
        "CANCELED" | "EXPIRED" | "REJECTED" => OrderState::Cancelled,
        // NEW / PENDING_NEW and anything unexpected -> resting on the book.
        _ => OrderState::Ack,
    }
}

/// Formats a `Decimal` for Binance (plain decimal string, no exponent). Tick /
/// lot-size rounding is the caller's responsibility (the quoting engine quotes
/// on-grid); this only guarantees a venue-parseable representation.
fn fmt_decimal(d: Decimal) -> String {
    d.normalize().to_string()
}

#[async_trait]
// `side`/`size` are the trait-mandated parameter names (and natural local
// names); `clippy::similar_names` would otherwise object across this impl.
#[allow(clippy::similar_names)]
impl VenueClient for BinanceLiveClient {
    async fn place_limit_order(
        &self,
        client_order_id: uuid::Uuid,
        side: Side,
        size: Decimal,
        price: Decimal,
        post_only: bool,
    ) -> Result<String, BotError> {
        if !post_only {
            return Err(self.venue_err("only post_only (LIMIT_MAKER) orders are supported".into()));
        }
        if size <= Decimal::ZERO || price <= Decimal::ZERO {
            return Err(self.venue_err(format!("invalid order: size={size}, price={price}")));
        }
        self.order_limiter.acquire().await;

        let side_str = match side {
            Side::Buy => "BUY",
            Side::Sell => "SELL",
        };
        // LIMIT_MAKER = post-only limit (no timeInForce field required).
        let params = format!(
            "symbol={}&side={}&type=LIMIT_MAKER&quantity={}&price={}&newClientOrderId={}",
            self.symbol,
            side_str,
            fmt_decimal(size),
            fmt_decimal(price),
            client_order_id,
        );
        let value = self
            .signed_request(reqwest::Method::POST, "/api/v3/order", self.signed_query(&params))
            .await?;

        value
            .get("orderId")
            .map(std::string::ToString::to_string)
            .ok_or_else(|| self.venue_err(format!("orderId missing: {value}")))
    }

    async fn cancel_order(&self, order_id: &str) -> Result<(), BotError> {
        self.cancel_limiter.acquire().await;
        let params = format!("symbol={}&orderId={order_id}", self.symbol);
        let value = self
            .signed_request(reqwest::Method::DELETE, "/api/v3/order", self.signed_query(&params))
            .await?;
        // Binance returns the cancelled order object; a `-2011 Unknown order`
        // surfaces as a non-2xx already mapped to VenueError. Treat presence of
        // an orderId as success.
        if value.get("orderId").is_some() {
            Ok(())
        } else {
            Err(BotError::OrderNotFound {
                venue: Venue::Binance,
                order_id: order_id.to_string(),
            })
        }
    }

    async fn cancel_all(&self) -> Result<usize, BotError> {
        self.cancel_limiter.acquire().await;
        let params = format!("symbol={}", self.symbol);
        let value = self
            .signed_request(
                reqwest::Method::DELETE,
                "/api/v3/openOrders",
                self.signed_query(&params),
            )
            .await?;
        Ok(value.as_array().map_or(0, Vec::len))
    }

    async fn get_open_orders(&self) -> Result<Vec<OpenOrder>, BotError> {
        let params = format!("symbol={}", self.symbol);
        let value = self
            .signed_request(
                reqwest::Method::GET,
                "/api/v3/openOrders",
                self.signed_query(&params),
            )
            .await?;

        let arr = value.as_array().cloned().unwrap_or_default();
        let mut orders = Vec::with_capacity(arr.len());
        for o in arr {
            let parse_dec = |k: &str| -> Decimal {
                o.get(k)
                    .and_then(serde_json::Value::as_str)
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(Decimal::ZERO)
            };
            let orig = parse_dec("origQty");
            let executed = parse_dec("executedQty");
            let side = match o.get("side").and_then(serde_json::Value::as_str) {
                Some("SELL") => Side::Sell,
                _ => Side::Buy,
            };
            let state = map_order_status(o.get("status").and_then(serde_json::Value::as_str).unwrap_or("NEW"));
            let created_at = o
                .get("time")
                .and_then(serde_json::Value::as_i64)
                .and_then(chrono::DateTime::from_timestamp_millis)
                .unwrap_or_else(Utc::now);

            orders.push(OpenOrder {
                order_id: o.get("orderId").map(std::string::ToString::to_string).unwrap_or_default(),
                venue: Venue::Binance,
                side,
                price: parse_dec("price"),
                size: orig,
                remaining_size: (orig - executed).max(Decimal::ZERO),
                state,
                created_at,
            });
        }
        Ok(orders)
    }

    fn subscribe_orderbook(&self) -> broadcast::Receiver<Orderbook> {
        self.orderbook_rx_template.resubscribe()
    }

    fn subscribe_trades(&self) -> broadcast::Receiver<Trade> {
        self.trade_rx_template.resubscribe()
    }

    fn subscribe_fills(&self) -> broadcast::Receiver<Fill> {
        self.fill_tx.subscribe()
    }

    fn name(&self) -> Venue {
        Venue::Binance
    }

    fn latency_p50_ms(&self) -> f64 {
        self.latency.p50_ms()
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn backoff_follows_spec_schedule() {
        assert_eq!(backoff_secs(1), 2);
        assert_eq!(backoff_secs(2), 4);
        assert_eq!(backoff_secs(3), 8);
        assert_eq!(backoff_secs(4), 16);
        assert_eq!(backoff_secs(5), 32);
        assert_eq!(backoff_secs(6), 60); // capped
        assert_eq!(backoff_secs(60), 60); // no overflow
    }

    #[test]
    fn execution_report_trade_becomes_fill() {
        let json = r#"{"e":"executionReport","s":"ETHUSDC","S":"BUY","x":"TRADE",
            "l":"0.5","L":"2978.40","n":"0.0","i":12345,"t":99,"T":1000}"#;
        let fill = parse_execution_report(json, "ETHUSDC").expect("fill");
        assert_eq!(fill.side, Side::Buy);
        assert_eq!(fill.size, Decimal::new(5, 1));
        assert_eq!(fill.price, "2978.40".parse().unwrap());
        assert_eq!(fill.order_id, "12345");
        assert_eq!(fill.fill_id, "99");
    }

    #[test]
    fn non_trade_execution_report_is_ignored() {
        let json = r#"{"e":"executionReport","s":"ETHUSDC","S":"BUY","x":"NEW",
            "l":"0","L":"0","i":1,"T":1000}"#;
        assert!(parse_execution_report(json, "ETHUSDC").is_none());
    }

    #[test]
    fn wrong_symbol_report_is_ignored() {
        let json = r#"{"e":"executionReport","s":"BTCUSDC","S":"BUY","x":"TRADE",
            "l":"1","L":"100","i":1,"T":1000}"#;
        assert!(parse_execution_report(json, "ETHUSDC").is_none());
    }

    #[test]
    fn order_status_maps_to_state() {
        assert_eq!(map_order_status("NEW"), OrderState::Ack);
        assert_eq!(map_order_status("PARTIALLY_FILLED"), OrderState::PartiallyFilled);
        assert_eq!(map_order_status("FILLED"), OrderState::Filled);
        assert_eq!(map_order_status("CANCELED"), OrderState::Cancelled);
    }

    #[test]
    fn fmt_decimal_has_no_exponent() {
        assert_eq!(fmt_decimal(Decimal::new(65, 2)), "0.65");
        assert_eq!(fmt_decimal(Decimal::new(297840, 2)), "2978.40".parse::<Decimal>().unwrap().normalize().to_string());
    }
}
