//! GMM-based regime classifier (PyO3 bridge, §5.3), compiled only under the
//! `ml` feature (ADR-006). Falls back to [`super::rules::RuleClassifier`]
//! if no model file is present at the configured path (SPEC §4) — never
//! panics.

#![cfg(feature = "ml")]

use std::path::Path;

use pyo3::prelude::*;
use shared_core::types::{Regime, RegimeState};
use tracing::warn;

use super::features::SignalFeatures;
use super::rules::{RuleClassifier, RuleClassifierConfig};
use super::Classifier;

/// PyO3-backed Gaussian Mixture Model classifier. Holds a handle to the
/// loaded Python module/model plus a [`RuleClassifier`] fallback used if any
/// Python call fails (never panics, per SPEC §4).
pub struct GmmClassifier {
    py_module: Py<PyAny>,
    fallback: RuleClassifier,
}

impl GmmClassifier {
    /// Attempts to load the GMM model from `model_path`. Returns `None` if
    /// the file does not exist (caller should use [`RuleClassifier`]
    /// directly in that case) or if the Python module fails to import.
    pub fn try_load(model_path: &Path, fallback_cfg: RuleClassifierConfig) -> Option<Self> {
        if !model_path.exists() {
            warn!(path = %model_path.display(), "GMM model file not found, falling back to RuleClassifier");
            return None;
        }

        let module = Python::with_gil(|py| -> PyResult<Py<PyAny>> {
            let sys = py.import("sys")?;
            let path = sys.getattr("path")?;
            if let Some(parent) = model_path.parent() {
                path.call_method1("append", (parent.to_string_lossy().to_string(),))?;
            }
            let module = py.import("regime_classifier")?;
            let load_fn = module.getattr("load_model")?;
            let model = load_fn.call1((model_path.to_string_lossy().to_string(),))?;
            Ok(model.into())
        });

        match module {
            Ok(py_module) => Some(Self {
                py_module,
                fallback: RuleClassifier::new(fallback_cfg),
            }),
            Err(err) => {
                warn!(error = %err, "failed to load GMM model, falling back to RuleClassifier");
                None
            }
        }
    }
}

impl Classifier for GmmClassifier {
    fn classify(&self, features: &SignalFeatures) -> RegimeState {
        let result = Python::with_gil(|py| -> PyResult<(String, f64, f64, f64)> {
            let args = (
                features.spread_bps,
                features.ofi,
                features.momentum,
                features.vol_accel,
                features.cum_delta_normalized,
            );
            let predict_fn = self.py_module.getattr(py, "predict")?;
            let result = predict_fn.call1(py, args)?;
            result.extract(py)
        });

        match result {
            Ok((regime_str, confidence, spread_mult, size_mult)) => {
                let regime = match regime_str.as_str() {
                    "TRENDING" => Regime::Trending,
                    "CHAOTIC" => Regime::Chaotic,
                    _ => Regime::Ranging,
                };
                RegimeState {
                    regime,
                    confidence,
                    spread_mult,
                    size_mult,
                    timestamp: chrono::Utc::now(),
                }
            }
            Err(err) => {
                warn!(error = %err, "GMM classify() failed, falling back to RuleClassifier");
                self.fallback.classify(features)
            }
        }
    }
}
