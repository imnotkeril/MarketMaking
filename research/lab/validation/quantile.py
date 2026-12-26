"""Scores for quantile forecasts: pinball loss, interval coverage, calibration, crossing and a skill score.

Shapes: ``y`` is T outcomes; ``q`` is T x K forecasts, column k for ``levels[k]`` (strictly increasing, in (0, 1));
with one level ``q`` may be a vector. A forecast on row t must have been made before ``y[t]`` was known: that is the
caller's duty, nothing here can check it.

NaN (warm-up, missing bar): a row with a NaN in the outcome or in any forecast passed to the call is dropped from
that call, so a skill score compares model and baseline on the same rows. No row left, an infinite value or a wrong
shape raises ValueError.

Pinball (check) loss, R. Koenker and G. Bassett, "Regression Quantiles", Econometrica 46(1), 1978, 33-50:
``L_tau(y, q) = max(tau (y - q), (tau - 1)(y - q))``. Skill = ``1 - loss / baseline loss``: 1 perfect, 0 equal to
the baseline, negative worse.
"""
from __future__ import annotations

from dataclasses import dataclass

import numpy as np
from numpy.typing import ArrayLike, NDArray

FloatArray = NDArray[np.float64]


@dataclass(frozen=True)
class Calibration:
    level: float
    observed: float  # share of outcomes <= the forecast; equals ``level`` when calibrated
    gap: float  # observed - level
    n: int


@dataclass(frozen=True)
class Coverage:
    covered: float  # share with lower <= y <= upper
    below: float  # share with y < lower
    above: float  # share with y > upper
    mean_width: float
    n: int


@dataclass(frozen=True)
class Crossing:
    rows: int  # rows where some higher level forecasts below a lower one
    share: float
    max_gap: float  # largest amount by which two neighbouring levels cross
    n: int


def _levels(levels: ArrayLike) -> FloatArray:
    lv = np.atleast_1d(np.asarray(levels, dtype=np.float64))
    if lv.ndim != 1 or lv.size == 0 or not ((lv > 0) & (lv < 1)).all() or (np.diff(lv) <= 0).any():
        raise ValueError(f"levels must be strictly increasing inside (0, 1), got {levels!r}")
    return lv


def _matrix(q: ArrayLike, k: int, name: str = "q") -> FloatArray:
    m = np.asarray(q, dtype=np.float64)
    if m.ndim == 1 and k == 1:
        m = m[:, None]
    if m.ndim != 2 or m.shape[1] != k:
        raise ValueError(f"{name} must be T x {k}, got shape {m.shape}")
    return m


def _vector(x: ArrayLike, name: str) -> FloatArray:
    v = np.asarray(x, dtype=np.float64)
    if v.ndim != 1:
        raise ValueError(f"{name} must be one-dimensional")
    return v


def _usable(*arrays: FloatArray) -> list[FloatArray]:
    """The rows without NaN in any array (each T or T x K, one T)."""
    if len({len(a) for a in arrays}) > 1:
        raise ValueError("outcomes and forecasts must have one length: " + ", ".join(str(len(a)) for a in arrays))
    if any(np.isinf(a).any() for a in arrays):
        raise ValueError("infinite value in outcomes or forecasts")
    keep = np.ones(len(arrays[0]), dtype=bool)
    for a in arrays:
        keep &= ~(np.isnan(a) if a.ndim == 1 else np.isnan(a).any(axis=1))
    if not keep.any():
        raise ValueError("no row without NaN")
    return [a[keep] for a in arrays]


def _loss(y: FloatArray, q: FloatArray, levels: FloatArray) -> FloatArray:
    u = y[:, None] - q
    return np.maximum(levels * u, (levels - 1) * u)


def pinball_loss(y: ArrayLike, q: ArrayLike, levels: ArrayLike) -> FloatArray:
    """Mean pinball loss of each level (length K)."""
    lv = _levels(levels)
    yy, qq = _usable(_vector(y, "y"), _matrix(q, lv.size))
    return _loss(yy, qq, lv).mean(axis=0)


def pinball_skill(y: ArrayLike, q: ArrayLike, baseline: ArrayLike, levels: ArrayLike) -> float:
    """``1 - loss / baseline loss``, the losses averaged over rows and levels."""
    lv = _levels(levels)
    yy, qq, bb = _usable(_vector(y, "y"), _matrix(q, lv.size), _matrix(baseline, lv.size, "baseline"))
    return skill_score(float(_loss(yy, qq, lv).mean()), float(_loss(yy, bb, lv).mean()))


def skill_score(loss: float, baseline_loss: float) -> float:
    """``1 - loss / baseline_loss`` for any loss that is 0 at a perfect forecast."""
    if not (np.isfinite(loss) and np.isfinite(baseline_loss) and loss >= 0 and baseline_loss > 0):
        raise ValueError(f"need loss >= 0 and baseline loss > 0, got {loss!r} and {baseline_loss!r}")
    return 1.0 - loss / baseline_loss


def interval_coverage(y: ArrayLike, lower: ArrayLike, upper: ArrayLike) -> Coverage:
    """Share of outcomes inside [lower, upper] (bounds count as inside). A crossed interval covers nothing and
    enters the mean width with its negative width; ``quantile_crossing`` counts them."""
    yy, lo, hi = _usable(_vector(y, "y"), _vector(lower, "lower"), _vector(upper, "upper"))
    return Coverage(
        covered=float(((yy >= lo) & (yy <= hi)).mean()),
        below=float((yy < lo).mean()),
        above=float((yy > hi).mean()),
        mean_width=float((hi - lo).mean()),
        n=len(yy),
    )


def calibration_table(y: ArrayLike, q: ArrayLike, levels: ArrayLike) -> list[Calibration]:
    """Per level: the share of outcomes at or below the forecast."""
    lv = _levels(levels)
    yy, qq = _usable(_vector(y, "y"), _matrix(q, lv.size))
    observed = (yy[:, None] <= qq).mean(axis=0)
    return [Calibration(float(t), float(o), float(o - t), len(yy)) for t, o in zip(lv, observed)]


def quantile_crossing(q: ArrayLike, levels: ArrayLike) -> Crossing:
    """Rows whose forecasts are not non-decreasing in the level."""
    lv = _levels(levels)
    (qq,) = _usable(_matrix(q, lv.size))
    gaps = np.maximum(qq[:, :-1] - qq[:, 1:], 0.0)
    crossed = (gaps > 0).any(axis=1)
    return Crossing(int(crossed.sum()), float(crossed.mean()), float(gaps.max(initial=0.0)), len(qq))
