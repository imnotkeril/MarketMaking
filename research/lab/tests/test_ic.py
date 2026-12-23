"""IC module: planted signals with a known correlation, noise, a leak, hand-made tables and undefined cases.

All data is synthetic. In `panel` the signal of bar t moves the return of bar t + 2: the first bar that can be earned
with closes and lag 1.
"""
import dataclasses

import numpy as np
import pandas as pd
import pytest

from lab.validation.ic import (
    cross_sectional_ic,
    cross_sectional_ic_by_date,
    cross_sectional_ic_decay,
    cross_sectional_lookahead_profile,
    forward_returns,
    quantile_returns,
    time_series_ic,
    time_series_ic_decay,
    time_series_lookahead_profile,
)

NAN = float("nan")


def panel(seed, rows, coins, rho=0.0, phi=0.0):
    """Signal (AR(1) with ``phi``) and closes; correlation of signal[t] with the return of bar t + 2 is ``rho``."""
    rng = np.random.default_rng(seed)
    noise, shock = rng.standard_normal((2, rows, coins))
    x = shock.copy()
    for t in range(1, rows):
        x[t] = phi * x[t - 1] + np.sqrt(1 - phi**2) * shock[t]
    r = noise.copy()
    r[2:] = rho * x[:-2] + np.sqrt(1 - rho**2) * noise[2:]
    return x, 100 * np.cumprod(1 + 0.01 * r, axis=0)


def one_date(returns):
    """Three rows of closes whose forward return on row 0 (horizon 1, lag 1) is ``returns``."""
    base = np.full((2, len(returns)), 100.0)
    return np.vstack([base, 100.0 * (1 + np.asarray(returns, dtype=float))])


def on_first_row(signal):
    s = np.full((3, len(signal)), np.nan)
    s[0] = signal
    return s


# ---- forward returns


def test_forward_returns_by_hand():
    p = pd.Series([100.0, 110.0, 121.0, 60.5, 121.0])
    np.testing.assert_allclose(forward_returns(p, 1), [0.1, -0.5, 1.0, NAN, NAN])
    np.testing.assert_allclose(forward_returns(p, 2), [-0.45, 0.0, NAN, NAN, NAN])
    np.testing.assert_allclose(forward_returns(p, 1, lag=0), [0.1, 0.1, -0.5, 1.0, NAN])
    assert np.isnan(forward_returns(p, 4)).all(), "never a shortened return"


def test_forward_returns_keep_labels_and_holes():
    idx = pd.date_range("2026-01-01", periods=5, freq="h", tz="UTC")
    p = pd.DataFrame({"A": [1.0, 2, NAN, 4, 8], "B": [1.0, 1, 1, 1, 1]}, index=idx)
    f = forward_returns(p, 1)
    assert f.index.equals(idx) and list(f.columns) == ["A", "B"]
    np.testing.assert_allclose(f["A"], [NAN, NAN, 1.0, NAN, NAN])


# ---- known answers


@pytest.mark.parametrize("method", ["pearson", "spearman"])
def test_planted_cross_sectional_ic(method):
    r = cross_sectional_ic(*panel(1, 600, 50, rho=0.3), 1, method=method)
    truth = 0.3 if method == "pearson" else 6 / np.pi * np.arcsin(0.15)
    assert r.lo < truth < r.hi and r.lo > 0.25 and r.hi < 0.35
    assert (r.n_dates, r.n_coins, r.coins_per_date, r.n_few, r.n_constant) == (598, 50, 50.0, 2, 0)
    assert r.block >= 2 and r.n_blocks == 598 / r.block and r.reason == ""
    assert r.ir == pytest.approx(r.ic / r.std)


@pytest.mark.parametrize("method", ["pearson", "spearman"])
def test_planted_time_series_ic(method):
    x, p = panel(2, 4000, 1, rho=0.3)
    r = time_series_ic(x[:, 0], p[:, 0], 1, method=method)
    truth = 0.3 if method == "pearson" else 6 / np.pi * np.arcsin(0.15)
    assert r.lo < truth < r.hi and 0.04 < r.hi - r.lo < 0.08
    assert (r.form, r.n_dates, r.n_coins) == ("time_series", 3998, 1) and np.isnan(r.std)


def test_the_two_forms_answer_different_questions():
    """The signal is the same for all coins on a date: it times the market and cannot rank coins."""
    x, p = panel(3, 500, 1, rho=0.8)
    s, prices = np.repeat(x, 6, axis=1), np.repeat(p, 6, axis=1)
    assert time_series_ic(s[:, 0], prices[:, 0], 1).ic > 0.7
    assert np.isnan(cross_sectional_ic(s, prices, 1).ic)


def test_noise_is_outside_the_interval_in_about_5_percent():
    """400 seeds, standard error 1.1 points."""
    outside = 0
    for seed in range(400):
        r = cross_sectional_ic(*panel(seed, 300, 12), 1, n_boot=400)
        outside += not r.lo <= 0 <= r.hi
    assert 0.02 <= outside / 400 <= 0.09


def test_noise_time_series_with_overlap():
    """A slow signal and 5-bar overlapping returns, 300 seeds: treating the rows as independent would be outside far
    more often."""
    outside = naive = 0
    for seed in range(300):
        x, p = panel(seed, 600, 1, phi=0.9)
        r = time_series_ic(x[:, 0], p[:, 0], 5, block=20, n_boot=400)
        outside += not r.lo <= 0 <= r.hi
        naive += abs(r.ic) > 1.96 / np.sqrt(r.n_dates)
    assert 0.02 <= outside / 300 <= 0.12
    assert naive / 300 > 0.25


def test_ranks_equal_pandas_with_ties_and_holes():
    rng = np.random.default_rng(5)
    s = pd.DataFrame(rng.integers(0, 6, (60, 15)).astype(float))
    s = s.mask(rng.random(s.shape) < 0.2)
    p = pd.DataFrame(100 * np.cumprod(1 + rng.integers(-2, 3, s.shape) / 100, axis=0))
    p = p.mask(rng.random(p.shape) < 0.05)
    f = forward_returns(p, 2)
    for method in ("pearson", "spearman"):
        got = cross_sectional_ic_by_date(s, p, 2, method=method, min_coins=3)
        want = pd.Series([s.loc[t].corr(f.loc[t], method=method, min_periods=3) for t in s.index])
        np.testing.assert_allclose(got, want, atol=1e-12)
        assert time_series_ic(s[0], p[0], 2, method=method).ic == pytest.approx(s[0].corr(f[0], method=method))


# ---- decay


def test_decay_table():
    """Only the first bar carries the signal: over h bars the correlation is rho / sqrt(h) (up to compounding)."""
    x, p = panel(6, 1500, 40, rho=0.3)
    d = cross_sectional_ic_decay(x, p, [1, 4, 9])
    assert list(d.index) == [1, 4, 9] and d.index.name == "horizon"
    np.testing.assert_allclose(d["ic"], [0.3, 0.15, 0.1], atol=0.02)
    assert (d["block"] >= d.index + 1).all() and list(d["n_dates"]) == [1498, 1495, 1490]
    single = dataclasses.asdict(cross_sectional_ic(x, p, 4))
    assert all(d.loc[4, k] == v for k, v in single.items() if k != "horizon")
    t = time_series_ic_decay(x[:, 0], p[:, 0], [1, 4], method="spearman")
    assert list(t["method"]) == ["spearman"] * 2 and t.loc[1, "ic"] > t.loc[4, "ic"]


# ---- look-ahead profile


def own_return(seed=7, rows=400, coins=20):
    _, p = panel(seed, rows, coins)
    r = np.full_like(p, np.nan)
    r[1:] = p[1:] / p[:-1] - 1
    return r, p


def test_profile_shows_a_signal_shifted_into_the_future():
    honest, p = own_return()
    leaky = np.full_like(honest, np.nan)
    leaky[:-1] = honest[1:]  # the bar after the signal's own bar
    a = cross_sectional_lookahead_profile(honest, p, 1, k=4)
    b = cross_sectional_lookahead_profile(leaky, p, 1, k=4)
    assert a.loc[-2, "ic"] == pytest.approx(1.0) and a.loc[-2, "bars_seen"] == 1
    assert a.drop(-2)["ic"].abs().max() < 0.05
    assert b.loc[-1, "ic"] == pytest.approx(1.0) and b.loc[-1, "bars_seen"] == 0, "the wrong side"
    assert b.drop(-1)["ic"].abs().max() < 0.05
    one = time_series_lookahead_profile(leaky[:, 0], p[:, 0], 1, k=4)
    assert one["ic"].idxmax() == -1 and one.loc[-1, "ic"] == pytest.approx(1.0)


def test_profile_of_an_autocorrelated_honest_signal_is_smooth():
    x, p = panel(8, 1500, 40, rho=0.3, phi=0.9)
    d = cross_sectional_lookahead_profile(x, p, 1, k=3)
    np.testing.assert_allclose(d["ic"], [0.3 * 0.9 ** abs(m) for m in range(-3, 4)], atol=0.03)
    assert list(d["bars_seen"]) == [1, 1, 0, 0, 0, 0, 0]
    assert d["n_dates"].nunique() == 1, "every shift uses the same dates"
    assert d.loc[0, "ic"] == pytest.approx(cross_sectional_ic(x, p, 1).ic, abs=0.005)


# ---- quintiles


def test_quintiles_by_hand():
    signal = [3, 1, 10, 7, 5, 2, 9, 8, 6, 4]
    returns = [0.03, 0.00, 0.10, 0.05, -0.02, 0.02, 0.06, 0.07, 0.04, 0.01]
    q = quantile_returns(on_first_row(signal), one_date(returns), 1)
    # groups by signal: {1, 2}, {3, 4}, {5, 6}, {7, 8}, {9, 10}
    want = [0.01, 0.02, 0.01, 0.06, 0.08]
    np.testing.assert_allclose(q.group_returns.loc[0], want)
    np.testing.assert_allclose(q.table["mean_return"], want)
    assert list(q.table["coins"]) == [2.0] * 5 and q.spread == pytest.approx(0.07)
    assert (q.n_dates, q.n_coins) == (1, 10) and np.isnan(q.lo) and "blocks" in q.reason
    assert np.isnan(q.group_returns.loc[1:]).all(axis=None)


def test_turnover_by_hand():
    s = np.tile(np.arange(10.0), (4, 1))
    s[1, [0, 9]] = s[1, [9, 0]]  # row 1: lowest and highest coin change places; row 2: back
    s[3, 5] = np.nan  # nine coins cannot fill five groups of two
    q = quantile_returns(s, np.full((4, 10), 100.0), 1)
    np.testing.assert_allclose(q.turnover, [[NAN] * 5, [0.5, 0, 0, 0, 0.5], [0.5, 0, 0, 0, 0.5], [NAN] * 5])
    np.testing.assert_allclose(q.table["turnover"], [0.5, 0, 0, 0, 0.5])


def test_quintiles_of_a_planted_signal_and_a_stopped_coin():
    x, p = panel(9, 400, 30, rho=0.3)
    p[200:, 0] = np.nan
    q = quantile_returns(x, p, 1)
    assert q.table["mean_return"].is_monotonic_increasing and q.lo > 0 and q.reason == ""
    # top minus bottom fifth of a normal signal: 2 * 1.40 * rho * 1 % a bar
    assert q.lo < 2 * 1.40 * 0.3 * 0.01 < q.hi
    # the stopped coin keeps its place in the sort, so the groups before the stop did not depend on it
    alone = quantile_returns(x, np.where(np.isnan(p), 1.0, p), 1)
    pd.testing.assert_frame_equal(q.turnover, alone.turnover)
    assert q.n_dates == 398 and q.table["coins"].sum() < 30


def test_ties_share_a_group_or_give_no_groups():
    ties = [1, 1, 1, 2, 2, 2, 3, 3, 3, 4]
    returns = np.arange(10) / 100
    three = quantile_returns(on_first_row(ties[:9] + [3]), one_date(returns), 1, groups=3)
    np.testing.assert_allclose(three.group_returns.loc[0], [0.01, 0.04, 0.075])
    for bad in (ties, [5.0] * 10):
        q = quantile_returns(on_first_row(bad), one_date(returns), 1)
        assert q.n_dates == 0 and np.isnan(q.spread) and "ties" in q.reason


# ---- undefined cases


def test_constant_signal_has_no_ic():
    _, p = panel(10, 60, 8)
    r = cross_sectional_ic(np.ones((60, 8)), p, 1)
    assert np.isnan(r.ic) and r.n_constant == 58 and r.n_dates == 0 and "constant" in r.reason
    # equal up to float noise is still constant
    s = np.full((60, 8), 0.3)
    s[:, ::2] = 0.1 + 0.2
    for method in ("pearson", "spearman"):
        assert np.isnan(cross_sectional_ic(s, p, 1, method=method).ic)
        t = time_series_ic(np.ones(60), p[:, 0], 1, method=method)
        assert np.isnan(t.ic) and "constant" in t.reason


def test_late_listing_stop_and_few_coins():
    x, p = panel(11, 100, 6, rho=0.3)
    p[:40, 0] = np.nan  # listed at row 40: first entry price for the signal of row 39
    x[:40, 0] = np.nan
    p[80:, 1:3] = np.nan  # stop: the last exit price is on row 79, for the signal of row 77
    by_date = cross_sectional_ic_by_date(x, p, 1)
    r = cross_sectional_ic(x, p, 1)
    assert by_date.first_valid_index() == 0 and by_date.last_valid_index() == 77
    assert (r.n_dates, r.n_few, r.n_coins) == (78, 22, 6)
    assert r.coins_per_date == pytest.approx((40 * 5 + 38 * 6) / 78)
    assert np.isnan(cross_sectional_ic(x, p, 1, min_coins=7).ic)
    # a coin without data changes nothing
    padded = cross_sectional_ic(np.c_[x, np.full(100, NAN)], np.c_[p, np.full(100, NAN)], 1)
    assert padded == r


def test_interval_needs_blocks():
    x, p = panel(12, 60, 10)
    r = cross_sectional_ic(x, p, 5)
    assert np.isfinite(r.ic) and np.isnan(r.lo) and np.isnan(r.hi) and "blocks" in r.reason
    t = time_series_ic(x[:, 0], p[:, 0], 5)
    assert np.isfinite(t.ic) and np.isnan(t.lo) and "blocks" in t.reason


def test_sparse_signal_gets_a_reason_not_a_crash():
    _, p = panel(13, 300, 1)
    s = np.zeros(300)
    s[100] = 1.0
    r = time_series_ic(s, p[:, 0], 1)
    assert np.isfinite(r.ic) and np.isnan(r.lo) and "resamples" in r.reason


UNEVEN = pd.DatetimeIndex(["2026-01-01 00:00", "2026-01-01 01:00", "2026-01-01 03:00"])


@pytest.mark.parametrize(
    ("call", "message"),
    [
        (lambda s, p: cross_sectional_ic(s, p[:-1], 1), "one shape"),
        (lambda s, p: cross_sectional_ic(s[:, 0], p[:, 0], 1), "2 dimension"),
        (lambda s, p: time_series_ic(s, p, 1), "1 dimension"),
        (lambda s, p: cross_sectional_ic(pd.DataFrame(s), pd.DataFrame(p).add_prefix("c"), 1), "labels"),
        (lambda s, p: cross_sectional_ic(s, p, 0), "horizon"),
        (lambda s, p: forward_returns(p, 1, lag=-1), "lag"),
        (lambda s, p: cross_sectional_ic(s, p, 3, block=3), "shorter than horizon"),
        (lambda s, p: cross_sectional_ic(s, p, 1, min_coins=2), "min_coins"),
        (lambda s, p: cross_sectional_ic(s, p, 1, method="kendall"), "method"),
        (lambda s, p: cross_sectional_ic(np.where(s > 1, np.inf, s), p, 1), "infinite"),
        (lambda s, p: cross_sectional_ic(s, -p, 1), "positive"),
        (lambda s, p: forward_returns(pd.Series([1.0, 2.0, 3.0], index=UNEVEN), 1), "even, increasing"),
        (lambda s, p: cross_sectional_ic_decay(s, p, []), "horizons"),
        (lambda s, p: cross_sectional_lookahead_profile(s, p, 1, k=20), "2k"),
        (lambda s, p: quantile_returns(s, p, 1, groups=6), "too few"),
        (lambda s, p: quantile_returns(s, p, 1, min_per_group=1), "one coin is not a group"),
    ],
)
def test_bad_input_is_named(call, message):
    with pytest.raises(ValueError, match=message):
        call(*panel(14, 40, 10))
