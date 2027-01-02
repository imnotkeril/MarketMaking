"""bps, standard error, Sharpe and its deflation: the arithmetic the studies repeated in each `agg.py` / `verdict.py`.

Conventions (kept from the studies, so their tables do not move):
  * bps of notional = 1e4 * x / notional; undefined (NaN) without notional.
  * SE = sample sd / sqrt(n); NaN for fewer than two points.
  * skew / kurtosis are the population moments (scipy `bias=True`, `fisher=False`: a normal sample has kurtosis 3).
  * PSR / DSR: Bailey and Lopez de Prado (2014). `n` is the number of return observations behind the Sharpe ratio.
"""
from __future__ import annotations

import math
import statistics as st
from collections.abc import Iterable, Sequence
from statistics import NormalDist

NAN = float("nan")
EULER_GAMMA = 0.5772156649
_NORM = NormalDist()


def bps(x: float, notional: float) -> float:
    """`x` over `notional` in basis points; NaN when there is no notional."""
    return 1e4 * x / notional if notional else NAN


def gross(equity: float, deposit: float, fees: float) -> float:
    """Result before fees of a replay: equity change (open position marked) plus the fees paid."""
    return equity - deposit + fees


def se(xs: Sequence[float]) -> float:
    """Standard error of the mean, sd / sqrt(n); NaN for n < 2."""
    return st.stdev(xs) / math.sqrt(len(xs)) if len(xs) > 1 else NAN


def mean_se(xs: Sequence[float]) -> tuple[float, float]:
    """(mean, SE); (NaN, NaN) for an empty sample."""
    return (st.mean(xs), se(xs)) if len(xs) else (NAN, NAN)


def finite(xs: Iterable[float | None]) -> list[float]:
    """The values that are real numbers (drops None, NaN, inf)."""
    return [x for x in xs if x is not None and math.isfinite(x)]


def fmt_mean_se(xs: Sequence[float], nd: int = 2) -> str:
    """'+0.12 (0.03)' = mean and SE of the finite values, '-' when none are left (the studies' table cell)."""
    v = finite(xs)
    if not v:
        return "-"
    return f"{st.mean(v):+.{nd}f} ({se(v):.{nd}f})"


def weighted_mean(values: Iterable[float], weights: Iterable[float]) -> float:
    """Sum(v * w) / sum(w); NaN when the weights sum to zero. Used for notional-weighted markout."""
    num = den = 0.0
    for v, w in zip(values, weights):
        num += v * w
        den += w
    return num / den if den else NAN


def skew(xs: Sequence[float]) -> float:
    """Population skewness m3 / m2^1.5 (scipy `skew`, bias=True); NaN when the sample is constant or empty."""
    n = len(xs)
    if not n:
        return NAN
    m = sum(xs) / n
    m2 = sum((v - m) ** 2 for v in xs) / n
    m3 = sum((v - m) ** 3 for v in xs) / n
    return m3 / m2 ** 1.5 if m2 > 0 else NAN


def kurtosis(xs: Sequence[float]) -> float:
    """Population kurtosis m4 / m2^2 (scipy `kurtosis(fisher=False)`); NaN when the sample is constant or empty."""
    n = len(xs)
    if not n:
        return NAN
    m = sum(xs) / n
    m2 = sum((v - m) ** 2 for v in xs) / n
    m4 = sum((v - m) ** 4 for v in xs) / n
    return m4 / m2 ** 2 if m2 > 0 else NAN


def sharpe(xs: Sequence[float]) -> float:
    """mean / sample sd (per observation, not annualised); NaN for n < 2 or a constant sample."""
    if len(xs) < 2:
        return NAN
    sd = st.stdev(xs)
    return st.mean(xs) / sd if sd > 0 else NAN


def sharpe_moments(xs: Sequence[float]) -> tuple[float, float, float]:
    """(Sharpe, skewness, kurtosis) of a return sample; all NaN when the Sharpe ratio is undefined."""
    sr = sharpe(xs)
    if not math.isfinite(sr):
        return NAN, NAN, NAN
    return sr, skew(xs), kurtosis(xs)


def norm_cdf(x: float) -> float:
    """Standard normal cdf through `erfc`, so the lower tail keeps its digits (`NormalDist.cdf` returns 0.0 below about -8)."""
    return 0.5 * math.erfc(-x / math.sqrt(2.0))


def psr(sr: float, sr0: float, n: int, g3: float, g4: float) -> float:
    """Probabilistic Sharpe ratio: P(true SR > sr0) given the observed `sr` over `n` observations with skew g3 / kurtosis g4."""
    den = math.sqrt(max(1e-12, 1 - g3 * sr + (g4 - 1) / 4 * sr * sr))
    return norm_cdf((sr - sr0) * math.sqrt(n - 1) / den)


def expected_max_sr(var_sr: float, n_trials: int, gamma: float = EULER_GAMMA) -> float:
    """SR0 of the deflated Sharpe ratio: the expected best Sharpe of `n_trials` unskilled trials whose Sharpe variance is `var_sr`.

    `gamma` is the Euler-Mascheroni constant; MM-X01 used the rounded 0.5772, the other studies 0.5772156649.
    """
    return math.sqrt(var_sr) * ((1 - gamma) * _NORM.inv_cdf(1 - 1 / n_trials)
                                + gamma * _NORM.inv_cdf(1 - 1 / (n_trials * math.e)))


def dsr(sr: float, sr0: float, n: int, g3: float, g4: float) -> float:
    """Deflated Sharpe ratio = PSR against the deflation benchmark `sr0` (see `expected_max_sr`)."""
    return psr(sr, sr0, n, g3, g4)
