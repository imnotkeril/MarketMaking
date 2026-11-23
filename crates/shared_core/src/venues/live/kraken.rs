//! `KrakenLiveClient` — live Kraken Spot order entry + execution fills (§7).
//!
//! Implements [`VenueClient`] against the Kraken REST private API (signed with
//! [`super::signing::kraken_signature`]) and the authenticated Kraken
//! WebSocket v2 `executions` channel for fills.
//!
//! Order entry uses `ordertype=limit` with `oflags=post` (post-only, §5.5).
//! Rate limits (§7.2): 1 order/s and 1 cancel/s. The private API requires a
//! strictly-increasing `nonce`, supplied here by a monotonic counter seeded
//! from the wall clock.
//!
//! Market data is sourced from `MarketDataManager` (re-subscribed here); this
//! file owns only the private surface. The v2 `executions` payload parsing
//! should be validated against current Kraken docs before going live.

use std::sync::atomic::{AtomicU64, Ordering};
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
use super::signing::kraken_signature;
use super::{LatencyTracker, LiveCredentials};

const REST_BASE: &str = "https://api.kraken.com";
const WS_URL: &str = "wss://ws-auth.kraken.com/v2";
const FILL_CHANNEL_CAPACITY: usize = 1024;
const ORDERS_PER_SEC: f64 = 1.0;
const CANCELS_PER_SEC: f64 = 1.0;

/// Live Kraken Spot venue client.
pub struct KrakenLiveClient {
    /// REST pair, slash-free (e.g. `"ETHUSDC"`).
    rest_pair: String,
    creds: LiveCredentials,
    http: HttpClient,
    order_limiter: RateLimiter,
    cancel_limiter: RateLimiter,
    fill_tx: broadcast::Sender<Fill>,
    orderbook_rx_template: broadcast::Receiver<Orderbook>,
    trade_rx_template: broadcast::Receiver<Trade>,
    latency: Arc<LatencyTracker>,
    /// Monotonic nonce source shared across all signed requests.
    nonce: Arc<AtomicU64>,
}

impl KrakenLiveClient {
    /// `symbol` is the slashed pair (e.g. `"ETH/USDC"`); the REST pair is
    /// derived by removing the slash.
    #[must_use]
    pub fn new(
        symbol: impl Into<String>,
        creds: LiveCredentials,
        orderbook_rx: &broadcast::Receiver<Orderbook>,
        trade_rx: &broadcast::Receiver<Trade>,
    ) -> Self {
        // Kraken's v2 `executions` channel is account-wide (no per-symbol
        // subscription), so only the REST pair is retained.
        let rest_pair = symbol.into().replace('/', "");
        let (fill_tx, _) = broadcast::channel(FILL_CHANNEL_CAPACITY);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let seed = Utc::now().timestamp_millis() as u64;

        let client = Self {
            rest_pair,
            creds,
            http: HttpClient::new(),
            order_limiter: RateLimiter::per_second(ORDERS_PER_SEC),
            cancel_limiter: RateLimiter::per_second(CANCELS_PER_SEC),
            fill_tx,
            orderbook_rx_template: orderbook_rx.resubscribe(),
            trade_rx_template: trade_rx.resubscribe(),
            latency: Arc::new(LatencyTracker::default()),
            nonce: Arc::new(AtomicU64::new(seed)),
        };
        client.spawn_user_data_stream();
        client
    }

    #[allow(clippy::unused_self)]
    fn venue_err(&self, message: String) -> BotError {
        BotError::VenueError {
            venue: Venue::Kraken,
            message,
        }
    }

    /// Returns a strictly-increasing nonce.
    fn next_nonce(&self) -> u64 {
        self.nonce.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Signs and sends a private POST. `extra_params` are URL-encoded
    /// `key=value` pairs (without the leading `nonce=`). Returns the parsed
    /// `result` object, or [`BotError::VenueError`] on transport / API error.
    async fn private_post(
        &self,
        path: &str,
        extra_params: &str,
    ) -> Result<serde_json::Value, BotError> {
        let nonce = self.next_nonce().to_string();
        let body = if extra_params.is_empty() {
            format!("nonce={nonce}")
        } else {
            format!("nonce={nonce}&{extra_params}")
        };
        let signature = kraken_signature(path, &nonce, &body, &self.creds.api_secret)
            .map_err(|e| self.venue_err(e))?;

        let start = std::time::Instant::now();
        let resp = self
            .http
            .post(format!("{REST_BASE}{path}"))
            .header("API-Key", &self.creds.api_key)
            .header("API-Sign", signature)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(|e| self.venue_err(format!("request: {e}")))?;

        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let elapsed_ms = start.elapsed().as_millis() as u64;
        self.latency.record(elapsed_ms);

        let text = resp
            .text()
            .await
            .map_err(|e| self.venue_err(format!("read body: {e}")))?;
        let value: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| self.venue_err(format!("decode: {e} (body={text})")))?;

        // Kraken returns 200 with an `error` array; a non-empty array is the
        // real error signal.
        if let Some(errors) = value.get("error").and_then(serde_json::Value::as_array) {
            if !errors.is_empty() {
                return Err(self.venue_err(format!("kraken error: {errors:?}")));
            }
        }
        Ok(value.get("result").cloned().unwrap_or(serde_json::Value::Null))
    }

    fn spawn_user_data_stream(&self) {
        let creds = self.creds.clone();
        let http = self.http.clone();
        let fill_tx = self.fill_tx.clone();
        let nonce = Arc::clone(&self.nonce);

        tokio::spawn(async move {
            let mut attempt: u32 = 0;
            loop {
                match run_executions_once(&http, &creds, &nonce, &fill_tx).await {
                    Ok(()) => {
                        attempt = 0;
                        info!(venue = %Venue::Kraken, "executions stream ended, reconnecting");
                    }
                    Err(e) => {
                        attempt = attempt.saturating_add(1);
                        warn!(venue = %Venue::Kraken, attempt, error = %e, "executions stream error");
                    }
                }
                let backoff = backoff_secs(attempt.max(1));
                tokio::time::sleep(Duration::from_secs(backoff)).await;
            }
        });
    }
}

fn backoff_secs(attempt: u32) -> u64 {
    1u64.checked_shl(attempt).unwrap_or(u64::MAX).min(60)
}

/// Fetches a WS token via REST, then opens the v2 `executions` channel and
/// pumps fills. Token fetch is inlined (rather than using the client method) so
/// this free function stays self-contained for the spawned task.
async fn run_executions_once(
    http: &HttpClient,
    creds: &LiveCredentials,
    nonce: &Arc<AtomicU64>,
    fill_tx: &broadcast::Sender<Fill>,
) -> Result<(), String> {
    let token = fetch_ws_token(http, creds, nonce).await?;

    let (ws, _) = tokio_tungstenite::connect_async(WS_URL)
        .await
        .map_err(|e| format!("ws connect: {e}"))?;
    let (mut write, mut read) = ws.split();

    let subscribe = serde_json::json!({
        "method": "subscribe",
        "params": { "channel": "executions", "token": token, "snap_orders": false }
    })
    .to_string();
    write
        .send(Message::Text(subscribe.into()))
        .await
        .map_err(|e| format!("subscribe send: {e}"))?;
    info!(venue = %Venue::Kraken, "executions stream connected");

    loop {
        match read.next().await {
            Some(Ok(Message::Text(text))) => {
                for fill in parse_executions(&text) {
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

async fn fetch_ws_token(
    http: &HttpClient,
    creds: &LiveCredentials,
    nonce: &Arc<AtomicU64>,
) -> Result<String, String> {
    let path = "/0/private/GetWebSocketsToken";
    let n = (nonce.fetch_add(1, Ordering::SeqCst) + 1).to_string();
    let body = format!("nonce={n}");
    let signature = kraken_signature(path, &n, &body, &creds.api_secret)?;
    let resp = http
        .post(format!("{REST_BASE}{path}"))
        .header("API-Key", &creds.api_key)
        .header("API-Sign", signature)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|e| format!("token request: {e}"))?;
    let value: serde_json::Value = resp.json().await.map_err(|e| format!("token decode: {e}"))?;
    value
        .get("result")
        .and_then(|r| r.get("token"))
        .and_then(serde_json::Value::as_str)
        .map(ToString::to_string)
        .ok_or_else(|| format!("token missing: {value}"))
}

/// Parses Kraken v2 `executions` messages into [`Fill`]s — one per execution
/// with `exec_type == "trade"`.
fn parse_executions(text: &str) -> Vec<Fill> {
    let v: serde_json::Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    if v.get("channel").and_then(serde_json::Value::as_str) != Some("executions") {
        return Vec::new();
    }

    let mut out = Vec::new();
    let data = v.get("data").and_then(serde_json::Value::as_array);
    for exec in data.into_iter().flatten() {
        if exec.get("exec_type").and_then(serde_json::Value::as_str) != Some("trade") {
            continue;
        }
        let num = |k: &str| -> Option<Decimal> {
            exec.get(k).and_then(|val| match val {
                serde_json::Value::String(s) => s.parse().ok(),
                serde_json::Value::Number(n) => n.to_string().parse().ok(),
                _ => None,
            })
        };
        let Some(qty) = num("last_qty").filter(|q| *q > Decimal::ZERO) else {
            continue;
        };
        let price = num("last_price").unwrap_or(Decimal::ZERO);
        let fee = num("fee_usd_equiv").or_else(|| num("fees")).unwrap_or(Decimal::ZERO);
        let side = match exec.get("side").and_then(serde_json::Value::as_str) {
            Some("sell") => Side::Sell,
            _ => Side::Buy,
        };
        let order_id = exec
            .get("order_id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string();
        out.push(Fill {
            fill_id: exec
                .get("exec_id")
                .and_then(serde_json::Value::as_str)
                .map_or_else(|| uuid::Uuid::new_v4().to_string(), ToString::to_string),
            venue: Venue::Kraken,
            side,
            size: qty,
            price,
            fee,
            pnl: None,
            order_id,
            timestamp: Utc::now(),
            mid_at_quote: None,
            mid_at_fill: None,
        });
    }
    out
}

fn fmt_decimal(d: Decimal) -> String {
    d.normalize().to_string()
}

#[async_trait]
#[allow(clippy::similar_names)]
impl VenueClient for KrakenLiveClient {
    async fn place_limit_order(
        &self,
        client_order_id: uuid::Uuid,
        side: Side,
        size: Decimal,
        price: Decimal,
        post_only: bool,
    ) -> Result<String, BotError> {
        if !post_only {
            return Err(self.venue_err("only post_only (oflags=post) orders are supported".into()));
        }
        if size <= Decimal::ZERO || price <= Decimal::ZERO {
            return Err(self.venue_err(format!("invalid order: size={size}, price={price}")));
        }
        self.order_limiter.acquire().await;

        let side_str = match side {
            Side::Buy => "buy",
            Side::Sell => "sell",
        };
        let params = format!(
            "pair={}&type={}&ordertype=limit&price={}&volume={}&oflags=post&cl_ord_id={}",
            self.rest_pair,
            side_str,
            fmt_decimal(price),
            fmt_decimal(size),
            client_order_id,
        );
        let result = self.private_post("/0/private/AddOrder", &params).await?;

        // result.txid is an array of order ids.
        result
            .get("txid")
            .and_then(serde_json::Value::as_array)
            .and_then(|a| a.first())
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string)
            .ok_or_else(|| self.venue_err(format!("txid missing: {result}")))
    }

    async fn cancel_order(&self, order_id: &str) -> Result<(), BotError> {
        self.cancel_limiter.acquire().await;
        let params = format!("txid={order_id}");
        let result = self.private_post("/0/private/CancelOrder", &params).await?;
        let count = result.get("count").and_then(serde_json::Value::as_u64).unwrap_or(0);
        if count > 0 {
            Ok(())
        } else {
            Err(BotError::OrderNotFound {
                venue: Venue::Kraken,
                order_id: order_id.to_string(),
            })
        }
    }

    async fn cancel_all(&self) -> Result<usize, BotError> {
        self.cancel_limiter.acquire().await;
        let result = self.private_post("/0/private/CancelAll", "").await?;
        #[allow(clippy::cast_possible_truncation)]
        let count = result.get("count").and_then(serde_json::Value::as_u64).unwrap_or(0) as usize;
        Ok(count)
    }

    async fn get_open_orders(&self) -> Result<Vec<OpenOrder>, BotError> {
        let result = self.private_post("/0/private/OpenOrders", "").await?;
        let open = result.get("open").and_then(serde_json::Value::as_object);
        let mut orders = Vec::new();
        for (txid, o) in open.into_iter().flatten() {
            let descr = o.get("descr");
            let price = descr
                .and_then(|d| d.get("price"))
                .and_then(serde_json::Value::as_str)
                .and_then(|s| s.parse().ok())
                .unwrap_or(Decimal::ZERO);
            let side = match descr.and_then(|d| d.get("type")).and_then(serde_json::Value::as_str) {
                Some("sell") => Side::Sell,
                _ => Side::Buy,
            };
            let vol: Decimal = o.get("vol").and_then(serde_json::Value::as_str).and_then(|s| s.parse().ok()).unwrap_or(Decimal::ZERO);
            let vol_exec: Decimal = o.get("vol_exec").and_then(serde_json::Value::as_str).and_then(|s| s.parse().ok()).unwrap_or(Decimal::ZERO);
            let state = match o.get("status").and_then(serde_json::Value::as_str) {
                Some("closed") => OrderState::Filled,
                Some("canceled" | "expired") => OrderState::Cancelled,
                _ => OrderState::Ack,
            };
            orders.push(OpenOrder {
                order_id: txid.clone(),
                venue: Venue::Kraken,
                side,
                price,
                size: vol,
                remaining_size: (vol - vol_exec).max(Decimal::ZERO),
                state,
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
        Venue::Kraken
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
    fn backoff_caps() {
        assert_eq!(backoff_secs(1), 2);
        assert_eq!(backoff_secs(6), 60);
    }

    #[test]
    fn executions_trade_parses() {
        let json = r#"{"channel":"executions","type":"update","data":[
            {"exec_type":"trade","order_id":"OABC","side":"buy","last_qty":"0.5",
             "last_price":"2978.40","fee_usd_equiv":"0.01","exec_id":"E1"}]}"#;
        let fills = parse_executions(json);
        assert_eq!(fills.len(), 1);
        assert_eq!(fills[0].side, Side::Buy);
        assert_eq!(fills[0].size, Decimal::new(5, 1));
        assert_eq!(fills[0].order_id, "OABC");
        assert_eq!(fills[0].fill_id, "E1");
    }

    #[test]
    fn non_trade_exec_skipped() {
        let json = r#"{"channel":"executions","data":[{"exec_type":"new","order_id":"O1"}]}"#;
        assert!(parse_executions(json).is_empty());
    }

    #[test]
    fn non_executions_channel_ignored() {
        let json = r#"{"channel":"book","data":[]}"#;
        assert!(parse_executions(json).is_empty());
    }
}
