//! Binance market data feed (§5.1, §7).
//!
//! Maintains a FULL local order book via Binance's diff-depth stream
//! `wss://stream.binance.com:9443/stream?streams=<symbol>@trade/<symbol>@depth@100ms`,
//! seeded by the REST snapshot (`/api/v3/depth?limit=1000`) and kept in sync by
//! the standard "manage a local order book" algorithm (sequence numbers `U`/`u`).
//! This gives hundreds of price levels (needed for the dashboard liquidity
//! heatmap) instead of the old top-20 partial stream. On any sequence gap the
//! feed returns an error so the outer reconnect loop re-snapshots and resyncs.
//! Publishes [`Orderbook`] (top [`PUBLISH_DEPTH`] levels) / [`Trade`] onto the bus.

use std::collections::BTreeMap;

use chrono::Utc;
use futures_util::StreamExt;
use rust_decimal::Decimal;
use serde::Deserialize;
use shared_core::types::{Level, Orderbook, Side, Trade, Venue};
use tokio_tungstenite::tungstenite::Message;
use tracing::{debug, info, warn};

use super::{alert_on_reconnect_attempt, backoff_delay};
use crate::bus::Bus;
use crate::config::ReconnectConfig;

const WS_BASE: &str = "wss://stream.binance.com:9443/stream";
const REST_BASE: &str = "https://api.binance.com/api/v3/depth";

/// REST snapshot depth — the deepest partial Binance serves in one call is 5000;
/// 1000 levels is ample for the heatmap while keeping the payload modest.
const SNAPSHOT_LIMIT: usize = 1000;
/// How many levels per side to publish on the bus. Deep enough for the heatmap
/// to show resting walls far from mid, bounded so the broadcast stays cheap.
const PUBLISH_DEPTH: usize = 200;

/// Runs the Binance market data feed task until `bus.is_shutdown()`.
///
/// `symbol` is the Binance-native symbol (e.g. `"ETHUSDC"`); it is lowercased
/// for the WS stream names and uppercased for the REST snapshot.
pub async fn run(bus: Bus, symbol: String, depth: usize, reconnect_cfg: ReconnectConfig) {
    // `depth` (config orderbook_depth) is the partial-stream depth used by the
    // other venues; Binance now maintains a full book, so it's ignored here.
    let _ = depth;
    let mut attempt: u32 = 0;

    loop {
        if bus.is_shutdown() {
            return;
        }

        match run_once(&bus, &symbol, WS_BASE, REST_BASE).await {
            Ok(()) => {
                attempt = 0;
                info!(venue = %Venue::Binance, "stream ended, reconnecting");
            }
            Err(err) => {
                attempt = attempt.saturating_add(1);
                warn!(venue = %Venue::Binance, attempt, error = %err, "feed error, reconnecting");
                alert_on_reconnect_attempt(&bus, Venue::Binance, attempt, &reconnect_cfg, &err);
            }
        }

        if bus.is_shutdown() {
            return;
        }
        let delay = backoff_delay(attempt.max(1), &reconnect_cfg);
        tokio::time::sleep(delay).await;
    }
}

/// A locally-maintained full order book (price -> aggregate size per side).
struct LocalBook {
    /// Ascending by price; bids are read highest-first via `.rev()`.
    bids: BTreeMap<Decimal, Decimal>,
    asks: BTreeMap<Decimal, Decimal>,
    last_update_id: u64,
}

impl LocalBook {
    /// Apply one diff-depth event. A zero size removes the level.
    fn apply(&mut self, raw: &RawDiffDepth) {
        for lvl in &raw.bids {
            apply_level(&mut self.bids, lvl);
        }
        for lvl in &raw.asks {
            apply_level(&mut self.asks, lvl);
        }
        self.last_update_id = raw.final_update_id;
    }

    /// Snapshot the top [`PUBLISH_DEPTH`] levels per side into an `Orderbook`.
    fn to_orderbook(&self) -> Orderbook {
        let bids = self
            .bids
            .iter()
            .rev()
            .take(PUBLISH_DEPTH)
            .map(|(p, q)| Level::new(*p, *q))
            .collect();
        let asks = self
            .asks
            .iter()
            .take(PUBLISH_DEPTH)
            .map(|(p, q)| Level::new(*p, *q))
            .collect();
        Orderbook {
            venue: Venue::Binance,
            bids,
            asks,
            timestamp: Utc::now(),
            sequence: self.last_update_id,
        }
    }
}

fn apply_level(side: &mut BTreeMap<Decimal, Decimal>, pair: &[String; 2]) {
    let Ok(price) = pair[0].parse::<Decimal>() else { return };
    let Ok(size) = pair[1].parse::<Decimal>() else { return };
    if size.is_zero() {
        side.remove(&price);
    } else {
        side.insert(price, size);
    }
}

/// Connects, seeds the book via REST snapshot, then maintains it from the
/// diff-depth stream until the connection closes, errors, or a sequence gap is
/// detected (which is surfaced as an error so the caller re-snapshots).
pub(crate) async fn run_once(bus: &Bus, symbol: &str, ws_base: &str, rest_base: &str) -> Result<(), String> {
    let sym = symbol.to_lowercase();
    // Diff-depth (full book) + trade. NB: connect BEFORE snapshotting so no diff
    // events are lost between the snapshot and the first stream read (the socket
    // buffers events that arrive while the REST call is in flight).
    let stream_names = format!("{sym}@trade/{sym}@depth@100ms");
    let url = format!("{ws_base}?streams={stream_names}");

    let (ws_stream, _) = tokio_tungstenite::connect_async(url.as_str())
        .await
        .map_err(|e| format!("connect: {e}"))?;
    info!(venue = %Venue::Binance, %symbol, "connected");

    let mut book = fetch_snapshot(rest_base, symbol).await?;
    let _ = bus.orderbook_tx.send(book.to_orderbook());

    let (_write, mut read) = ws_stream.split();

    let mut synced = false;
    let mut expected_next: u64 = 0;

    while let Some(msg) = read.next().await {
        if bus.is_shutdown() {
            return Ok(());
        }

        let msg = msg.map_err(|e| format!("ws read: {e}"))?;
        let text = match msg {
            Message::Text(text) => text,
            Message::Close(frame) => return Err(format!("ws closed: {frame:?}")),
            Message::Ping(_) | Message::Pong(_) | Message::Binary(_) | Message::Frame(_) => continue,
        };

        let envelope: CombinedEnvelope = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                debug!(venue = %Venue::Binance, error = %e, "failed to parse message");
                continue;
            }
        };

        if envelope.stream.ends_with("@trade") {
            if let Ok(raw) = serde_json::from_value::<RawTrade>(envelope.data) {
                let trade = Trade {
                    trade_id: raw.trade_id.to_string(),
                    venue: Venue::Binance,
                    side: if raw.is_buyer_maker { Side::Sell } else { Side::Buy },
                    size: raw.qty,
                    price: raw.price,
                    timestamp: chrono::DateTime::from_timestamp_millis(raw.trade_time)
                        .unwrap_or_else(Utc::now),
                    is_our_fill: false,
                };
                let _ = bus.trade_tx.send(trade);
            }
            continue;
        }

        // diff-depth event
        let raw: RawDiffDepth = match serde_json::from_value(envelope.data) {
            Ok(v) => v,
            Err(e) => {
                debug!(venue = %Venue::Binance, error = %e, "failed to parse depth");
                continue;
            }
        };

        // Drop events fully covered by the snapshot.
        if raw.final_update_id <= book.last_update_id {
            continue;
        }

        if synced {
            if raw.first_update_id != expected_next {
                return Err(format!(
                    "sequence gap: expected U={expected_next}, got U={}",
                    raw.first_update_id
                ));
            }
            book.apply(&raw);
            expected_next = raw.final_update_id + 1;
            let _ = bus.orderbook_tx.send(book.to_orderbook());
        } else {
            // First event to apply must straddle snapshot.lastUpdateId + 1.
            if raw.first_update_id <= book.last_update_id + 1 {
                book.apply(&raw);
                synced = true;
                expected_next = raw.final_update_id + 1;
                let _ = bus.orderbook_tx.send(book.to_orderbook());
            } else {
                return Err(format!(
                    "missed events after snapshot (U={} > lastUpdateId+1={})",
                    raw.first_update_id,
                    book.last_update_id + 1
                ));
            }
        }
    }

    Ok(())
}

/// Fetches the initial REST depth snapshot to seed the local book.
async fn fetch_snapshot(rest_base: &str, symbol: &str) -> Result<LocalBook, String> {
    let url = format!("{rest_base}?symbol={}&limit={SNAPSHOT_LIMIT}", symbol.to_uppercase());
    let resp = reqwest::get(&url).await.map_err(|e| format!("rest snapshot: {e}"))?;
    let raw: RestSnapshot = resp.json().await.map_err(|e| format!("rest snapshot decode: {e}"))?;

    let mut bids = BTreeMap::new();
    for lvl in &raw.bids {
        apply_level(&mut bids, lvl);
    }
    let mut asks = BTreeMap::new();
    for lvl in &raw.asks {
        apply_level(&mut asks, lvl);
    }

    Ok(LocalBook {
        bids,
        asks,
        last_update_id: raw.last_update_id,
    })
}

/// Combined-stream envelope: `{"stream": "ethusdc@trade", "data": {...}}`.
#[derive(Debug, Deserialize)]
struct CombinedEnvelope {
    stream: String,
    data: serde_json::Value,
}

/// Binance `<symbol>@trade` payload (subset of fields used).
#[derive(Debug, Deserialize)]
struct RawTrade {
    #[serde(rename = "t")]
    trade_id: u64,
    #[serde(rename = "p")]
    price: Decimal,
    #[serde(rename = "q")]
    qty: Decimal,
    #[serde(rename = "T")]
    trade_time: i64,
    /// `true` if the buyer is the market maker (i.e. the aggressor sold).
    #[serde(rename = "m")]
    is_buyer_maker: bool,
}

/// Binance `<symbol>@depth@100ms` diff payload. `U`/`u` are the first/final
/// update IDs in the event, used to keep the local book in sequence.
#[derive(Debug, Deserialize)]
struct RawDiffDepth {
    #[serde(rename = "U")]
    first_update_id: u64,
    #[serde(rename = "u")]
    final_update_id: u64,
    #[serde(rename = "b")]
    bids: Vec<[String; 2]>,
    #[serde(rename = "a")]
    asks: Vec<[String; 2]>,
}

/// Binance REST `/api/v3/depth` snapshot response.
#[derive(Debug, Deserialize)]
struct RestSnapshot {
    #[serde(rename = "lastUpdateId")]
    last_update_id: u64,
    bids: Vec<[String; 2]>,
    asks: Vec<[String; 2]>,
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use rust_decimal_macros::dec;

    use super::*;

    fn pair(p: &str, q: &str) -> [String; 2] {
        [p.to_string(), q.to_string()]
    }

    #[test]
    fn apply_level_inserts_updates_and_removes() {
        let mut side: BTreeMap<Decimal, Decimal> = BTreeMap::new();
        apply_level(&mut side, &pair("100.0", "1.5"));
        assert_eq!(side.get(&dec!(100.0)), Some(&dec!(1.5)));
        // update in place
        apply_level(&mut side, &pair("100.0", "2.0"));
        assert_eq!(side.get(&dec!(100.0)), Some(&dec!(2.0)));
        // zero size removes the level
        apply_level(&mut side, &pair("100.0", "0"));
        assert!(!side.contains_key(&dec!(100.0)));
    }

    #[test]
    fn apply_diff_updates_book_and_sequence() {
        let mut book = LocalBook {
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
            last_update_id: 10,
        };
        let raw = RawDiffDepth {
            first_update_id: 11,
            final_update_id: 15,
            bids: vec![pair("100.0", "1.0"), pair("99.5", "2.0")],
            asks: vec![pair("100.5", "3.0")],
        };
        book.apply(&raw);
        assert_eq!(book.last_update_id, 15);
        assert_eq!(book.bids.len(), 2);
        assert_eq!(book.asks.get(&dec!(100.5)), Some(&dec!(3.0)));
    }

    #[test]
    fn to_orderbook_orders_bids_high_first_asks_low_first() {
        let mut book = LocalBook {
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
            last_update_id: 0,
        };
        book.apply(&RawDiffDepth {
            first_update_id: 1,
            final_update_id: 1,
            bids: vec![pair("99.0", "1.0"), pair("100.0", "1.0")],
            asks: vec![pair("101.0", "1.0"), pair("100.5", "1.0")],
        });
        let ob = book.to_orderbook();
        assert_eq!(ob.bids[0].price, dec!(100.0)); // highest bid first
        assert_eq!(ob.asks[0].price, dec!(100.5)); // lowest ask first
    }
}
