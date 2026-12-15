"""Causality test helper (rule 2): a feature value at t may use data up to t
only. Perturb every input row after a cut t; if any output at or before t
changes, the feature looks ahead."""
from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass

import numpy as np


@dataclass(frozen=True)
class CausalityViolation:
    cut: int
    first_changed: int
    max_abs_diff: float


def causality_violations(
    feature: Callable[[np.ndarray], np.ndarray],
    data: np.ndarray,
    *,
    n_cuts: int = 20,
    lag: int = 0,
    seed: int = 0,
    atol: float = 1e-12,
) -> list[CausalityViolation]:
    """Return the cuts where ``feature`` output at index <= cut + ``lag`` changed
    after rows > cut of ``data`` were replaced by noise.

    ``data``: array with time on axis 0 (T or T x k). ``feature`` returns an
    array with time on axis 0 and the same length T. ``lag`` = 0: output at t
    uses rows <= t; ``lag`` = 1: output at t uses rows <= t - 1 only (a signal
    computed on bar t - 1 that may act on bar t)."""
    x = np.asarray(data, dtype=float)
    t = x.shape[0]
    if t < 3:
        raise ValueError("need at least 3 rows")
    base = np.asarray(feature(x), dtype=float)
    if base.shape[0] != t:
        raise ValueError("feature output must have one row per input row")
    rng = np.random.default_rng(seed)
    if lag < 0 or t - lag - 1 < 2:
        raise ValueError("lag must be >= 0 and leave rows to perturb")
    cuts = np.unique(rng.integers(1, t - lag - 1, size=n_cuts))
    scale = float(np.nanstd(x)) or 1.0
    out: list[CausalityViolation] = []
    for cut in cuts:
        cut = int(cut)
        xp = x.copy()
        xp[cut + 1 :] = xp[cut + 1 :] + rng.standard_normal(xp[cut + 1 :].shape) * 10.0 * scale
        xp[cut + 1 :] *= 1.0 + rng.random()
        pert = np.asarray(feature(xp), dtype=float)
        end = cut + lag + 1
        a, b = base[:end], pert[:end]
        diff = np.abs(np.nan_to_num(a, nan=0.0) - np.nan_to_num(b, nan=0.0))
        nan_mismatch = np.isnan(a) != np.isnan(b)
        bad = (diff > atol) | nan_mismatch
        bad_rows = bad.reshape(bad.shape[0], -1).any(axis=1)
        if bad_rows.any():
            out.append(CausalityViolation(cut, int(np.argmax(bad_rows)), float(diff.max())))
    return out


def assert_causal(feature: Callable[[np.ndarray], np.ndarray], data: np.ndarray, **kw: object) -> None:
    """Raise ``AssertionError`` naming the first look-ahead found."""
    v = causality_violations(feature, data, **kw)  # type: ignore[arg-type]
    if v:
        f = v[0]
        raise AssertionError(
            f"feature looks ahead: output at row {f.first_changed} changed when rows > {f.cut} "
            f"were perturbed (max diff {f.max_abs_diff:.3g}); {len(v)} cut(s) failed"
        )
