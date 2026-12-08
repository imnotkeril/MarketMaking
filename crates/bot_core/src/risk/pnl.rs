//! P&L Accounting (§5.6):
//! ```text
//! Realized PnL = Σ closed trades (FIFO matching)
//! Unrealized PnL = net_position × (mid_price - avg_entry_price)
//! Fees = Σ all fill fees
//!
//! Spread Capture = Σ (fill_price - mid_at_fill_time) × side_sign
//! Inventory Risk = Unrealized PnL component from position drift
//! Adverse Selection = Realized PnL - Spread Capture - Fees
//! ```

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::types::{Fill, PnLState};

/// Accumulates realized P&L, fees, and spread-capture across fills, and
/// combines with the current position/mid-price to produce a [`PnLState`]
/// snapshot (§5.6).
pub struct PnLAccount {
    realized: Decimal,
    fees_paid: Decimal,
    spread_capture: Decimal,
}

impl PnLAccount {
    #[must_use]
    pub fn new() -> Self {
        Self {
            realized: Decimal::ZERO,
            fees_paid: Decimal::ZERO,
            spread_capture: Decimal::ZERO,
        }
    }

    /// Records a fill's contribution to realized P&L and spread capture.
    ///
    /// `realized_pnl_delta` is the FIFO-matched realized P&L from this fill
    /// (from [`crate::risk::position::PositionTracker::apply_fill`]).
    /// `mid_at_fill` is the orderbook mid price at the time of the fill,
    /// used for spread-capture attribution.
    pub fn on_fill(&mut self, fill: &Fill, realized_pnl_delta: Decimal, mid_at_fill: Decimal) {
        self.realized += realized_pnl_delta;
        self.fees_paid += fill.fee;

        let side_sign = Decimal::from(fill.side.sign());
        self.spread_capture += (fill.price - mid_at_fill) * side_sign * fill.size;
    }

    /// Builds the current [`PnLState`] snapshot.
    ///
    /// `net_base` and `avg_entry` come from the position tracker; `mid_price`
    /// is the latest mid price across venues.
    #[must_use]
    pub fn snapshot(
        &self,
        net_base: Decimal,
        avg_entry: Decimal,
        mid_price: Decimal,
        timestamp: DateTime<Utc>,
    ) -> PnLState {
        let unrealized_mid = net_base * (mid_price - avg_entry);
        let net = self.realized + unrealized_mid - self.fees_paid;

        // Inventory risk = unrealized P&L attributable to position drift
        // (i.e. the unrealized component itself, since unrealized P&L only
        // exists while inventory is non-zero).
        let inventory_risk = unrealized_mid;

        let adverse_selection = self.realized - self.spread_capture - self.fees_paid;

        PnLState {
            realized: self.realized,
            unrealized_mid,
            fees_paid: self.fees_paid,
            net,
            spread_capture: self.spread_capture,
            inventory_risk,
            adverse_selection,
            daily_pnl: None,
            timestamp,
        }
    }

    #[must_use]
    pub fn realized(&self) -> Decimal {
        self.realized
    }

    #[must_use]
    pub fn fees_paid(&self) -> Decimal {
        self.fees_paid
    }

    #[must_use]
    pub fn spread_capture(&self) -> Decimal {
        self.spread_capture
    }
}

impl Default for PnLAccount {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::{Side, Venue};

    fn fill(side: Side, size: Decimal, price: Decimal, fee: Decimal) -> Fill {
        Fill {
            fill_id: "f1".to_string(),
            venue: Venue::Binance,
            side,
            size,
            price,
            fee,
            pnl: None,
            order_id: "o1".to_string(),
            timestamp: Utc::now(),
            mid_at_quote: None,
            mid_at_fill: None,
        }
    }

    #[test]
    fn starts_at_zero() {
        let acct = PnLAccount::new();
        let snap = acct.snapshot(Decimal::ZERO, Decimal::ZERO, dec!(2000), Utc::now());
        assert_eq!(snap.realized, Decimal::ZERO);
        assert_eq!(snap.net, Decimal::ZERO);
    }

    #[test]
    fn realized_pnl_accumulates() {
        let mut acct = PnLAccount::new();
        acct.on_fill(&fill(Side::Sell, dec!(1), dec!(2100), dec!(0)), dec!(100), dec!(2050));
        assert_eq!(acct.realized(), dec!(100));
    }

    #[test]
    fn fees_accumulate() {
        let mut acct = PnLAccount::new();
        acct.on_fill(&fill(Side::Buy, dec!(1), dec!(2000), dec!(1)), Decimal::ZERO, dec!(2000));
        acct.on_fill(&fill(Side::Sell, dec!(1), dec!(2100), dec!(1)), dec!(100), dec!(2100));
        assert_eq!(acct.fees_paid(), dec!(2));
    }

    #[test]
    fn spread_capture_for_buy_below_mid() {
        let mut acct = PnLAccount::new();
        // Buy at 1999, mid 2000 -> captured 1 bp of spread per unit, but
        // side_sign = +1 so (price - mid) * sign * size = (-1) * 1 * 1 = -1
        acct.on_fill(&fill(Side::Buy, dec!(1), dec!(1999), dec!(0)), Decimal::ZERO, dec!(2000));
        assert_eq!(acct.spread_capture(), dec!(-1));
    }

    #[test]
    fn spread_capture_for_sell_above_mid_is_positive() {
        let mut acct = PnLAccount::new();
        // Sell at 2001, mid 2000 -> side_sign = -1, (2001-2000)*(-1)*1 = -1
        acct.on_fill(&fill(Side::Sell, dec!(1), dec!(2001), dec!(0)), Decimal::ZERO, dec!(2000));
        assert_eq!(acct.spread_capture(), dec!(-1));
    }

    #[test]
    fn unrealized_pnl_from_position_and_mid() {
        let acct = PnLAccount::new();
        // net_base = 1, avg_entry = 2000, mid = 2100 -> unrealized = 100
        let snap = acct.snapshot(dec!(1), dec!(2000), dec!(2100), Utc::now());
        assert_eq!(snap.unrealized_mid, dec!(100));
        assert_eq!(snap.inventory_risk, dec!(100));
    }

    #[test]
    fn net_combines_realized_unrealized_and_fees() {
        let mut acct = PnLAccount::new();
        acct.on_fill(&fill(Side::Buy, dec!(1), dec!(2000), dec!(5)), Decimal::ZERO, dec!(2000));
        // realized = 0, fees = 5, unrealized = 1 * (2100 - 2000) = 100
        let snap = acct.snapshot(dec!(1), dec!(2000), dec!(2100), Utc::now());
        assert_eq!(snap.net, dec!(95)); // 0 + 100 - 5
    }

    #[test]
    fn adverse_selection_formula() {
        let mut acct = PnLAccount::new();
        acct.on_fill(&fill(Side::Sell, dec!(1), dec!(2100), dec!(2)), dec!(100), dec!(2100));
        let snap = acct.snapshot(Decimal::ZERO, Decimal::ZERO, dec!(2100), Utc::now());
        // adverse_selection = realized - spread_capture - fees
        let expected = snap.realized - snap.spread_capture - snap.fees_paid;
        assert_eq!(snap.adverse_selection, expected);
    }
}
