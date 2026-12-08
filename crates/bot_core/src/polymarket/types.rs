//! Polymarket domain types (S5). Prices are YES-token probabilities in (0, 1),
//! sizes are shares; both are `Decimal` on the book and money path, `f64` only
//! in the rewards scoring maths.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::Serialize;

/// Liquidity-rewards parameters of one market (CLOB `/rewards/markets/multi`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RewardParams {
    /// Pool paid per day, USD (sum of the active `rewards_config` rates).
    pub rate_per_day: f64,
    /// Minimum order size (shares) that scores.
    pub min_size: Decimal,
    /// Max distance from the size-adjusted mid that scores, in cents (`v`).
    pub max_spread_c: Decimal,
}

/// One two-outcome CLOB market. The first token is treated as "YES": the book,
/// our quotes and our inventory are all expressed on it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PmMarket {
    pub condition_id: String,
    pub question: String,
    pub slug: String,
    pub yes_token: String,
    pub no_token: String,
    pub outcomes: [String; 2],
    pub tick: Decimal,
    pub min_order_size: Decimal,
    pub rewards: RewardParams,
    pub end_date: Option<DateTime<Utc>>,
    /// Last YES price reported by the rewards listing.
    pub price: f64,
    pub volume_24h: f64,
    pub competitiveness: f64,
    pub one_day_change: f64,
}

/// Book side of a resting level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum BookSide {
    Bid,
    Ask,
}

impl BookSide {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bid => "bid",
            Self::Ask => "ask",
        }
    }
}

/// Aggressor side of a print.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum TakerSide {
    Buy,
    Sell,
}

impl TakerSide {
    #[must_use]
    pub fn flip(self) -> Self {
        match self {
            Self::Buy => Self::Sell,
            Self::Sell => Self::Buy,
        }
    }

    /// The resting side a taker of this side trades against.
    #[must_use]
    pub fn hits(self) -> BookSide {
        match self {
            Self::Buy => BookSide::Ask,
            Self::Sell => BookSide::Bid,
        }
    }
}

/// A print expressed on the YES book (NO prints already mirrored).
#[derive(Debug, Clone, PartialEq)]
pub struct YesTrade {
    pub price: Decimal,
    pub size: Decimal,
    pub taker: TakerSide,
    pub ts_ms: i64,
    /// `true` when the print arrived on the NO token and was mirrored.
    pub from_no: bool,
}

/// Maps a print on either token onto the YES book. Each fill is published
/// once, on the token it executed in: a NO trade at `q` with taker side `S`
/// is a YES trade at `1 - q` with the opposite taker side (S4-P01: 46 % of the
/// prints arrive on NO; ignoring them halves the tape).
#[must_use]
pub fn to_yes(price: Decimal, taker: TakerSide, is_yes: bool) -> (Decimal, TakerSide) {
    if is_yes {
        (price, taker)
    } else {
        (Decimal::ONE - price, taker.flip())
    }
}

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn no_trade_maps_to_the_mirrored_yes_trade() {
        assert_eq!(to_yes(dec!(0.839), TakerSide::Buy, false), (dec!(0.161), TakerSide::Sell));
        assert_eq!(to_yes(dec!(0.2), TakerSide::Sell, false), (dec!(0.8), TakerSide::Buy));
        assert_eq!(to_yes(dec!(0.3), TakerSide::Buy, true), (dec!(0.3), TakerSide::Buy));
    }

    #[test]
    fn a_buy_taker_lifts_asks() {
        assert_eq!(TakerSide::Buy.hits(), BookSide::Ask);
        assert_eq!(TakerSide::Sell.hits(), BookSide::Bid);
    }
}
