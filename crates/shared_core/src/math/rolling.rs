//! Rolling-window statistics used by the signal engine (§5.2).
//!
//! Two complementary windows are provided:
//! - [`RollingWindow`]: fixed-capacity ring buffer over `f64` values, with
//!   running sum/mean for O(1) amortized stats. Used for sample-count-based
//!   windows (e.g. "last 200 trades").
//! - [`TimeWindow`]: time-based ring buffer of `(DateTime<Utc>, f64)`,
//!   evicting samples older than a configured duration. Used for
//!   wall-clock windows (e.g. "last 60s").

use std::collections::VecDeque;

use chrono::{DateTime, Duration, Utc};

/// Fixed-capacity rolling window over `f64` samples.
///
/// Oldest sample is evicted once `capacity` is reached. Maintains a running
/// sum so [`RollingWindow::mean`] is O(1).
#[derive(Debug, Clone)]
pub struct RollingWindow {
    capacity: usize,
    buffer: VecDeque<f64>,
    sum: f64,
}

impl RollingWindow {
    /// Creates an empty window with the given capacity.
    ///
    /// # Panics
    /// Panics if `capacity == 0` — this is a configuration error caught at
    /// construction time, not a runtime/data condition (R-02 exemption: this
    /// is effectively a constructor precondition, analogous to `Vec::with_capacity`
    /// misuse). Callers must pass a validated positive capacity from config.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "RollingWindow capacity must be > 0");
        Self {
            capacity,
            buffer: VecDeque::with_capacity(capacity),
            sum: 0.0,
        }
    }

    /// Pushes a new sample, evicting the oldest if at capacity.
    pub fn push(&mut self, value: f64) {
        if self.buffer.len() == self.capacity {
            if let Some(evicted) = self.buffer.pop_front() {
                self.sum -= evicted;
            }
        }
        self.buffer.push_back(value);
        self.sum += value;
    }

    /// Number of samples currently held (`<= capacity`).
    #[must_use]
    pub fn len(&self) -> usize {
        self.buffer.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    #[must_use]
    pub fn is_full(&self) -> bool {
        self.buffer.len() == self.capacity
    }

    /// Sum of all samples currently in the window.
    #[must_use]
    pub fn sum(&self) -> f64 {
        self.sum
    }

    /// Arithmetic mean, or `0.0` if empty.
    #[must_use]
    pub fn mean(&self) -> f64 {
        if self.buffer.is_empty() {
            0.0
        } else {
            #[allow(clippy::cast_precision_loss)]
            let len = self.buffer.len() as f64;
            self.sum / len
        }
    }

    /// Sample standard deviation (Bessel-corrected, n-1 denominator).
    ///
    /// Returns `0.0` if fewer than 2 samples.
    #[must_use]
    pub fn std_dev(&self) -> f64 {
        let n = self.buffer.len();
        if n < 2 {
            return 0.0;
        }
        let mean = self.mean();
        #[allow(clippy::cast_precision_loss)]
        let denom = (n - 1) as f64;
        let variance = self.buffer.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / denom;
        variance.sqrt()
    }

    /// Iterate samples oldest-first.
    pub fn iter(&self) -> impl Iterator<Item = &f64> {
        self.buffer.iter()
    }
}

/// Time-based rolling window: evicts samples older than `window`.
///
/// Used for signals defined over wall-clock windows (e.g. "large prints in
/// last 60s", §5.2 `LargePrintDetector`).
#[derive(Debug, Clone)]
pub struct TimeWindow {
    window: Duration,
    buffer: VecDeque<(DateTime<Utc>, f64)>,
}

impl TimeWindow {
    #[must_use]
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            buffer: VecDeque::new(),
        }
    }

    /// Pushes a new `(timestamp, value)` sample and evicts samples older
    /// than `timestamp - window`.
    pub fn push(&mut self, timestamp: DateTime<Utc>, value: f64) {
        self.buffer.push_back((timestamp, value));
        self.evict_before(timestamp);
    }

    /// Evicts samples older than `now - window` without inserting anything.
    /// Useful for periodic GC even when no new sample has arrived.
    pub fn evict_before(&mut self, now: DateTime<Utc>) {
        let cutoff = now - self.window;
        while let Some((ts, _)) = self.buffer.front() {
            if *ts < cutoff {
                self.buffer.pop_front();
            } else {
                break;
            }
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.buffer.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    /// Sum of values currently within the window.
    #[must_use]
    pub fn sum(&self) -> f64 {
        self.buffer.iter().map(|(_, v)| v).sum()
    }

    /// Count of samples matching a predicate (e.g. "size > threshold").
    pub fn count_matching(&self, mut predicate: impl FnMut(f64) -> bool) -> usize {
        self.buffer.iter().filter(|(_, v)| predicate(*v)).count()
    }

    pub fn iter(&self) -> impl Iterator<Item = &(DateTime<Utc>, f64)> {
        self.buffer.iter()
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn rolling_window_mean_and_eviction() {
        let mut w = RollingWindow::new(3);
        w.push(1.0);
        w.push(2.0);
        w.push(3.0);
        assert_eq!(w.mean(), 2.0);
        assert!(w.is_full());

        // Pushing a 4th evicts the 1.0.
        w.push(4.0);
        assert_eq!(w.len(), 3);
        assert_eq!(w.sum(), 9.0); // 2+3+4
        assert_eq!(w.mean(), 3.0);
    }

    #[test]
    fn rolling_window_std_dev() {
        let mut w = RollingWindow::new(4);
        for v in [2.0, 4.0, 4.0, 4.0] {
            w.push(v);
        }
        // Bessel-corrected std dev of [2,4,4,4] = sqrt(((2-3.5)^2 + 3*(4-3.5)^2)/3)
        // = sqrt((2.25 + 0.75)/3) = sqrt(1.0) = 1.0
        assert!((w.std_dev() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn rolling_window_empty_stats_are_zero() {
        let w = RollingWindow::new(5);
        assert_eq!(w.mean(), 0.0);
        assert_eq!(w.std_dev(), 0.0);
        assert!(w.is_empty());
    }

    #[test]
    #[should_panic(expected = "capacity must be > 0")]
    fn rolling_window_zero_capacity_panics() {
        let _ = RollingWindow::new(0);
    }

    #[test]
    fn time_window_evicts_old_samples() {
        let mut w = TimeWindow::new(Duration::seconds(60));
        let t0 = Utc::now();
        w.push(t0, 1.0);
        w.push(t0 + Duration::seconds(30), 2.0);
        // 61s later, the first sample should be evicted.
        w.push(t0 + Duration::seconds(61), 3.0);

        assert_eq!(w.len(), 2);
        assert_eq!(w.sum(), 5.0); // 2 + 3
    }

    #[test]
    fn time_window_count_matching() {
        let mut w = TimeWindow::new(Duration::seconds(60));
        let t0 = Utc::now();
        for size in [1.0, 15.0, 3.0, 25.0] {
            w.push(t0, size);
        }
        assert_eq!(w.count_matching(|v| v > 10.0), 2);
    }
}
