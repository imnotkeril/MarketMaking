"""common.metrics: the studies' bps / SE / Sharpe / PSR / DSR arithmetic, checked against scipy and the old inline formulas."""
import math
import random

import pytest

from common import metrics as M

scipy_stats = pytest.importorskip("scipy.stats")


def sample(n=30, seed=1):
    r = random.Random(seed)
    return [r.gauss(0.3, 2.0) + (5.0 if r.random() < 0.1 else 0.0) for _ in range(n)]


def test_bps_and_gross():
    assert M.bps(2.5, 1000.0) == pytest.approx(25.0)
    assert math.isnan(M.bps(1.0, 0.0))
    assert M.gross(10_005.0, 10_000.0, 1.5) == pytest.approx(6.5)


def test_se_and_mean_se():
    xs = [1.0, 2.0, 4.0]
    assert M.se(xs) == pytest.approx(math.sqrt(7 / 3) / math.sqrt(3))
    assert math.isnan(M.se([1.0]))
    assert M.mean_se(xs)[0] == pytest.approx(7 / 3)
    assert all(math.isnan(v) for v in M.mean_se([]))


def test_fmt_mean_se_drops_non_finite_and_prints_dash():
    assert M.fmt_mean_se([1.0, 3.0]) == "+2.00 (1.00)"
    assert M.fmt_mean_se([1.0, None, float("nan"), 3.0], nd=1) == "+2.0 (1.0)"
    assert M.fmt_mean_se([None, float("nan")]) == "-"
    assert M.fmt_mean_se([5.0]) == "+5.00 (nan)"


def test_weighted_mean():
    assert M.weighted_mean([1.0, 3.0], [1.0, 3.0]) == pytest.approx(2.5)
    assert math.isnan(M.weighted_mean([1.0], [0.0]))


def test_skew_kurtosis_match_scipy():
    xs = sample()
    assert M.skew(xs) == pytest.approx(float(scipy_stats.skew(xs)), rel=1e-12)
    assert M.kurtosis(xs) == pytest.approx(float(scipy_stats.kurtosis(xs, fisher=False)), rel=1e-12)
    assert math.isnan(M.skew([2.0, 2.0, 2.0])) and math.isnan(M.kurtosis([]))


def test_sharpe_and_moments():
    xs = sample()
    sr, g3, g4 = M.sharpe_moments(xs)
    import statistics as st
    assert sr == pytest.approx(st.mean(xs) / st.stdev(xs))
    assert (g3, g4) == (M.skew(xs), M.kurtosis(xs))
    assert all(math.isnan(v) for v in M.sharpe_moments([1.0, 1.0, 1.0]))
    assert math.isnan(M.sharpe([1.0]))


def old_psr(sr, sr0, n, g3, g4):  # the formula as research/perps_mm/verdict.py and big_account/verdict.py had it (scipy)
    den = math.sqrt(max(1e-12, 1 - g3 * sr + (g4 - 1) / 4 * sr * sr))
    return float(scipy_stats.norm.cdf((sr - sr0) * math.sqrt(n - 1) / den))


def old_sr0(var_sr, n_trials, gamma=0.5772156649):
    norm = scipy_stats.norm
    return math.sqrt(var_sr) * ((1 - gamma) * norm.ppf(1 - 1 / n_trials) + gamma * norm.ppf(1 - 1 / (n_trials * math.e)))


@pytest.mark.parametrize("sr,sr0,n,g3,g4", [(0.4, 0.0, 12, -0.3, 3.5), (1.2, 0.9, 40, 0.2, 4.1), (-0.5, 0.2, 6, 0.0, 3.0)])
def test_psr_and_dsr_equal_the_old_formula(sr, sr0, n, g3, g4):
    assert M.psr(sr, sr0, n, g3, g4) == pytest.approx(old_psr(sr, sr0, n, g3, g4), abs=1e-12)
    assert M.dsr(sr, sr0, n, g3, g4) == M.psr(sr, sr0, n, g3, g4)


@pytest.mark.parametrize("var,n", [(0.25, 8), (1.7, 24), (0.04, 100)])
def test_expected_max_sr_equals_scipy_version(var, n):
    assert M.expected_max_sr(var, n) == pytest.approx(old_sr0(var, n), abs=1e-12)
    # MM-X01 used the rounded constant: it must stay selectable
    assert M.expected_max_sr(var, n, gamma=0.5772) == pytest.approx(old_sr0(var, n, gamma=0.5772), abs=1e-12)
    assert M.expected_max_sr(var, n, gamma=0.5772) != M.expected_max_sr(var, n)


@pytest.mark.parametrize("x", [-12.0, -8.5, -3.0, -0.3, 0.0, 1.7, 6.0])
def test_norm_cdf_matches_scipy_including_the_tail(x):
    assert M.norm_cdf(x) == pytest.approx(float(scipy_stats.norm.cdf(x)), rel=1e-12, abs=0.0)
