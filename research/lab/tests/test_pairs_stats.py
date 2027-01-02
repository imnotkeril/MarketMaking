"""INT-P03: pair statistics (SPEC-INTEGRATION M3-1, M3-2, M3-3) and the registered scan spec S01."""
import math

import numpy as np
import pandas as pd
import pytest

from lab import registry, run, scan
from lab.pairs import stats

KW = {"bar_seconds": 3600, "max_lag": 24, "min_bars": 100, "entry_z": 2.0, "exit_z": 0.5, "order_cost_bps": 6.0}
T = pd.date_range("2024-01-01", periods=3000, freq="h", tz="UTC")


def ar(rng, phi, sd, n):
    out = np.zeros(n)
    for i in range(1, n):
        out[i] = phi * out[i - 1] + rng.normal(0, sd)
    return out


def universe(seed=7):
    """PLANT = 0.3 + 0.8 * BASE + AR(0.9) in logs; W1..W4 and BASE are independent random walks."""
    rng = np.random.default_rng(seed)
    logs = {name: np.cumsum(rng.normal(0, 0.01, len(T))) for name in ("BASE", "W1", "W2", "W3", "W4")}
    logs = {"PLANT": 0.3 + 0.8 * logs["BASE"] + ar(rng, 0.9, 0.005, len(T)), **logs}
    series = {k: pd.Series(np.exp(v), index=T) for k, v in logs.items()}
    funding = {k: pd.DataFrame({"funding_time": T[8::8], "rate": 0.0001}) for k in series}
    return list(series), series, funding


def test_planted_pair_is_found_and_random_walks_are_not():
    symbols, series, funding = universe()
    rows = stats.scan_interval(symbols, series, funding, **KW)
    n = len(symbols)
    assert len(rows) == n * (n - 1) // 2
    found = [pair for pair, m in rows if m["q"] <= 0.05]
    assert found == ["PLANT/BASE"]
    planted = dict(rows)["PLANT/BASE"]
    assert planted["beta"] == pytest.approx(0.8, abs=0.02)
    assert planted["half_life_bars"] == pytest.approx(-math.log(2) / math.log(0.9), rel=0.15)
    assert planted["hurst"] < 0.3
    assert planted["n_bars"] == len(T)
    assert planted["net_edge_bps"] is not None


def test_q_counts_every_pair_also_the_failed_ones():
    symbols, series, funding = universe()
    series["W4"] = series["W4"].iloc[:50]  # too short: 5 pairs fail
    rows = stats.scan_interval(symbols, series, funding, **KW)
    failed = [m for _, m in rows if "error" in m]
    assert len(rows) == 15 and len(failed) == 5
    assert all("q" not in m and "p" not in m for m in failed)
    p = sorted(m["p"] for _, m in rows if "error" not in m)
    best = min((m for _, m in rows if "error" not in m), key=lambda m: m["p"])
    assert best["q"] == pytest.approx(min(p[i] * 15 / (i + 1) for i in range(len(p))))


def test_coin_is_cut_at_its_last_traded_bar():
    frame = pd.DataFrame({"open_time": T[:6], "close": [1.0, 2.0, 3.0, 3.0, 3.0, 3.0], "volume": [1, 1, 1, 0, 0, 0]})
    assert list(stats.closes(frame).index) == list(T[:3])


def test_half_life_does_not_step_over_a_hole():
    spread = ar(np.random.default_rng(3), 0.9, 1.0, 4000)
    times = np.arange(4000)
    full = stats.half_life(spread, times, 1)
    assert full == pytest.approx(6.58, rel=0.15)
    jumped = spread.copy()
    jumped[2000:] += 1000.0  # a level shift across a hole must not count as one step
    holed = times.copy()
    holed[2000:] += 50
    assert stats.half_life(jumped, holed, 1) != stats.half_life(jumped, times, 1)
    assert stats.half_life(np.arange(100.0), np.arange(100), 1) is None


def test_net_edge_by_hand():
    kw = {"entry_z": 2.0, "exit_z": 0.5, "order_cost_bps": 6.0}
    # move (2 - 0.5) * 100 bps = 150, four orders of 6 = 24
    assert stats.net_edge_bps(0.01, 1.0, 10.0, 0.0, 0.0, **kw) == pytest.approx(126.0)
    # the legs pay 1e-5 per hour on the side that pays, 10 h: 1 bps, whichever side it is
    assert stats.net_edge_bps(0.01, 1.0, 10.0, 1e-5, 0.0, **kw) == pytest.approx(125.0)
    assert stats.net_edge_bps(0.01, 1.0, 10.0, 0.0, 1e-5, **kw) == pytest.approx(125.0)


def test_funding_per_hour_ignores_the_settlement_interval():
    every8 = pd.DataFrame({"funding_time": T[8:97:8], "rate": 8e-5})
    every4 = pd.DataFrame({"funding_time": T[4:97:4], "rate": 4e-5})
    for f in (every8, every4):
        assert stats.funding_per_hour(f, T[0], T[96]) == pytest.approx(1e-5)
    with pytest.raises(ValueError, match="no settled funding"):
        stats.funding_per_hour(every8, T[100], T[200])


def test_s01_declares_every_pair_of_49_coins():
    spec = registry.load_spec(scan.SPEC)
    coins = spec["data_spec"]["instruments"]
    assert spec["kind"] == "scan" and len(coins) == len(set(coins)) == 49
    assert spec["grid"]["axes"]["pair"]["pairs_of"] == coins
    family = 49 * 48 // 2
    sets = run.param_sets(spec)
    assert spec["grid"]["sets"] == len(sets) == family * 2
    assert sum(s["interval"] == "1h" for s in sets) == family
    assert scan.taker_bps(spec) == 5.0
