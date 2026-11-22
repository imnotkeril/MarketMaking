//! Large Print Detector (§5.2):
//! `large_print = trade.size > LARGE_PRINT_THRESHOLD` (default 10 ETH);
//! `tail_detected = count(large_prints in last 60s) > TAIL_THRESHOLD`.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::math::TimeWindow;
use shared_core::types::Trade;

/// Tracks individual "large print" trades (size above threshold) and
/// detects a "tail" — a cluster of large prints within a trailing window.
pub struct LargePrintDetector {
    threshold: Decimal,
    tail_window: TimeWindow,
    tail_window_secs: u64,
    tail_threshold: usize,
}

impl LargePrintDetector {
    /// `threshold` = minimum trade size to count as a "large print"
    /// (§3.4 `signals.large_print_threshold_eth`).
    /// `tail_window_secs` = trailing window for the tail count
    /// (§3.4 `signals.large_print_tail_window_secs`).
    /// `tail_threshold` = number of large prints within the window required
    /// to flag a "tail" (§3.4 `signals.large_print_tail_threshold`).
    #[must_use]
    pub fn new(threshold: Decimal, tail_window_secs: u64, tail_threshold: usize) -> Self {
        Self {
            threshold,
            tail_window: TimeWindow::new(chrono::Duration::seconds(tail_window_secs as i64)),
            tail_window_secs,
            tail_threshold,
        }
    }

    /// Records a trade; if it qualifies as a "large print" it is added to
    /// the trailing window used for tail detection.
    pub fn on_trade(&mut self, trade: &Trade) {
        self.on_trade_at(trade, Utc::now());
    }

    /// Like [`Self::on_trade`], stamping the entry with `received_at` (local
    /// receive time, R-17) so a skewed host clock cannot stretch the window.
    pub fn on_trade_at(&mut self, trade: &Trade, received_at: DateTime<Utc>) {
        if trade.size > self.threshold {
            self.tail_window.push(received_at, 1.0);
        }
    }

    /// Returns `true` if the most recent trade was itself a large print.
    #[must_use]
    pub fn is_large_print(&self, trade: &Trade) -> bool {
        trade.size > self.threshold
    }

    /// Returns `true` if `count(large_prints in last tail_window_secs) >
    /// tail_threshold`, evicting stale entries relative to `now`.
    pub fn tail_active(&self, now: DateTime<Utc>) -> bool {
        let cutoff = now - chrono::Duration::seconds(self.tail_window_secs as i64);
        let count = self
            .tail_window
            .iter()
            .filter(|(ts, _)| *ts >= cutoff)
            .count();
        count > self.tail_threshold
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::{Side, Venue};

    fn trade(size: Decimal, ts: DateTime<Utc>) -> Trade {
        Trade {
            trade_id: "t1".to_string(),
            venue: Venue::Binance,
            side: Side::Buy,
            size,
            price: dec!(2000),
            timestamp: ts,
            is_our_fill: false,
        }
    }

    fn feed(lp: &mut LargePrintDetector, t: &Trade) {
        let ts = t.timestamp;
        lp.on_trade_at(t, ts);
    }

    #[test]
    fn should_window_large_prints_by_receive_time_when_exchange_clock_is_ahead() {
        let received = Utc::now();
        let exchange_ts = received + chrono::Duration::seconds(8);
        let mut lp = LargePrintDetector::new(dec!(10), 60, 0);
        lp.on_trade_at(&trade(dec!(15), exchange_ts), received);
        assert!(lp.tail_active(received + chrono::Duration::seconds(59)));
        assert!(!lp.tail_active(received + chrono::Duration::seconds(61)));
    }

    #[test]
    fn small_trade_is_not_large_print() {
        let lp = LargePrintDetector::new(dec!(10), 60, 3);
        assert!(!lp.is_large_print(&trade(dec!(5), Utc::now())));
    }

    #[test]
    fn large_trade_is_large_print() {
        let lp = LargePrintDetector::new(dec!(10), 60, 3);
        assert!(lp.is_large_print(&trade(dec!(15), Utc::now())));
    }

    #[test]
    fn exact_threshold_is_not_large_print() {
        let lp = LargePrintDetector::new(dec!(10), 60, 3);
        assert!(!lp.is_large_print(&trade(dec!(10), Utc::now())));
    }

    #[test]
    fn tail_inactive_below_threshold_count() {
        let now = Utc::now();
        let mut lp = LargePrintDetector::new(dec!(10), 60, 3);
        feed(&mut lp, &trade(dec!(15), now));
        feed(&mut lp, &trade(dec!(20), now));
        feed(&mut lp, &trade(dec!(25), now));
        // 3 large prints, threshold 3 -> need STRICTLY greater than 3
        assert!(!lp.tail_active(now));
    }

    #[test]
    fn tail_active_above_threshold_count() {
        let now = Utc::now();
        let mut lp = LargePrintDetector::new(dec!(10), 60, 3);
        for _ in 0..4 {
            feed(&mut lp, &trade(dec!(15), now));
        }
        assert!(lp.tail_active(now));
    }

    #[test]
    fn old_large_prints_outside_window_dont_count() {
        let now = Utc::now();
        let old = now - chrono::Duration::seconds(120);
        let mut lp = LargePrintDetector::new(dec!(10), 60, 0);
        feed(&mut lp, &trade(dec!(15), old));
        // old print outside the 60s window -> count 0, not > 0
        assert!(!lp.tail_active(now));
    }
}
