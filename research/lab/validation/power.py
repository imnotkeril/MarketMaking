"""Minimum detectable effect (MDE): the smallest true mean (or Sharpe) a test
at level ``alpha`` detects with probability ``power``. If a hypothesis's
plausible edge is below the MDE of the data we have, the run cannot say
anything: record it as underpowered instead of "no edge"."""
from __future__ import annotations

import math

from ._norm import norm_ppf


def n_eff_ar1(n: int, rho: float) -> float:
    """Effective sample size of the mean of an AR(1) series: n (1 - rho) / (1 + rho)."""
    if n < 1:
        raise ValueError("n must be >= 1")
    if not -1.0 < rho < 1.0:
        raise ValueError("rho must be in (-1, 1)")
    return n * (1.0 - rho) / (1.0 + rho)


def _z(alpha: float, power: float, two_sided: bool) -> float:
    if not 0.0 < alpha < 1.0 or not 0.0 < power < 1.0:
        raise ValueError("alpha and power must be in (0, 1)")
    za = norm_ppf(1.0 - alpha / 2.0) if two_sided else norm_ppf(1.0 - alpha)
    return za + norm_ppf(power)


def mde_mean(
    sigma: float,
    n: float,
    *,
    alpha: float = 0.05,
    power: float = 0.8,
    two_sided: bool = True,
    rho: float = 0.0,
) -> float:
    """MDE of a mean: (z_{1-a/2} + z_power) * sigma / sqrt(n_eff).
    ``rho``: lag-1 autocorrelation (AR(1) n_eff); 0 = iid."""
    if sigma < 0:
        raise ValueError("sigma must be >= 0")
    ne = n_eff_ar1(int(n), rho) if rho else float(n)
    if ne <= 0:
        raise ValueError("n must be positive")
    return _z(alpha, power, two_sided) * sigma / math.sqrt(ne)


def mde_sharpe(
    n_obs: int,
    *,
    alpha: float = 0.05,
    power: float = 0.8,
    two_sided: bool = False,
    skew: float = 0.0,
    kurt: float = 3.0,
) -> float:
    """Smallest per-period Sharpe detectable against 0 with ``n_obs`` returns.

    Uses the Sharpe standard error at the alternative,
    sqrt((1 - skew SR + (kurt - 1)/4 SR^2) / (n - 1)), solved by fixed point."""
    if n_obs < 2:
        raise ValueError("n_obs must be >= 2")
    z = _z(alpha, power, two_sided)
    sr = z / math.sqrt(n_obs - 1.0)
    for _ in range(100):
        v = 1.0 - skew * sr + (kurt - 1.0) / 4.0 * sr**2
        new = z * math.sqrt(max(v, 1e-12) / (n_obs - 1.0))
        if abs(new - sr) < 1e-12:
            break
        sr = new
    return sr
