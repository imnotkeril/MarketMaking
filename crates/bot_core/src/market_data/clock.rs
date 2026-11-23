//! Clock offset between this host and the exchanges (G8, R-14).
//!
//! Every market-data trade carries an exchange timestamp; the difference to
//! the local receive time is one sample of `offset = local - exchange`
//! (positive = local clock ahead, negative = behind). Network latency, queueing
//! and replayed history only ever make a sample LARGER than the true offset,
//! so each venue is summarised by a low quantile (10th percentile, the
//! classic min-filter) of its recent samples, and the estimate is the median
//! of those venue values, so one odd venue cannot move it.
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
/// A venue whose newest sample is older than this (relative to the newest
/// sample of any venue) is ignored by the halt rule: a disconnected or quiet
/// venue keeps its last offsets forever and must not veto a real drift.
const FRESH_MS: i64 = 60_000;

/// Rolling estimator of `local - exchange` clock offset.
#[derive(Debug, Default)]
pub struct ClockOffsetEstimator {
    samples: HashMap<Venue, VecDeque<i64>>,
    last_seen: HashMap<Venue, DateTime<Utc>>,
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
        self.last_seen.insert(venue, received_at);
    }

    /// Median offset in ms (`local - exchange`), or `None` until at least one
    /// venue has enough samples.
    #[must_use]
    pub fn offset_ms(&self) -> Option<i64> {
        let mut medians: Vec<i64> = self
            .samples
            .values()
            .filter(|q| q.len() >= MIN_SAMPLES)
            .map(low_quantile)
            .collect();
        if medians.is_empty() {
            None
        } else {
            Some(median(std::mem::take(&mut medians)))
        }
    }

    /// Per-venue offsets (venues with enough samples), sorted by venue.
    #[must_use]
    pub fn venue_offsets(&self) -> Vec<(Venue, i64)> {
        let mut out: Vec<(Venue, i64)> = self
            .samples
            .iter()
            .filter(|(_, q)| q.len() >= MIN_SAMPLES)
            .map(|(v, q)| (*v, low_quantile(q)))
            .collect();
        out.sort_by_key(|(v, _)| v.as_str());
        out
    }

    /// `Some(reason)` when the local clock is provably off by more than
    /// `max_abs_ms`, judged over FRESH venues only (newest sample within
    /// `FRESH_MS` of the newest sample overall).
    ///
    /// Latency, queueing and replayed history only ever make a sample larger,
    /// never smaller, so:
    /// * behind: the SMALLEST venue offset below `-max_abs_ms` is proof on
    ///   its own (no delay can produce it), whatever other venues report;
    /// * ahead: every fresh venue must be above `+max_abs_ms`, because one
    ///   venue delivering old event times (backfill after a reconnect) looks
    ///   exactly like a local clock ahead. The smallest offset is reported.
    #[must_use]
    pub fn drift_breach(&self, max_abs_ms: i64) -> Option<String> {
        let newest = self.last_seen.values().max()?;
        let fresh: Vec<i64> = self
            .samples
            .iter()
            .filter(|(v, q)| {
                q.len() >= MIN_SAMPLES
                    && self.last_seen.get(*v).is_some_and(|t| (*newest - *t).num_milliseconds() <= FRESH_MS)
            })
            .map(|(_, q)| low_quantile(q))
            .collect();
        let min = *fresh.iter().min()?;
        let breach = min < -max_abs_ms || min > max_abs_ms;
        breach.then(|| {
            let side = if min < 0 { "behind" } else { "ahead of" };
            format!("clock drift {min} ms: local clock is {side} the exchanges (limit {max_abs_ms} ms)")
        })
    }
}

/// 10th percentile of a non-empty sample set.
fn low_quantile(q: &VecDeque<i64>) -> i64 {
    let mut v: Vec<i64> = q.iter().copied().collect();
    v.sort_unstable();
    v[v.len() / 10]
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
    fn should_ignore_a_backlog_of_old_trades_once_fresh_ones_arrive() {
        // A venue that replays recent history on (re)connect delivers trades
        // minutes old: 50 samples at +200 s, then live ones at ~100 ms.
        let mut est = ClockOffsetEstimator::new();
        feed(&mut est, Venue::Binance, 50, 200_000);
        feed(&mut est, Venue::Binance, 12, 100);
        assert_eq!(est.offset_ms(), Some(100));
        assert_eq!(est.drift_breach(5_000), None);
    }

    #[test]
    fn should_not_halt_when_one_of_two_venues_reports_stale_event_times() {
        // Live 2026-11-23: Coinbase delivered trades ~55 min old while
        // Binance sat at -860 ms; the two-venue median (a mean) tripped G8.
        let mut est = ClockOffsetEstimator::new();
        feed(&mut est, Venue::Binance, 30, -860);
        feed(&mut est, Venue::Coinbase, 30, 3_310_202);
        assert_eq!(est.drift_breach(30_000), None);
    }

    fn feed_at(est: &mut ClockOffsetEstimator, venue: Venue, n: usize, offset_ms: i64, at: DateTime<Utc>) {
        for _ in 0..n {
            est.observe(venue, at - Duration::milliseconds(offset_ms), at);
        }
    }

    #[test]
    fn should_halt_when_a_frozen_venue_would_otherwise_veto_a_real_drift() {
        // S2R-01: Kraken disconnects at -200 ms; later the local clock runs
        // 45 s ahead on the venues that still publish.
        let mut est = ClockOffsetEstimator::new();
        let t0 = Utc::now();
        feed_at(&mut est, Venue::Kraken, 30, -200, t0);
        let later = t0 + Duration::seconds(120);
        feed_at(&mut est, Venue::Binance, 30, 45_000, later);
        feed_at(&mut est, Venue::Coinbase, 30, 45_000, later);
        let reason = est.drift_breach(30_000).expect("stale venue must not veto");
        assert!(reason.contains("ahead"), "{reason}");
    }

    #[test]
    fn should_halt_behind_even_when_another_venue_replays_old_trades() {
        // S2R-01: local clock 60 s behind while one venue backfills history.
        let mut est = ClockOffsetEstimator::new();
        feed(&mut est, Venue::Binance, 30, -60_000);
        feed(&mut est, Venue::Coinbase, 30, 3_310_202);
        let reason = est.drift_breach(30_000).expect("behind is provable by one venue");
        assert!(reason.contains("behind") && reason.contains("-60000"), "{reason}");
    }

    #[test]
    fn should_halt_on_the_smallest_offset_when_every_venue_is_far_ahead() {
        let mut est = ClockOffsetEstimator::new();
        feed(&mut est, Venue::Binance, 30, 45_000);
        feed(&mut est, Venue::Coinbase, 30, 3_000_000);
        let reason = est.drift_breach(30_000).expect("drift on every venue must halt");
        assert!(reason.contains("45000"), "{reason}");
    }

    #[test]
    fn should_expose_per_venue_offsets_sorted() {
        let mut est = ClockOffsetEstimator::new();
        feed(&mut est, Venue::Kraken, 25, 300);
        feed(&mut est, Venue::Binance, 25, 100);
        feed(&mut est, Venue::Coinbase, 5, 999); // too few samples: omitted
        assert_eq!(est.venue_offsets(), vec![(Venue::Binance, 100), (Venue::Kraken, 300)]);
    }

    #[test]
    fn should_forget_old_samples_beyond_the_window() {
        let mut est = ClockOffsetEstimator::new();
        feed(&mut est, Venue::Binance, WINDOW, 60_000);
        feed(&mut est, Venue::Binance, WINDOW, 100);
        assert_eq!(est.offset_ms(), Some(100));
    }
}
