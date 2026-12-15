"""Moving-block bootstrap (ported from mfv ``models/bootstrap.py``), with the
block length chosen by Politis-White and null-centred p-values.

Why null-centred: resampling the raw series gives the sampling distribution
around the *observed* mean; a p-value needs the distribution under H0
(mean = 0), so the series is demeaned before resampling (Hall & Wilson 1991).
A null distribution with zero variance is a bug (rule 6) and raises.

Calibration (unit test): percentile CI of an AR(1) mean, n = 1000, phi = 0.3,
Politis-White blocks, covers in 93-97 % of 1000 draws. With stronger
dependence (phi = 0.5) the moving-block CI under-covers slightly (~92-93 %),
a known property of block bootstraps; read borderline CIs with that in mind.
"""
from __future__ import annotations

import math
from dataclasses import dataclass

import numpy as np


def _as_series(x: np.ndarray, name: str = "x") -> np.ndarray:
    d = np.asarray(x, dtype=float).ravel()
    if d.size == 0:
        raise ValueError(f"{name} is empty")
    if not np.all(np.isfinite(d)):
        raise ValueError(f"{name} has NaN or inf")
    return d


def _flat_top(t: np.ndarray) -> np.ndarray:
    a = np.abs(t)
    return np.where(a <= 0.5, 1.0, np.where(a <= 1.0, 2.0 * (1.0 - a), 0.0))


def politis_white_block_length(x: np.ndarray, kind: str = "circular") -> float:
    """Optimal block length, Politis & White (2004) with the Patton, Politis &
    White (2009) correction. ``kind``: ``circular`` (also used for the moving
    block bootstrap, same asymptotic constant) or ``stationary`` (mean block).

    Follows Patton's reference code (as ``arch.bootstrap.optimal_block_length``
    does; small differences come from the autocorrelation estimator). Returns a
    float >= 1; callers round up.
    """
    d = _as_series(x)
    n = d.size
    if n < 4:
        return 1.0
    d = d - d.mean()
    kn = max(5, math.ceil(math.sqrt(math.log10(n))))
    m_max = math.ceil(math.sqrt(n)) + kn
    b_max = math.ceil(min(3.0 * math.sqrt(n), n / 3.0))
    c = 2.0
    m_max = min(m_max, n - 1)
    # autocovariances gamma_0 .. gamma_mmax (biased, /n)
    gam = np.array([d[: n - k] @ d[k:] / n for k in range(m_max + 1)])
    if gam[0] <= 0:
        return 1.0
    rho = gam / gam[0]
    thresh = c * math.sqrt(math.log10(n) / n)
    # m_hat = first lag of the first run of kn insignificant autocorrelations
    # (Patton's reference code; arch does the same). insig[j] is lag j + 1.
    insig = np.abs(rho[1:]) < thresh
    m_hat = None
    for j in range(0, m_max - kn + 1):
        if np.all(insig[j : j + kn]):
            m_hat = j + 1
            break
    if m_hat is None:
        # no such run: the last significant lag (reference code)
        sig = np.nonzero(~insig)[0]
        m_hat = int(sig[-1]) + 1 if sig.size else 1
    big_m = min(2 * max(m_hat, 1), m_max)
    k = np.arange(-big_m, big_m + 1)
    lam = _flat_top(k / big_m)
    g_k = gam[np.abs(k)]
    big_g = float(np.sum(lam * np.abs(k) * g_k))
    g0 = float(np.sum(lam * g_k))
    if kind == "circular":
        dconst = (4.0 / 3.0) * g0**2
    elif kind == "stationary":
        dconst = 2.0 * g0**2
    else:
        raise ValueError("kind must be 'circular' or 'stationary'")
    if dconst <= 0:
        return 1.0
    b = (2.0 * big_g**2 / dconst) ** (1.0 / 3.0) * n ** (1.0 / 3.0)
    return float(min(max(b, 1.0), b_max))


def _block_size(d: np.ndarray, block_size: int | None) -> int:
    if block_size is None:
        block_size = math.ceil(politis_white_block_length(d))
    return int(max(1, min(block_size, d.size)))


def block_bootstrap_means(
    x: np.ndarray,
    block_size: int | None = None,
    n_boot: int = 2000,
    seed: int | None = None,
) -> np.ndarray:
    """Bootstrap distribution of the mean: ``n_boot`` moving-block resamples
    (overlapping blocks drawn with replacement, concatenated, truncated to n)."""
    d = _as_series(x)
    n = d.size
    if n_boot < 1:
        raise ValueError("n_boot must be >= 1")
    bs = _block_size(d, block_size)
    rng = np.random.default_rng(seed)
    n_starts = n - bs + 1
    n_blocks = math.ceil(n / bs)
    # Prefix sums: a block's sum is O(1), so memory is n_boot * n_blocks.
    csum = np.concatenate(([0.0], np.cumsum(d)))
    block_sum = csum[bs : bs + n_starts] - csum[:n_starts]
    starts = rng.integers(0, n_starts, size=(n_boot, n_blocks))
    full = n_blocks - 1
    total = block_sum[starts[:, :full]].sum(axis=1)
    tail = n - full * bs  # rows taken from the last block
    last = starts[:, full]
    total = total + (csum[last + tail] - csum[last])
    return total / n


@dataclass(frozen=True)
class BootstrapResult:
    mean: float
    lo: float
    hi: float
    p_value: float
    block_size: int
    n: int
    n_boot: int


def block_bootstrap_ci(
    x: np.ndarray,
    block_size: int | None = None,
    n_boot: int = 2000,
    alpha: float = 0.05,
    seed: int | None = None,
) -> tuple[float, float]:
    """Percentile CI for the mean (mfv API; ``block_size=None`` = Politis-White).
    A single-element series returns ``(x, x)``."""
    if not 0.0 < alpha < 1.0:
        raise ValueError(f"alpha must be in (0, 1), got {alpha}")
    d = _as_series(x)
    if d.size == 1:
        return float(d[0]), float(d[0])
    means = block_bootstrap_means(d, block_size, n_boot, seed)
    return (
        float(np.percentile(means, 100.0 * alpha / 2.0)),
        float(np.percentile(means, 100.0 * (1.0 - alpha / 2.0))),
    )


def null_bootstrap_means(
    x: np.ndarray,
    block_size: int | None = None,
    n_boot: int = 2000,
    seed: int | None = None,
    null_mean: float = 0.0,
) -> np.ndarray:
    """Bootstrap means under H0: the series is shifted so its mean is ``null_mean``.
    Raises if the null distribution has zero variance (constant series)."""
    d = _as_series(x)
    means = block_bootstrap_means(d - d.mean() + null_mean, block_size, n_boot, seed)
    if not np.var(means) > 0:
        raise ValueError("null bootstrap distribution has zero variance (constant series?)")
    return means


def bootstrap_mean_test(
    x: np.ndarray,
    block_size: int | None = None,
    n_boot: int = 2000,
    alpha: float = 0.05,
    seed: int | None = None,
    alternative: str = "two-sided",
) -> BootstrapResult:
    """Mean, percentile CI and null-centred p-value for H0: mean = 0.

    p = (1 + #{null stat as or more extreme than observed}) / (n_boot + 1),
    so it is never 0. ``alternative``: ``two-sided``, ``greater``, ``less``.
    """
    d = _as_series(x)
    if d.size < 2:
        raise ValueError("need at least 2 observations")
    bs = _block_size(d, block_size)
    rng = np.random.default_rng(seed)
    s_ci, s_null = rng.integers(0, 2**63 - 1, size=2)
    obs = float(d.mean())
    means = block_bootstrap_means(d, bs, n_boot, int(s_ci))
    null = null_bootstrap_means(d, bs, n_boot, int(s_null))
    if alternative == "two-sided":
        extreme = np.abs(null) >= abs(obs)
    elif alternative == "greater":
        extreme = null >= obs
    elif alternative == "less":
        extreme = null <= obs
    else:
        raise ValueError("alternative must be two-sided, greater or less")
    p = (1.0 + float(extreme.sum())) / (n_boot + 1.0)
    return BootstrapResult(
        mean=obs,
        lo=float(np.percentile(means, 100.0 * alpha / 2.0)),
        hi=float(np.percentile(means, 100.0 * (1.0 - alpha / 2.0))),
        p_value=p,
        block_size=bs,
        n=d.size,
        n_boot=n_boot,
    )


@dataclass(frozen=True)
class DeltaResult(BootstrapResult):
    """Paired difference a - b; ``significant`` = CI excludes 0."""

    @property
    def significant(self) -> bool:
        return self.lo > 0.0 or self.hi < 0.0


def delta_ci(
    a: np.ndarray,
    b: np.ndarray,
    block_size: int | None = None,
    n_boot: int = 2000,
    alpha: float = 0.05,
    seed: int | None = None,
) -> DeltaResult:
    """Delta-CI between two hypotheses evaluated on the same time grid
    (mfv ``compare_variants`` delta vs baseline): block bootstrap of a - b,
    so the common market path cancels and blocks keep its dependence."""
    a_ = _as_series(a, "a")
    b_ = _as_series(b, "b")
    if a_.shape != b_.shape:
        raise ValueError("a and b must be aligned series of the same length")
    r = bootstrap_mean_test(a_ - b_, block_size, n_boot, alpha, seed)
    return DeltaResult(**r.__dict__)
