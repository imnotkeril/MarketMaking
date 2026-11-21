//! Cumulative Delta (§5.2): `Σ(buy_volume - sell_volume)` over a rolling
//! time window `W`.

use chrono::{DateTime, Utc};
use shared_core::math::{to_f64, TimeWindow};
use shared_core::types::Trade;

/// Tracks signed trade volume (buy = `+size`, sell = `-size`) over a
/// rolling time window and reports the running sum.
pub struct CumulativeDelta {
    window: TimeWindow,
    window_secs: u64,
}

impl CumulativeDelta {
    /// `window_secs` is the rolling window `W` (§3.4
    /// `signals.cum_delta_window_secs`).
    #[must_use]
    pub fn new(window_secs: u64) -> Self {
        Self {
            window: TimeWindow::new(chrono::Duration::seconds(window_secs as i64)),
            window_secs,
        }
    }

    /// Records a trade's signed volume (buy aggressor = positive, sell
    /// aggressor = negative).
    pub fn on_trade(&mut self, trade: &Trade) {
        let signed = to_f64(trade.size) * trade.side.sign() as f64;
        self.window.push(trade.timestamp, signed);
    }

    /// Returns `Σ(buy_volume - sell_volume)` over the trailing
    /// `window_secs`, evicting stale entries relative to `now`.
    pub fn value(&mut self, now: DateTime<Utc>) -> f64 {
        self.window.evict_before(now - chrono::Duration::seconds(self.window_secs as i64));
        self.window.sum()
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use shared_core::types::Side;
    use chrono::Duration;
    use rust_decimal_macros::dec;
    use shared_core::types::Venue;

    fn trade(side: Side, size: rust_decimal::Decimal, ts: DateTime<Utc>) -> Trade {
        Trade {
            trade_id: "t1".to_string(),
            venue: Venue::Binance,
            side,
            size,
            price: dec!(2000),
            timestamp: ts,
            is_our_fill: false,
        }
    }

    #[test]
    fn empty_window_is_zero() {
        let mut cd = CumulativeDelta::new(60);
        assert_eq!(cd.value(Utc::now()), 0.0);
    }

    #[test]
    fn buys_and_sells_offset() {
        let now = Utc::now();
        let mut cd = CumulativeDelta::new(60);
        cd.on_trade(&trade(Side::Buy, dec!(1.5), now));
        cd.on_trade(&trade(Side::Sell, dec!(0.5), now));
        // 1.5 - 0.5 = 1.0
        assert!((cd.value(now) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn only_buys_accumulate_positive() {
        let now = Utc::now();
        let mut cd = CumulativeDelta::new(60);
        cd.on_trade(&trade(Side::Buy, dec!(2), now));
        cd.on_trade(&trade(Side::Buy, dec!(3), now));
        assert!((cd.value(now) - 5.0).abs() < 1e-9);
    }

    #[test]
    fn entries_outside_window_are_evicted() {
        let now = Utc::now();
        let old = now - Duration::seconds(120);
        let mut cd = CumulativeDelta::new(60);
        cd.on_trade(&trade(Side::Buy, dec!(10), old));
        cd.on_trade(&trade(Side::Sell, dec!(1), now));
        // old buy of 10 should be evicted, leaving only -1
        assert!((cd.value(now) - (-1.0)).abs() < 1e-9);
    }
}
