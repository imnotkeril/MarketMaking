"""Per-period Sharpe, probabilistic and deflated Sharpe ratio.

Bailey & Lopez de Prado (2012) PSR and (2014) "The Deflated Sharpe Ratio".
Everything is **per period** (not annualised): Sharpe, its variance across
trials, and ``n_obs`` all refer to the same sampling frequency. Kurtosis is
**raw** (normal = 3), as in the paper's (gamma4 - 1) / 4 term.
"""
from __future__ import annotations

import math

import numpy as np

from ._norm import norm_cdf, norm_ppf

EULER_GAMMA = 0.5772156649015329


def sharpe_ratio(returns: np.ndarray) -> float:
    """Per-period Sharpe: mean / std (ddof=1). No risk-free, no annualising."""
    r = np.asarray(returns, dtype=float).ravel()
    if r.size < 2:
        raise ValueError("need at least 2 returns")
    sd = float(r.std(ddof=1))
    if sd == 0.0:
        raise ValueError("zero variance returns")
    return float(r.mean()) / sd


def sharpe_moments(returns: np.ndarray) -> tuple[float, int, float, float]:
    """``(sharpe, n_obs, skew, raw_kurtosis)`` of a return series, the inputs PSR / DSR need."""
    r = np.asarray(returns, dtype=float).ravel()
    sr = sharpe_ratio(r)
    z = r - r.mean()
    m2 = float(np.mean(z**2))
    skew = float(np.mean(z**3)) / m2**1.5
    kurt = float(np.mean(z**4)) / m2**2
    return sr, int(r.size), skew, kurt


def _sr_std(sr: float, n_obs: int, skew: float, kurt: float) -> float:
    if n_obs < 2:
        raise ValueError("n_obs must be >= 2")
    v = 1.0 - skew * sr + (kurt - 1.0) / 4.0 * sr**2
    if v <= 0:
        raise ValueError("non-positive Sharpe variance: check skew / raw kurtosis")
    return math.sqrt(v / (n_obs - 1.0))


def probabilistic_sharpe_ratio(
    sr: float, n_obs: int, skew: float = 0.0, kurt: float = 3.0, sr_benchmark: float = 0.0
) -> float:
    """P(true Sharpe > ``sr_benchmark``) given the observed per-period ``sr``."""
    return norm_cdf((sr - sr_benchmark) / _sr_std(sr, n_obs, skew, kurt))


def expected_max_sharpe(n_trials: int, var_trials: float, mean_trials: float = 0.0) -> float:
    """E[max Sharpe] of ``n_trials`` independent trials with true Sharpe 0
    (False Strategy Theorem): sqrt(V) ((1-g) Z^-1(1-1/N) + g Z^-1(1-1/(N e)))."""
    if n_trials < 1:
        raise ValueError("n_trials must be >= 1")
    if var_trials < 0:
        raise ValueError("var_trials must be >= 0")
    if n_trials == 1:
        return mean_trials
    g = EULER_GAMMA
    z = (1.0 - g) * norm_ppf(1.0 - 1.0 / n_trials) + g * norm_ppf(1.0 - 1.0 / (n_trials * math.e))
    return mean_trials + math.sqrt(var_trials) * z


def deflated_sharpe_ratio(
    sr: float,
    n_obs: int,
    skew: float,
    kurt: float,
    n_trials: int,
    var_trials: float,
) -> float:
    """DSR = PSR with the benchmark set to the expected max Sharpe of ``n_trials``.

    ``sr``: per-period Sharpe of the selected strategy; ``kurt``: raw kurtosis;
    ``n_trials``: every trial logged in the registry for this family;
    ``var_trials``: variance of the per-period Sharpe across those trials.
    """
    sr0 = expected_max_sharpe(n_trials, var_trials)
    return probabilistic_sharpe_ratio(sr, n_obs, skew, kurt, sr0)
