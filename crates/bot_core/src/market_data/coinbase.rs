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

use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use shared_core::types::{Level, Orderbook, Side, Trade, Venue};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, warn};

use super::{alert_on_reconnect_attempt, backoff_delay};
use crate::bus::Bus;
use crate::config::ReconnectConfig;

const WS_URL: &str = "wss://advanced-trade-ws.coinbase.com";

/// Runs the Coinbase market data feed task until `bus.is_shutdown()`.
///
/// `product_id` is the Coinbase-native symbol (e.g. `"ETH-USDC"`).
pub async fn run(bus: Bus, product_id: String, depth: usize, reconnect_cfg: ReconnectConfig) {
    let mut attempt: u32 = 0;

    loop {
        if bus.is_shutdown() {
            return;
        }

        match run_once(&bus, &product_id, depth).await {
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

async fn run_once(bus: &Bus, product_id: &str, depth: usize) -> Result<(), String> {
    let (ws_stream, _) = tokio_tungstenite::connect_async(WS_URL)
        .await
        .map_err(|e| format!("connect: {e}"))?;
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

    let mut book = Orderbook {
        venue: Venue::Coinbase,
        bids: vec![],
        asks: vec![],
        timestamp: Utc::now(),
        sequence: 0,
    };

    while let Some(msg) = read.next().await {
        if bus.is_shutdown() {
            return Ok(());
        }

        let msg = msg.map_err(|e| format!("ws read: {e}"))?;
        match msg {
            Message::Text(text) => {
                handle_message(bus, &text, &mut book, depth);
            }
            Message::Ping(_) | Message::Pong(_) | Message::Binary(_) | Message::Frame(_) => {}
            Message::Close(frame) => {
                return Err(format!("ws closed: {frame:?}"));
            }
        }
    }

    Ok(())
}

fn handle_message(bus: &Bus, text: &str, book: &mut Orderbook, depth: usize) {
    let envelope: ChannelEnvelope = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            debug!(venue = %Venue::Coinbase, error = %e, "failed to parse message");
            return;
        }
    };

    match envelope.channel.as_str() {
        "market_trades" => handle_trades(bus, &envelope.events),
        "l2_data" => handle_level2(bus, &envelope.events, book, depth),
        _ => {}
    }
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

fn handle_level2(bus: &Bus, events: &[serde_json::Value], book: &mut Orderbook, depth: usize) {
    for event in events {
        let Ok(l2_event) = serde_json::from_value::<L2Event>(event.clone()) else {
            continue;
        };

        match l2_event.event_type.as_str() {
            "snapshot" => {
                book.bids.clear();
                book.asks.clear();
                apply_l2_updates(book, &l2_event.updates, depth);
            }
            "update" => {
                apply_l2_updates(book, &l2_event.updates, depth);
            }
            _ => continue,
        }
        book.timestamp = Utc::now();
        book.sequence = book.sequence.wrapping_add(1);
        let _ = bus.orderbook_tx.send(book.clone());
    }
}

/// Applies a set of `(side, price_level, new_quantity)` updates to `book`.
/// `new_quantity == 0` removes the level. Re-sorts and truncates to `depth`.
fn apply_l2_updates(book: &mut Orderbook, updates: &[L2Update], depth: usize) {
    for upd in updates {
        let Ok(price) = upd.price_level.parse::<Decimal>() else { continue };
        let Ok(size) = upd.new_quantity.parse::<Decimal>() else { continue };

        let side = match upd.side.as_str() {
            "bid" => &mut book.bids,
            "offer" => &mut book.asks,
            _ => continue,
        };

        side.retain(|lvl| lvl.price != price);
        if !size.is_zero() {
            side.push(Level::new(price, size));
        }
    }

    book.bids.sort_by_key(|l| std::cmp::Reverse(l.price));
    book.asks.sort_by_key(|l| l.price);
    book.bids.truncate(depth);
    book.asks.truncate(depth);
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

    #[test]
    fn apply_l2_updates_inserts_and_sorts() {
        let mut book = Orderbook {
            venue: Venue::Coinbase,
            bids: vec![],
            asks: vec![],
            timestamp: Utc::now(),
            sequence: 0,
        };
        let updates = vec![
            L2Update {
                side: "bid".to_string(),
                price_level: "2978.40".to_string(),
                new_quantity: "1.5".to_string(),
            },
            L2Update {
                side: "bid".to_string(),
                price_level: "2978.50".to_string(),
                new_quantity: "0.5".to_string(),
            },
            L2Update {
                side: "offer".to_string(),
                price_level: "2980.10".to_string(),
                new_quantity: "2.0".to_string(),
            },
        ];
        apply_l2_updates(&mut book, &updates, 20);

        assert_eq!(book.bids[0].price, dec!(2978.50)); // highest first
        assert_eq!(book.bids[1].price, dec!(2978.40));
        assert_eq!(book.asks[0].price, dec!(2980.10));
    }

    #[test]
    fn apply_l2_updates_removes_zero_quantity_level() {
        let mut book = Orderbook {
            venue: Venue::Coinbase,
            bids: vec![Level::new(dec!(2978.40), dec!(1.5))],
            asks: vec![],
            timestamp: Utc::now(),
            sequence: 0,
        };
        let updates = vec![L2Update {
            side: "bid".to_string(),
            price_level: "2978.40".to_string(),
            new_quantity: "0".to_string(),
        }];
        apply_l2_updates(&mut book, &updates, 20);
        assert!(book.bids.is_empty());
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
