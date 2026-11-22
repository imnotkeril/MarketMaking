//! Clock offset between this host and the exchanges (G8, R-14).
//!
//! Every market-data trade carries an exchange timestamp; the difference to
//! the local receive time is one sample of `offset = local - exchange`
//! (positive = local clock ahead, negative = behind; network latency adds a
//! small positive bias). Samples are kept per venue, each venue's median is
//! taken, and the offset is the median of those venue medians, so a single
//! odd venue or a latency spike cannot move it.
//!
//! The Docker Desktop VM clock is known to drift by seconds (see
//! known-traps), so staleness checks never use exchange time; this module only
//! decides whether drift is large enough to halt.

use std::collections::{HashMap, VecDeque};

use chrono::{DateTime, Utc};
use shared_core::types::Venue;

/// Samples kept per venue.
const WINDOW: usize = 200;
/// Samples a venue needs before its median counts.
const MIN_SAMPLES: usize = 20;

/// Rolling estimator of `local - exchange` clock offset.
#[derive(Debug, Default)]
pub struct ClockOffsetEstimator {
    samples: HashMap<Venue, VecDeque<i64>>,
}

impl ClockOffsetEstimator {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records one trade: `exchange_ts` is the venue's event time,
    /// `received_at` the local clock when it arrived.
    pub fn observe(&mut self, venue: Venue, exchange_ts: DateTime<Utc>, received_at: DateTime<Utc>) {
        let q = self.samples.entry(venue).or_default();
        if q.len() == WINDOW {
            q.pop_front();
        }
        q.push_back((received_at - exchange_ts).num_milliseconds());
    }

    /// Median offset in ms (`local - exchange`), or `None` until at least one
    /// venue has enough samples.
    #[must_use]
    pub fn offset_ms(&self) -> Option<i64> {
        let mut medians: Vec<i64> = self
            .samples
            .values()
            .filter(|q| q.len() >= MIN_SAMPLES)
            .map(|q| median(q.iter().copied().collect()))
            .collect();
        if medians.is_empty() {
            None
        } else {
            Some(median(std::mem::take(&mut medians)))
        }
    }

    /// `Some(reason)` when `|offset|` exceeds `max_abs_ms`.
    #[must_use]
    pub fn drift_breach(&self, max_abs_ms: i64) -> Option<String> {
        let offset = self.offset_ms()?;
        (offset.abs() > max_abs_ms).then(|| {
            let side = if offset < 0 { "behind" } else { "ahead of" };
            format!("clock drift {offset} ms: local clock is {side} the exchanges (limit {max_abs_ms} ms)")
        })
    }
}

/// Median of a non-empty list (mean of the two middle values when even).
fn median(mut v: Vec<i64>) -> i64 {
    v.sort_unstable();
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        i64::midpoint(v[n / 2 - 1], v[n / 2])
    }
}

#[cfg(test)]
mod tests {
    use chrono::Duration;

    use super::*;

    fn feed(est: &mut ClockOffsetEstimator, venue: Venue, n: usize, offset_ms: i64) {
        let now = Utc::now();
        for _ in 0..n {
            // local = exchange + offset
            est.observe(venue, now - Duration::milliseconds(offset_ms), now);
        }
    }

    #[test]
    fn should_report_nothing_until_a_venue_has_enough_samples() {
        let mut est = ClockOffsetEstimator::new();
        feed(&mut est, Venue::Binance, MIN_SAMPLES - 1, 100);
        assert_eq!(est.offset_ms(), None);
        assert_eq!(est.drift_breach(1000), None);
        feed(&mut est, Venue::Binance, 1, 100);
        assert_eq!(est.offset_ms(), Some(100));
    }

    #[test]
    fn should_not_breach_for_normal_latency() {
        let mut est = ClockOffsetEstimator::new();
        feed(&mut est, Venue::Binance, 50, 120);
        feed(&mut est, Venue::Kraken, 50, 250);
        assert_eq!(est.drift_breach(5_000), None);
    }

    #[test]
    fn should_breach_when_local_clock_is_far_ahead() {
        let mut est = ClockOffsetEstimator::new();
        for v in [Venue::Binance, Venue::Coinbase, Venue::Kraken] {
            feed(&mut est, v, 30, 60_000);
        }
        let reason = est.drift_breach(5_000).expect("drift must halt");
        assert!(reason.contains("clock drift"), "{reason}");
        assert!(reason.contains("60000"), "{reason}");
    }

    #[test]
    fn should_breach_when_local_clock_is_far_behind() {
        let mut est = ClockOffsetEstimator::new();
        feed(&mut est, Venue::Binance, 30, -8_000);
        assert!(est.drift_breach(5_000).is_some());
        // the same 8 s drift is tolerated under a larger threshold
        assert!(est.drift_breach(30_000).is_none());
    }

    #[test]
    fn should_ignore_a_latency_spike_inside_the_window() {
        let mut est = ClockOffsetEstimator::new();
        feed(&mut est, Venue::Binance, 40, 100);
        feed(&mut est, Venue::Binance, 3, 90_000);
        assert_eq!(est.offset_ms(), Some(100));
    }

    #[test]
    fn should_not_let_one_odd_venue_decide() {
        let mut est = ClockOffsetEstimator::new();
        feed(&mut est, Venue::Binance, 30, 100);
        feed(&mut est, Venue::Coinbase, 30, 150);
        feed(&mut est, Venue::Kraken, 30, 90_000);
        assert_eq!(est.drift_breach(5_000), None);
    }

    #[test]
    fn should_forget_old_samples_beyond_the_window() {
        let mut est = ClockOffsetEstimator::new();
        feed(&mut est, Venue::Binance, WINDOW, 60_000);
        feed(&mut est, Venue::Binance, WINDOW, 100);
        assert_eq!(est.offset_ms(), Some(100));
    }
}
