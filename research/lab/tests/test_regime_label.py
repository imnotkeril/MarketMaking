"""Regime labels on planted hourly prices: known labels, no look-ahead, unknown instead of a guess."""
import numpy as np
import pandas as pd
import pytest

from lab.features.regime_label import LABELS, LOOKBACK_BARS, label_bars, labels_at
from lab.validation import assert_causal

T0 = pd.Timestamp("2025-01-01", tz="UTC")
H = pd.Timedelta(hours=1)
DAYS = 92  # look-back of the volatility label


def frame(returns):
    """Bars whose hourly log returns are ``returns`` (the first bar has none)."""
    close = 100 * np.exp(np.concatenate([[0.0], np.cumsum(returns)]))
    return pd.DataFrame({"open_time": pd.date_range(T0, periods=len(close), freq="h", unit="ns"), "close": close})


def zigzag(sizes):
    """One size per day: the price goes up and down by it every hour, so the 24 h realised volatility is that size."""
    r = np.repeat(np.asarray(sizes, dtype=float), 24)
    return r * np.where(np.arange(len(r)) % 2, -1, 1)


def last(bars):
    return label_bars(bars).iloc[-1]


@pytest.mark.parametrize(("today", "label"), [(0.001, "calm"), (0.010, "normal"), (0.050, "wild")])
def test_volatility_label_against_the_90_days_before(today, label):
    before = np.tile([0.005, 0.010, 0.015], 31)[: DAYS - 1]
    got = last(frame(zigzag([*before, today])))
    assert got["volatility"] == label and got["trend"] == "flat"


def test_the_current_day_is_not_in_its_own_reference():
    """91 equal days, then a day only a little above: any larger value is above the upper tercile of the days before."""
    assert last(frame(zigzag([0.01] * 91 + [0.0101])))["volatility"] == "wild"
    assert last(frame(zigzag([0.01] * 91 + [0.0099])))["volatility"] == "calm"


@pytest.mark.parametrize(("drift", "label"), [(0.002, "up"), (-0.002, "down"), (0.0, "flat")])
def test_trend_label(drift, label):
    assert last(frame(zigzag([0.01] * 7) + drift))["trend"] == label


def test_trend_threshold_by_hand():
    """z = 168 d / (sqrt(s^2 + d^2) sqrt(168)): with s = 0.01, z = 1 at d = 0.01 / sqrt(167)."""
    edge = 0.01 / np.sqrt(167)
    assert last(frame(zigzag([0.01] * 7) + 1.001 * edge))["trend"] == "up"
    assert last(frame(zigzag([0.01] * 7) + 0.999 * edge))["trend"] == "flat"


def test_a_price_that_never_moves_is_flat_and_normal():
    got = last(frame(np.zeros(LOOKBACK_BARS)))
    assert (got["volatility"], got["trend"]) == ("normal", "flat")


def test_a_label_needs_its_whole_look_back():
    t = label_bars(frame(zigzag([0.01] * 93)))
    first = {k: int(np.argmax((t[k] != "unknown").to_numpy())) for k in t}
    assert first == {"volatility": LOOKBACK_BARS - 1, "trend": 168} and LOOKBACK_BARS == 92 * 24
    assert (t["volatility"].iloc[LOOKBACK_BARS - 1 :] != "unknown").all()


def test_a_missing_bar_is_unknown_until_it_has_left_the_look_back():
    bars = frame(zigzag([0.01] * 200))
    t = label_bars(bars.drop(index=2300))
    assert len(t) == len(bars), "the missing bar has a row"
    # its own close and the return of the next bar are gone: rows 2300 .. 2300 + look-back - 1
    for k, n in (("volatility", LOOKBACK_BARS), ("trend", 169)):
        bad = np.flatnonzero(t[k] == "unknown")
        assert list(bad[bad >= 2300]) == list(range(2300, 2300 + n))


def test_labels_use_only_the_past():
    rng = np.random.default_rng(3)
    logs = np.cumsum(rng.normal(0, 0.005, 3200) * np.repeat(rng.uniform(0.3, 3, 160), 20))
    codes = {name: i for i, name in enumerate(sorted(set(sum(LABELS.values(), ()))))}

    def feature(x):
        bars = pd.DataFrame({"open_time": pd.date_range(T0, periods=len(x), freq="h"), "close": np.exp(x)})
        return label_bars(bars).apply(lambda c: c.map(codes)).to_numpy(dtype=float)

    assert {len(np.unique(c)) for c in feature(logs).T} == {4}, "every label occurs, so a change can be seen"
    assert_causal(feature, logs, n_cuts=60)


def test_a_label_does_not_depend_on_where_the_frame_starts():
    rng = np.random.default_rng(4)
    bars = frame(rng.normal(0, 0.01, 3000))
    pd.testing.assert_frame_equal(label_bars(bars).iloc[-300:], label_bars(bars.iloc[3001 - 299 - LOOKBACK_BARS :]).iloc[-300:])


def test_the_label_at_a_time_uses_the_bar_that_has_closed():
    bars = frame(zigzag([0.01] * 7))
    end = bars["open_time"].iloc[-1]  # open of the last bar; it closes at end + 1 h
    t = label_bars(bars)
    assert t.index[-1] == end + H
    times = pd.DatetimeIndex([end + H, end + 2 * H, end + H - pd.Timedelta(1, "ns"), end + 1.5 * H, end - 900 * H])
    assert list(labels_at(t, times)["trend"]) == ["flat", "unknown", "unknown", "flat", "unknown"]
    # the bar that completes seven rising days is not known before it has closed
    more = frame(np.full(168, 0.001))
    at = more["open_time"].iloc[-1]
    got = labels_at(label_bars(more), pd.DatetimeIndex([at, at + 0.9 * H, at + H]))
    assert list(got["trend"]) == ["unknown", "unknown", "up"]


def test_no_bars_and_bad_bars():
    empty = label_bars(frame([]).iloc[:0])
    assert empty.empty and list(labels_at(empty, pd.DatetimeIndex([T0]))["trend"]) == ["unknown"]
    bad = frame([0.01, 0.01])
    bad.loc[1, "close"] = 0.0
    with pytest.raises(ValueError, match="positive"):
        label_bars(bad)
