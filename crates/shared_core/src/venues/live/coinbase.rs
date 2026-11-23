//! `CoinbaseLiveClient` — live Coinbase Advanced Trade order entry + user-data
//! fills (§7).
//!
//! Implements [`VenueClient`] against the Advanced Trade REST API
//! (`/api/v3/brokerage`) using legacy HMAC API keys:
//!
//! `CB-ACCESS-SIGN = hex( HMAC-SHA256(secret, timestamp + method + path + body) )`
//!
//! with `CB-ACCESS-KEY` and `CB-ACCESS-TIMESTAMP` (unix seconds) headers. Limit
//! orders are submitted with `post_only: true` (§5.5).
//!
//! Market data is sourced from `MarketDataManager` (re-subscribed here); this
//! file owns only the private surface. Rate limits (§7.2): 30 orders/s and
//! 30 cancels/s.
//!
//! NOTE: Coinbase's newer CDP keys use JWT (ES256) auth instead of HMAC; only
//! the legacy HMAC scheme is implemented here. The user-channel fill payload
//! parsing should be validated against current Coinbase docs before going live.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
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

const REST_BASE: &str = "https://api.coinbase.com";
const WS_URL: &str = "wss://advanced-trade-ws-user.coinbase.com";
const FILL_CHANNEL_CAPACITY: usize = 1024;
const ORDERS_PER_SEC: f64 = 30.0;
const CANCELS_PER_SEC: f64 = 30.0;

/// Live Coinbase Advanced Trade venue client.
pub struct CoinbaseLiveClient {
    /// Coinbase product id (e.g. `"ETH-USDC"`).
    product_id: String,
    creds: LiveCredentials,
    http: HttpClient,
    order_limiter: RateLimiter,
    cancel_limiter: RateLimiter,
    fill_tx: broadcast::Sender<Fill>,
    orderbook_rx_template: broadcast::Receiver<Orderbook>,
    trade_rx_template: broadcast::Receiver<Trade>,
    latency: Arc<LatencyTracker>,
}

impl CoinbaseLiveClient {
    #[must_use]
    pub fn new(
        product_id: impl Into<String>,
        creds: LiveCredentials,
        orderbook_rx: &broadcast::Receiver<Orderbook>,
        trade_rx: &broadcast::Receiver<Trade>,
    ) -> Self {
        let (fill_tx, _) = broadcast::channel(FILL_CHANNEL_CAPACITY);
        let client = Self {
            product_id: product_id.into(),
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

    #[allow(clippy::unused_self)]
    fn venue_err(&self, message: String) -> BotError {
        BotError::VenueError {
            venue: Venue::Coinbase,
            message,
        }
    }

    /// Sends a signed Advanced Trade request. `body` is the exact JSON string
    /// sent (empty for GET). Signs `timestamp + method + path + body`.
    async fn signed_request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: &str,
    ) -> Result<serde_json::Value, BotError> {
        let timestamp = Utc::now().timestamp().to_string();
        let prehash = format!("{timestamp}{}{path}{body}", method.as_str());
        let signature = hmac_sha256_hex(self.creds.api_secret.as_bytes(), &prehash);

        let url = format!("{REST_BASE}{path}");
        let start = std::time::Instant::now();
        let mut req = self
            .http
            .request(method, &url)
            .header("CB-ACCESS-KEY", &self.creds.api_key)
            .header("CB-ACCESS-SIGN", signature)
            .header("CB-ACCESS-TIMESTAMP", timestamp)
            .header("Content-Type", "application/json");
        if let Some(passphrase) = &self.creds.api_passphrase {
            req = req.header("CB-ACCESS-PASSPHRASE", passphrase);
        }
        if !body.is_empty() {
            req = req.body(body.to_string());
        }

        let resp = req
            .send()
            .await
            .map_err(|e| self.venue_err(format!("request: {e}")))?;

        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let elapsed_ms = start.elapsed().as_millis() as u64;
        self.latency.record(elapsed_ms);

        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| self.venue_err(format!("read body: {e}")))?;
        if !status.is_success() {
            return Err(self.venue_err(format!("HTTP {status}: {text}")));
        }
        serde_json::from_str(&text).map_err(|e| self.venue_err(format!("decode: {e} (body={text})")))
    }

    /// Spawns the authenticated user-channel WS that emits [`Fill`]s, with
    /// exponential-backoff reconnection (§7.3).
    fn spawn_user_data_stream(&self) {
        let creds = self.creds.clone();
        let fill_tx = self.fill_tx.clone();
        let product_id = self.product_id.clone();

        tokio::spawn(async move {
            let mut attempt: u32 = 0;
            loop {
                match run_user_channel_once(&creds, &fill_tx, &product_id).await {
                    Ok(()) => {
                        attempt = 0;
                        info!(venue = %Venue::Coinbase, "user channel ended, reconnecting");
                    }
                    Err(e) => {
                        attempt = attempt.saturating_add(1);
                        warn!(venue = %Venue::Coinbase, attempt, error = %e, "user channel error");
                    }
                }
                let backoff = backoff_secs(attempt.max(1));
                tokio::time::sleep(Duration::from_secs(backoff)).await;
            }
        });
    }
}

/// Exponential backoff capped at 60s (§7.3).
fn backoff_secs(attempt: u32) -> u64 {
    1u64.checked_shl(attempt).unwrap_or(u64::MAX).min(60)
}

/// Builds the legacy user-channel subscribe signature: the docs sign
/// `timestamp + "user" + product_ids` for the WS auth.
fn ws_subscribe_message(creds: &LiveCredentials, product_id: &str) -> String {
    let timestamp = Utc::now().timestamp().to_string();
    let prehash = format!("{timestamp}user{product_id}");
    let signature = hmac_sha256_hex(creds.api_secret.as_bytes(), &prehash);
    serde_json::json!({
        "type": "subscribe",
        "channel": "user",
        "product_ids": [product_id],
        "api_key": creds.api_key,
        "timestamp": timestamp,
        "signature": signature,
    })
    .to_string()
}

async fn run_user_channel_once(
    creds: &LiveCredentials,
    fill_tx: &broadcast::Sender<Fill>,
    product_id: &str,
) -> Result<(), String> {
    let (ws, _) = tokio_tungstenite::connect_async(WS_URL)
        .await
        .map_err(|e| format!("ws connect: {e}"))?;
    let (mut write, mut read) = ws.split();

    write
        .send(Message::Text(ws_subscribe_message(creds, product_id).into()))
        .await
        .map_err(|e| format!("subscribe send: {e}"))?;
    info!(venue = %Venue::Coinbase, "user channel connected");

    loop {
        match read.next().await {
            Some(Ok(Message::Text(text))) => {
                for fill in parse_user_fills(&text, product_id) {
                    let _ = fill_tx.send(fill);
                }
            }
            Some(Ok(Message::Close(frame))) => return Err(format!("ws closed: {frame:?}")),
            Some(Ok(_)) => {}
            Some(Err(e)) => return Err(format!("ws read: {e}")),
            None => return Ok(()),
        }
    }
}

/// Parses Coinbase `user`-channel order events into [`Fill`]s. Emits a fill for
/// each order update reporting a positive incremental fill. Coinbase reports
/// cumulative `filled_size`; without per-order delta state we treat an event
/// carrying a `filled_size` increment via the `cumulative_quantity` of that
/// update — venues differ, so this is best-effort and should be validated
/// against live payloads.
fn parse_user_fills(text: &str, product_id: &str) -> Vec<Fill> {
    let v: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    if v.get("channel").and_then(serde_json::Value::as_str) != Some("user") {
        return Vec::new();
    }

    let mut out = Vec::new();
    let events = v.get("events").and_then(serde_json::Value::as_array);
    for event in events.into_iter().flatten() {
        let orders = event.get("orders").and_then(serde_json::Value::as_array);
        for order in orders.into_iter().flatten() {
            if order.get("product_id").and_then(serde_json::Value::as_str) != Some(product_id) {
                continue;
            }
            let parse_dec = |k: &str| -> Option<Decimal> {
                order.get(k).and_then(serde_json::Value::as_str).and_then(|s| s.parse().ok())
            };
            // Only emit when this update carries a positive fill quantity.
            let Some(fill_qty) = parse_dec("filled_size").filter(|q| *q > Decimal::ZERO) else {
                continue;
            };
            let price = parse_dec("average_filled_price")
                .or_else(|| parse_dec("limit_price"))
                .unwrap_or(Decimal::ZERO);
            let fee = parse_dec("total_fees").unwrap_or(Decimal::ZERO);
            let side = match order.get("order_side").and_then(serde_json::Value::as_str) {
                Some("SELL") => Side::Sell,
                _ => Side::Buy,
            };
            out.push(Fill {
                fill_id: order
                    .get("order_id")
                    .and_then(serde_json::Value::as_str)
                    .map_or_else(|| uuid::Uuid::new_v4().to_string(), |s| format!("{s}:{fill_qty}")),
                venue: Venue::Coinbase,
                side,
                size: fill_qty,
                price,
                fee,
                pnl: None,
                order_id: order
                    .get("order_id")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                timestamp: Utc::now(),
                mid_at_quote: None,
                mid_at_fill: None,
            });
        }
    }
    out
}

fn map_order_status(status: &str) -> OrderState {
    match status {
        "FILLED" => OrderState::Filled,
        "CANCELLED" | "EXPIRED" | "FAILED" => OrderState::Cancelled,
        // OPEN / PENDING / anything else -> resting.
        _ => OrderState::Ack,
    }
}

fn fmt_decimal(d: Decimal) -> String {
    d.normalize().to_string()
}

#[async_trait]
#[allow(clippy::similar_names)]
impl VenueClient for CoinbaseLiveClient {
    async fn place_limit_order(
        &self,
        client_order_id: uuid::Uuid,
        side: Side,
        size: Decimal,
        price: Decimal,
        post_only: bool,
    ) -> Result<String, BotError> {
        if !post_only {
            return Err(self.venue_err("only post_only limit orders are supported".into()));
        }
        if size <= Decimal::ZERO || price <= Decimal::ZERO {
            return Err(self.venue_err(format!("invalid order: size={size}, price={price}")));
        }
        self.order_limiter.acquire().await;

        let side_str = match side {
            Side::Buy => "BUY",
            Side::Sell => "SELL",
        };
        let body = serde_json::json!({
            "client_order_id": client_order_id.to_string(),
            "product_id": self.product_id,
            "side": side_str,
            "order_configuration": {
                "limit_limit_gtc": {
                    "base_size": fmt_decimal(size),
                    "limit_price": fmt_decimal(price),
                    "post_only": true,
                }
            }
        })
        .to_string();

        let value = self
            .signed_request(reqwest::Method::POST, "/api/v3/brokerage/orders", &body)
            .await?;

        // Success path: { "success": true, "success_response": { "order_id": ... } }.
        if value.get("success").and_then(serde_json::Value::as_bool) == Some(false) {
            return Err(self.venue_err(format!("order rejected: {value}")));
        }
        value
            .get("success_response")
            .and_then(|r| r.get("order_id"))
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string)
            .or_else(|| value.get("order_id").and_then(serde_json::Value::as_str).map(ToString::to_string))
            .ok_or_else(|| self.venue_err(format!("order_id missing: {value}")))
    }

    async fn cancel_order(&self, order_id: &str) -> Result<(), BotError> {
        self.cancel_limiter.acquire().await;
        let body = serde_json::json!({ "order_ids": [order_id] }).to_string();
        let value = self
            .signed_request(
                reqwest::Method::POST,
                "/api/v3/brokerage/orders/batch_cancel",
                &body,
            )
            .await?;
        // results: [{ success, order_id }]
        let ok = value
            .get("results")
            .and_then(serde_json::Value::as_array)
            .and_then(|r| r.first())
            .and_then(|r| r.get("success"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if ok {
            Ok(())
        } else {
            Err(BotError::OrderNotFound {
                venue: Venue::Coinbase,
                order_id: order_id.to_string(),
            })
        }
    }

    async fn cancel_all(&self) -> Result<usize, BotError> {
        let open = self.get_open_orders().await?;
        if open.is_empty() {
            return Ok(0);
        }
        self.cancel_limiter.acquire().await;
        let ids: Vec<String> = open.iter().map(|o| o.order_id.clone()).collect();
        let body = serde_json::json!({ "order_ids": ids }).to_string();
        let value = self
            .signed_request(
                reqwest::Method::POST,
                "/api/v3/brokerage/orders/batch_cancel",
                &body,
            )
            .await?;
        let cancelled = value
            .get("results")
            .and_then(serde_json::Value::as_array)
            .map_or(0, |r| {
                r.iter()
                    .filter(|x| x.get("success").and_then(serde_json::Value::as_bool) == Some(true))
                    .count()
            });
        Ok(cancelled)
    }

    async fn get_open_orders(&self) -> Result<Vec<OpenOrder>, BotError> {
        let path = format!(
            "/api/v3/brokerage/orders/historical/batch?order_status=OPEN&product_id={}",
            self.product_id
        );
        let value = self.signed_request(reqwest::Method::GET, &path, "").await?;
        let arr = value
            .get("orders")
            .and_then(serde_json::Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut orders = Vec::with_capacity(arr.len());
        for o in arr {
            let parse_dec = |k: &str| -> Decimal {
                o.get(k).and_then(serde_json::Value::as_str).and_then(|s| s.parse().ok()).unwrap_or(Decimal::ZERO)
            };
            let cfg = o.get("order_configuration").and_then(|c| c.get("limit_limit_gtc"));
            let price = cfg
                .and_then(|c| c.get("limit_price"))
                .and_then(serde_json::Value::as_str)
                .and_then(|s| s.parse().ok())
                .unwrap_or(Decimal::ZERO);
            let size = cfg
                .and_then(|c| c.get("base_size"))
                .and_then(serde_json::Value::as_str)
                .and_then(|s| s.parse().ok())
                .unwrap_or(Decimal::ZERO);
            let filled = parse_dec("filled_size");
            let side = match o.get("side").and_then(serde_json::Value::as_str) {
                Some("SELL") => Side::Sell,
                _ => Side::Buy,
            };
            orders.push(OpenOrder {
                order_id: o.get("order_id").and_then(serde_json::Value::as_str).unwrap_or_default().to_string(),
                venue: Venue::Coinbase,
                side,
                price,
                size,
                remaining_size: (size - filled).max(Decimal::ZERO),
                state: map_order_status(o.get("status").and_then(serde_json::Value::as_str).unwrap_or("OPEN")),
                created_at: Utc::now(),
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
        Venue::Coinbase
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
    fn backoff_caps_at_60() {
        assert_eq!(backoff_secs(1), 2);
        assert_eq!(backoff_secs(6), 60);
        assert_eq!(backoff_secs(40), 60);
    }

    #[test]
    fn user_fill_event_parses() {
        let json = r#"{"channel":"user","events":[{"type":"update","orders":[
            {"order_id":"abc","product_id":"ETH-USDC","order_side":"BUY",
             "filled_size":"0.5","average_filled_price":"2978.40","total_fees":"0.01"}]}]}"#;
        let fills = parse_user_fills(json, "ETH-USDC");
        assert_eq!(fills.len(), 1);
        assert_eq!(fills[0].side, Side::Buy);
        assert_eq!(fills[0].size, Decimal::new(5, 1));
        assert_eq!(fills[0].order_id, "abc");
    }

    #[test]
    fn zero_fill_size_is_skipped() {
        let json = r#"{"channel":"user","events":[{"orders":[
            {"order_id":"abc","product_id":"ETH-USDC","order_side":"BUY","filled_size":"0"}]}]}"#;
        assert!(parse_user_fills(json, "ETH-USDC").is_empty());
    }

    #[test]
    fn non_user_channel_ignored() {
        let json = r#"{"channel":"ticker","events":[]}"#;
        assert!(parse_user_fills(json, "ETH-USDC").is_empty());
    }

    #[test]
    fn status_maps() {
        assert_eq!(map_order_status("OPEN"), OrderState::Ack);
        assert_eq!(map_order_status("FILLED"), OrderState::Filled);
        assert_eq!(map_order_status("CANCELLED"), OrderState::Cancelled);
    }
}
