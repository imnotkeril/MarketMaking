//! Cumulative Delta (§5.2): `Σ(buy_volume - sell_volume)` over a rolling
//! time window `W`.

use chrono::{DateTime, Utc};
use shared_core::math::{to_f64, TimeWindow};
use shared_core::types::Trade;

/// Tracks signed trade volume (buy = `+size`, sell = `-size`) over a
/// rolling time window and reports the running sum.
pub struct CumulativeDelta {
    window: TimeWindow,
}

impl CumulativeDelta {
    /// `window_secs` is the rolling window `W` (§3.4
    /// `signals.cum_delta_window_secs`).
    #[must_use]
    pub fn new(window_secs: u64) -> Self {
        Self {
            window: TimeWindow::new(chrono::Duration::seconds(window_secs as i64)),
        }
    }

    /// Records a trade's signed volume (buy aggressor = positive, sell
    /// aggressor = negative).
    pub fn on_trade(&mut self, trade: &Trade) {
        self.on_trade_at(trade, Utc::now());
    }

    /// Like [`Self::on_trade`], stamping the entry with `received_at` (local
    /// receive time). Windows must use the local clock: the exchange
    /// timestamp is only for display, and a skewed host clock would
    /// otherwise stretch or shrink the window (R-17).
    pub fn on_trade_at(&mut self, trade: &Trade, received_at: DateTime<Utc>) {
        let signed = to_f64(trade.size) * trade.side.sign() as f64;
        self.window.push(received_at, signed);
    }

    /// Returns `Σ(buy_volume - sell_volume)` over the trailing
    /// `window_secs`, evicting stale entries relative to `now`.
    pub fn value(&mut self, now: DateTime<Utc>) -> f64 {
        // `TimeWindow::evict_before` subtracts the window itself.
        self.window.evict_before(now);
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

    fn feed(cd: &mut CumulativeDelta, t: &Trade) {
        let ts = t.timestamp;
        cd.on_trade_at(t, ts);
    }

    #[test]
    fn should_window_by_receive_time_when_exchange_clock_is_8s_ahead_of_local() {
        // Local clock 8 s behind the exchange: the trade's exchange timestamp
        // is 8 s older than... no: exchange time is AHEAD, so an old-style
        // window keyed on it keeps the trade 8 s too long.
        let received = Utc::now();
        let exchange_ts = received + Duration::seconds(8);
        let mut cd = CumulativeDelta::new(60);
        cd.on_trade_at(&trade(Side::Buy, dec!(5), exchange_ts), received);
        // 61 s after receipt the trade is outside the 60 s window.
        assert_eq!(cd.value(received + Duration::seconds(61)), 0.0);
        // 59 s after receipt it is still inside.
        let mut cd = CumulativeDelta::new(60);
        cd.on_trade_at(&trade(Side::Buy, dec!(5), exchange_ts), received);
        assert!((cd.value(received + Duration::seconds(59)) - 5.0).abs() < 1e-9);
    }

    #[test]
    fn should_not_extend_window_when_exchange_clock_is_behind_local() {
        // Exchange timestamp 8 s older than receipt: must not be evicted early.
        let received = Utc::now();
        let exchange_ts = received - Duration::seconds(8);
        let mut cd = CumulativeDelta::new(60);
        cd.on_trade_at(&trade(Side::Sell, dec!(2), exchange_ts), received);
        assert!((cd.value(received + Duration::seconds(55)) - (-2.0)).abs() < 1e-9);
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
        feed(&mut cd, &trade(Side::Buy, dec!(1.5), now));
        feed(&mut cd, &trade(Side::Sell, dec!(0.5), now));
        // 1.5 - 0.5 = 1.0
        assert!((cd.value(now) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn only_buys_accumulate_positive() {
        let now = Utc::now();
        let mut cd = CumulativeDelta::new(60);
        feed(&mut cd, &trade(Side::Buy, dec!(2), now));
        feed(&mut cd, &trade(Side::Buy, dec!(3), now));
        assert!((cd.value(now) - 5.0).abs() < 1e-9);
    }

    #[test]
    fn entries_outside_window_are_evicted() {
        let now = Utc::now();
        let old = now - Duration::seconds(120);
        let mut cd = CumulativeDelta::new(60);
        feed(&mut cd, &trade(Side::Buy, dec!(10), old));
        feed(&mut cd, &trade(Side::Sell, dec!(1), now));
        // old buy of 10 should be evicted, leaving only -1
        assert!((cd.value(now) - (-1.0)).abs() < 1e-9);
    }
}
