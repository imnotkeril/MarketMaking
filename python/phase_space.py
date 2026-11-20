"""Phase-space clustering for regime discovery (SPEC §1.4).

The live dashboard Phase Space panel (Panel 1.9) plots the *current* trajectory
in (imbalance x momentum) straight from the Rust signal feed — it needs no
Python. This module is the **offline** numpy/scipy side: it embeds a recorded
signal history into phase space, clusters the recurring states, and emits
regime hints that can seed / sanity-check `train_regime.py`.

Phase-space embedding (per SPEC §1.4 + Panel 1.9):
    axis 0: imbalance / OFI   (x)
    axis 1: momentum          (y)
    axis 2: vol_accel         (z, the "energy" dimension)

Pure numpy/scipy — no scikit-learn dependency here, so it stays light and can
run anywhere the data does.
"""

from __future__ import annotations

import numpy as np
from scipy.cluster.vq import kmeans2, whiten
from scipy.spatial import cKDTree

# Phase-space axes, in the order columns are expected by `cluster`.
PHASE_AXES = ("imbalance", "momentum", "vol_accel")


def embed(imbalance, momentum, vol_accel) -> np.ndarray:
    """Stack three equal-length signal series into an (N, 3) phase-space cloud."""
    cols = [np.asarray(a, dtype=np.float64) for a in (imbalance, momentum, vol_accel)]
    n = len(cols[0])
    if any(c.shape != (n,) for c in cols):
        raise ValueError("imbalance, momentum, vol_accel must be 1-D and equal length")
    return np.column_stack(cols)


def cluster(points: np.ndarray, k: int = 3, seed: int = 7):
    """K-means cluster a phase-space cloud (scipy.cluster.vq).

    Parameters
    ----------
    points: (N, 3) array from :func:`embed`.
    k: number of clusters (default 3 ~ ranging/trending/chaotic).

    Returns
    -------
    centroids_raw: (k, 3) cluster centers in RAW units.
    labels: (N,) cluster index per point.
    """
    if points.ndim != 2 or points.shape[1] != len(PHASE_AXES):
        raise ValueError(f"points must be (N, {len(PHASE_AXES)})")
    if points.shape[0] < k:
        raise ValueError(f"need at least k={k} points, got {points.shape[0]}")

    # `whiten` scales each axis by its std so no single axis dominates distance;
    # we keep the scale to map centroids back to raw units afterwards.
    std = points.std(axis=0)
    std = np.where(std > 0.0, std, 1.0)
    whitened = points / std

    centroids_w, labels = kmeans2(whitened, k, seed=seed, minit="++", missing="warn")
    centroids_raw = centroids_w * std
    return centroids_raw, labels


def recurrence_density(points: np.ndarray, radius: float = 0.25) -> np.ndarray:
    """Local recurrence density: neighbours within ``radius`` per point.

    High density = the market keeps returning to that phase-space region
    (a stable regime); low density = transient / chaotic excursions. Computed
    on whitened coordinates so ``radius`` is in standard-deviation units.
    """
    if points.shape[0] == 0:
        return np.zeros(0, dtype=np.float64)
    std = points.std(axis=0)
    std = np.where(std > 0.0, std, 1.0)
    tree = cKDTree(points / std)
    counts = tree.query_ball_point(points / std, r=radius, return_length=True)
    # Subtract the point itself; normalize to [0, 1] by the busiest neighbourhood.
    counts = np.asarray(counts, dtype=np.float64) - 1.0
    peak = counts.max()
    return counts / peak if peak > 0 else counts


def label_clusters(centroids_raw: np.ndarray) -> dict[int, str]:
    """Map phase-space clusters -> regime names by centroid geometry (§5.3).

    * widest vol_accel cluster  -> CHAOTIC
    * highest |momentum| of rest -> TRENDING
    * remainder                  -> RANGING
    Mirrors `train_regime.assign_regimes` so the two stay consistent.
    """
    momentum = np.abs(centroids_raw[:, 1])
    vol_accel = centroids_raw[:, 2]
    n = centroids_raw.shape[0]

    mapping: dict[int, str] = {}
    chaotic_idx = int(np.argmax(vol_accel))
    mapping[chaotic_idx] = "CHAOTIC"
    remaining = [i for i in range(n) if i != chaotic_idx]
    if remaining:
        trending_idx = max(remaining, key=lambda i: momentum[i])
        mapping[trending_idx] = "TRENDING"
    for i in range(n):
        mapping.setdefault(i, "RANGING")
    return mapping
