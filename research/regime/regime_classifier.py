"""Regime classifier — Python side of the PyO3 bridge (SPEC §1.4, §5.3).

The Rust `bot_core::regime::classifier::GmmClassifier` (compiled under the
`ml` feature) imports THIS module and calls, on every regime tick:

    model = regime_classifier.load_model("<path-to-.joblib>")   # once, at startup
    regime_str, confidence, spread_mult, size_mult = model.predict(
        spread_bps, ofi, momentum, vol_accel, cum_delta_normalized
    )

Contract (must stay in lockstep with `classifier.rs`):

* `load_model(path: str) -> RegimeModel`
* `RegimeModel.predict(spread_bps, ofi, momentum, vol_accel,
  cum_delta_normalized) -> tuple[str, float, float, float]`
  * regime ∈ {"RANGING", "TRENDING", "CHAOTIC"} (see `Regime::as_str` in
    `shared_core/types/venue.rs`)
  * confidence ∈ [0, 1] (GMM posterior of the winning component)
  * spread_mult, size_mult: the quoting multipliers for that regime, taken
    from the multiplier table baked into the model at training time (kept in
    sync with `config.yaml -> regime.multipliers`).

The model file is produced offline by `train_regime.py`. If anything here
raises, the Rust side logs the error and falls back to the rule classifier —
so this module must never crash the bot, but it is also free to raise on
genuinely bad input (Rust treats that as "use the fallback").

Feature vector order is fixed (SPEC §5.3):
    [spread_bps, ofi, momentum, vol_accel, cum_delta_normalized]
"""

from __future__ import annotations

import numpy as np

# Canonical regime labels — MUST match `Regime::as_str` on the Rust side.
RANGING = "RANGING"
TRENDING = "TRENDING"
CHAOTIC = "CHAOTIC"
REGIMES = (RANGING, TRENDING, CHAOTIC)

# Fixed feature order shared with `SignalFeatures` (SPEC §5.3).
FEATURE_NAMES = (
    "spread_bps",
    "ofi",
    "momentum",
    "vol_accel",
    "cum_delta_normalized",
)
N_FEATURES = len(FEATURE_NAMES)

# Default multiplier table — kept identical to `config.yaml -> regime.multipliers`.
# Baked into the model at train time so the Python side is the single source of
# truth for GMM-driven multipliers (the Rust rule fallback owns its own copy).
DEFAULT_MULTIPLIERS = {
    RANGING: (1.0, 1.0),
    TRENDING: (1.5, 0.7),
    CHAOTIC: (2.5, 0.4),
}


class RegimeModel:
    """Trained GMM wrapper exposing the `predict` contract above.

    Parameters
    ----------
    gmm:
        A fitted ``sklearn.mixture.GaussianMixture``.
    feature_mean, feature_std:
        Standardization stats (per feature) applied before inference; the GMM
        was fit on standardized features. ``feature_std`` must be > 0.
    component_to_regime:
        Maps each GMM component index -> regime label, assigned at train time
        from component centroids (see ``train_regime.assign_regimes``).
    multipliers:
        ``{regime_label: (spread_mult, size_mult)}``.
    """

    def __init__(self, gmm, feature_mean, feature_std, component_to_regime,
                 multipliers=None):
        self.gmm = gmm
        self.feature_mean = np.asarray(feature_mean, dtype=np.float64)
        self.feature_std = np.asarray(feature_std, dtype=np.float64)
        # Guard against divide-by-zero on a degenerate (constant) feature.
        self.feature_std = np.where(self.feature_std > 0.0, self.feature_std, 1.0)
        self.component_to_regime = {int(k): str(v) for k, v in component_to_regime.items()}
        self.multipliers = dict(multipliers) if multipliers else dict(DEFAULT_MULTIPLIERS)

        if self.feature_mean.shape != (N_FEATURES,):
            raise ValueError(
                f"feature_mean must have {N_FEATURES} entries, got {self.feature_mean.shape}"
            )

    def _standardize(self, features):
        x = np.asarray(features, dtype=np.float64).reshape(1, -1)
        if x.shape[1] != N_FEATURES:
            raise ValueError(f"expected {N_FEATURES} features, got {x.shape[1]}")
        # Replace any non-finite input with 0 so a single NaN/inf does not poison
        # inference (Rust would otherwise fall back for the whole tick).
        x = np.nan_to_num(x, nan=0.0, posinf=0.0, neginf=0.0)
        return (x - self.feature_mean) / self.feature_std

    def predict(self, spread_bps, ofi, momentum, vol_accel, cum_delta_normalized):
        """Classify one feature vector. Returns ``(regime, conf, spread_mult, size_mult)``."""
        z = self._standardize(
            (spread_bps, ofi, momentum, vol_accel, cum_delta_normalized)
        )
        proba = self.gmm.predict_proba(z)[0]           # posterior over components
        component = int(np.argmax(proba))
        confidence = float(np.clip(proba[component], 0.0, 1.0))
        regime = self.component_to_regime.get(component, RANGING)
        spread_mult, size_mult = self.multipliers.get(regime, DEFAULT_MULTIPLIERS[RANGING])
        return (regime, confidence, float(spread_mult), float(size_mult))


def load_model(path: str) -> RegimeModel:
    """Load a trained :class:`RegimeModel` from ``path`` (joblib).

    Called once by the Rust side at startup. Raising here is acceptable — the
    Rust loader catches it and uses the rule-based fallback — but a well-formed
    model file produced by ``train_regime.py`` loads cleanly.
    """
    import joblib

    obj = joblib.load(path)
    if isinstance(obj, RegimeModel):
        return obj
    # Also accept a plain dict payload (forward-compatible with trainers that
    # serialize components instead of the wrapper object).
    if isinstance(obj, dict):
        return RegimeModel(
            gmm=obj["gmm"],
            feature_mean=obj["feature_mean"],
            feature_std=obj["feature_std"],
            component_to_regime=obj["component_to_regime"],
            multipliers=obj.get("multipliers"),
        )
    raise TypeError(f"unsupported model payload type: {type(obj)!r}")
