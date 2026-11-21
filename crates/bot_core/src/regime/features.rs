//! Feature vector for the regime classifier (§5.3):
//! `[spread_bps, ofi, momentum, vol_accel, cum_delta_normalized]`.

use shared_core::types::SignalState;

/// Input features for [`super::Classifier::classify`], computed from the
/// latest [`SignalState`] regardless of which classifier backend is active
/// (ADR-006).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SignalFeatures {
    pub spread_bps: f64,
    pub ofi: f64,
    pub momentum: f64,
    pub vol_accel: f64,
    /// `cum_delta` normalized to a roughly `[-1, 1]` range by dividing by a
    /// reference notional (the configured large-print threshold, in ETH).
    pub cum_delta_normalized: f64,
    /// Current annualized realized volatility (not part of the §5.3
    /// feature vector proper, but needed by [`super::rules::RuleClassifier`]
    /// for the `vol > 80%` threshold).
    pub realized_vol: f64,
}

impl SignalFeatures {
    /// Builds the feature vector from a [`SignalState`] and the current
    /// realized volatility, normalizing `cum_delta` by `normalization`
    /// (must be `> 0`; typically the large-print threshold in ETH).
    #[must_use]
    pub fn from_signal_state(signal: &SignalState, realized_vol: f64, normalization: f64) -> Self {
        let cum_delta_normalized = if normalization > 0.0 {
            (signal.cum_delta / normalization).clamp(-1.0, 1.0)
        } else {
            0.0
        };

        Self {
            spread_bps: signal.spread_bps,
            ofi: signal.ofi,
            momentum: signal.momentum,
            vol_accel: signal.vol_accel,
            cum_delta_normalized,
            realized_vol,
        }
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use chrono::Utc;

    #[test]
    fn normalizes_cum_delta_within_range() {
        let signal = SignalState {
            cum_delta: 5.0,
            ofi: 0.1,
            momentum: 0.2,
            vol_accel: 0.0,
            spread_bps: 10.0,
            timestamp: Utc::now(),
        };
        let features = SignalFeatures::from_signal_state(&signal, 0.5, 10.0);
        assert!((features.cum_delta_normalized - 0.5).abs() < 1e-9);
        assert!((features.realized_vol - 0.5).abs() < 1e-9);
    }

    #[test]
    fn clamps_large_cum_delta() {
        let signal = SignalState {
            cum_delta: 100.0,
            ofi: 0.0,
            momentum: 0.0,
            vol_accel: 0.0,
            spread_bps: 10.0,
            timestamp: Utc::now(),
        };
        let features = SignalFeatures::from_signal_state(&signal, 0.0, 10.0);
        assert!((features.cum_delta_normalized - 1.0).abs() < 1e-9);
    }

    #[test]
    fn zero_normalization_yields_zero() {
        let signal = SignalState {
            cum_delta: 5.0,
            ofi: 0.0,
            momentum: 0.0,
            vol_accel: 0.0,
            spread_bps: 10.0,
            timestamp: Utc::now(),
        };
        let features = SignalFeatures::from_signal_state(&signal, 0.0, 0.0);
        assert!((features.cum_delta_normalized - 0.0).abs() < 1e-9);
    }
}
