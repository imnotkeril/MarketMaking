"""Volatility estimators: hand-calculated answers, a simulated path of known volatility, causality and bad input."""
import math

import numpy as np
import pandas as pd
import pytest

from lab.features.volatility import close_to_close, garman_klass, on_grid, parkinson, periods_per_year
from lab.validation.causality import assert_causal

HOURS = 365 * 24


def _all(o, h, lo, c, window=10, interval="1h"):
    return [
        close_to_close(c, window=window, interval=interval),
        parkinson(h, lo, window=window, interval=interval),
        garman_klass(o, h, lo, c, window=window, interval=interval),
    ]


def _bars(x):
    """Any (possibly perturbed) T x 4 array -> consistent OHLC, row by row (so causal in the input)."""
    x = np.abs(np.asarray(x, float)) + 1e-6
    return x[:, 0], x.max(axis=1), x.min(axis=1), x[:, 1]


def test_annualisation_is_24x365_from_the_interval():
    assert periods_per_year("1h") == HOURS
    assert periods_per_year("1d") == 365
    assert periods_per_year("1m") == HOURS * 60
    assert periods_per_year(1) == HOURS * 3600


def test_close_to_close_by_hand():
    # returns +ln 1.01 and -ln 1.01: mean 0, sample variance 2 ln(1.01)^2
    v = close_to_close([100.0, 101.0, 100.0], window=2, interval="1h")
    assert np.isnan(v[:2]).all()
    assert v[2] == pytest.approx(math.sqrt(2) * math.log(1.01) * math.sqrt(HOURS), rel=1e-12)


def test_parkinson_by_hand():
    v = parkinson([110.0, 100.0], [100.0, 100.0], window=2, interval="1d")
    assert np.isnan(v[0])
    assert v[1] == pytest.approx(math.sqrt(math.log(1.1) ** 2 / 2 / (4 * math.log(2)) * 365), rel=1e-12)


def test_garman_klass_by_hand_takes_the_root_of_the_mean():
    o, h, lo, c = [100.0, 100.0], [110.0, 101.0], [90.0, 99.0], [105.0, 100.0]
    k = 2 * math.log(2) - 1
    first = 0.5 * math.log(110 / 90) ** 2 - k * math.log(1.05) ** 2
    second = 0.5 * math.log(101 / 99) ** 2
    v = garman_klass(o, h, lo, c, window=2, interval="1d")
    assert v[1] == pytest.approx(math.sqrt((first + second) / 2 * 365), rel=1e-12)
    # not the mean of the per-bar roots
    assert v[1] != pytest.approx((math.sqrt(first) + math.sqrt(second)) / 2 * math.sqrt(365), rel=1e-3)


def test_simulated_path_recovers_the_known_volatility():
    """Driftless geometric Brownian motion, sigma 0.6 a year, 4000 hourly bars of 1000 steps each, seed 7.
    Tolerance 4 %: sampling error is about 1 % (close-to-close) and the range of 1000 steps reads about 2 % low."""
    sigma, bars, steps = 0.6, 4000, 1000
    rng = np.random.default_rng(7)
    step_sd = sigma * math.sqrt(1 / HOURS / steps)
    log_path = np.concatenate([[0.0], np.cumsum(rng.standard_normal(bars * steps) * step_sd)])
    price = 100 * np.exp(log_path)
    by_bar = price[np.arange(bars)[:, None] * steps + np.arange(steps + 1)[None, :]]  # open and close included
    o, h, lo, c = by_bar[:, 0], by_bar.max(axis=1), by_bar.min(axis=1), by_bar[:, -1]
    cc, pk, gk = (v[-1] for v in _all(o, h, lo, c, window=bars - 1))
    for estimate in (cc, pk, gk):
        assert estimate == pytest.approx(sigma, rel=0.04)
    assert pk < sigma and gk < sigma, "a discretely sampled range is too narrow"


def test_estimators_are_causal():
    rng = np.random.default_rng(3)
    c = 100 * np.exp(np.cumsum(rng.normal(0, 0.003, 200)))
    o = np.r_[c[0], c[:-1]]
    data = np.column_stack([o, c, np.maximum(o, c) * 1.001, np.minimum(o, c) * 0.999])
    for i in range(3):
        fn = lambda x, i=i: _all(*_bars(x))[i]  # noqa: E731
        assert np.isfinite(fn(data)).sum() > 150
        assert_causal(fn, data, n_cuts=40)
        np.testing.assert_array_equal(fn(data[:77]), fn(data)[:77])


def test_constant_price_is_exactly_zero():
    p = np.full(30, 123.45)
    for v in _all(p, p, p, p):
        np.testing.assert_array_equal(v[10:], 0.0)


def test_zero_range_bar_adds_nothing():
    h, lo = [101.0, 100.0, 101.0], [99.0, 100.0, 99.0]
    v = parkinson(h, lo, window=3, interval="1d")
    assert v[2] == pytest.approx(math.sqrt(2 / 3 * math.log(101 / 99) ** 2 / (4 * math.log(2)) * 365), rel=1e-12)


def test_a_missing_bar_voids_every_window_that_contains_it():
    n = 30
    c = 100 + np.arange(n, dtype=float) % 3
    h, lo, o = c + 1, c - 1, c.copy()
    for x in (o, h, lo, c):
        x[12] = np.nan
    cc, pk, gk = _all(o, h, lo, c, window=5)
    assert np.flatnonzero(np.isnan(cc)).tolist() == [0, 1, 2, 3, 4, 12, 13, 14, 15, 16, 17]  # two returns lost
    for v in (pk, gk):
        assert np.flatnonzero(np.isnan(v)).tolist() == [0, 1, 2, 3, 12, 13, 14, 15, 16]


def test_on_grid_turns_a_hole_into_a_nan_row():
    times = pd.to_datetime(["2026-01-01 00:00", "2026-01-01 01:00", "2026-01-01 03:00"], utc=True)
    out = on_grid(pd.DataFrame({"open_time": times, "close": [1.0, 2.0, 4.0]}), "1h")
    assert len(out) == 4 and np.isnan(out["close"][2]) and out["close"][3] == 4.0
    assert str(out["open_time"][2]) == "2026-01-01 02:00:00+00:00"
    off = pd.DataFrame({"open_time": pd.to_datetime(["2026-01-01 00:00", "2026-01-01 00:30"], utc=True)})
    with pytest.raises(ValueError, match="grid"):
        on_grid(off, "1h")
    with pytest.raises(ValueError, match="increasing"):
        on_grid(pd.DataFrame({"open_time": times[::-1]}), "1h")


def test_short_input_is_all_nan():
    p = [100.0, 101.0]
    for v in _all(p, p, p, p, window=5):
        assert len(v) == 2 and np.isnan(v).all()


@pytest.mark.parametrize(
    ("call", "message"),
    [
        (lambda: close_to_close([1.0, 0.0], window=2, interval="1h"), "positive"),
        (lambda: close_to_close([1.0, np.inf], window=2, interval="1h"), "positive"),
        (lambda: close_to_close([1.0, 2.0], window=1, interval="1h"), "window"),
        (lambda: close_to_close([1.0, 2.0], window=2, interval="7m"), "interval"),
        (lambda: close_to_close([1.0, 2.0], window=2, interval=0), "interval"),
        (lambda: close_to_close([[1.0, 2.0]], window=2, interval="1h"), "one-dimensional"),
        (lambda: parkinson([1.0], [2.0], window=1, interval="1h"), "high < low"),
        (lambda: parkinson([2.0, 3.0], [1.0], window=1, interval="1h"), "one length"),
        (lambda: parkinson([2.0], [1.0], window=1.5, interval="1h"), "window"),
        (lambda: garman_klass([3.0], [2.0], [1.0], [1.5], window=1, interval="1h"), "open outside"),
        (lambda: garman_klass([1.5], [2.0], [1.0], [0.5], window=1, interval="1h"), "close outside"),
    ],
)
def test_bad_input_is_named(call, message):
    with pytest.raises(ValueError, match=message):
        call()
