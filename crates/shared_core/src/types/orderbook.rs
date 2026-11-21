//! Orderbook and trade-tape types (ТЗ §6.1).

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use super::venue::{Side, Venue};

/// A single price level (price + resting size at that price).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Level {
    pub price: Decimal,
    pub size: Decimal,
}

impl Level {
    #[must_use]
    pub const fn new(price: Decimal, size: Decimal) -> Self {
        Self { price, size }
    }
}

/// A single venue's L2 orderbook snapshot (top-N levels, bids descending /
/// asks ascending by price).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Orderbook {
    pub venue: Venue,
    pub bids: Vec<Level>,
    pub asks: Vec<Level>,
    pub timestamp: DateTime<Utc>,
    /// Venue-native update sequence number, used for gap/staleness detection
    /// during reconnection resync (§5.1, §7.3).
    pub sequence: u64,
}

impl Orderbook {
    /// Best bid (highest price), if the book has any bids.
    #[must_use]
    pub fn best_bid(&self) -> Option<Level> {
        self.bids.first().copied()
    }

    /// Best ask (lowest price), if the book has any asks.
    #[must_use]
    pub fn best_ask(&self) -> Option<Level> {
        self.asks.first().copied()
    }

    /// Mid price = (`best_bid` + `best_ask`) / 2, if both sides are present.
    #[must_use]
    pub fn mid_price(&self) -> Option<Decimal> {
        let bid = self.best_bid()?.price;
        let ask = self.best_ask()?.price;
        Some((bid + ask) / Decimal::TWO)
    }

    /// Quoted spread in basis points relative to mid price.
    ///
    /// Returns `None` if either side is empty or mid price is zero.
    #[must_use]
    pub fn spread_bps(&self) -> Option<Decimal> {
        let bid = self.best_bid()?.price;
        let ask = self.best_ask()?.price;
        let mid = self.mid_price()?;
        if mid.is_zero() {
            return None;
        }
        Some((ask - bid) / mid * Decimal::from(10_000))
    }
}

/// A single trade print from a venue's public trade feed.
///
/// `side` is the **aggressor side**: `Buy` means the aggressor bought
/// (hit the ask), `Sell` means the aggressor sold (hit the bid).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Trade {
    pub trade_id: String,
    pub venue: Venue,
    pub side: Side,
    pub size: Decimal,
    pub price: Decimal,
    pub timestamp: DateTime<Utc>,
    /// `true` if this trade print represents a fill of one of our own
    /// resting orders (paper or live). Set by `PaperVenueClient` / live
    /// reconciliation, not by the raw venue feed.
    pub is_our_fill: bool,
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use rust_decimal_macros::dec;

    use super::*;

    fn sample_book() -> Orderbook {
        Orderbook {
            venue: Venue::Binance,
            bids: vec![Level::new(dec!(2978.40), dec!(1.5))],
            asks: vec![Level::new(dec!(2980.10), dec!(2.0))],
            timestamp: Utc::now(),
            sequence: 1,
        }
    }

    #[test]
    fn mid_price_is_average_of_best_bid_ask() {
        let book = sample_book();
        assert_eq!(book.mid_price(), Some(dec!(2979.25)));
    }

    #[test]
    fn spread_bps_matches_manual_calc() {
        let book = sample_book();
        // (2980.10 - 2978.40) / 2979.25 * 10000 ≈ 5.706 bps
        let bps = book.spread_bps().unwrap();
        assert!((bps - dec!(5.706)).abs() < dec!(0.01));
    }

    #[test]
    fn empty_book_returns_none() {
        let book = Orderbook {
            venue: Venue::Kraken,
            bids: vec![],
            asks: vec![],
            timestamp: Utc::now(),
            sequence: 0,
        };
        assert_eq!(book.mid_price(), None);
        assert_eq!(book.spread_bps(), None);
    }
}
