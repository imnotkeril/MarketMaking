//! Statistical helpers: log returns, realized (annualized) volatility
//! (§5.2 `vol_accel`, §5.3 `vol > 80% annualized -> CHAOTIC`).

use super::rolling::RollingWindow;

/// Number of seconds in a 365-day year, used for annualizing volatility
/// computed from per-second (or per-tick) log returns.
const SECONDS_PER_YEAR: f64 = 365.0 * 24.0 * 60.0 * 60.0;

/// Computes the log return `ln(curr / prev)`.
///
/// Returns `0.0` if either price is non-positive (guards against `ln` of a
/// non-positive number, which would produce `NaN`/`-inf` and poison
/// downstream rolling stats).
#[must_use]
pub fn log_return(prev: f64, curr: f64) -> f64 {
    if prev <= 0.0 || curr <= 0.0 {
        return 0.0;
    }
    (curr / prev).ln()
}

/// Annualized realized volatility from a rolling window of per-sample log
/// returns, given the sampling interval in seconds.
///
/// `realized_vol = std_dev(log_returns) * sqrt(SECONDS_PER_YEAR / sample_interval_secs)`
///
/// Returns `0.0` if `sample_interval_secs <= 0.0` or the window has fewer
/// than 2 samples (see [`RollingWindow::std_dev`]).
#[must_use]
pub fn annualized_volatility(returns: &RollingWindow, sample_interval_secs: f64) -> f64 {
    if sample_interval_secs <= 0.0 {
        return 0.0;
    }
    let periods_per_year = SECONDS_PER_YEAR / sample_interval_secs;
    returns.std_dev() * periods_per_year.sqrt()
}

/// Rolling tracker of realized volatility, updated on each new mid-price
/// observation. Wraps a [`RollingWindow`] of log returns plus the
/// previously-seen price.
#[derive(Debug, Clone)]
pub struct RealizedVolTracker {
    returns: RollingWindow,
    last_price: Option<f64>,
    sample_interval_secs: f64,
}

impl RealizedVolTracker {
    /// `window_size` = number of log-return samples to retain.
    /// `sample_interval_secs` = expected wall-clock spacing between
    /// `observe()` calls, used for annualization.
    #[must_use]
    pub fn new(window_size: usize, sample_interval_secs: f64) -> Self {
        Self {
            returns: RollingWindow::new(window_size),
            last_price: None,
            sample_interval_secs,
        }
    }

    /// Records a new mid-price observation and returns the updated
    /// annualized realized volatility (as a fraction, e.g. `0.62` = 62%).
    pub fn observe(&mut self, price: f64) -> f64 {
        if let Some(prev) = self.last_price {
            let r = log_return(prev, price);
            self.returns.push(r);
        }
        self.last_price = Some(price);
        annualized_volatility(&self.returns, self.sample_interval_secs)
    }

    /// Current annualized realized volatility without recording a new
    /// observation.
    #[must_use]
    pub fn current(&self) -> f64 {
        annualized_volatility(&self.returns, self.sample_interval_secs)
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn log_return_zero_for_equal_prices() {
        assert_eq!(log_return(100.0, 100.0), 0.0);
    }

    #[test]
    fn log_return_guards_non_positive_inputs() {
        assert_eq!(log_return(0.0, 100.0), 0.0);
        assert_eq!(log_return(100.0, -1.0), 0.0);
    }

    #[test]
    fn annualized_volatility_zero_for_constant_price() {
        let mut tracker = RealizedVolTracker::new(20, 1.0);
        for _ in 0..10 {
            tracker.observe(100.0);
        }
        assert_eq!(tracker.current(), 0.0);
    }

    #[test]
    fn annualized_volatility_positive_for_varying_price() {
        let mut tracker = RealizedVolTracker::new(50, 1.0);
        let prices = [100.0, 101.0, 99.0, 102.0, 98.0, 103.0, 97.0];
        let mut last = 0.0;
        for p in prices {
            last = tracker.observe(p);
        }
        assert!(last > 0.0);
    }

    #[test]
    fn annualized_volatility_guards_zero_interval() {
        let mut returns = RollingWindow::new(10);
        returns.push(0.01);
        returns.push(-0.01);
        assert_eq!(annualized_volatility(&returns, 0.0), 0.0);
    }
}
