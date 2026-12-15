"""F4-03 validation kit tests.

Runnable without the rest of the lab package: ``research/`` is put on sys.path
so ``lab.validation`` imports from this checkout.
"""
from __future__ import annotations

import math
import sys
from pathlib import Path

import numpy as np
import pytest

_RESEARCH = Path(__file__).resolve().parents[2]
if str(_RESEARCH) not in sys.path:
    sys.path.insert(0, str(_RESEARCH))

from lab.validation import (  # noqa: E402
    assert_causal,
    bh_fdr,
    block_bootstrap_ci,
    block_bootstrap_means,
    bootstrap_mean_test,
    causality_violations,
    deflated_sharpe_ratio,
    delta_ci,
    expected_max_sharpe,
    mde_mean,
    mde_sharpe,
    n_eff_ar1,
    null_bootstrap_means,
    pbo_cscv,
    politis_white_block_length,
    probabilistic_sharpe_ratio,
    purged_kfold,
    purged_walk_forward,
    sharpe_moments,
)


def _ar1(rng: np.random.Generator, n_series: int, n: int, phi: float, burn: int = 200) -> np.ndarray:
    e = rng.standard_normal((n_series, n + burn))
    x = np.empty_like(e)
    x[:, 0] = e[:, 0]
    for i in range(1, n + burn):
        x[:, i] = phi * x[:, i - 1] + e[:, i]
    return x[:, burn:]


# --------------------------------------------------------------- deflated Sharpe


def test_dsr_equals_paper_worked_example() -> None:
    # Bailey & Lopez de Prado (2014), section on the numerical example:
    # annualised SR 2.5 over 5 years of daily data (T = 1250, 250 days/yr),
    # skew -3, raw kurtosis 10, N = 100 trials, V[SR_n] = 0.5 annualised.
    per_year = 250
    sr = 2.5 / math.sqrt(per_year)
    var_trials = 0.5 / per_year
    sr0 = expected_max_sharpe(100, var_trials)
    assert sr0 == pytest.approx(0.1132, abs=1e-4)
    assert sr0 * math.sqrt(per_year) == pytest.approx(1.7899, abs=1e-3)
    dsr = deflated_sharpe_ratio(sr, 1250, -3.0, 10.0, 100, var_trials)
    assert dsr == pytest.approx(0.9004, abs=1e-4)


def test_dsr_reduces_to_psr_with_one_trial_and_falls_with_more_trials() -> None:
    sr, n = 0.08, 500
    assert deflated_sharpe_ratio(sr, n, 0.0, 3.0, 1, 0.01) == pytest.approx(
        probabilistic_sharpe_ratio(sr, n, 0.0, 3.0, 0.0)
    )
    vals = [deflated_sharpe_ratio(sr, n, 0.0, 3.0, k, 0.002) for k in (1, 10, 100, 1000)]
    assert all(a > b for a, b in zip(vals, vals[1:]))


def test_sharpe_moments_raw_kurtosis() -> None:
    r = np.random.default_rng(3).standard_normal(200_000) * 0.01 + 0.001
    sr, n, skew, kurt = sharpe_moments(r)
    assert n == 200_000
    assert sr == pytest.approx(0.1, abs=0.01)
    assert skew == pytest.approx(0.0, abs=0.03)
    assert kurt == pytest.approx(3.0, abs=0.05)  # raw, not excess


# ------------------------------------------------------------------------- PBO


def test_pbo_of_pure_noise_is_about_half() -> None:
    # One noise matrix gives a noisy PBO (splits share data); the expectation is 0.5.
    pbos = [pbo_cscv(np.random.default_rng(s).standard_normal((1000, 50))).pbo for s in range(10)]
    assert 0.4 <= float(np.mean(pbos)) <= 0.6


def test_pbo_of_one_strong_column_is_small() -> None:
    m = np.random.default_rng(99).standard_normal((1000, 50))
    m[:, 7] += 0.2  # per-period Sharpe 0.2 on one configuration
    r = pbo_cscv(m)
    assert r.n_splits == math.comb(16, 8) == 12870
    assert r.pbo < 0.05


def test_pbo_rejects_bad_input() -> None:
    with pytest.raises(ValueError):
        pbo_cscv(np.zeros((100, 1)))
    with pytest.raises(ValueError):
        pbo_cscv(np.zeros((100, 4)), n_blocks=7)


# ------------------------------------------------------------------- bootstrap


def test_block_bootstrap_ci_covers_ar1_mean_93_to_97_percent() -> None:
    rng = np.random.default_rng(5)
    xs = _ar1(rng, 1000, 1000, 0.3)
    covered = 0
    for d, x in enumerate(xs):
        lo, hi = block_bootstrap_ci(x, n_boot=999, seed=d)  # Politis-White block length
        covered += lo <= 0.0 <= hi
    assert 0.93 <= covered / len(xs) <= 0.97


def test_block_bootstrap_matches_mfv_reference() -> None:
    # mfv models/bootstrap.py draws the same block starts; prefix sums must give identical means.
    x = np.random.default_rng(1).standard_normal(257)
    bs, n_boot, seed = 9, 300, 42
    n = x.size
    rng = np.random.default_rng(seed)
    starts = rng.integers(0, n - bs + 1, size=(n_boot, math.ceil(n / bs)))
    idx = (starts[:, :, None] + np.arange(bs)[None, None, :]).reshape(n_boot, -1)[:, :n]
    ref = x[idx].mean(axis=1)
    np.testing.assert_allclose(block_bootstrap_means(x, bs, n_boot, seed), ref, rtol=0, atol=1e-12)


def test_null_bootstrap_has_variance_and_is_centred() -> None:
    x = np.random.default_rng(2).standard_normal(500) + 3.0
    null = null_bootstrap_means(x, n_boot=2000, seed=1)
    assert np.var(null) > 0
    assert abs(null.mean()) < 0.01  # centred on H0, not on the observed mean 3
    with pytest.raises(ValueError):
        null_bootstrap_means(np.full(100, 0.5), n_boot=200, seed=1)


def test_null_centred_p_values_are_calibrated() -> None:
    rng = np.random.default_rng(11)
    xs = _ar1(rng, 300, 500, 0.3)
    ps = np.array([bootstrap_mean_test(x, n_boot=499, seed=i).p_value for i, x in enumerate(xs)])
    assert ps.min() > 0
    assert 0.02 <= float(np.mean(ps < 0.05)) <= 0.09
    strong = bootstrap_mean_test(xs[0] + 0.5, n_boot=499, seed=0)
    assert strong.p_value < 0.01
    assert strong.lo > 0


def test_delta_ci_between_two_hypotheses() -> None:
    rng = np.random.default_rng(4)
    market = _ar1(rng, 1, 2000, 0.5)[0] * 5.0  # common path, cancels in the paired delta
    a = market + rng.standard_normal(2000) + 0.15
    b = market + rng.standard_normal(2000)
    r = delta_ci(a, b, n_boot=999, seed=1)
    assert r.significant and r.lo > 0 and r.p_value < 0.01
    same = delta_ci(market + rng.standard_normal(2000), market + rng.standard_normal(2000), n_boot=999, seed=2)
    assert same.lo < 0 < same.hi
    with pytest.raises(ValueError):
        delta_ci(a, b[:-1])


def test_politis_white_matches_arch() -> None:
    # optional cross-check: skip when arch is absent or broken in this environment
    try:
        import arch.bootstrap as arch
    except Exception as exc:  # noqa: BLE001 - a broken scipy raises ValueError, not ImportError
        pytest.skip(f"arch not importable: {exc}")
    rng = np.random.default_rng(1)
    for phi in (0.0, 0.3, 0.5, 0.8):
        for n in (200, 1000, 5000):
            x = _ar1(rng, 1, n, phi)[0]
            ref = arch.optimal_block_length(x)
            # same algorithm; arch normalises the autocorrelations used for the
            # cut-off slightly differently, so allow a few percent
            assert politis_white_block_length(x) == pytest.approx(
                max(1.0, float(ref["circular"].iloc[0])), rel=0.05
            )
            assert politis_white_block_length(x, "stationary") == pytest.approx(
                max(1.0, float(ref["stationary"].iloc[0])), rel=0.05
            )


def test_politis_white_grows_with_dependence() -> None:
    rng = np.random.default_rng(8)
    b = [politis_white_block_length(_ar1(rng, 1, 2000, phi)[0]) for phi in (0.0, 0.5, 0.9)]
    assert b[0] < b[1] < b[2]


# ------------------------------------------------------------------------ BH-FDR


def test_bh_matches_statsmodels() -> None:
    # required by the F4-03 check: no skip, a missing / broken statsmodels fails here
    from statsmodels.stats.multitest import multipletests
    rng = np.random.default_rng(0)
    cases = [
        rng.uniform(size=50),
        np.concatenate([rng.uniform(size=80), rng.uniform(0, 0.002, size=20)]),
        np.array([0.01, 0.01, 0.04, 0.04, 0.2, 1.0, 0.0]),  # ties and edges
        rng.uniform(size=1),
    ]
    for p in cases:
        for alpha in (0.05, 0.1):
            rej, q = bh_fdr(p, alpha)
            ref_rej, ref_q, _, _ = multipletests(p, alpha=alpha, method="fdr_bh")
            np.testing.assert_array_equal(rej, ref_rej)
            np.testing.assert_allclose(q, ref_q, rtol=0, atol=1e-12)


# ---------------------------------------------------------------------- splits


@pytest.mark.parametrize("expanding", [True, False])
def test_walk_forward_train_never_touches_purge_zone(expanding: bool) -> None:
    n, purge = 1000, 7
    folds = list(purged_walk_forward(n, 5, test_size=150, min_train=200, purge=purge, embargo=3, expanding=expanding))
    assert len(folds) == 5
    for f in folds:
        assert f.train.size > 0 and f.test.size == 150
        assert np.intersect1d(f.train, f.test).size == 0
        assert f.train.max() < f.test_start - purge  # forward only, purge respected
        for t in (f.test_start, f.test_end):
            assert not np.any(np.abs(f.train - t) <= purge)
    tests = np.concatenate([f.test for f in folds])
    assert np.array_equal(tests, np.arange(n - 750, n))  # contiguous, no overlap


def test_kfold_no_train_index_within_purge_or_embargo_of_test() -> None:
    n, purge, embargo = 997, 5, 11
    for f in purged_kfold(n, 6, purge=purge, embargo=embargo):
        assert np.intersect1d(f.train, f.test).size == 0
        lo, hi = f.test_start - purge, f.test_end + purge + embargo
        assert not np.any((f.train >= lo) & (f.train <= hi))
        # every test index: no train index within its purge distance
        dist = np.abs(f.train[:, None] - f.test[None, :])
        assert dist.min() > purge
        assert f.train.size + f.test.size + min(purge, f.test_start) + min(purge + embargo, n - 1 - f.test_end) == n


def test_splitters_reject_impossible_configs() -> None:
    with pytest.raises(ValueError):
        list(purged_walk_forward(100, 5, test_size=30))
    with pytest.raises(ValueError):
        list(purged_kfold(100, 1))


# ----------------------------------------------------------------------- power


def test_mde_mean_formula_and_power_by_simulation() -> None:
    assert mde_mean(1.0, 100) == pytest.approx((1.959964 + 0.841621) / 10, abs=1e-5)
    assert n_eff_ar1(1000, 0.5) == pytest.approx(1000 / 3)
    assert mde_mean(1.0, 1000, rho=0.5) == pytest.approx(mde_mean(1.0, 1000 / 3))
    n, effect = 400, mde_mean(1.0, 400)
    x = np.random.default_rng(7).standard_normal((4000, n)) + effect
    z = x.mean(axis=1) / (x.std(axis=1, ddof=1) / math.sqrt(n))
    assert float(np.mean(np.abs(z) > 1.959964)) == pytest.approx(0.8, abs=0.03)


def test_mde_sharpe() -> None:
    n = 1000
    sr = mde_sharpe(n)
    z = 1.644854 + 0.841621
    assert sr == pytest.approx(z * math.sqrt((1 + sr**2 / 2) / (n - 1)), rel=1e-6)
    assert mde_sharpe(4 * n) < sr
    assert mde_sharpe(n, kurt=10.0) > sr


# ------------------------------------------------------------------- causality


def _rolling_mean(x: np.ndarray, w: int = 10) -> np.ndarray:
    c = np.cumsum(np.concatenate(([0.0], x)))
    out = np.full(x.size, np.nan)
    out[w - 1 :] = (c[w:] - c[:-w]) / w
    return out


def test_causal_feature_passes_lookahead_feature_fails() -> None:
    x = np.random.default_rng(0).standard_normal(500).cumsum()
    assert_causal(_rolling_mean, x)
    centred = lambda v: np.roll(_rolling_mean(v), -5)  # noqa: E731 - uses 5 future rows
    assert causality_violations(centred, x)
    with pytest.raises(AssertionError, match="looks ahead"):
        assert_causal(centred, x)


def test_causality_lag_one_catches_same_bar_signal() -> None:
    x = np.random.default_rng(1).standard_normal((300, 2))
    same_bar = lambda v: v[:, 0] - v[:, 1]  # noqa: E731
    lagged = lambda v: np.concatenate(([np.nan], (v[:, 0] - v[:, 1])[:-1]))  # noqa: E731
    assert_causal(same_bar, x, lag=0)
    assert causality_violations(same_bar, x, lag=1)
    assert_causal(lagged, x, lag=1)
