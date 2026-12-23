//! Kraken WebSocket v2 market data feed (§5.1, §7).
//!
//! Subscribes to the public WS v2 feed (`wss://ws.kraken.com/v2`) `trade`
//! and `book` channels for `ETH/USDC`, publishes [`Orderbook`]/[`Trade`]
//! onto the bus, and reconnects with exponential backoff (§7.3) on any
//! error.
//!
//! The `book` channel sends a `snapshot` message first (full top-N book)
//! then `update` messages (deltas: `(price, qty)` pairs where `qty == 0`
//! removes the level).

use std::time::Duration;

use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use shared_core::types::{Level, Orderbook, Side, Trade, Venue};
use tokio::time::{timeout_at, Instant};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, warn};

use super::{alert_on_reconnect_attempt, backoff_delay, connect_ws, CONNECT_TIMEOUT};
use crate::bus::Bus;
use crate::config::ReconnectConfig;

/// No book for this long ends the session. A quiet Kraken book sends nothing but `heartbeat`, and its books are the
/// thinnest of the three venues, so it gets twice the time of the others.
const STALE_AFTER: Duration = Duration::from_secs(60);
const WS_URL: &str = "wss://ws.kraken.com/v2";

/// Runs the Kraken market data feed task until `bus.is_shutdown()`.
///
/// `symbol` is the Kraken-native symbol (e.g. `"ETH/USDC"`).
pub async fn run(bus: Bus, symbol: String, depth: usize, reconnect_cfg: ReconnectConfig) {
    run_at(bus, symbol, depth, reconnect_cfg, WS_URL, CONNECT_TIMEOUT, STALE_AFTER).await;
}

/// [`run`] against the given venue.
async fn run_at(
    bus: Bus,
    symbol: String,
    depth: usize,
    reconnect_cfg: ReconnectConfig,
    ws_url: &str,
    connect_timeout: Duration,
    stale_after: Duration,
) {
    let mut attempt: u32 = 0;

    loop {
        if bus.is_shutdown() {
            return;
        }

        let mut book = Orderbook {
            venue: Venue::Kraken,
            bids: vec![],
            asks: vec![],
            timestamp: Utc::now(),
            sequence: 0,
        };
        let outcome = run_once(&bus, ws_url, &symbol, depth, &mut book, connect_timeout, stale_after).await;
        // Only disconnects in a row count towards "down": a delta on the snapshot was delivered.
        if book.sequence >= 2 {
            attempt = 0;
        }
        match outcome {
            Ok(()) => {
                attempt = 0;
                info!(venue = %Venue::Kraken, "stream ended, reconnecting");
            }
            Err(err) => {
                attempt = attempt.saturating_add(1);
                warn!(venue = %Venue::Kraken, attempt, error = %err, "feed error, reconnecting");
                alert_on_reconnect_attempt(&bus, Venue::Kraken, attempt, &reconnect_cfg, &err);
            }
        }

        if bus.is_shutdown() {
            return;
        }
        let delay = backoff_delay(attempt.max(1), &reconnect_cfg);
        tokio::time::sleep(delay).await;
    }
}

async fn run_once(
    bus: &Bus,
    ws_url: &str,
    symbol: &str,
    depth: usize,
    book: &mut Orderbook,
    connect_timeout: Duration,
    stale_after: Duration,
) -> Result<(), String> {
    let ws_stream = connect_ws(ws_url, connect_timeout).await?;
    info!(venue = %Venue::Kraken, %symbol, "connected");

    let (mut write, mut read) = ws_stream.split();

    let subscribe_trade = SubscribeMessage {
        method: "subscribe",
        params: SubscribeParams {
            channel: "trade",
            symbol: vec![symbol.to_string()],
            depth: None,
        },
    };
    let subscribe_book = SubscribeMessage {
        method: "subscribe",
        params: SubscribeParams {
            channel: "book",
            symbol: vec![symbol.to_string()],
            depth: Some(depth_to_kraken_depth(depth)),
        },
    };

    write
        .send(Message::Text(
            serde_json::to_string(&subscribe_trade)
                .map_err(|e| format!("encode subscribe: {e}"))?
                .into(),
        ))
        .await
        .map_err(|e| format!("ws send: {e}"))?;
    write
        .send(Message::Text(
            serde_json::to_string(&subscribe_book)
                .map_err(|e| format!("encode subscribe: {e}"))?
                .into(),
        ))
        .await
        .map_err(|e| format!("ws send: {e}"))?;

    // Only a book moves it: `heartbeat`, trades and pings leave a dead `book` channel unnoticed.
    let mut stale_at = Instant::now() + stale_after;

    while let Some(msg) = timeout_at(stale_at, read.next())
        .await
        .map_err(|_| format!("stale: no book data for {}s", stale_after.as_secs()))?
    {
        if bus.is_shutdown() {
            return Ok(());
        }

        let msg = msg.map_err(|e| format!("ws read: {e}"))?;
        match msg {
            Message::Text(text) => {
                let sequence = book.sequence;
                handle_message(bus, &text, book, depth);
                if book.sequence != sequence {
                    stale_at = Instant::now() + stale_after;
                }
            }
            Message::Ping(_) | Message::Pong(_) | Message::Binary(_) | Message::Frame(_) => {}
            Message::Close(frame) => {
                return Err(format!("ws closed: {frame:?}"));
            }
        }
    }

    Ok(())
}

/// Kraken `book` channel `depth` parameter must be one of 10/25/100/500/1000.
/// Maps our configured depth to the smallest supported value `>= depth`.
fn depth_to_kraken_depth(depth: usize) -> u32 {
    if depth <= 10 {
        10
    } else if depth <= 25 {
        25
    } else if depth <= 100 {
        100
    } else if depth <= 500 {
        500
    } else {
        1000
    }
}

fn handle_message(bus: &Bus, text: &str, book: &mut Orderbook, depth: usize) {
    let envelope: ChannelEnvelope = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            debug!(venue = %Venue::Kraken, error = %e, "failed to parse message");
            return;
        }
    };

    let Some(channel) = envelope.channel.as_deref() else {
        return;
    };

    match channel {
        // The first trade message is a snapshot of past trades, not live prints.
        "trade" if envelope.msg_type.as_deref() != Some("snapshot") => handle_trades(bus, &envelope.data),
        "book" => handle_book(bus, &envelope, book, depth),
        _ => {}
    }
}

fn handle_trades(bus: &Bus, data: &[serde_json::Value]) {
    for item in data {
        let Ok(raw) = serde_json::from_value::<RawTrade>(item.clone()) else {
            continue;
        };
        let side = match raw.side.as_str() {
            "buy" => Side::Buy,
            "sell" => Side::Sell,
            _ => continue,
        };
        let timestamp = raw
            .timestamp
            .parse::<chrono::DateTime<Utc>>()
            .unwrap_or_else(|_| Utc::now());

        let trade = Trade {
            trade_id: raw.trade_id.to_string(),
            venue: Venue::Kraken,
            side,
            size: raw.qty,
            price: raw.price,
            timestamp,
            is_our_fill: false,
        };
        let _ = bus.trade_tx.send(trade);
    }
}

fn handle_book(bus: &Bus, envelope: &ChannelEnvelope, book: &mut Orderbook, depth: usize) {
    let Some(msg_type) = envelope.msg_type.as_deref() else {
        return;
    };

    match msg_type {
        "snapshot" => {
            book.bids.clear();
            book.asks.clear();
            for item in &envelope.data {
                let Ok(raw) = serde_json::from_value::<RawBookSnapshot>(item.clone()) else {
                    continue;
                };
                book.bids = raw.bids.iter().map(|l| Level::new(l.price, l.qty)).collect();
                book.asks = raw.asks.iter().map(|l| Level::new(l.price, l.qty)).collect();
                book.bids.sort_by_key(|l| std::cmp::Reverse(l.price));
                book.asks.sort_by_key(|l| l.price);
                book.bids.truncate(depth);
                book.asks.truncate(depth);
            }
        }
        "update" => {
            for item in &envelope.data {
                let Ok(raw) = serde_json::from_value::<RawBookUpdate>(item.clone()) else {
                    continue;
                };
                apply_book_deltas(book, &raw.bids, &raw.asks, depth);
            }
        }
        _ => return,
    }

    book.timestamp = Utc::now();
    book.sequence = book.sequence.wrapping_add(1);
    let _ = bus.orderbook_tx.send(book.clone());
}

/// Applies `(price, qty)` deltas to `book`: `qty == 0` removes the level,
/// otherwise inserts/replaces it. Re-sorts and truncates to `depth`.
fn apply_book_deltas(book: &mut Orderbook, bid_deltas: &[RawLevel], ask_deltas: &[RawLevel], depth: usize) {
    for delta in bid_deltas {
        book.bids.retain(|lvl| lvl.price != delta.price);
        if !delta.qty.is_zero() {
            book.bids.push(Level::new(delta.price, delta.qty));
        }
    }
    for delta in ask_deltas {
        book.asks.retain(|lvl| lvl.price != delta.price);
        if !delta.qty.is_zero() {
            book.asks.push(Level::new(delta.price, delta.qty));
        }
    }
    book.bids.sort_by_key(|l| std::cmp::Reverse(l.price));
    book.asks.sort_by_key(|l| l.price);
    book.bids.truncate(depth);
    book.asks.truncate(depth);
}

#[derive(Debug, Serialize)]
struct SubscribeMessage {
    method: &'static str,
    params: SubscribeParams,
}

#[derive(Debug, Serialize)]
struct SubscribeParams {
    channel: &'static str,
    symbol: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    depth: Option<u32>,
}

/// Kraken WS v2 channel envelope. `channel`/`type` are absent on
/// connection-status / subscription-ack messages, which we ignore.
#[derive(Debug, Deserialize)]
struct ChannelEnvelope {
    #[serde(default)]
    channel: Option<String>,
    #[serde(default, rename = "type")]
    msg_type: Option<String>,
    #[serde(default)]
    data: Vec<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct RawTrade {
    side: String,
    price: Decimal,
    qty: Decimal,
    trade_id: u64,
    timestamp: String,
}

#[derive(Debug, Deserialize)]
struct RawLevel {
    price: Decimal,
    qty: Decimal,
}

#[derive(Debug, Deserialize)]
struct RawBookSnapshot {
    bids: Vec<RawLevel>,
    asks: Vec<RawLevel>,
}

#[derive(Debug, Deserialize)]
struct RawBookUpdate {
    #[serde(default)]
    bids: Vec<RawLevel>,
    #[serde(default)]
    asks: Vec<RawLevel>,
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use rust_decimal_macros::dec;

    use super::*;
    use crate::market_data::binance::tests::{
        assert_goes_down, assert_goes_down_for, assert_stays_up, closing_venue, deaf_venue, flapping, paced_venue,
        reconnect,
    };

    /// A `book` snapshot and, with `update`, one delta on it.
    fn session_frames(update: bool) -> Vec<String> {
        let frame = |kind: &str, bid_qty: &str| {
            serde_json::json!({
                "channel": "book", "type": kind,
                "data": [{ "bids": [{"price": "100", "qty": bid_qty}], "asks": [{"price": "101", "qty": "1"}] }]
            })
            .to_string()
        };
        let mut frames = vec![frame("snapshot", "1")];
        if update {
            frames.push(frame("update", "2"));
        }
        frames
    }

    #[tokio::test]
    async fn should_not_add_up_disconnects_of_sessions_that_delivered_a_book() {
        let (ws, sessions) = closing_venue(session_frames(true)).await;
        let (bus, _, _) = Bus::new();
        let alerts = bus.alert_tx.subscribe();
        let b = bus.clone();
        let task = tokio::spawn(async move { run_at(b, "ETH/USDC".to_string(), 10, flapping(), &ws, CONNECT_TIMEOUT, STALE_AFTER).await });
        assert_stays_up(&sessions, alerts).await;
        task.abort();
    }

    #[tokio::test]
    async fn should_go_down_when_no_session_gets_past_the_snapshot() {
        let (ws, _) = closing_venue(session_frames(false)).await;
        let (bus, _, _) = Bus::new();
        let alerts = bus.alert_tx.subscribe();
        let (b, cfg) = (bus.clone(), reconnect((0, 0), (5, 10)));
        let task = tokio::spawn(async move { run_at(b, "ETH/USDC".to_string(), 10, cfg, &ws, CONNECT_TIMEOUT, STALE_AFTER).await });
        assert_goes_down(alerts).await;
        task.abort();
    }

    const STALE: Duration = Duration::from_millis(600);

    fn feed(bus: &Bus, ws: String, cfg: ReconnectConfig) -> tokio::task::JoinHandle<()> {
        let bus = bus.clone();
        tokio::spawn(async move { run_at(bus, "ETH/USDC".to_string(), 10, cfg, &ws, STALE, STALE).await })
    }

    #[tokio::test]
    async fn should_end_a_silent_session_and_go_down_when_it_repeats() {
        // Nothing at all, and heartbeats without a single book.
        for frames in [Vec::new(), vec![r#"{"channel":"heartbeat"}"#.to_string(); 100]] {
            let (ws, sessions) = paced_venue(frames, Duration::from_millis(50)).await;
            let (bus, _, _) = Bus::new();
            let alerts = bus.alert_tx.subscribe();
            let task = feed(&bus, ws, reconnect((0, 0), (2, 3)));
            assert_goes_down_for(alerts, "stale").await;
            assert!(sessions.load(std::sync::atomic::Ordering::SeqCst) >= 3);
            task.abort();
        }
    }

    #[tokio::test]
    async fn should_not_cut_a_slow_but_living_stream() {
        let mut frames = session_frames(false);
        frames.extend(vec![session_frames(true).remove(1); 9]);
        let (ws, sessions) = paced_venue(frames, Duration::from_millis(250)).await;
        let (bus, _, _) = Bus::new();
        let mut books = bus.subscribe_orderbook();
        let task = feed(&bus, ws, flapping());
        let mut last = 0;
        while last < 10 {
            let book = tokio::time::timeout(Duration::from_secs(5), books.recv()).await;
            last = book.expect("no book within 5 s").unwrap().sequence;
        }
        assert_eq!(sessions.load(std::sync::atomic::Ordering::SeqCst), 1);
        task.abort();
    }

    #[tokio::test]
    async fn should_give_up_a_connect_that_never_completes() {
        let (bus, _, _) = Bus::new();
        let alerts = bus.alert_tx.subscribe();
        let task = feed(&bus, deaf_venue().await, reconnect((0, 0), (2, 3)));
        assert_goes_down_for(alerts, "connect").await;
        task.abort();
    }

    #[test]
    fn depth_mapping_rounds_up_to_supported_values() {
        assert_eq!(depth_to_kraken_depth(5), 10);
        assert_eq!(depth_to_kraken_depth(10), 10);
        assert_eq!(depth_to_kraken_depth(20), 25);
        assert_eq!(depth_to_kraken_depth(25), 25);
        assert_eq!(depth_to_kraken_depth(50), 100);
        assert_eq!(depth_to_kraken_depth(1000), 1000);
    }

    #[test]
    fn apply_book_deltas_inserts_and_removes() {
        let mut book = Orderbook {
            venue: Venue::Kraken,
            bids: vec![Level::new(dec!(2978.40), dec!(1.5))],
            asks: vec![],
            timestamp: Utc::now(),
            sequence: 0,
        };
        let bid_deltas = vec![
            RawLevel { price: dec!(2978.40), qty: dec!(0) },
            RawLevel { price: dec!(2978.50), qty: dec!(0.5) },
        ];
        apply_book_deltas(&mut book, &bid_deltas, &[], 20);

        assert_eq!(book.bids.len(), 1);
        assert_eq!(book.bids[0].price, dec!(2978.50));
    }

    #[test]
    fn snapshot_parses_bids_and_asks() {
        let json = serde_json::json!({
            "symbol": "ETH/USDC",
            "bids": [{"price": "2978.40", "qty": "1.5"}],
            "asks": [{"price": "2980.10", "qty": "2.0"}]
        });
        let raw: RawBookSnapshot = serde_json::from_value(json).expect("parse snapshot");
        assert_eq!(raw.bids[0].price, dec!(2978.40));
        assert_eq!(raw.asks[0].price, dec!(2980.10));
    }

    #[test]
    fn should_not_publish_snapshot_trades_which_are_history() {
        let (bus, _, _) = Bus::new();
        let mut rx = bus.subscribe_trades();
        let mut book = Orderbook {
            venue: Venue::Kraken,
            bids: vec![],
            asks: vec![],
            timestamp: Utc::now(),
            sequence: 0,
        };
        let msg = |kind: &str| {
            serde_json::json!({
                "channel": "trade", "type": kind,
                "data": [{ "symbol": "ETH/USDC", "side": "buy", "price": "2978.40", "qty": "1.5",
                           "ord_type": "market", "trade_id": 7, "timestamp": "2024-01-01T00:00:00.000000Z" }]
            })
            .to_string()
        };
        handle_message(&bus, &msg("snapshot"), &mut book, 10);
        assert!(rx.try_recv().is_err(), "snapshot trades must be skipped");
        handle_message(&bus, &msg("update"), &mut book, 10);
        assert!(rx.try_recv().is_ok(), "update trades are published");
    }

    #[test]
    fn trade_event_parses() {
        let json = serde_json::json!({
            "symbol": "ETH/USDC",
            "side": "buy",
            "price": "2978.40",
            "qty": "1.5",
            "ord_type": "market",
            "trade_id": 123,
            "timestamp": "2024-01-01T00:00:00.000000Z"
        });
        let raw: RawTrade = serde_json::from_value(json).expect("parse trade");
        assert_eq!(raw.side, "buy");
        assert_eq!(raw.price, dec!(2978.40));
    }
}
