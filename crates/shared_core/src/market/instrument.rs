//! Instrument metadata loaded from a venue's exchange-info endpoint.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use super::ids::InstrumentId;

/// Trading status as reported by the venue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstrumentStatus {
    Trading,
    /// Temporarily not trading (maintenance, auction, settlement).
    Halted,
    /// Listed but not yet open.
    PreLaunch,
    Delisted,
}

/// Static description of one tradable instrument.
///
/// Prices and quantities are venue units: for linear perps `lot_size` is in
/// base coin; for contract-sized venues (OKX swaps) `contract_size` converts
/// one contract to base coin and `lot_size` is in contracts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Instrument {
    pub id: InstrumentId,
    /// Base asset, upper case (`BTC`).
    pub base: String,
    /// Quote asset, upper case (`USDT`).
    pub quote: String,
    /// Settlement / margin asset; equals `quote` for linear products.
    pub settle: String,
    pub tick_size: Decimal,
    pub lot_size: Decimal,
    /// Minimum order notional in quote units, when the venue publishes one.
    pub min_notional: Option<Decimal>,
    /// Base units per contract (1 for spot and coin-quantity perps).
    pub contract_size: Decimal,
    /// Funding interval in hours for perps (8, 4, 1 ...), `None` otherwise.
    pub funding_interval_h: Option<u32>,
    pub status: InstrumentStatus,
    /// Listing time when the venue publishes it.
    pub listed_at: Option<DateTime<Utc>>,
}

impl Instrument {
    /// Rounds a price down to the tick grid (bids; use [`Self::ceil_price`]
    /// for asks). A zero tick returns the price unchanged.
    #[must_use]
    pub fn floor_price(&self, price: Decimal) -> Decimal {
        floor_to(price, self.tick_size)
    }

    /// Rounds a price up to the tick grid.
    #[must_use]
    pub fn ceil_price(&self, price: Decimal) -> Decimal {
        if self.tick_size <= Decimal::ZERO {
            return price;
        }
        let floored = floor_to(price, self.tick_size);
        if floored == price { price } else { floored + self.tick_size }
    }

    /// Rounds a quantity down to the lot grid.
    #[must_use]
    pub fn floor_qty(&self, qty: Decimal) -> Decimal {
        floor_to(qty, self.lot_size)
    }

    /// Notional in quote units of `qty` (venue units) at `price`.
    #[must_use]
    pub fn notional(&self, qty: Decimal, price: Decimal) -> Decimal {
        qty * self.contract_size * price
    }
}

fn floor_to(value: Decimal, step: Decimal) -> Decimal {
    if step <= Decimal::ZERO {
        return value;
    }
    (value / step).floor() * step
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::{Kind, VenueId};
    use rust_decimal_macros::dec;

    fn okx_btc() -> Instrument {
        Instrument {
            id: InstrumentId::new(VenueId::new("okx_swap").unwrap(), "BTC-USDT-SWAP", Kind::Perp).unwrap(),
            base: "BTC".into(),
            quote: "USDT".into(),
            settle: "USDT".into(),
            tick_size: dec!(0.1),
            lot_size: dec!(0.01),
            min_notional: None,
            contract_size: dec!(0.01),
            funding_interval_h: Some(8),
            status: InstrumentStatus::Trading,
            listed_at: None,
        }
    }

    #[test]
    fn should_round_prices_and_quantities_to_the_grid() {
        let i = okx_btc();
        assert_eq!(i.floor_price(dec!(100000.37)), dec!(100000.3));
        assert_eq!(i.ceil_price(dec!(100000.31)), dec!(100000.4));
        assert_eq!(i.ceil_price(dec!(100000.3)), dec!(100000.3));
        assert_eq!(i.floor_qty(dec!(1.239)), dec!(1.23));
    }

    #[test]
    fn should_apply_contract_size_to_notional() {
        // 10 OKX contracts of 0.01 BTC at 100k = 0.1 BTC = $10k.
        assert_eq!(okx_btc().notional(dec!(10), dec!(100000)), dec!(10000));
    }

    #[test]
    fn should_keep_decimals_exact_through_serde() {
        let i = okx_btc();
        let back: Instrument = serde_json::from_str(&serde_json::to_string(&i).unwrap()).unwrap();
        assert_eq!(back, i);
        assert_eq!(back.tick_size.to_string(), "0.1");
    }
}
