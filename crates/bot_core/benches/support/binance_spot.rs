//! The private parse and book code of `market_data::binance`, copied so that it can be timed.
//!
//! The feed keeps these items private and mixes them with socket reads, so a bench cannot call them. Each block between
//! `BEGIN mirror` and `END mirror` must still exist in the original, whitespace aside: [`assert_in_sync`] stops the bench
//! when it does not, so the numbers never describe code that no longer runs.

use std::collections::BTreeMap;

use chrono::Utc;
use rust_decimal::Decimal;
use serde::Deserialize;
use shared_core::types::{Level, Orderbook, Side, Trade, Venue};

// BEGIN mirror
const PUBLISH_DEPTH: usize = 200;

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

#[derive(Debug, Deserialize)]
struct CombinedEnvelope {
    stream: String,
    data: serde_json::Value,
}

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
// END mirror

/// A parsed diff, opaque to the bench.
pub struct Diff(RawDiffDepth);

impl Diff {
    /// `(first, final)` update id.
    pub fn ids(&self) -> (u64, u64) {
        (self.0.first_update_id, self.0.final_update_id)
    }
}

/// Socket text to a typed diff, in the feed's two steps (JSON value first, then the struct).
pub fn parse_depth(text: &str) -> Diff {
    let envelope: CombinedEnvelope = serde_json::from_str(text).expect("envelope");
    assert!(!envelope.stream.ends_with("@trade"));
    Diff(serde_json::from_value(envelope.data).expect("depth diff"))
}

/// Socket text to the [`Trade`] the feed publishes.
pub fn parse_trade(text: &str) -> Trade {
    let envelope: CombinedEnvelope = serde_json::from_str(text).expect("envelope");
    assert!(envelope.stream.ends_with("@trade"));
    let raw: RawTrade = serde_json::from_value(envelope.data).expect("trade");
    // BEGIN mirror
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
    // END mirror
    trade
}

/// The feed's full local book.
pub struct SpotBook(LocalBook);

impl SpotBook {
    /// Seeds the book from one diff that carries every level.
    pub fn seeded(snapshot: &Diff) -> Self {
        let mut book = LocalBook { bids: BTreeMap::new(), asks: BTreeMap::new(), last_update_id: 0 };
        book.apply(&snapshot.0);
        Self(book)
    }

    pub fn apply(&mut self, diff: &Diff) {
        self.0.apply(&diff.0);
    }

    /// The top-200 book the feed publishes after every diff.
    pub fn publish(&self) -> Orderbook {
        self.0.to_orderbook()
    }
}

/// Panics when a mirrored block is no longer in `src/market_data/binance.rs`.
pub fn assert_in_sync() {
    let squeeze = |s: &str| s.split_whitespace().collect::<String>();
    let source = squeeze(include_str!("../../src/market_data/binance.rs"));
    let mirror = include_str!("binance_spot.rs").replace("\r\n", "\n");
    let mut blocks = 0;
    for region in mirror.split("// BEGIN mirror\n").skip(1) {
        // Cut at the marker line; the markers quoted in this function never start a region.
        let Some((region, _)) = region.split_once("// END mirror\n") else { continue };
        for block in region.split("\n\n").map(squeeze).filter(|b| !b.is_empty()) {
            assert!(source.contains(&block), "market_data/binance.rs changed, update the mirror and re-run the baseline: {block}");
            blocks += 1;
        }
    }
    assert!(blocks >= 9, "mirror markers not found ({blocks} blocks)");
}
