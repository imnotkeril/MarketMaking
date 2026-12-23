//! Vol Acceleration (§5.2):
//! `vol_accel = d(realized_vol) / dt`, where `realized_vol` is the
//! annualized standard deviation of log returns over a rolling window.
//!
//! [`VolSampling`] says when a mid becomes a sample: on every book update (the
//! default) or once per interval of book time and per venue ([`VenueVols`]).

use serde::Deserialize;
use shared_core::math::RealizedVolTracker;
use shared_core::types::Venue;

/// `signals.vol_sampling`: when a mid becomes a sample of the volatility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolSampling {
    /// On every book update, all venues in one series. The annualization still
    /// takes `vol_sample_interval_secs` for the spacing, so the result depends
    /// on the update rate, and a price gap between venues counts as a move.
    #[default]
    Update,
    /// Once per `vol_sample_interval_secs` of `Orderbook.timestamp`, each venue
    /// in its own series ([`VenueVols`]).
    Time,
}

/// Tracks realized volatility and its instantaneous rate of change
/// (the difference between consecutive realized-vol readings).
pub struct VolAcceleration {
    tracker: RealizedVolTracker,
    last_vol: Option<f64>,
    last_accel: f64,
}

impl VolAcceleration {
    /// `window_size` = number of log-return samples retained for the
    /// realized-vol calculation (§3.4 `signals.vol_window_size`).
    /// `sample_interval_secs` = expected spacing between `observe()` calls
    /// (§3.4 `signals.vol_sample_interval_secs`).
    #[must_use]
    pub fn new(window_size: usize, sample_interval_secs: f64) -> Self {
        Self {
            tracker: RealizedVolTracker::new(window_size, sample_interval_secs),
            last_vol: None,
            last_accel: 0.0,
        }
    }

    /// Feeds a new mid-price observation and updates the acceleration
    /// reading (difference between the new and previous realized-vol
    /// values).
    pub fn observe(&mut self, mid_price: f64) {
        let vol = self.tracker.observe(mid_price);
        if let Some(prev) = self.last_vol {
            self.last_accel = vol - prev;
        }
        self.last_vol = Some(vol);
    }

    /// Returns the most recently computed `d(realized_vol)/dt` (per-sample
    /// difference in annualized realized volatility).
    #[must_use]
    pub fn value(&self) -> f64 {
        self.last_accel
    }

    /// Returns the current annualized realized volatility.
    #[must_use]
    pub fn realized_vol(&self) -> f64 {
        self.tracker.current()
    }
}

/// Volatility of one venue, sampled on a fixed time grid.
///
/// The sample of a grid point is the last mid stamped at or before it; the
/// first book after the point closes it. Stamps are local receive times, so:
/// * a gap of several intervals: the price stood still as far as we know, every
///   missed point repeats the last mid. The move over the gap then counts once,
///   spread over its real duration;
/// * a gap longer than the whole window: nothing in the window is recent, it
///   starts again from the new book (0 until two returns are in, as at the
///   start of the process);
/// * equal stamps: the later book replaces the earlier one;
/// * a stamp back by up to one interval: a late book, ignored;
/// * a stamp back by more: the clock was set back. The grid continues from the
///   new time, the window is kept.
struct TimedVol {
    vol: VolAcceleration,
    window_size: usize,
    interval_secs: f64,
    /// The same interval, in the microseconds of the grid.
    interval_us: i64,
    /// Samples taken since the window started, at most `window_size`.
    samples: usize,
    /// Stamp (us) and mid of the newest book.
    last: Option<(i64, f64)>,
}

impl TimedVol {
    fn new(window_size: usize, interval_secs: f64) -> Self {
        let interval = std::time::Duration::try_from_secs_f64(interval_secs).unwrap_or_default();
        Self {
            vol: VolAcceleration::new(window_size, interval_secs),
            window_size,
            interval_secs,
            interval_us: i64::try_from(interval.as_micros()).unwrap_or(i64::MAX).max(1),
            samples: 0,
            last: None,
        }
    }

    fn observe(&mut self, ts_us: i64, mid: f64) {
        if let Some((last_us, last_mid)) = self.last {
            let back_us = last_us - ts_us;
            if (1..=self.interval_us).contains(&back_us) {
                return;
            }
            // Grid points in [last, now); none if the clock was set back.
            let closed = self.grid_index(ts_us) - self.grid_index(last_us);
            let closed = usize::try_from(closed).unwrap_or(0);
            if closed > self.window_size {
                self.vol = VolAcceleration::new(self.window_size, self.interval_secs);
                self.samples = 0;
            } else {
                for _ in 0..closed {
                    self.vol.observe(last_mid);
                }
                self.samples = (self.samples + closed).min(self.window_size);
            }
        }
        self.last = Some((ts_us, mid));
    }

    /// Same number for all stamps in `(k, k + 1]` intervals: a stamp on a grid
    /// point still belongs to that point.
    fn grid_index(&self, ts_us: i64) -> i64 {
        (ts_us - 1).div_euclid(self.interval_us)
    }
}

/// One [`TimedVol`] per venue ([`VolSampling::Time`]).
///
/// The readings are those of one reference venue: the one with the most samples
/// in its window, the first in routing order if several have as many, so
/// normally Binance. A venue whose newest book is a whole window older than the
/// newest of all is out. A lead venue that goes away is thus replaced, and takes
/// over again only when its window is full.
pub struct VenueVols {
    venues: [(Venue, TimedVol); Venue::ALL.len()],
    /// A window in microseconds.
    window_us: i64,
}

impl VenueVols {
    /// `window_size` samples, one every `interval_secs`.
    #[must_use]
    pub fn new(window_size: usize, interval_secs: f64) -> Self {
        let venues = Venue::ALL.map(|v| (v, TimedVol::new(window_size, interval_secs)));
        let window_us = venues[0].1.interval_us.saturating_mul(i64::try_from(window_size).unwrap_or(i64::MAX));
        Self { venues, window_us }
    }

    /// Feeds the mid of a book of `venue`, stamped `ts_us` (Unix microseconds).
    pub fn observe(&mut self, venue: Venue, ts_us: i64, mid: f64) {
        for (_, vol) in self.venues.iter_mut().filter(|(v, _)| *v == venue) {
            vol.observe(ts_us, mid);
        }
    }

    /// The readings of the reference venue; `None` before the first book.
    #[must_use]
    pub fn reference(&self) -> Option<&VolAcceleration> {
        let stamp = |v: &TimedVol| v.last.map(|(ts_us, _)| ts_us);
        let newest = self.venues.iter().filter_map(|(_, v)| stamp(v)).max()?;
        self.venues
            .iter()
            .map(|(_, v)| v)
            .filter(|v| stamp(v).is_some_and(|ts_us| newest - ts_us <= self.window_us))
            .rev() // `max_by_key` keeps the last of equals
            .max_by_key(|v| v.samples)
            .map(|v| &v.vol)
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn no_observations_is_zero() {
        let va = VolAcceleration::new(10, 1.0);
        assert!((va.value() - 0.0).abs() < 1e-9);
        assert!((va.realized_vol() - 0.0).abs() < 1e-9);
    }

    #[test]
    fn single_observation_is_zero_accel() {
        let mut va = VolAcceleration::new(10, 1.0);
        va.observe(100.0);
        assert!((va.value() - 0.0).abs() < 1e-9);
    }

    #[test]
    fn rising_volatility_gives_positive_acceleration() {
        let mut va = VolAcceleration::new(20, 1.0);
        // Flat prices first: zero vol.
        va.observe(100.0);
        va.observe(100.0);
        va.observe(100.0);
        let flat_vol = va.realized_vol();
        assert!((flat_vol - 0.0).abs() < 1e-9);

        // Now introduce a large jump -> vol should increase.
        va.observe(150.0);
        let jump_vol = va.realized_vol();
        assert!(jump_vol > flat_vol);
        // Acceleration = jump_vol - flat_vol > 0
        assert!(va.value() > 0.0);
    }

    const SEC: i64 = 1_000_000;

    /// The volatility of prices taken one a second.
    fn sampled(prices: &[f64]) -> f64 {
        let mut va = VolAcceleration::new(10, 1.0);
        for price in prices {
            va.observe(*price);
        }
        va.realized_vol()
    }

    /// Books `(ms, mid)`; the last one only closes the points before it.
    fn timed(books: &[(i64, f64)]) -> TimedVol {
        let mut vol = TimedVol::new(10, 1.0);
        for (ms, mid) in books {
            vol.observe(ms * 1_000, *mid);
        }
        vol
    }

    #[test]
    fn should_sample_the_last_mid_at_or_before_the_grid_point() {
        let vol = timed(&[(100, 1.0), (900, 100.0), (1_000, 101.0), (1_001, 7.0), (1_999, 103.0), (2_500, 0.0)]);
        assert_eq!(vol.samples, 2);
        assert_eq!(vol.vol.realized_vol(), sampled(&[101.0, 103.0]));
    }

    #[test]
    fn should_repeat_the_last_mid_over_a_gap() {
        let vol = timed(&[(500, 100.0), (1_500, 101.0), (5_500, 103.0), (6_500, 0.0)]);
        assert_eq!(vol.vol.realized_vol(), sampled(&[100.0, 101.0, 101.0, 101.0, 101.0, 103.0]));
        assert!(vol.vol.realized_vol() > 0.0);
    }

    #[test]
    fn should_start_again_after_a_gap_longer_than_the_window() {
        let mut vol = timed(&[(500, 100.0), (1_500, 101.0), (2_500, 99.0), (3_500, 104.0)]);
        vol.observe(13 * SEC + SEC / 2, 200.0); // 10 points: the window
        assert_eq!(vol.samples, 10);
        vol.observe(24 * SEC + SEC / 2, 300.0); // 11
        assert_eq!((vol.samples, vol.vol.realized_vol()), (0, 0.0));
        for (i, mid) in (25..).zip([301.0, 299.0, 1.0]) {
            vol.observe(i * SEC + SEC / 2, mid);
        }
        assert_eq!(vol.vol.realized_vol(), sampled(&[300.0, 301.0, 299.0]), "nothing from before the gap");
    }

    #[test]
    fn should_take_the_later_of_two_books_with_one_stamp() {
        let vol = timed(&[(500, 100.0), (1_500, 5.0), (1_500, 101.0), (2_500, 100.0), (3_500, 0.0)]);
        assert_eq!(vol.vol.realized_vol(), sampled(&[100.0, 101.0, 100.0]));
    }

    #[test]
    fn should_ignore_a_late_book() {
        let vol = timed(&[(500, 100.0), (1_500, 101.0), (2_100, 100.0), (1_100, 5.0), (3_500, 0.0)]);
        assert_eq!(vol.vol.realized_vol(), sampled(&[100.0, 101.0, 100.0]));
    }

    #[test]
    fn should_go_on_from_the_new_time_when_the_clock_is_set_back() {
        let hour = 3_600_000;
        let vol = timed(&[(hour + 500, 100.0), (hour + 1_500, 101.0), (hour + 2_500, 7.0), (500, 103.0), (1_500, 102.0), (2_500, 0.0)]);
        assert_eq!(vol.vol.realized_vol(), sampled(&[100.0, 101.0, 103.0, 102.0]));
    }
}
