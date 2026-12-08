//! Regime Classifier (§5.3, ADR-006): one `trait Classifier` with two
//! implementations — [`rules::RuleClassifier`] (MVP default, rule-based
//! fallback per §5.3) and [`classifier::GmmClassifier`] (`PyO3` GMM, behind
//! the `ml` feature).

pub mod debounce;
pub mod features;
pub mod rules;

#[cfg(feature = "ml")]
pub mod classifier;

use shared_core::types::RegimeState;

use crate::config::RegimeConfig;
use features::SignalFeatures;
use rules::{RuleClassifier, RuleClassifierConfig};

/// Common interface for regime classifiers (ADR-006). Implementations must
/// never panic — on internal failure they should fall back to a safe
/// default (e.g. [`RuleClassifier`]).
pub trait Classifier: Send + Sync {
    fn classify(&self, features: &SignalFeatures) -> RegimeState;
}

/// Builds the active classifier per ADR-006: when the `ml` feature is
/// enabled AND a model file exists at `model_path`, returns a
/// [`classifier::GmmClassifier`]; otherwise returns a [`RuleClassifier`]
/// built from `cfg`. Never panics (SPEC §4).
#[must_use]
pub fn build_classifier(
    cfg: &RegimeConfig,
    #[allow(unused_variables)] model_path: Option<&std::path::Path>,
) -> Box<dyn Classifier> {
    let rule_cfg = RuleClassifierConfig {
        chaotic_vol_threshold: cfg.chaotic_vol_threshold,
        trending_momentum_threshold: cfg.trending_momentum_threshold,
        min_confidence: cfg.min_confidence,
        max_confidence: cfg.max_confidence,
        ranging_spread_mult: cfg.multipliers.ranging.spread_mult,
        ranging_size_mult: cfg.multipliers.ranging.size_mult,
        trending_spread_mult: cfg.multipliers.trending.spread_mult,
        trending_size_mult: cfg.multipliers.trending.size_mult,
        chaotic_spread_mult: cfg.multipliers.chaotic.spread_mult,
        chaotic_size_mult: cfg.multipliers.chaotic.size_mult,
    };

    #[cfg(feature = "ml")]
    {
        if let Some(path) = model_path {
            if let Some(gmm) = classifier::GmmClassifier::try_load(path, rule_cfg) {
                return Box::new(gmm);
            }
        }
    }

    Box::new(RuleClassifier::new(rule_cfg))
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use crate::config::{RegimeMultiplier, RegimeMultipliers};

    fn cfg() -> RegimeConfig {
        RegimeConfig {
            chaotic_vol_threshold: 0.80,
            trending_momentum_threshold: 0.70,
            min_confidence: 0.5,
            max_confidence: 1.0,
            multipliers: RegimeMultipliers {
                ranging: RegimeMultiplier {
                    spread_mult: 1.0,
                    size_mult: 1.0,
                },
                trending: RegimeMultiplier {
                    spread_mult: 1.5,
                    size_mult: 0.7,
                },
                chaotic: RegimeMultiplier {
                    spread_mult: 2.5,
                    size_mult: 0.4,
                },
            },
            model_path: None,
            confirm_ticks: 5,
        }
    }

    #[test]
    fn build_classifier_without_ml_returns_rule_classifier() {
        let classifier = build_classifier(&cfg(), None);
        let features = SignalFeatures {
            spread_bps: 10.0,
            ofi: 0.0,
            momentum: 0.0,
            vol_accel: 0.0,
            cum_delta_normalized: 0.0,
            realized_vol: 0.1,
        };
        let state = classifier.classify(&features);
        assert_eq!(state.regime, shared_core::types::Regime::Ranging);
    }
}
