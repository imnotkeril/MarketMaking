//! Cross-venue L2 orderbook aggregation (§5.1, Panel 1.12).
//!
//! Merges the per-venue [`Orderbook`]s into a single price-leveled view:
//! for each distinct price across all venues, sums the resting size and
//! breaks it down per venue. Used by the dashboard's aggregated orderbook
//! panel (1.12) and the orderbook-imbalance figure.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use shared_core::types::{Orderbook, Venue};

/// One aggregated price level: total resting size plus the per-venue
/// breakdown (Panel 1.12 columns).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AggregatedLevel {
    pub price: Decimal,
    pub total: Decimal,
    pub binance: Decimal,
    pub coinbase: Decimal,
    pub kraken: Decimal,
}

impl AggregatedLevel {
    fn new(price: Decimal) -> Self {
        Self {
            price,
            total: Decimal::ZERO,
            binance: Decimal::ZERO,
            coinbase: Decimal::ZERO,
            kraken: Decimal::ZERO,
        }
    }

    fn add(&mut self, venue: Venue, size: Decimal) {
        match venue {
            Venue::Binance => self.binance += size,
            Venue::Coinbase => self.coinbase += size,
            Venue::Kraken => self.kraken += size,
        }
        self.total += size;
    }
}

/// Cross-venue aggregated orderbook (Panel 1.12).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AggregatedOrderbook {
    /// Sorted descending by price.
    pub bids: Vec<AggregatedLevel>,
    /// Sorted ascending by price.
    pub asks: Vec<AggregatedLevel>,
    /// Order-flow imbalance over the returned depth: `(bid_total -
    /// ask_total) / (bid_total + ask_total)`, in `[-1, 1]`. `0.0` if both
    /// sides are empty.
    pub imbalance: f64,
    pub timestamp: DateTime<Utc>,
}

/// Aggregates the latest per-venue [`Orderbook`]s into a single
/// [`AggregatedOrderbook`], truncated to `depth` levels per side.
///
/// Books are merged by exact price match (price levels rarely align exactly
/// across venues for ETH/USDC, so most aggregated levels will show a single
/// venue's contribution — this is expected and matches Panel 1.12's design,
/// which shows per-venue columns).
#[must_use]
pub fn aggregate_orderbooks(books: &[&Orderbook], depth: usize, now: DateTime<Utc>) -> AggregatedOrderbook {
    let mut bid_levels: BTreeMap<Decimal, AggregatedLevel> = BTreeMap::new();
    let mut ask_levels: BTreeMap<Decimal, AggregatedLevel> = BTreeMap::new();

    for book in books {
        for level in &book.bids {
            bid_levels
                .entry(level.price)
                .or_insert_with(|| AggregatedLevel::new(level.price))
                .add(book.venue, level.size);
        }
        for level in &book.asks {
            ask_levels
                .entry(level.price)
                .or_insert_with(|| AggregatedLevel::new(level.price))
                .add(book.venue, level.size);
        }
    }

    // Bids: highest price first.
    let mut bids: Vec<AggregatedLevel> = bid_levels.into_values().collect();
    bids.reverse();
    bids.truncate(depth);

    // Asks: lowest price first (BTreeMap iteration order is already ascending).
    let mut asks: Vec<AggregatedLevel> = ask_levels.into_values().collect();
    asks.truncate(depth);

    let bid_total: Decimal = bids.iter().map(|l| l.total).sum();
    let ask_total: Decimal = asks.iter().map(|l| l.total).sum();
    let denom = bid_total + ask_total;
    let imbalance = if denom.is_zero() {
        0.0
    } else {
        shared_core::math::to_f64((bid_total - ask_total) / denom)
    };

    AggregatedOrderbook {
        bids,
        asks,
        imbalance,
        timestamp: now,
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use rust_decimal_macros::dec;
    use shared_core::types::Level;

    use super::*;

    fn book(venue: Venue, bid_price: Decimal, bid_size: Decimal, ask_price: Decimal, ask_size: Decimal) -> Orderbook {
        Orderbook {
            venue,
            bids: vec![Level::new(bid_price, bid_size)],
            asks: vec![Level::new(ask_price, ask_size)],
            timestamp: Utc::now(),
            sequence: 1,
        }
    }

    #[test]
    fn merges_distinct_price_levels_across_venues() {
        let b1 = book(Venue::Binance, dec!(2978.40), dec!(1.0), dec!(2980.10), dec!(1.0));
        let b2 = book(Venue::Coinbase, dec!(2978.39), dec!(2.0), dec!(2980.11), dec!(2.0));
        let now = Utc::now();

        let agg = aggregate_orderbooks(&[&b1, &b2], 20, now);

        assert_eq!(agg.bids.len(), 2);
        assert_eq!(agg.bids[0].price, dec!(2978.40)); // highest first
        assert_eq!(agg.bids[0].binance, dec!(1.0));
        assert_eq!(agg.bids[1].price, dec!(2978.39));
        assert_eq!(agg.bids[1].coinbase, dec!(2.0));
    }

    #[test]
    fn merges_matching_price_levels_into_one_row() {
        let b1 = book(Venue::Binance, dec!(2978.40), dec!(1.0), dec!(2980.10), dec!(1.0));
        let b2 = book(Venue::Kraken, dec!(2978.40), dec!(0.5), dec!(2980.10), dec!(0.5));
        let now = Utc::now();

        let agg = aggregate_orderbooks(&[&b1, &b2], 20, now);

        assert_eq!(agg.bids.len(), 1);
        assert_eq!(agg.bids[0].total, dec!(1.5));
        assert_eq!(agg.bids[0].binance, dec!(1.0));
        assert_eq!(agg.bids[0].kraken, dec!(0.5));
    }

    #[test]
    fn imbalance_is_zero_for_balanced_book() {
        let b1 = book(Venue::Binance, dec!(2978.40), dec!(1.0), dec!(2980.10), dec!(1.0));
        let agg = aggregate_orderbooks(&[&b1], 20, Utc::now());
        assert!((agg.imbalance - 0.0).abs() < 1e-9);
    }

    #[test]
    fn imbalance_positive_when_bid_heavy() {
        let b1 = book(Venue::Binance, dec!(2978.40), dec!(3.0), dec!(2980.10), dec!(1.0));
        let agg = aggregate_orderbooks(&[&b1], 20, Utc::now());
        // (3-1)/(3+1) = 0.5
        assert!((agg.imbalance - 0.5).abs() < 1e-9);
    }

    #[test]
    fn empty_input_returns_empty_book() {
        let agg = aggregate_orderbooks(&[], 20, Utc::now());
        assert!(agg.bids.is_empty());
        assert!(agg.asks.is_empty());
        assert_eq!(agg.imbalance, 0.0);
    }

    #[test]
    fn truncates_to_depth() {
        let mut bids = Vec::new();
        let mut asks = Vec::new();
        for i in 0..30 {
            bids.push(Level::new(dec!(2000) - Decimal::from(i), dec!(1)));
            asks.push(Level::new(dec!(2001) + Decimal::from(i), dec!(1)));
        }
        let book = Orderbook {
            venue: Venue::Binance,
            bids,
            asks,
            timestamp: Utc::now(),
            sequence: 1,
        };
        let agg = aggregate_orderbooks(&[&book], 10, Utc::now());
        assert_eq!(agg.bids.len(), 10);
        assert_eq!(agg.asks.len(), 10);
    }
}
