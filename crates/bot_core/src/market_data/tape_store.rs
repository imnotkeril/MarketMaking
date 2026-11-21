//! Rolling trade-tape store (§5.1): retains recent [`Trade`] prints across
//! all venues for `tape_window_secs` (config), used by the dashboard tape
//! panel (1.5) and as a feed source for the signal engine.

use std::collections::VecDeque;

use chrono::{DateTime, Duration, Utc};
use shared_core::types::Trade;

/// Time-bounded ring buffer of [`Trade`] prints.
#[derive(Debug)]
pub struct TapeStore {
    window: Duration,
    trades: VecDeque<Trade>,
}

impl TapeStore {
    /// Creates a new store retaining trades for `window_secs` seconds.
    #[must_use]
    pub fn new(window_secs: u64) -> Self {
        Self {
            window: Duration::seconds(window_secs.try_into().unwrap_or(i64::MAX)),
            trades: VecDeque::new(),
        }
    }

    /// Pushes a new trade and evicts trades older than the configured
    /// window relative to `trade.timestamp`.
    pub fn push(&mut self, trade: Trade) {
        let cutoff = trade.timestamp - self.window;
        self.trades.push_back(trade);
        while let Some(front) = self.trades.front() {
            if front.timestamp < cutoff {
                self.trades.pop_front();
            } else {
                break;
            }
        }
    }

    /// Evicts trades older than `now - window` without inserting anything
    /// (periodic GC for venues that have gone quiet).
    pub fn evict_before(&mut self, now: DateTime<Utc>) {
        let cutoff = now - self.window;
        while let Some(front) = self.trades.front() {
            if front.timestamp < cutoff {
                self.trades.pop_front();
            } else {
                break;
            }
        }
    }

    /// Returns all trades currently retained, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &Trade> {
        self.trades.iter()
    }

    /// Returns the most recent `n` trades, oldest first.
    #[must_use]
    pub fn recent(&self, n: usize) -> Vec<Trade> {
        let len = self.trades.len();
        let skip = len.saturating_sub(n);
        self.trades.iter().skip(skip).cloned().collect()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.trades.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.trades.is_empty()
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use rust_decimal_macros::dec;
    use shared_core::types::{Side, Venue};
    use uuid::Uuid;

    use super::*;

    fn trade(ts: DateTime<Utc>) -> Trade {
        Trade {
            trade_id: Uuid::new_v4().to_string(),
            venue: Venue::Binance,
            side: Side::Buy,
            size: dec!(1.0),
            price: dec!(2000),
            timestamp: ts,
            is_our_fill: false,
        }
    }

    #[test]
    fn evicts_trades_older_than_window() {
        let mut tape = TapeStore::new(60);
        let t0 = Utc::now();
        tape.push(trade(t0));
        tape.push(trade(t0 + Duration::seconds(30)));
        tape.push(trade(t0 + Duration::seconds(61)));

        assert_eq!(tape.len(), 2);
    }

    #[test]
    fn recent_returns_last_n_oldest_first() {
        let mut tape = TapeStore::new(60);
        let t0 = Utc::now();
        for i in 0..5 {
            tape.push(trade(t0 + Duration::seconds(i)));
        }

        let recent = tape.recent(2);
        assert_eq!(recent.len(), 2);
        assert!(recent[0].timestamp < recent[1].timestamp);
    }

    #[test]
    fn empty_store_recent_returns_empty() {
        let tape = TapeStore::new(60);
        assert!(tape.is_empty());
        assert_eq!(tape.recent(10).len(), 0);
    }
}
