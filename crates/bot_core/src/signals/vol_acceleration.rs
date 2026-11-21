//! Vol Acceleration (§5.2):
//! `vol_accel = d(realized_vol) / dt`, where `realized_vol` is the
//! annualized standard deviation of log returns over a rolling window.

use shared_core::math::RealizedVolTracker;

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
}
