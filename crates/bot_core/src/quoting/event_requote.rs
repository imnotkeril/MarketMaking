//! Event-driven requote (S3-E01): pacing and the per-venue order budget.
//!
//! A book update of a venue re-runs the requote decision for that venue at
//! once instead of waiting for the next cycle. Two guards keep that from
//! flooding the venue:
//! - `min_requote_ms`: no two event requotes of one venue closer than this
//!   (measured from the last requote sent on any path);
//! - [`OrderBudget`]: the Places sent to one venue in the risk order-rate
//!   window (`risk.max_orders_per_window` per `risk.order_rate_window_secs`).
//!   The event path leaves [`EVENT_RESERVE_ORDERS`] of it to the cycle, so the
//!   fallback refresh is never starved; neither path ever exceeds the cap.

use std::collections::{HashMap, VecDeque};

use chrono::{DateTime, Utc};
use shared_core::types::Venue;

/// Places of the budget the event path leaves to the cycle (two requotes).
pub const EVENT_RESERVE_ORDERS: usize = 4;

/// What started a requote of a venue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequoteTrigger {
    /// The fixed cycle (`quoting.cycle_interval_ms`).
    Cycle,
    /// A book update of the venue (S3-E01).
    BookEvent,
    /// A lead move that pulls a side of this venue (S3-E02).
    Pull,
}

/// `quoting.event_driven` / `min_requote_ms` plus the risk order-rate cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventRequoteSettings {
    pub enabled: bool,
    pub min_requote_ms: u64,
    /// `risk.max_orders_per_window`.
    pub max_orders_per_window: usize,
    /// `risk.order_rate_window_secs` in ms.
    pub window_ms: i64,
}

impl Default for EventRequoteSettings {
    /// Off, and an unlimited budget: the engine behaves as before S3-E01.
    fn default() -> Self {
        Self { enabled: false, min_requote_ms: 100, max_orders_per_window: usize::MAX, window_ms: 10_000 }
    }
}

/// Places sent per venue within a sliding window.
#[derive(Debug, Clone)]
pub struct OrderBudget {
    cap: usize,
    window_ms: i64,
    sent: HashMap<Venue, VecDeque<DateTime<Utc>>>,
}

impl OrderBudget {
    #[must_use]
    pub fn new(cap: usize, window_ms: i64) -> Self {
        Self { cap, window_ms: window_ms.max(1), sent: HashMap::new() }
    }

    /// Places still allowed on `venue` at `now`.
    pub fn remaining(&mut self, venue: Venue, now: DateTime<Utc>) -> usize {
        let window_ms = self.window_ms;
        let q = self.sent.entry(venue).or_default();
        while q.front().is_some_and(|t| (now - *t).num_milliseconds() >= window_ms) {
            q.pop_front();
        }
        self.cap.saturating_sub(q.len())
    }

    /// `n` more Places fit on `venue` while `reserve` of the budget stays unused.
    pub fn allows(&mut self, venue: Venue, n: usize, reserve: usize, now: DateTime<Utc>) -> bool {
        self.remaining(venue, now) >= n.saturating_add(reserve)
    }

    /// Records `n` Places sent to `venue` at `now`.
    pub fn record(&mut self, venue: Venue, n: usize, now: DateTime<Utc>) {
        if self.cap == usize::MAX {
            return; // unlimited: nothing to track
        }
        let q = self.sent.entry(venue).or_default();
        q.extend(std::iter::repeat_n(now, n));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(ms: i64) -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp_millis(1_700_000_000_000 + ms).expect("ts")
    }

    #[test]
    fn budget_counts_places_per_venue_in_a_sliding_window() {
        let mut b = OrderBudget::new(4, 10_000);
        b.record(Venue::Binance, 2, t(0));
        b.record(Venue::Binance, 2, t(5_000));
        assert_eq!(b.remaining(Venue::Binance, t(5_000)), 0);
        assert_eq!(b.remaining(Venue::Kraken, t(5_000)), 4, "other venues have their own budget");
        assert!(!b.allows(Venue::Binance, 2, 0, t(9_999)));
        assert_eq!(b.remaining(Venue::Binance, t(10_000)), 2, "the first two left the window");
        assert!(b.allows(Venue::Binance, 2, 0, t(10_000)));
        assert!(!b.allows(Venue::Binance, 2, 1, t(10_000)), "reserve is kept");
    }

    #[test]
    fn unlimited_budget_always_allows() {
        let mut b = OrderBudget::new(usize::MAX, 10_000);
        b.record(Venue::Binance, 1_000, t(0));
        assert!(b.allows(Venue::Binance, 2, EVENT_RESERVE_ORDERS, t(0)));
    }
}
