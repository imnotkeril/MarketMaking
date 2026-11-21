//! Rule-based regime classifier (§5.3 fallback):
//! - `vol > chaotic_vol_threshold` (annualized) -> CHAOTIC
//! - `|momentum| > trending_momentum_threshold` -> TRENDING
//! - else -> RANGING
//!
//! This is the MVP default classifier (ADR-006) and the fallback used when
//! the `ml` feature is disabled or no model file is present (SPEC §4).

use chrono::Utc;
use shared_core::types::{Regime, RegimeState};

use super::features::SignalFeatures;
use super::Classifier;

/// Confidence heuristic: distance from the relevant threshold, normalized
/// into `[min_confidence, max_confidence]`.
#[derive(Debug, Clone, Copy)]
pub struct RuleClassifierConfig {
    /// Annualized realized-vol threshold above which the regime is CHAOTIC.
    pub chaotic_vol_threshold: f64,
    /// `|momentum|` threshold above which the regime is TRENDING.
    pub trending_momentum_threshold: f64,
    /// Lower bound of the confidence heuristic.
    pub min_confidence: f64,
    /// Upper bound of the confidence heuristic.
    pub max_confidence: f64,
    pub ranging_spread_mult: f64,
    pub ranging_size_mult: f64,
    pub trending_spread_mult: f64,
    pub trending_size_mult: f64,
    pub chaotic_spread_mult: f64,
    pub chaotic_size_mult: f64,
}

/// Rule-based [`Classifier`] implementation (§5.3 fallback thresholds).
pub struct RuleClassifier {
    cfg: RuleClassifierConfig,
}

impl RuleClassifier {
    #[must_use]
    pub fn new(cfg: RuleClassifierConfig) -> Self {
        Self { cfg }
    }

    /// Confidence heuristic: how far past the threshold the driving signal
    /// is, normalized to `[min_confidence, max_confidence]`. A value at the
    /// threshold maps to `min_confidence`; a value at `2x` the threshold (or
    /// beyond) maps to `max_confidence`.
    fn confidence(&self, value: f64, threshold: f64) -> f64 {
        if threshold <= 0.0 {
            return self.cfg.min_confidence;
        }
        let excess = ((value - threshold) / threshold).clamp(0.0, 1.0);
        self.cfg.min_confidence + excess * (self.cfg.max_confidence - self.cfg.min_confidence)
    }

    fn multipliers(&self, regime: Regime) -> (f64, f64) {
        match regime {
            Regime::Ranging => (self.cfg.ranging_spread_mult, self.cfg.ranging_size_mult),
            Regime::Trending => (self.cfg.trending_spread_mult, self.cfg.trending_size_mult),
            Regime::Chaotic => (self.cfg.chaotic_spread_mult, self.cfg.chaotic_size_mult),
        }
    }
}

impl Classifier for RuleClassifier {
    fn classify(&self, features: &SignalFeatures) -> RegimeState {
        let (regime, confidence) = if features.realized_vol > self.cfg.chaotic_vol_threshold {
            (
                Regime::Chaotic,
                self.confidence(features.realized_vol, self.cfg.chaotic_vol_threshold),
            )
        } else if features.momentum.abs() > self.cfg.trending_momentum_threshold {
            (
                Regime::Trending,
                self.confidence(
                    features.momentum.abs(),
                    self.cfg.trending_momentum_threshold,
                ),
            )
        } else {
            (Regime::Ranging, self.cfg.min_confidence)
        };

        let (spread_mult, size_mult) = self.multipliers(regime);

        RegimeState {
            regime,
            confidence,
            spread_mult,
            size_mult,
            timestamp: Utc::now(),
        }
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    fn cfg() -> RuleClassifierConfig {
        RuleClassifierConfig {
            chaotic_vol_threshold: 0.80,
            trending_momentum_threshold: 0.70,
            min_confidence: 0.5,
            max_confidence: 1.0,
            ranging_spread_mult: 1.0,
            ranging_size_mult: 1.0,
            trending_spread_mult: 1.5,
            trending_size_mult: 0.7,
            chaotic_spread_mult: 2.5,
            chaotic_size_mult: 0.4,
        }
    }

    fn features(realized_vol: f64, momentum: f64) -> SignalFeatures {
        SignalFeatures {
            spread_bps: 10.0,
            ofi: 0.0,
            momentum,
            vol_accel: 0.0,
            cum_delta_normalized: 0.0,
            realized_vol,
        }
    }

    #[test]
    fn high_vol_is_chaotic() {
        let c = RuleClassifier::new(cfg());
        let state = c.classify(&features(0.90, 0.0));
        assert_eq!(state.regime, Regime::Chaotic);
        assert!((state.spread_mult - 2.5).abs() < 1e-9);
        assert!((state.size_mult - 0.4).abs() < 1e-9);
    }

    #[test]
    fn high_momentum_is_trending() {
        let c = RuleClassifier::new(cfg());
        let state = c.classify(&features(0.10, 0.85));
        assert_eq!(state.regime, Regime::Trending);
        assert!((state.spread_mult - 1.5).abs() < 1e-9);
        assert!((state.size_mult - 0.7).abs() < 1e-9);
    }

    #[test]
    fn negative_high_momentum_is_trending() {
        let c = RuleClassifier::new(cfg());
        let state = c.classify(&features(0.10, -0.85));
        assert_eq!(state.regime, Regime::Trending);
    }

    #[test]
    fn low_vol_low_momentum_is_ranging() {
        let c = RuleClassifier::new(cfg());
        let state = c.classify(&features(0.10, 0.10));
        assert_eq!(state.regime, Regime::Ranging);
        assert!((state.spread_mult - 1.0).abs() < 1e-9);
        assert!((state.size_mult - 1.0).abs() < 1e-9);
        assert!((state.confidence - 0.5).abs() < 1e-9);
    }

    #[test]
    fn vol_threshold_takes_priority_over_momentum() {
        let c = RuleClassifier::new(cfg());
        // Both vol and momentum exceed thresholds -> CHAOTIC wins.
        let state = c.classify(&features(0.90, 0.95));
        assert_eq!(state.regime, Regime::Chaotic);
    }

    #[test]
    fn confidence_increases_with_excess_over_threshold() {
        let c = RuleClassifier::new(cfg());
        let at_threshold = c.classify(&features(0.80 + 1e-6, 0.0));
        let double_threshold = c.classify(&features(1.60, 0.0));
        assert!(double_threshold.confidence >= at_threshold.confidence);
        assert!((double_threshold.confidence - 1.0).abs() < 1e-9);
    }

    #[test]
    fn exactly_at_threshold_is_not_chaotic() {
        let c = RuleClassifier::new(cfg());
        // realized_vol == threshold (not strictly greater) -> not chaotic
        let state = c.classify(&features(0.80, 0.0));
        assert_eq!(state.regime, Regime::Ranging);
    }
}
