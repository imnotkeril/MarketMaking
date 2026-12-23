//! Coinbase Advanced Trade market data feed (§5.1, §7).
//!
//! Subscribes to the public WS feed (`wss://advanced-trade-ws.coinbase.com`)
//! `market_trades` + `level2` channels for `ETH-USDC`, publishes
//! [`Orderbook`]/[`Trade`] onto the bus, and reconnects with exponential
//! backoff (§7.3) on any error.
//!
//! The `level2` channel sends a `snapshot` message first (full book) then
//! `update` messages (deltas), which are applied via
//! [`crate::market_data::orderbook_store`]'s delta-application logic
//! (re-implemented locally here against the in-flight [`Orderbook`] since
//! this task owns its own book state, not the shared [`super::OrderbookStore`]).
//!
//! `level2` deltas cover the FULL book, so the local book keeps every level
//! and only the published copy is cut to `depth`: cutting the local book drops
//! levels Coinbase never re-sends, and in a fast move the top of book drifts
//! from the real market (2026-11-23: ETH book 60 bps off its own trades for
//! minutes). Every envelope carries a per-connection `sequence_num`; a gap or
//! a crossed book ends the connection so the reconnect re-snapshots.

use std::collections::BTreeMap;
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

/// No book for this long ends the session. `level2` sends only changes, on a traded pair many a second, and Coinbase
/// itself drops a channel without updates after 60-90 s.
const STALE_AFTER: Duration = Duration::from_secs(30);
const WS_URL: &str = "wss://advanced-trade-ws.coinbase.com";

/// Runs the Coinbase market data feed task until `bus.is_shutdown()`.
///
/// `product_id` is the Coinbase-native symbol (e.g. `"ETH-USDC"`).
pub async fn run(bus: Bus, product_id: String, depth: usize, reconnect_cfg: ReconnectConfig) {
    run_at(bus, product_id, depth, reconnect_cfg, WS_URL, CONNECT_TIMEOUT, STALE_AFTER).await;
}

/// [`run`] against the given venue.
async fn run_at(
    bus: Bus,
    product_id: String,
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

        let mut state = FeedState::default();
        let outcome = run_once(&bus, ws_url, &product_id, depth, &mut state, connect_timeout, stale_after).await;
        // Only disconnects in a row count towards "down": a delta on the snapshot was delivered.
        if state.published >= 2 {
            attempt = 0;
        }
        match outcome {
            Ok(()) => {
                attempt = 0;
                info!(venue = %Venue::Coinbase, "stream ended, reconnecting");
            }
            Err(err) => {
                attempt = attempt.saturating_add(1);
                warn!(venue = %Venue::Coinbase, attempt, error = %err, "feed error, reconnecting");
                alert_on_reconnect_attempt(&bus, Venue::Coinbase, attempt, &reconnect_cfg, &err);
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
    product_id: &str,
    depth: usize,
    state: &mut FeedState,
    connect_timeout: Duration,
    stale_after: Duration,
) -> Result<(), String> {
    let ws_stream = connect_ws(ws_url, connect_timeout).await?;
    info!(venue = %Venue::Coinbase, %product_id, "connected");

    let (mut write, mut read) = ws_stream.split();

    let subscribe_trades = SubscribeMessage {
        msg_type: "subscribe",
        product_ids: vec![product_id.to_string()],
        channel: "market_trades",
    };
    let subscribe_level2 = SubscribeMessage {
        msg_type: "subscribe",
        product_ids: vec![product_id.to_string()],
        channel: "level2",
    };

    write
        .send(Message::Text(
            serde_json::to_string(&subscribe_trades)
                .map_err(|e| format!("encode subscribe: {e}"))?
                .into(),
        ))
        .await
        .map_err(|e| format!("ws send: {e}"))?;
    write
        .send(Message::Text(
            serde_json::to_string(&subscribe_level2)
                .map_err(|e| format!("encode subscribe: {e}"))?
                .into(),
        ))
        .await
        .map_err(|e| format!("ws send: {e}"))?;

    // Only a book moves it: heartbeats, trades and pings leave a dead `level2` channel unnoticed.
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
                let published = state.published;
                handle_message(bus, &text, state, depth)?;
                if state.published != published {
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

/// Per-connection feed state: the full local book, the last envelope
/// sequence number and the published-book counter.
#[derive(Debug, Default)]
struct FeedState {
    book: FullBook,
    last_seq: Option<u64>,
    published: u64,
}

/// Full-depth local book (price -> size); only published copies are cut.
#[derive(Debug, Default)]
struct FullBook {
    bids: BTreeMap<Decimal, Decimal>,
    asks: BTreeMap<Decimal, Decimal>,
}

impl FullBook {
    fn clear(&mut self) {
        self.bids.clear();
        self.asks.clear();
    }

    /// `true` when the best bid is at or above the best ask.
    fn is_crossed(&self) -> bool {
        match (self.bids.keys().next_back(), self.asks.keys().next()) {
            (Some(b), Some(a)) => b >= a,
            _ => false,
        }
    }

    /// Top `depth` levels per side as a publishable book.
    fn top(&self, depth: usize, sequence: u64) -> Orderbook {
        Orderbook {
            venue: Venue::Coinbase,
            bids: self.bids.iter().rev().take(depth).map(|(p, q)| Level::new(*p, *q)).collect(),
            asks: self.asks.iter().take(depth).map(|(p, q)| Level::new(*p, *q)).collect(),
            timestamp: Utc::now(),
            sequence,
        }
    }
}

/// Handles one envelope; `Err` (sequence gap, crossed book) makes the caller
/// reconnect and re-snapshot.
fn handle_message(bus: &Bus, text: &str, state: &mut FeedState, depth: usize) -> Result<(), String> {
    let envelope: ChannelEnvelope = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            debug!(venue = %Venue::Coinbase, error = %e, "failed to parse message");
            return Ok(());
        }
    };
    if let Some(seq) = envelope.sequence_num {
        if let Some(prev) = state.last_seq {
            let expected = prev.wrapping_add(1);
            if seq != expected {
                return Err(format!("sequence gap: expected {expected}, got {seq}"));
            }
        }
        state.last_seq = Some(seq);
    }

    match envelope.channel.as_str() {
        "market_trades" => handle_trades(bus, &envelope.events),
        "l2_data" => handle_level2(bus, &envelope.events, state, depth)?,
        _ => {}
    }
    Ok(())
}

fn handle_trades(bus: &Bus, events: &[serde_json::Value]) {
    for event in events {
        // The channel opens with a snapshot of past trades: history, not live prints.
        if event.get("type").and_then(serde_json::Value::as_str) == Some("snapshot") {
            continue;
        }
        let Ok(trades_event) = serde_json::from_value::<TradesEvent>(event.clone()) else {
            continue;
        };
        for raw in trades_event.trades {
            // `side` is the maker's side; Trade.side is the aggressor's.
            let side = match raw.side.as_str() {
                "BUY" => Side::Sell,
                "SELL" => Side::Buy,
                _ => continue,
            };
            let Ok(price) = raw.price.parse::<Decimal>() else { continue };
            let Ok(size) = raw.size.parse::<Decimal>() else { continue };
            let timestamp = raw
                .time
                .parse::<chrono::DateTime<Utc>>()
                .unwrap_or_else(|_| Utc::now());

            let trade = Trade {
                trade_id: raw.trade_id,
                venue: Venue::Coinbase,
                side,
                size,
                price,
                timestamp,
                is_our_fill: false,
            };
            let _ = bus.trade_tx.send(trade);
        }
    }
}

fn handle_level2(bus: &Bus, events: &[serde_json::Value], state: &mut FeedState, depth: usize) -> Result<(), String> {
    for event in events {
        let Ok(l2_event) = serde_json::from_value::<L2Event>(event.clone()) else {
            continue;
        };

        match l2_event.event_type.as_str() {
            "snapshot" => {
                state.book.clear();
                apply_l2_updates(&mut state.book, &l2_event.updates);
            }
            "update" => apply_l2_updates(&mut state.book, &l2_event.updates),
            _ => continue,
        }
        if state.book.is_crossed() {
            return Err("crossed book: best bid >= best ask".to_string());
        }
        state.published = state.published.wrapping_add(1);
        let _ = bus.orderbook_tx.send(state.book.top(depth, state.published));
    }
    Ok(())
}

/// Applies a set of `(side, price_level, new_quantity)` updates to the full
/// book. `new_quantity == 0` removes the level.
fn apply_l2_updates(book: &mut FullBook, updates: &[L2Update]) {
    for upd in updates {
        let Ok(price) = upd.price_level.parse::<Decimal>() else { continue };
        let Ok(size) = upd.new_quantity.parse::<Decimal>() else { continue };

        let side = match upd.side.as_str() {
            "bid" => &mut book.bids,
            "offer" => &mut book.asks,
            _ => continue,
        };

        if size.is_zero() {
            side.remove(&price);
        } else {
            side.insert(price, size);
        }
    }
}

#[derive(Debug, Serialize)]
struct SubscribeMessage {
    #[serde(rename = "type")]
    msg_type: &'static str,
    product_ids: Vec<String>,
    channel: &'static str,
}

/// Top-level Coinbase Advanced Trade WS envelope.
#[derive(Debug, Deserialize)]
struct ChannelEnvelope {
    channel: String,
    #[serde(default)]
    sequence_num: Option<u64>,
    #[serde(default)]
    events: Vec<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct TradesEvent {
    #[serde(default)]
    trades: Vec<RawTrade>,
}

#[derive(Debug, Deserialize)]
struct RawTrade {
    trade_id: String,
    price: String,
    size: String,
    side: String,
    time: String,
}

#[derive(Debug, Deserialize)]
struct L2Event {
    #[serde(rename = "type")]
    event_type: String,
    #[serde(default)]
    updates: Vec<L2Update>,
}

#[derive(Debug, Deserialize)]
struct L2Update {
    side: String,
    price_level: String,
    new_quantity: String,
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

    fn upd(side: &str, price: &str, qty: &str) -> L2Update {
        L2Update { side: side.to_string(), price_level: price.to_string(), new_quantity: qty.to_string() }
    }

    /// An `l2_data` snapshot and, with `update`, one delta on it.
    fn session_frames(update: bool) -> Vec<String> {
        let snap = serde_json::json!([{ "type": "snapshot", "updates": [
            { "side": "bid", "price_level": "100", "new_quantity": "1" },
            { "side": "offer", "price_level": "101", "new_quantity": "1" } ] }]);
        let delta = serde_json::json!([{ "type": "update", "updates": [
            { "side": "bid", "price_level": "100", "new_quantity": "2" } ] }]);
        let mut frames = vec![envelope(0, "l2_data", &snap)];
        if update {
            frames.push(envelope(1, "l2_data", &delta));
        }
        frames
    }

    #[tokio::test]
    async fn should_not_add_up_disconnects_of_sessions_that_delivered_a_book() {
        let (ws, sessions) = closing_venue(session_frames(true)).await;
        let (bus, _, _) = Bus::new();
        let alerts = bus.alert_tx.subscribe();
        let b = bus.clone();
        let task = tokio::spawn(async move { run_at(b, "ETH-USDC".to_string(), 20, flapping(), &ws, CONNECT_TIMEOUT, STALE_AFTER).await });
        assert_stays_up(&sessions, alerts).await;
        task.abort();
    }

    #[tokio::test]
    async fn should_go_down_when_no_session_gets_past_the_snapshot() {
        let (ws, _) = closing_venue(session_frames(false)).await;
        let (bus, _, _) = Bus::new();
        let alerts = bus.alert_tx.subscribe();
        let (b, cfg) = (bus.clone(), reconnect((0, 0), (5, 10)));
        let task = tokio::spawn(async move { run_at(b, "ETH-USDC".to_string(), 20, cfg, &ws, CONNECT_TIMEOUT, STALE_AFTER).await });
        assert_goes_down(alerts).await;
        task.abort();
    }

    const STALE: Duration = Duration::from_millis(600);

    fn feed(bus: &Bus, ws: String, cfg: ReconnectConfig) -> tokio::task::JoinHandle<()> {
        let bus = bus.clone();
        tokio::spawn(async move { run_at(bus, "ETH-USDC".to_string(), 20, cfg, &ws, STALE, STALE).await })
    }

    #[tokio::test]
    async fn should_end_a_silent_session_and_go_down_when_it_repeats() {
        let none = serde_json::json!([]);
        // Nothing at all, and heartbeats and trades without a single book.
        let chatter = (0..100)
            .map(|seq| envelope(seq, if seq % 2 == 0 { "heartbeats" } else { "market_trades" }, &none))
            .collect();
        for frames in [Vec::new(), chatter] {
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
        frames.extend((1..10).map(|seq| {
            let delta = serde_json::json!([{ "type": "update", "updates": [
                { "side": "bid", "price_level": "100", "new_quantity": "2" } ] }]);
            envelope(seq, "l2_data", &delta)
        }));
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
    fn apply_l2_updates_inserts_and_sorts() {
        let mut book = FullBook::default();
        apply_l2_updates(
            &mut book,
            &[upd("bid", "2978.40", "1.5"), upd("bid", "2978.50", "0.5"), upd("offer", "2980.10", "2.0")],
        );
        let top = book.top(20, 1);
        assert_eq!(top.bids[0].price, dec!(2978.50)); // highest first
        assert_eq!(top.bids[1].price, dec!(2978.40));
        assert_eq!(top.asks[0].price, dec!(2980.10));
    }

    #[test]
    fn apply_l2_updates_removes_zero_quantity_level() {
        let mut book = FullBook::default();
        apply_l2_updates(&mut book, &[upd("bid", "2978.40", "1.5")]);
        apply_l2_updates(&mut book, &[upd("bid", "2978.40", "0")]);
        assert!(book.top(20, 1).bids.is_empty());
    }

    #[test]
    fn should_keep_levels_beyond_the_published_depth() {
        // Live 2026-11-23: the book was cut to `depth` after every delta, so
        // once the top asks were lifted the deeper ones (never re-sent) were
        // gone and the published top drifted 60 bps from the trades.
        let mut book = FullBook::default();
        apply_l2_updates(
            &mut book,
            &[upd("bid", "99", "1"), upd("offer", "100", "1"), upd("offer", "101", "1"), upd("offer", "102", "1")],
        );
        assert_eq!(book.top(2, 1).asks.len(), 2, "published copy is cut");
        apply_l2_updates(&mut book, &[upd("offer", "100", "0"), upd("offer", "101", "0")]);
        assert_eq!(book.top(2, 2).asks[0].price, dec!(102), "level 3 survives in the full book");
    }

    fn envelope(seq: u64, channel: &str, events: &serde_json::Value) -> String {
        serde_json::json!({ "channel": channel, "sequence_num": seq, "events": events }).to_string()
    }

    #[test]
    fn should_error_on_a_sequence_gap_so_the_feed_resnapshots() {
        let (bus, _, _) = Bus::new();
        let mut state = FeedState::default();
        let none = serde_json::json!([]);
        assert!(handle_message(&bus, &envelope(0, "subscriptions", &none), &mut state, 20).is_ok());
        assert!(handle_message(&bus, &envelope(1, "l2_data", &none), &mut state, 20).is_ok());
        let err = handle_message(&bus, &envelope(3, "l2_data", &none), &mut state, 20).unwrap_err();
        assert!(err.contains("sequence gap"), "{err}");
    }

    #[test]
    fn should_error_on_a_crossed_book() {
        let (bus, _, _) = Bus::new();
        let mut state = FeedState::default();
        let snap = serde_json::json!([{ "type": "snapshot", "updates": [
            { "side": "bid", "price_level": "100", "new_quantity": "1" },
            { "side": "offer", "price_level": "101", "new_quantity": "1" } ] }]);
        assert!(handle_message(&bus, &envelope(0, "l2_data", &snap), &mut state, 20).is_ok());
        let cross = serde_json::json!([{ "type": "update", "updates": [
            { "side": "bid", "price_level": "101.5", "new_quantity": "1" } ] }]);
        let err = handle_message(&bus, &envelope(1, "l2_data", &cross), &mut state, 20).unwrap_err();
        assert!(err.contains("crossed"), "{err}");
    }

    #[test]
    fn should_not_publish_snapshot_trades_which_are_history() {
        // The market_trades channel opens with a snapshot of past trades; they
        // are not live prints (and would poison clock-offset / signal windows).
        let (bus, _, _) = Bus::new();
        let mut rx = bus.subscribe_trades();
        let trade = serde_json::json!([
            { "trade_id": "1", "price": "2978.40", "size": "1.5", "side": "BUY",
              "time": "2024-01-01T00:00:00.000000Z" }
        ]);
        let snapshot = vec![serde_json::json!({ "type": "snapshot", "trades": trade })];
        handle_trades(&bus, &snapshot);
        assert!(rx.try_recv().is_err(), "snapshot trades must be skipped");
        let update = vec![serde_json::json!({ "type": "update", "trades": trade })];
        handle_trades(&bus, &update);
        assert!(rx.try_recv().is_ok(), "update trades are published");
    }

    #[test]
    fn handle_trades_maps_maker_side_to_aggressor() {
        // Coinbase `market_trades.side` is the MAKER side (verified live:
        // BUY prints at the best bid, SELL at the best ask). Trade.side is the
        // aggressor, so BUY -> Sell and SELL -> Buy.
        let (bus, _, _) = Bus::new();
        let mut rx = bus.subscribe_trades();
        let events = vec![serde_json::json!({
            "trades": [
                { "trade_id": "123", "price": "2978.40", "size": "1.5", "side": "BUY",
                  "time": "2024-01-01T00:00:00.000000Z" },
                { "trade_id": "124", "price": "2978.50", "size": "0.2", "side": "SELL",
                  "time": "2024-01-01T00:00:00.000000Z" }
            ]
        })];
        handle_trades(&bus, &events);
        let hit_bid = rx.try_recv().expect("trade sent");
        assert_eq!(hit_bid.side, Side::Sell);
        assert_eq!(hit_bid.price, dec!(2978.40));
        let lifted_ask = rx.try_recv().expect("trade sent");
        assert_eq!(lifted_ask.side, Side::Buy);
    }
}
