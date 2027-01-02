//! Vol Acceleration (§5.2):
//! `vol_accel = d(realized_vol) / dt`, where `realized_vol` is the
//! annualized standard deviation of log returns over a rolling window.
//!
//! [`VolSampling`] says when a mid becomes a sample: on every book update (the
//! default) or once per interval of book time and per venue ([`VenueVols`]).

use serde::Deserialize;
use shared_core::math::{annualized_volatility, log_return, RollingWindow};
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
    /// Log returns, as in `RealizedVolTracker`, which computes the volatility on every sample.
    returns: RollingWindow,
    last_price: Option<f64>,
    sample_interval_secs: f64,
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
            returns: RollingWindow::new(window_size),
            last_price: None,
            sample_interval_secs,
            last_vol: None,
            last_accel: 0.0,
        }
    }

    /// Feeds a new mid-price observation and updates the acceleration
    /// reading (difference between the new and previous realized-vol
    /// values).
    pub fn observe(&mut self, mid_price: f64) {
        self.push(mid_price);
        let vol = self.realized_vol();
        if let Some(prev) = self.last_vol {
            self.last_accel = vol - prev;
        }
        self.last_vol = Some(vol);
    }

    fn push(&mut self, mid_price: f64) {
        if let Some(prev) = self.last_price {
            self.returns.push(log_return(prev, mid_price));
        }
        self.last_price = Some(mid_price);
    }

    /// [`Self::observe`] `times` times with one price. Only the last two readings
    /// are computed: each one reads the whole window, and only these two show.
    fn observe_repeated(&mut self, mid_price: f64, times: usize) {
        for _ in 2..times {
            self.push(mid_price);
        }
        for _ in 0..times.min(2) {
            self.observe(mid_price);
        }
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
        annualized_volatility(&self.returns, self.sample_interval_secs)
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
                self.vol.observe_repeated(last_mid, closed);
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
/// normally Binance. A venue whose newest book is stamped more than the stale
/// limit away from the latest book of any venue is out, ahead of it too (the
/// clock was set back). The limit is [`REFERENCE_STALE_US`], at least two
/// sample intervals and at most a window. A lead venue that goes away is thus
/// replaced; after more than a window it takes over again only when its window
/// is full.
pub struct VenueVols {
    venues: [(Venue, TimedVol); Venue::ALL.len()],
    stale_us: u64,
    /// Stamp of the latest book of any venue.
    now_us: i64,
}

/// The longest gap between two books of one venue in 3 h of recorded ETH/USDT
/// (2026-12-22 02:40-05:47Z) was 3.8 s (Coinbase; Binance 0.5 s, Kraken 2.2 s).
const REFERENCE_STALE_US: i64 = 5_000_000;

impl VenueVols {
    /// `window_size` samples, one every `interval_secs`.
    #[must_use]
    pub fn new(window_size: usize, interval_secs: f64) -> Self {
        let venues = Venue::ALL.map(|v| (v, TimedVol::new(window_size, interval_secs)));
        let interval_us = venues[0].1.interval_us;
        let window_us = interval_us.saturating_mul(i64::try_from(window_size).unwrap_or(i64::MAX));
        let stale_us = REFERENCE_STALE_US.max(interval_us.saturating_mul(2)).min(window_us);
        Self { venues, stale_us: stale_us.unsigned_abs(), now_us: 0 }
    }

    /// Feeds the mid of a book of `venue`, stamped `ts_us` (Unix microseconds).
    pub fn observe(&mut self, venue: Venue, ts_us: i64, mid: f64) {
        self.now_us = ts_us;
        for (_, vol) in self.venues.iter_mut().filter(|(v, _)| *v == venue) {
            vol.observe(ts_us, mid);
        }
    }

    /// The readings of the reference venue; `None` before the first book.
    #[must_use]
    pub fn reference(&self) -> Option<&VolAcceleration> {
        let stamp = |v: &TimedVol| v.last.map(|(ts_us, _)| ts_us);
        self.venues
            .iter()
            .map(|(_, v)| v)
            .filter(|v| stamp(v).is_some_and(|ts_us| self.now_us.abs_diff(ts_us) <= self.stale_us))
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

    /// Books of `venue` once a second, the mid moving by `step` and back.
    fn feed(vols: &mut VenueVols, venue: Venue, secs: std::ops::Range<i64>, step: f64) {
        for s in secs {
            vols.observe(venue, s * SEC + SEC / 2, 2_000.0 + step * f64::from(s % 2 == 0));
        }
    }

    /// Binance moves 1 USD a second, Kraken 3 USD, both for `secs`.
    fn both(secs: std::ops::Range<i64>) -> VenueVols {
        let mut vols = VenueVols::new(120, 1.0);
        feed(&mut vols, Venue::Binance, secs.clone(), 1.0);
        feed(&mut vols, Venue::Kraken, secs, 3.0);
        vols
    }

    fn reads(vols: &VenueVols, venue: Venue) -> bool {
        let of_venue = vols.venues.iter().find(|(v, _)| *v == venue).map(|(_, t)| &t.vol);
        std::ptr::eq(vols.reference().unwrap(), of_venue.unwrap())
    }

    #[test]
    fn should_leave_a_dead_reference_venue_after_five_seconds() {
        let mut vols = both(0..130); // full windows; the last Binance book: 129.5 s
        feed(&mut vols, Venue::Kraken, 130..135, 3.0);
        assert!(reads(&vols, Venue::Binance), "a gap of 5 s is still a live venue");
        feed(&mut vols, Venue::Kraken, 135..136, 3.0);
        assert!(reads(&vols, Venue::Kraken), "6 s without a book");
    }

    #[test]
    fn should_not_stay_on_a_dead_venue_when_the_clock_is_set_back() {
        let hour = 3_600;
        let mut vols = both(hour..hour + 130);
        feed(&mut vols, Venue::Kraken, 0..10, 3.0); // Binance died, then the clock went back an hour
        assert!(reads(&vols, Venue::Kraken), "the stamps of Binance are in the future now");
    }

    #[test]
    fn should_read_the_same_after_a_gap_as_point_by_point() {
        for gap in [1_u32, 2, 3, 7, 9] {
            let mut vol = timed(&[(500, 100.0), (1_500, 104.0), (2_500, 99.0)]);
            vol.observe((3 + i64::from(gap)) * SEC + SEC / 2, 101.0);
            let mut one_by_one = VolAcceleration::new(10, 1.0);
            for price in [100.0, 104.0].into_iter().chain((0..=gap).map(|_| 99.0)) {
                one_by_one.observe(price);
            }
            let bits = |v: &VolAcceleration| (v.realized_vol().to_bits(), v.value().to_bits());
            assert_eq!(bits(&vol.vol), bits(&one_by_one), "gap of {gap}");
        }
    }

    /// Reading the whole window for every missed point took seconds here.
    #[test]
    fn should_fill_a_long_gap_of_a_large_window_fast() {
        const WINDOW: i64 = 30_000;
        let mut vol = TimedVol::new(30_000, 1.0);
        vol.observe(SEC / 2, 100.0);
        let start = std::time::Instant::now();
        vol.observe((WINDOW - 1) * SEC + SEC / 2, 101.0);
        let took = start.elapsed();
        assert!(took < std::time::Duration::from_secs(1), "{took:?}");
    }

    #[test]
    fn should_go_on_from_the_new_time_when_the_clock_is_set_back() {
        let hour = 3_600_000;
        let vol = timed(&[(hour + 500, 100.0), (hour + 1_500, 101.0), (hour + 2_500, 7.0), (500, 103.0), (1_500, 102.0), (2_500, 0.0)]);
        assert_eq!(vol.vol.realized_vol(), sampled(&[100.0, 101.0, 103.0, 102.0]));
    }
}
