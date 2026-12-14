//! Avellaneda-Stoikov quoting (S3-T01, PROPOSALS T-01), `quoting.model: as`.
//!
//! Everything is in basis points of the mid and the inventory is normalised by
//! the position limit (`q = net / max_position`, in `[-1, 1]` inside the limit),
//! so `gamma` is a risk aversion per bps and one set of parameters fits every pair:
//!
//! ```text
//! reservation offset r_bps = q * gamma * sigma^2 * tau          (both sides move by -r)
//! half spread        h_bps = gamma * sigma^2 * tau / 2 + ln(1 + gamma / k) / gamma
//! ```
//!
//! `sigma^2` is the realised variance of the mid in bps^2 per second (EWMA of
//! squared log returns over the cycle), `tau` a fixed horizon in seconds and
//! `k` the decay of the fill intensity `lambda(delta) = A * exp(-k * delta)` per
//! venue, fitted offline on recorded books and prints (`research/s3_as/fit_k.py`).
//! The half spread is clamped to `[min_spread_bps, max_spread_bps] / 2`.
//! The reservation offset uses the same sign as the linear skew: long moves
//! both quotes down.

use chrono::{DateTime, Utc};
use shared_core::types::Venue;

/// Variance samples needed before the model quotes (about 10 s at the 500 ms cycle).
pub const MIN_VOL_SAMPLES: u32 = 20;
/// Mid samples closer than this are skipped (the cycle is 500 ms; the event
/// path can call more often).
const MIN_SAMPLE_GAP_S: f64 = 0.2;
/// A longer gap between two samples (data gap, pause) restarts the return.
const MAX_SAMPLE_GAP_S: f64 = 10.0;

/// Fill-intensity decay `k` (1/bps) per venue.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VenueK {
    pub binance: f64,
    pub coinbase: f64,
    pub kraken: f64,
}

impl VenueK {
    #[must_use]
    pub fn get(&self, venue: Venue) -> f64 {
        match venue {
            Venue::Binance => self.binance,
            Venue::Coinbase => self.coinbase,
            Venue::Kraken => self.kraken,
        }
    }
}

/// Model parameters (validated in `config.rs`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AsSettings {
    /// Risk aversion per bps (`quoting.risk_aversion_gamma`), > 0.
    pub gamma: f64,
    /// Horizon in seconds.
    pub tau_s: f64,
    /// Half-life of the variance EWMA, seconds.
    pub vol_halflife_s: f64,
    pub k: VenueK,
    /// Full-spread clamp, bps.
    pub min_spread_bps: f64,
    pub max_spread_bps: f64,
}

/// Reservation-price offset from the mid in bps (positive = below the mid).
#[must_use]
pub fn reservation_offset_bps(q: f64, gamma: f64, sigma2: f64, tau_s: f64) -> f64 {
    q * gamma * sigma2 * tau_s
}

/// Optimal half spread in bps around the reservation price.
#[must_use]
pub fn half_spread_bps(gamma: f64, k: f64, sigma2: f64, tau_s: f64) -> f64 {
    gamma * sigma2 * tau_s / 2.0 + (1.0 + gamma / k).ln() / gamma
}

/// EWMA of the squared mid log return per second, bps^2/s.
#[derive(Debug, Clone)]
pub struct VolEstimator {
    halflife_s: f64,
    last: Option<(f64, DateTime<Utc>)>,
    var: f64,
    samples: u32,
}

impl VolEstimator {
    #[must_use]
    pub fn new(halflife_s: f64) -> Self {
        Self { halflife_s, last: None, var: 0.0, samples: 0 }
    }

    /// Adds a mid observation at `now`.
    pub fn observe(&mut self, mid: f64, now: DateTime<Utc>) {
        if !(mid.is_finite() && mid > 0.0) {
            return;
        }
        let Some((last_mid, last_t)) = self.last else {
            self.last = Some((mid, now));
            return;
        };
        #[allow(clippy::cast_precision_loss)] // ms since the last sample, far below 2^52
        let dt = (now - last_t).num_milliseconds() as f64 / 1_000.0;
        if dt < MIN_SAMPLE_GAP_S {
            return;
        }
        self.last = Some((mid, now));
        if dt > MAX_SAMPLE_GAP_S {
            return;
        }
        let r = (mid / last_mid).ln() * 10_000.0;
        let x = r * r / dt;
        if self.samples == 0 {
            self.var = x;
        } else {
            let w = 1.0 - 0.5_f64.powf(dt / self.halflife_s);
            self.var += w * (x - self.var);
        }
        self.samples = self.samples.saturating_add(1);
    }

    /// `sigma^2` in bps^2/s once warmed up.
    #[must_use]
    pub fn sigma2(&self) -> Option<f64> {
        (self.samples >= MIN_VOL_SAMPLES).then_some(self.var)
    }
}

/// One venue's model output, in bps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AsQuote {
    pub half_spread_bps: f64,
    /// Reservation offset (same sign and use as the linear skew).
    pub skew_bps: f64,
}

/// Settings plus the live variance estimate.
#[derive(Debug, Clone)]
pub struct AsModel {
    pub settings: AsSettings,
    vol: VolEstimator,
}

impl AsModel {
    #[must_use]
    pub fn new(settings: AsSettings) -> Self {
        Self { vol: VolEstimator::new(settings.vol_halflife_s), settings }
    }

    pub fn observe(&mut self, mid: f64, now: DateTime<Utc>) {
        self.vol.observe(mid, now);
    }

    /// Current variance estimate, bps^2/s.
    #[must_use]
    pub fn sigma2(&self) -> Option<f64> {
        self.vol.sigma2()
    }

    /// Quote of `venue` at normalised inventory `q`; `None` while the variance
    /// is warming up (the engine keeps the linear model until then).
    #[must_use]
    pub fn quote(&self, venue: Venue, q: f64) -> Option<AsQuote> {
        let s = &self.settings;
        let sigma2 = self.vol.sigma2()?;
        let half = half_spread_bps(s.gamma, s.k.get(venue), sigma2, s.tau_s).clamp(s.min_spread_bps / 2.0, s.max_spread_bps / 2.0);
        let skew = reservation_offset_bps(q, s.gamma, sigma2, s.tau_s);
        (half.is_finite() && skew.is_finite()).then_some(AsQuote { half_spread_bps: half, skew_bps: skew })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn settings() -> AsSettings {
        AsSettings {
            gamma: 0.1,
            tau_s: 60.0,
            vol_halflife_s: 60.0,
            k: VenueK { binance: 0.5, coinbase: 0.25, kraken: 0.4 },
            min_spread_bps: 2.0,
            max_spread_bps: 40.0,
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn reservation_offset_known_answer() {
        // q = 0.5, gamma 0.1, sigma^2 1 bps^2/s, tau 60 s -> 3 bps below the mid.
        assert!(close(reservation_offset_bps(0.5, 0.1, 1.0, 60.0), 3.0));
        assert!(close(reservation_offset_bps(-1.0, 0.1, 1.0, 60.0), -6.0));
        assert!(close(reservation_offset_bps(0.0, 0.1, 4.0, 60.0), 0.0));
    }

    #[test]
    fn half_spread_known_answer() {
        // 0.1 * 1 * 60 / 2 = 3 ; ln(1 + 0.1 / 0.5) / 0.1 = 10 * ln 1.2 = 1.8232
        let h = half_spread_bps(0.1, 0.5, 1.0, 60.0);
        assert!(close(h, 3.0 + 10.0 * 1.2_f64.ln()), "{h}");
        // gamma -> 0 tends to 1/k (pure fill-intensity term)
        assert!((half_spread_bps(1e-6, 0.5, 1.0, 60.0) - 2.0).abs() < 1e-3);
        // a thinner venue (smaller k) is quoted wider
        assert!(half_spread_bps(0.1, 0.25, 1.0, 60.0) > half_spread_bps(0.1, 0.5, 1.0, 60.0));
    }

    #[test]
    fn variance_estimate_matches_a_constant_return() {
        // +1 bp every 0.5 s -> r^2 / dt = 1 / 0.5 = 2 bps^2/s, whatever the EWMA weight.
        let mut v = VolEstimator::new(30.0);
        let t0 = Utc::now();
        let mut mid = 2000.0_f64;
        for i in 0..=MIN_VOL_SAMPLES {
            v.observe(mid, t0 + Duration::milliseconds(500 * i64::from(i)));
            mid *= (1e-4_f64).exp();
        }
        let s2 = v.sigma2().expect("warmed up");
        assert!((s2 - 2.0).abs() < 1e-6, "{s2}");
    }

    #[test]
    fn estimator_needs_warm_up_skips_close_samples_and_restarts_after_a_gap() {
        let mut v = VolEstimator::new(30.0);
        let t0 = Utc::now();
        for i in 0..MIN_VOL_SAMPLES {
            v.observe(2000.0, t0 + Duration::milliseconds(500 * i64::from(i)));
        }
        assert!(v.sigma2().is_none(), "19 returns are not enough");
        // too close to the last sample: ignored
        v.observe(2100.0, t0 + Duration::milliseconds(500 * i64::from(MIN_VOL_SAMPLES - 1) + 50));
        assert!(v.sigma2().is_none());
        // after a 60 s gap the jump is not a return
        v.observe(2100.0, t0 + Duration::seconds(80));
        assert!(v.sigma2().is_none());
        v.observe(2100.0, t0 + Duration::milliseconds(80_500));
        assert_eq!(v.sigma2(), Some(0.0));
    }

    #[test]
    fn model_waits_for_the_variance_then_clamps_the_spread() {
        let mut m = AsModel::new(settings());
        let t0 = Utc::now();
        assert!(m.quote(Venue::Binance, 0.0).is_none());
        for i in 0..=MIN_VOL_SAMPLES {
            m.observe(2000.0, t0 + Duration::milliseconds(500 * i64::from(i)));
        }
        // flat market: sigma 0 -> half = ln(1.2)/0.1 = 1.82 bps (above the 1 bps floor), no skew
        let q = m.quote(Venue::Binance, 1.0).expect("ready");
        assert!(close(q.half_spread_bps, 10.0 * 1.2_f64.ln()));
        assert!(close(q.skew_bps, 0.0));
        // a huge k would quote inside the floor: clamped to min_spread / 2
        let mut tight = settings();
        tight.k.binance = 20.0;
        let mut m2 = AsModel::new(tight);
        for i in 0..=MIN_VOL_SAMPLES {
            m2.observe(2000.0, t0 + Duration::milliseconds(500 * i64::from(i)));
        }
        assert!(close(m2.quote(Venue::Binance, 0.0).unwrap().half_spread_bps, 1.0));
    }

    #[test]
    fn long_inventory_moves_the_reservation_price_down_and_more_with_volatility() {
        let mut m = AsModel::new(settings());
        let t0 = Utc::now();
        let mut mid = 2000.0_f64;
        for i in 0..=MIN_VOL_SAMPLES {
            m.observe(mid, t0 + Duration::milliseconds(500 * i64::from(i)));
            mid *= if i % 2 == 0 { (1e-4_f64).exp() } else { (-1e-4_f64).exp() };
        }
        // sigma^2 = 2 bps^2/s -> long half the limit: 0.5 * 0.1 * 2 * 60 = 6 bps, short mirrors it
        let long = m.quote(Venue::Binance, 0.5).unwrap();
        let short = m.quote(Venue::Binance, -0.5).unwrap();
        assert!((long.skew_bps - 6.0).abs() < 1e-6, "{}", long.skew_bps);
        assert!((short.skew_bps + 6.0).abs() < 1e-6);
        // volatility also widens: 0.1 * 2 * 60 / 2 = 6 + 1.82
        assert!((long.half_spread_bps - (6.0 + 10.0 * 1.2_f64.ln())).abs() < 1e-6);
    }
}
