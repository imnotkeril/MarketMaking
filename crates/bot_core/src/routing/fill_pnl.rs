//! Per-fill realized P&L (B-05): the FIFO position tracker is the single
//! source of the number, the fill forwarder stamps it onto [`Fill::pnl`]
//! before the fill is broadcast and persisted.
//!
//! Convention (documented for the dashboard and the backfill script):
//! * `pnl = Some(delta)` on every fill that closes (part of) the existing
//!   position, including the closing leg of a flip; `delta` is the gross
//!   FIFO result of the lots matched by this fill (fees are separate).
//!   A break-even close is `Some(0)`.
//! * `pnl = None` on a fill that only opens or extends a position: there is
//!   nothing realized yet, and counting it as a zero would dilute win rate.

use std::sync::Mutex;

use rust_decimal::Decimal;
use shared_core::types::Fill;

use crate::risk::PositionTracker;

/// Shared FIFO tracker used by all per-venue fill forwarders, so the lot
/// queue spans venues exactly like the router's and the publisher's
/// [`crate::risk::RiskManager`] (same fill order: it is applied inside the
/// same critical section that publishes the fill).
pub struct FillPnlTracker {
    tracker: Mutex<PositionTracker>,
}

impl Default for FillPnlTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl FillPnlTracker {
    #[must_use]
    pub fn new() -> Self {
        Self { tracker: Mutex::new(PositionTracker::new(Decimal::ZERO)) }
    }

    /// Builds a tracker already holding the lots of `fills` (oldest first),
    /// e.g. everything persisted for this symbol before a restart.
    #[must_use]
    pub fn seeded(fills: &[Fill]) -> Self {
        let this = Self::new();
        for fill in fills {
            this.lock().apply_fill(fill);
        }
        this
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PositionTracker> {
        // A poisoned lock only means another forwarder panicked mid-fill; the
        // lot queue is still usable and fills must keep flowing (ADR-005).
        self.tracker.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Applies `fill` to the tracker and returns it with `pnl` set.
    #[must_use]
    pub fn stamp(&self, fill: Fill) -> Fill {
        self.stamp_with(fill, |f| f)
    }

    /// Like [`Self::stamp`], but runs `publish` on the stamped fill while the
    /// tracker is still locked, so the publish order equals the FIFO order.
    pub fn stamp_with<R>(&self, mut fill: Fill, publish: impl FnOnce(Fill) -> R) -> R {
        let mut tracker = self.lock();
        let before = tracker.net_base();
        let realized = tracker.apply_fill(&fill).realized_pnl;
        let closes = !before.is_zero() && (before > Decimal::ZERO) != (fill.side.sign() > 0);
        fill.pnl = closes.then_some(realized);
        publish(fill)
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use rust_decimal_macros::dec;
    use shared_core::types::{Side, Venue};

    use super::*;

    fn fill(side: Side, size: Decimal, price: Decimal) -> Fill {
        Fill {
            fill_id: "f".into(),
            venue: Venue::Binance,
            side,
            size,
            price,
            fee: dec!(0.01),
            pnl: None,
            order_id: "o".into(),
            timestamp: Utc::now(),
            mid_at_quote: None,
            mid_at_fill: None,
        }
    }

    #[test]
    fn open_partial_close_profit_loss_and_flip_follow_fifo() {
        let t = FillPnlTracker::new();
        // open long 2 @ 100 -> nothing realized
        assert_eq!(t.stamp(fill(Side::Buy, dec!(2), dec!(100))).pnl, None);
        // extend long 1 @ 110 -> still opening
        assert_eq!(t.stamp(fill(Side::Buy, dec!(1), dec!(110))).pnl, None);
        // sell 1 @ 105 closes the first lot (100): +5
        assert_eq!(t.stamp(fill(Side::Sell, dec!(1), dec!(105))).pnl, Some(dec!(5)));
        // sell 1 @ 95 closes the rest of lot 1 (100): -5
        assert_eq!(t.stamp(fill(Side::Sell, dec!(1), dec!(95))).pnl, Some(dec!(-5)));
        // sell 2 @ 112: closes the 110 lot (+2), flips short 1 @ 112
        assert_eq!(t.stamp(fill(Side::Sell, dec!(2), dec!(112))).pnl, Some(dec!(2)));
        // buy 1 @ 100 closes the short lot: (112-100) = +12
        assert_eq!(t.stamp(fill(Side::Buy, dec!(1), dec!(100))).pnl, Some(dec!(12)));
        // flat again: an opener is None, a breakeven close is Some(0)
        assert_eq!(t.stamp(fill(Side::Sell, dec!(1), dec!(100))).pnl, None);
        assert_eq!(t.stamp(fill(Side::Buy, dec!(1), dec!(100))).pnl, Some(dec!(0)));
    }

    #[test]
    fn seeded_tracker_matches_against_restored_lots() {
        let t = FillPnlTracker::seeded(&[fill(Side::Buy, dec!(1), dec!(100))]);
        assert_eq!(t.stamp(fill(Side::Sell, dec!(1), dec!(103))).pnl, Some(dec!(3)));
    }

    #[test]
    fn sum_of_stamped_pnl_equals_risk_manager_realized() {
        use crate::risk::{KillSwitch, RiskLimitsConfig, RiskManager};
        use std::sync::atomic::AtomicBool;
        use std::sync::Arc;

        let mut risk = RiskManager::new(
            RiskLimitsConfig {
                capital_usd: dec!(100000),
                max_position_pct: dec!(1.0),
                daily_loss_pct: dec!(0.5),
                max_drawdown_pct: 0.5,
                stale_threshold_ms: 500,
            },
            KillSwitch::new(Arc::new(AtomicBool::new(false))),
        );
        let t = FillPnlTracker::new();
        let mut sum = Decimal::ZERO;
        for f in [
            fill(Side::Buy, dec!(2), dec!(100)),
            fill(Side::Sell, dec!(3), dec!(104)),
            fill(Side::Buy, dec!(2), dec!(99)),
            fill(Side::Sell, dec!(1), dec!(101)),
        ] {
            let stamped = t.stamp(f);
            sum += stamped.pnl.unwrap_or_default();
            risk.on_fill(&stamped, stamped.price);
        }
        assert_eq!(risk.pnl_snapshot(dec!(100)).realized, sum);
    }
}
