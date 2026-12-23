"""H12 time-series momentum, H13 trend, H14 cross-sectional momentum (AL-05). Synthetic daily frames only."""
import copy
import functools
import json

import numpy as np
import pandas as pd
import pytest

from lab import registry
from lab import run as lab_run
from lab.engine import bars
from lab.engine.bars import BarData, BarExit, BarSignal, Costs, frame
from lab.eval import evaluate, objective
from lab.setups import h12, h13, h14

T0 = pd.Timestamp("2024-01-01", tz="UTC")  # a Monday
DAY = pd.Timedelta(days=1)
SETUPS = {"H12": h12.HYPOTHESIS, "H13": h13.HYPOTHESIS, "H14": h14.HYPOTHESIS}
SPECS = {h: registry.load_spec(registry.HYPOTHESES_DIR / f"{h}.yaml") for h in SETUPS}
SETS = {h: lab_run.param_sets(s) for h, s in SPECS.items()}
RANGE = {"H12": ("2024-03-31", "2026-12-16", 3), "H13": ("2024-05-30", "2026-11-16", 5), "H14": ("2024-03-31", "2026-12-16", 3)}
COINS = tuple(f"C{i:02d}USDT" for i in range(24))
KEYS = tuple(f"binance_usdm:{c}" for c in COINS)
USED = {"H12": COINS[:10], "H13": COINS, "H14": COINS}  # H13: 30 train trades in 6 blocks; H14: 20 coins for a trade
SMALL = {h: {**s, "data_spec": {**s["data_spec"], "instruments": list(USED[h])}} for h, s in SPECS.items()}


def daily(close, start=T0, wick=0.0):
    close = np.asarray(close, dtype=float)
    o = np.concatenate((close[:1], close[:-1]))
    return pd.DataFrame({"open_time": pd.date_range(start, periods=len(close), freq="D"), "open": o,
                         "high": np.maximum(o, close) * (1 + wick), "low": np.minimum(o, close) * (1 - wick), "close": close,
                         "volume": 1.0, "quote_volume": 1.0, "trades": 1.0, "taker_buy_volume": 0.5})


def market(kind, seed, days, keys=KEYS):
    """Daily prices with a common market move. walk: no memory; momentum: every coin drifts 1.5 % a day one way for 60 days on
    average; reversal: every coin is pulled back to its start."""
    rng = np.random.default_rng(seed)
    common, out = rng.normal(0, 0.02, days), {}
    for k in keys:
        r = common + rng.normal(0, 0.02, days)
        if kind == "walk":
            x = np.cumsum(r - 0.0004)  # the price, not its log, is without drift
        elif kind == "momentum":
            flips = np.where(rng.random(days) < 1 / 60, -1, 1)
            x = np.cumsum(r + 0.015 * rng.choice((-1, 1)) * np.cumprod(flips))
        else:
            x = np.zeros(days)
            for i in range(1, days):
                x[i] = 0.93 * x[i - 1] + 2 * r[i]
        out[k] = daily(100 * np.exp(x), wick=0.005)
    return out


class Store:
    def __init__(self, frames):
        self.frames = frames

    def load(self, venue, symbol, interval, start, end, *, conn=None):  # noqa: ARG002
        assert interval == "1d"
        df = self.frames[f"{venue}:{symbol}"]
        return df[(df["open_time"] >= start) & (df["open_time"] < end)].reset_index(drop=True), []

    def funding(self, venue, symbol, start, end, *, conn=None):  # noqa: ARG002
        t = self.frames[f"{venue}:{symbol}"]["open_time"]
        t = pd.date_range(max(t.iloc[0], start), min(t.iloc[-1] + DAY, end), freq="8h", inclusive="left")
        return pd.DataFrame({"funding_time": t, "rate": 0.0})


def trades(hid, frames, params, slip=2.0):
    data = BarData("1d", frames)
    signals = SETUPS[hid].signals(data, params, {"coins": list(frames)})
    costs = Costs({"retail": dict.fromkeys(frames, 5.0)}, slip, 1000.0, bars.plan(SPECS[hid]).hold_bars)
    return bars.simulate(data, signals, costs)[0]


def walk_forward(hid, frames, blocks, sets=None):
    """One engine run per (block, set), as `lab run` makes them, as `lab_runs` rows."""
    store, rows = Store(frames), []
    for k in blocks:
        window = (T0 + 30 * k * DAY, T0 + 30 * (k + 1) * DAY)
        for params in sets or SETS[hid]:
            m = bars.run(SMALL[hid], params, window=window, hypothesis=SETUPS[hid], loader=store, gate_cuts=4)["metrics"]
            rows.append({"id": len(rows) + 1, "params_hash": registry.params_hash(params), "fold": k, "params": params,
                         "window_start": window[0], "window_end": window[1], "status": "ok", "metrics": m})
    return rows


@functools.cache
def planted(hid):
    """Runs on planted momentum; H14 trades once a week, so its 30 train trades need 30 weeks."""
    first = RANGE[hid][2]
    blocks = range(first, first + (12 if hid == "H14" else 6))
    return walk_forward(hid, market("momentum", 1, 30 * blocks[-1] + 70), blocks)


# -- all three -----------------------------------------------------------------------------------------------------------

@pytest.mark.parametrize("hid", SETUPS)
def test_spec_fits_the_engine_and_the_rules_of_the_lab(hid):
    s = SPECS[hid]
    p = bars.plan(s)
    assert s["grid"]["sets"] == s["trials"]["count"] == len(SETS[hid]) <= 12
    assert objective(s) == ("tstat", 30) and p.slippage_bps == 2 and p.funding and (p.interval, p.period) == ("1d", "day")
    scan = registry.load_spec(registry.HYPOTHESES_DIR / "S01.yaml")["data_spec"]["instruments"]
    assert s["data_spec"]["instruments"] == scan and len(p.instruments) == 49
    assert "survived" in s["data_spec"]["survivorship"] and "optimistic" in s["exposure"]["bars_only"]
    start, end, first = RANGE[hid]
    assert f"--from {start} --to {end}" in s["data_spec"]["to"]
    grid = bars.blocks(s, start, end)
    assert grid[0][0] == first and grid[-1][1][1] == pd.Timestamp(end, tz="UTC")
    for x in SETS[hid]:  # the look-back holds the longest rule, the hold fits, the eligibility window is the train slice
        if hid == "H13":
            need, hold = x["entry_days"] + x["max_hold_days"], x["max_hold_days"]
        else:
            need, hold = x["lookback_days"], x["hold_days"]
        assert need * DAY <= p.lookback and hold == p.hold_bars and x["train_bars"] == p.train_days
    enough = 0.9 * p.train_days * DAY
    lo, hi = bars.train_slice(p, grid[0][1][0])
    assert hi - lo >= enough
    lo, hi = bars.train_slice(p, grid[0][1][0] - p.block)
    assert hi - lo < enough  # the block before the first one has too little train data, nothing is left out


@pytest.mark.parametrize("hid", SETUPS)
def test_known_answer(hid):
    assert bars.setup_known_answer(SETUPS[hid]) == "passed"


@pytest.mark.parametrize("hid", SETUPS)
def test_later_prices_never_change_earlier_signals(hid):
    keys = KEYS if hid == "H14" else KEYS[:10]
    data, state = BarData("1d", market("momentum", 7, 200, keys)), {"coins": list(keys)}
    for params in SETS[hid]:
        base = SETUPS[hid].signals(data, params, state)
        got = bars.causality(SETUPS[hid], data, params, state, base, T0 + 70 * DAY, T0 + 200 * DAY, 0, n_cuts=16)
        assert got["causality"] == "passed" and got["cuts"] > 8, got


@pytest.mark.parametrize("hid", SETUPS)
def test_a_look_ahead_would_be_seen(hid):
    """The same setups fed with tomorrow's closes must fail the gate: it can see an error of one bar in these signals."""
    class Cheat(type(SETUPS[hid])):
        def signals(self, data, params, state):
            late = {k: b.assign(**{c: b[c].shift(-1).ffill() for c in ("open", "high", "low", "close")})
                    for k, b in data.bars.items()}
            return super().signals(BarData(data.interval, late, data.funding), params, state)

    data, state = BarData("1d", market("walk", 8, 200)), {"coins": list(KEYS)}
    base = Cheat().signals(data, SETS[hid][0], state)
    got = bars.causality(Cheat(), data, SETS[hid][0], state, base, T0 + 70 * DAY, T0 + 200 * DAY, 0, n_cuts=16)
    assert got["causality"] == "failed"


@pytest.mark.parametrize("hid", SETUPS)
def test_a_random_walk_earns_nothing_before_costs(hid):
    """Gross is within 3.5 standard errors of 0, counted over entry days because the coins of a day move together; net is lower
    by the costs of about 14 bps."""
    frames = market("walk", 11, 1080)
    for params in SETS[hid]:
        tr = trades(hid, frames, params)
        day = tr.groupby("entry_t")["gross_bps"].mean()
        assert len(day) >= 100 and abs(day.mean()) < 3.5 * day.std() / np.sqrt(len(day)), (params, len(day), day.mean())
        assert 13 < (tr["gross_bps"] - tr["net_bps"]).mean() < 15


@pytest.mark.parametrize("hid", SETUPS)
def test_reversed_momentum_loses(hid):
    frames = market("reversal", 12, 1080)
    for params in SETS[hid]:
        assert trades(hid, frames, params)["gross_bps"].mean() < -50, params


@pytest.mark.parametrize("hid", SETUPS)
def test_planted_momentum_earns_through_the_engine_and_the_evaluation(hid):
    rows = planted(hid)
    for r in rows:
        gate = r["metrics"]["gate"]
        assert gate["known_answer"] == gate["causality"] == "passed", gate
        assert r["metrics"]["fit"]["state"]["coins"] == list(KEYS[:len(USED[hid])])
    res = evaluate(SMALL[hid], rows, family_trials=len(SETS[hid]))
    assert res["gate"] == "passed" and res["oos_trades"] > 0 and res["net_bps_retail"] > 100
    assert res["net_bps_retail_ci"][0] > 0


@pytest.mark.parametrize("hid", SETUPS)
def test_trades_of_two_blocks_never_overlap(hid):
    """Every block starts flat; still a position of the block before is not opened a second time."""
    first = RANGE[hid][2]
    rows = walk_forward(hid, market("momentum", 3, 30 * first + 130), range(first, first + 3), sets=SETS[hid][-1:])
    held = {}
    for r in rows:
        store, p = r["metrics"], bars.plan(SMALL[hid])
        assert store["skipped_busy"] == 0
        for t in store["sample_trades"]:
            assert (pd.Timestamp(t["exit_t"]) - pd.Timestamp(t["entry_t"])) <= p.hold_bars * DAY
            held.setdefault(t["key"], []).append((t["entry_t"], t["exit_t"]))
    assert sum(len(v) for v in held.values()) >= 12
    for spans in held.values():
        spans.sort()
        assert all(a[1] <= b[0] for a, b in zip(spans, spans[1:], strict=False))


def test_a_coin_joins_by_the_train_slice_only():
    """Late: listed 40 days before the slice ends. Dead: stops 5 days before it ends. Gone: stops after it, inside the block."""
    p = bars.plan(SPECS["H12"])
    start = T0 + 120 * DAY
    lo, hi = bars.train_slice(p, start)
    frames = market("walk", 5, 160, keys=("v:full", "v:late", "v:dead", "v:gone"))
    cut = {"v:late": lambda t: t >= hi - 40 * DAY, "v:dead": lambda t: t < hi - 5 * DAY, "v:gone": lambda t: t < start + 10 * DAY}
    frames = {k: b[cut[k](b["open_time"])].reset_index(drop=True) if k in cut else b for k, b in frames.items()}
    train = BarData("1d", frames).between(lo, hi)
    for hid, s in SETUPS.items():
        assert s.fit(train, SETS[hid][0]) == {"coins": ["v:full", "v:gone"]}
        assert s.fit(BarData("1d", {k: b.iloc[:0] for k, b in frames.items()}), SETS[hid][0]) == {"coins": []}
    empty = BarData("1d", {k: b.iloc[:0] for k, b in frames.items()})
    assert all(s.signals(empty, SETS[h][0], {"coins": ["v:full"]}) == [] for h, s in SETUPS.items())


# -- H12 -----------------------------------------------------------------------------------------------------------------

def test_h12_side_is_the_sign_of_the_past_return_every_monday():
    up, down = daily(100 * 1.01 ** np.arange(40)), daily(100 * 0.99 ** np.arange(40))
    flat, hole = daily(np.full(40, 100.0)), daily(100 * 1.01 ** np.arange(40)).drop(index=[13]).reset_index(drop=True)
    p = SETS["H12"][0]
    assert p["lookback_days"] == p["hold_days"] == 7
    keys = ("v:up", "v:down", "v:flat", "v:hole", "v:out")
    data = BarData("1d", dict(zip(keys, (up, down, flat, hole, up), strict=True)))
    got = h12.HYPOTHESIS.signals(data, p, {"coins": list(keys[:4])})
    by = {k: [(s.bar - T0) / DAY for s in got if s.legs[0][0] == k] for k in keys}
    assert by["v:up"] == by["v:down"] == [13, 20, 27, 34] and by["v:flat"] == by["v:out"] == []
    assert by["v:hole"] == [27, 34]  # no bar on day 13: no signal then, and no 7-day return on day 20
    assert all((s.bar + DAY).day_of_week == 0 and s.hold_bars == 7 for s in got)
    assert {s.legs[0] for s in got} == {("v:up", 1), ("v:down", -1), ("v:hole", 1)}


# -- H13 -----------------------------------------------------------------------------------------------------------------

def scan(close, n=4, m=2, memory=10):
    c = pd.Series(np.asarray(close, dtype=float))
    return h13.scan(c, c, c, n, m, memory)


def test_h13_only_the_first_break_of_a_trend():
    flat = [100] * 5
    assert scan([*flat, 101, 102, 103, 104])[0] == [5]
    entries, exits = scan([*flat, 101, 102, 103, 101, 104, 105])  # 101 is below the lows of 102, 103: out; 104 is a new trend
    assert (entries, exits) == ([5, 9], [8])
    assert scan([*flat, 101, *[101] * 9, 102])[0] == [5]  # 10 bars after the last break, no exit between: the same trend
    assert scan([*flat, 101, *[101] * 10, 102])[0] == [5, 16]  # 11 bars: outside the memory
    assert scan([100, 100, 100, 101])[0] == []  # the channel needs its 4 bars
    assert scan([100, 100, np.nan, 100, 100, 101])[0] == []  # and all of them
    assert scan([100] * 9) == ([], [])


def test_h13_short_mirrors_long_and_a_turn_closes_before_it_opens():
    x = np.concatenate((np.full(12, 100.0), np.linspace(101, 110, 8), np.linspace(108, 80, 12), np.full(3, 80.0)))
    p = {"entry_days": 6, "exit_share": 0.5, "max_hold_days": 28}
    got = trades("H13", {"v:A": daily(x)}, p, slip=0.0)
    assert list(got["side"]) == [1, -1] and got["exit_t"].iloc[0] <= got["entry_t"].iloc[1]
    mirrored = trades("H13", {"v:A": daily(10_000 / x)}, p, slip=0.0)
    assert list(mirrored["side"]) == [-1, 1] and list(mirrored["entry_t"]) == list(got["entry_t"])
    assert list(mirrored["exit_t"]) == list(got["exit_t"])


def test_h13_the_longest_hold_ends_a_trade_and_the_same_trend_is_not_bought_again():
    x = np.concatenate((np.full(12, 100.0), 100 * 1.01 ** np.arange(1, 50)))
    got = trades("H13", {"v:A": daily(x)}, {"entry_days": 10, "exit_share": 0.5, "max_hold_days": 28})
    assert list(got["exit_reason"]) == ["time"] and list(got["bars_held"]) == [28]


def test_h13_levels_are_highs_and_lows_not_closes():
    rows = [(100, 103, 97, 100)] * 4
    p = {"entry_days": 4, "exit_share": 0.5, "max_hold_days": 28}

    def sides(last):
        out = h13.HYPOTHESIS.signals(BarData("1d", {"v:A": frame(T0, "1d", [*rows, last])}), p, {"coins": ["v:A"]})
        return [x.legs[0][1] for x in out if isinstance(x, BarSignal)], [x.key for x in out if isinstance(x, BarExit)]

    assert sides((100, 104, 100, 103)) == ([], [])  # the high is broken inside the day, the close is not above it
    assert sides((100, 104, 100, 103.5)) == ([1], ["v:A|short"])
    assert sides((100, 100, 96, 96.5)) == ([-1], ["v:A|long"])


# -- H14 -----------------------------------------------------------------------------------------------------------------

# close 7 days before the signal is 100; by hand: the order of the past week is J I H G F E D C B A
TABLE = {"A": 90, "B": 93, "C": 97, "D": 99, "E": 100, "F": 101, "G": 102, "H": 105, "I": 110, "J": 120}
WEEK = {**SETS["H14"][0], "min_coins": 5}


def table(after=None, days=22):
    """10 coins: 100 up to day 6, then the value of TABLE from day 13, then `after` (default: unchanged) from day 20."""
    out = {}
    for k, v in TABLE.items():
        x = np.concatenate((np.full(13, 100.0), np.full(7, float(v)), np.full(days - 20, float((after or {}).get(k, v)))))
        out[f"v:{k}"] = daily(x)
    return out


def book(frames, coins=None, **kw):
    return h14.HYPOTHESIS.signals(BarData("1d", frames), {**WEEK, **kw}, {"coins": coins or list(frames)})


def test_h14_legs_and_weights_by_hand():
    assert WEEK["lookback_days"] == 7 and WEEK["groups"] == 5
    first = book(table())[0]
    assert first.bar == T0 + 13 * DAY and first.hold_bars == 7  # Sunday; filled on Monday 2024-01-15
    assert first.legs == (("v:J", 0.25), ("v:I", 0.25), ("v:A", -0.25), ("v:B", -0.25))
    assert sum(w for _, w in first.legs) == 0 and sum(abs(w) for _, w in first.legs) == 1
    # J + 10 %, I + 5 %, A + 10 %, B - 10 % in the week: (10 + 5 - 10 + 10) / 4 = 3.75 % before costs
    tr = trades("H14", table({"J": 132, "I": 115.5, "A": 99, "B": 83.7}, days=23), WEEK, slip=0.0)
    assert tr["entry_t"].iloc[0] == T0 + 14 * DAY and tr["exit_t"].iloc[0] == T0 + 21 * DAY and tr["n_legs"].iloc[0] == 4
    assert tr["gross_bps"].iloc[0] == pytest.approx(375.0)
    assert tr["net_bps"].iloc[0] == pytest.approx(375 - 5 - 5 * (1.1 + 1.05 + 1.1 + 0.9) / 4)
    long, short = h14.side_split(tr.iloc[0])
    assert long == pytest.approx((1000 + 500) / 4 - 5 * (2.1 + 2.05) / 4)
    assert short == pytest.approx((-1000 + 1000) / 4 - 5 * (2.1 + 1.9) / 4)


def test_h14_a_late_and_a_stopped_coin():
    frames = table()
    late = daily(np.linspace(100, 200, 12), start=T0 + 10 * DAY)  # the best of all, but no price 7 days before
    gone = daily(100 * 0.9 ** np.arange(12))  # the worst of all, last bar on day 11
    legs = book(table())[0].legs
    assert book({**frames, "v:late": late, "v:gone": gone})[0].legs == legs
    assert "v:late" in dict(book({**frames, "v:late": late, "v:gone": gone})[1].legs)  # a week later it has a past
    assert "v:late" not in dict(book({**frames, "v:late": late}, coins=list(frames))[1].legs)  # unless fit left it out
    silent = gone.iloc[list(range(12)) + [11] * 10].reset_index(drop=True)  # the venue goes on serving flat bars without volume
    silent["open_time"], silent.loc[12:, "volume"] = pd.date_range(T0, periods=22, freq="D"), 0.0
    assert book({**frames, "v:gone": silent})[0].legs == legs
    assert [len(book(frames, min_coins=n)) for n in (10, 11)] == [2, 0]


def test_h14_a_leg_that_stops_holds_the_whole_trade():
    frames = table({"J": 130}, days=40)
    whole = trades("H14", frames, WEEK)
    assert len(whole) > 1 and whole["bars_held"].iloc[0] == 7
    halt = {**frames, "v:A": frames["v:A"].drop(index=[21, 22]).reset_index(drop=True)}  # no bar on the exit day and the next
    tr = trades("H14", halt, WEEK)
    assert tr["bars_held"].iloc[0] == 9 and tr["delayed"].iloc[0] and not tr["marked"].iloc[0]
    dead = {**frames, "v:A": frames["v:A"].iloc[:18]}
    tr = trades("H14", dead, WEEK)
    assert len(tr) == 1 and tr["marked"].iloc[0] and tr["exit_reason"].iloc[0] == "end"
    assert tr["exit_t"].iloc[0] == T0 + 40 * DAY  # all four legs, to the end of the data; the weeks between are not traded
    exits = {x["instrument"]: x["exit_px"] for x in json.loads(tr["legs"].iloc[0])}
    assert exits["v:A"] == pytest.approx(90 * 1.0002) and exits["v:J"] == pytest.approx(130 * 0.9998)


def test_h14_equal_returns_are_ordered_by_name_and_small_groups_are_empty():
    past = pd.Series({"b": 0.1, "a": 0.1, "c": 0.0, "d": np.nan, "e": -0.1, "f": -0.1})
    assert h14.pick(past, 5) == (["b"], ["e"]) and h14.pick(past[["c", "a", "b"]], 5) == ([], [])


def test_h14_sides_add_up_to_the_evaluation():
    rows = copy.deepcopy(planted("H14"))
    res = evaluate(SMALL["H14"], rows, family_trials=4)
    got = h14.sides(SMALL["H14"], rows, res)
    assert got["trades"] == res["oos_trades"] > 0
    assert np.mean(got["long"]) + np.mean(got["short"]) == pytest.approx(res["net_bps_retail"], abs=1e-4)
    for r in rows[-4:]:  # the last block, every set: a list of legs that was cut must not pass as the whole
        r["metrics"]["sample_trades"] = r["metrics"]["sample_trades"][:1]
    with pytest.raises(ValueError, match="stored with legs"):
        h14.sides(SMALL["H14"], rows, res)
