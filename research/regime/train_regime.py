"""Train the GMM regime classifier and write a model file (SPEC §5.3).

Usage
-----
    # Train from recorded signal features (CSV with the 5 SPEC columns):
    python train_regime.py --data signals.csv --out models/regime_gmm.joblib

    # No data on hand? Bootstrap a usable model from a synthetic prior so the
    # `ml` path is exercisable end-to-end:
    python train_regime.py --synthetic --out models/regime_gmm.joblib

The output is consumed by `regime_classifier.load_model` (PyO3 bridge). Point
`config.yaml -> regime.model_path` at it and build bot_core with `--features ml`.

CSV schema (header required), order-independent, names must match SPEC §5.3:
    spread_bps,ofi,momentum,vol_accel,cum_delta_normalized
"""

from __future__ import annotations

import argparse
import os

import numpy as np

from regime_classifier import (
    CHAOTIC,
    DEFAULT_MULTIPLIERS,
    FEATURE_NAMES,
    N_FEATURES,
    RANGING,
    TRENDING,
    RegimeModel,
)

# Number of GMM components. We use one component per regime for an
# interpretable centroid->regime assignment; raise it (with a richer
# `assign_regimes`) if the feature space shows finer structure.
N_COMPONENTS = 3


def load_csv(path: str) -> np.ndarray:
    """Load the 5 SPEC feature columns from a CSV into an (N, 5) array."""
    import csv

    rows: list[list[float]] = []
    with open(path, newline="") as fh:
        reader = csv.DictReader(fh)
        missing = [c for c in FEATURE_NAMES if c not in (reader.fieldnames or [])]
        if missing:
            raise ValueError(f"CSV is missing required columns: {missing}")
        for r in reader:
            rows.append([float(r[c]) for c in FEATURE_NAMES])
    if not rows:
        raise ValueError("CSV contained no data rows")
    return np.asarray(rows, dtype=np.float64)


def synthetic_dataset(n_per_regime: int = 4000, seed: int = 7) -> np.ndarray:
    """Generate a labeled synthetic prior covering the three regimes.

    Centroids encode the SPEC §5.3 intuition in RAW feature units:
      * RANGING  — tight spread, low momentum, low vol acceleration
      * TRENDING — moderate spread, high |momentum|, directional OFI/delta
      * CHAOTIC  — wide spread, high vol acceleration, noisy flow
    Feature order: [spread_bps, ofi, momentum, vol_accel, cum_delta_normalized].
    """
    rng = np.random.default_rng(seed)

    def blob(mean, scale, n):
        return rng.normal(loc=mean, scale=scale, size=(n, N_FEATURES))

    ranging = blob([8.0, 0.0, 0.0, 0.0, 0.0],
                   [2.0, 0.15, 0.10, 0.05, 0.10], n_per_regime)
    # TRENDING: split the |momentum| mass into +/- directions so the GMM sees a
    # single elongated cluster rather than two.
    sign = rng.choice([-1.0, 1.0], size=n_per_regime)[:, None]
    trending = blob([14.0, 0.0, 0.0, 0.2, 0.0],
                    [3.0, 0.30, 0.15, 0.10, 0.30], n_per_regime)
    trending[:, 2] = sign[:, 0] * np.abs(rng.normal(0.8, 0.15, n_per_regime))  # momentum
    trending[:, 1] = sign[:, 0] * np.abs(rng.normal(0.4, 0.2, n_per_regime))   # ofi follows
    chaotic = blob([28.0, 0.0, 0.0, 0.9, 0.0],
                   [6.0, 0.5, 0.4, 0.25, 0.5], n_per_regime)

    return np.vstack([ranging, trending, chaotic])


def assign_regimes(centroids_raw: np.ndarray) -> dict[int, str]:
    """Label each GMM component from its centroid in RAW feature units (§5.3).

    Heuristic mirrors the rule-based fallback:
      * highest vol_accel (and wide spread) component -> CHAOTIC
      * highest |momentum| of the remainder            -> TRENDING
      * the rest                                        -> RANGING
    Guarantees a valid label for every component and avoids collisions.
    """
    spread = centroids_raw[:, 0]
    momentum = np.abs(centroids_raw[:, 2])
    vol_accel = centroids_raw[:, 3]

    n = centroids_raw.shape[0]
    mapping: dict[int, str] = {}

    # CHAOTIC: rank by a vol+spread score, take the top one.
    chaotic_score = vol_accel + 0.02 * spread
    chaotic_idx = int(np.argmax(chaotic_score))
    mapping[chaotic_idx] = CHAOTIC

    # TRENDING: highest |momentum| among remaining components.
    remaining = [i for i in range(n) if i != chaotic_idx]
    trending_idx = max(remaining, key=lambda i: momentum[i])
    mapping[trending_idx] = TRENDING

    # Everything else is RANGING.
    for i in range(n):
        mapping.setdefault(i, RANGING)
    return mapping


def train(features: np.ndarray, seed: int = 7) -> RegimeModel:
    """Standardize, fit the GMM, label components, and wrap into a RegimeModel."""
    from sklearn.mixture import GaussianMixture

    if features.shape[1] != N_FEATURES:
        raise ValueError(f"expected {N_FEATURES} feature columns, got {features.shape[1]}")

    mean = features.mean(axis=0)
    std = features.std(axis=0)
    std = np.where(std > 0.0, std, 1.0)
    z = (features - mean) / std

    gmm = GaussianMixture(
        n_components=N_COMPONENTS,
        covariance_type="full",
        random_state=seed,
        n_init=5,
        reg_covar=1e-4,
    )
    gmm.fit(z)

    # Un-standardize component means back to raw units for labeling.
    centroids_raw = gmm.means_ * std + mean
    component_to_regime = assign_regimes(centroids_raw)

    return RegimeModel(
        gmm=gmm,
        feature_mean=mean,
        feature_std=std,
        component_to_regime=component_to_regime,
        multipliers=DEFAULT_MULTIPLIERS,
    )


def main() -> None:
    ap = argparse.ArgumentParser(description="Train the GMM regime classifier (SPEC §5.3).")
    src = ap.add_mutually_exclusive_group(required=True)
    src.add_argument("--data", help="CSV of recorded signal features")
    src.add_argument("--synthetic", action="store_true",
                     help="bootstrap from a synthetic prior")
    ap.add_argument("--out", required=True, help="output model path (.joblib)")
    ap.add_argument("--seed", type=int, default=7)
    args = ap.parse_args()

    features = synthetic_dataset(seed=args.seed) if args.synthetic else load_csv(args.data)
    model = train(features, seed=args.seed)

    out_dir = os.path.dirname(os.path.abspath(args.out))
    os.makedirs(out_dir, exist_ok=True)

    import joblib

    joblib.dump(model, args.out)

    # Report the component->regime assignment so the operator can sanity-check.
    labels = {model.component_to_regime[i] for i in model.component_to_regime}
    print(f"wrote {args.out}")
    print(f"  components -> regimes: {model.component_to_regime}")
    print(f"  regimes covered: {sorted(labels)}")


if __name__ == "__main__":
    main()
