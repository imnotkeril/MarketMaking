"""H09 week-open, H10 Fibonacci, H11 US releases and the release calendar (INT-P13). Synthetic frames only."""
import numpy as np
import pandas as pd
import pytest

from lab import registry
from lab import run as lab_run
from lab.data import events
from lab.engine import bars
from lab.engine.bars import BarData, Costs, frame, funding_frame
from lab.eval import evaluate, objective
from lab.setups import h09, h10, h11

T0 = pd.Timestamp("2024-01-01", tz="UTC")  # a Monday
H, DAY = pd.Timedelta(hours=1), pd.Timedelta(days=1)
SETUPS = {"H09": h09.HYPOTHESIS, "H10": h10.HYPOTHESIS, "H11": h11.HYPOTHESIS}
SPECS = {h: registry.load_spec(registry.HYPOTHESES_DIR / f"{h}.yaml") for h in SETUPS}
SETS = {h: lab_run.param_sets(s) for h, s in SPECS.items()}
INST = ("binance_usdm:BTCUSDT", "binance_usdm:ETHUSDT")
FIB = {"level": 0.5, "impulse_pct": 3, "impulse_bars": 24, "wait_bars": 48, "hold_bars": 72}


def series(close, start=T0):
    o = np.concatenate(([close[0]], close[:-1]))
    return pd.DataFrame({"open_time": pd.date_range(start, periods=len(close), freq="h"), "open": o,
                         "high": np.maximum(o, close), "low": np.minimum(o, close), "close": close, "volume": 1.0,
                         "quote_volume": 1.0, "trades": 1.0, "taker_buy_volume": 0.5})


def walk(seed, days, sigma=0.006, start=T0):
    """Random walk without drift in the price: hourly steps with wicks beyond open and close."""
    rng = np.random.default_rng(seed)
    n = days * 24
    df = series(100 * np.exp(np.cumsum(rng.normal(-sigma**2 / 2, sigma, n))), start)
    df["high"] *= np.exp(np.abs(rng.normal(0, sigma / 2, n)))
    df["low"] *= np.exp(-np.abs(rng.normal(0, sigma / 2, n)))
    return df


class Store:
    def __init__(self, frames):
        self.frames = frames

    def load(self, venue, symbol, interval, start, end, *, conn=None):  # noqa: ARG002
        df = self.frames[f"{venue}:{symbol}"]
        return df[(df["open_time"] >= start) & (df["open_time"] < end)].reset_index(drop=True), []

    def funding(self, venue, symbol, start, end, *, conn=None):  # noqa: ARG002
        t = self.frames[f"{venue}:{symbol}"]["open_time"]
        df = funding_frame([(x, 0.0) for x in t[t.dt.hour % 8 == 0]])
        return df[(df["funding_time"] >= start) & (df["funding_time"] < end)].reset_index(drop=True)


def sig(hid, df, params):
    return SETUPS[hid].signals(BarData("1h", {"v:A": df}), params, None)


def trades(hid, frames, params, slip=2.0):
    data = BarData("1h", frames)
    hold = bars.plan(SPECS[hid]).hold_bars
    costs = Costs({"retail": dict.fromkeys(frames, 5.0)}, slip, 1000.0, hold)
    return bars.simulate(data, SETUPS[hid].signals(data, params, None), costs)[0]


# -- all three -----------------------------------------------------------------------------------------------------------

@pytest.mark.parametrize("hid", SETUPS)
def test_spec_fits_the_engine_and_the_rules_of_the_lab(hid):
    s = SPECS[hid]
    p = bars.plan(s)
    assert s["grid"]["sets"] == s["trials"]["count"] == len(SETS[hid]) <= 12
    assert objective(s) == ("tstat", 30) and p.slippage_bps == 2 and p.funding and p.block == 30 * DAY
    assert p.instruments == INST and s["engine"]["fees"]["verdict_tier"] == "retail"
    assert "optimistic" in s["exposure"]["bars_only"] and "ticks" in s["exposure"]["bars_only"]
    assert [k for k, _ in bars.blocks(s, "2024-01-01", "2026-12-16")] == list(range(36))


@pytest.mark.parametrize("hid", SETUPS)
def test_known_answer(hid):
    assert bars.setup_known_answer(SETUPS[hid]) == "passed"


@pytest.mark.parametrize("hid", SETUPS)
def test_the_future_does_not_change_earlier_signals(hid):
    data = BarData("1h", {k: walk(i, 60) for i, k in enumerate(INST)})
    for params in SETS[hid]:
        base = SETUPS[hid].signals(data, params, None)
        got = bars.causality(SETUPS[hid], data, params, None, base, T0 + 7 * DAY, T0 + 60 * DAY, 0, n_cuts=16)
        assert got["causality"] == "passed", got
        assert all(1 <= x.hold_bars <= bars.plan(SPECS[hid]).hold_bars for x in base)


@pytest.mark.parametrize("hid", SETUPS)
def test_a_random_walk_earns_nothing_before_costs(hid):
    """Six walks over the whole period: gross is within 3.5 standard errors of 0, net is lower by the costs of about 14 bps."""
    frames = {f"v:{i}": walk(100 + i, 1080) for i in range(6)}
    for params in (SETS[hid][0], SETS[hid][-1]):
        tr = trades(hid, frames, params)
        g = tr["gross_bps"]
        assert len(g) >= 100 and abs(g.mean()) < 3.5 * g.std() / np.sqrt(len(g)), (params, len(g), g.mean())
        assert 13 < (g - tr["net_bps"]).mean() < 15


# -- H09 -----------------------------------------------------------------------------------------------------------------

def test_h09_no_trigger_before_the_first_monday():
    start = T0 + 2 * DAY  # a Wednesday; every bar is far away from every other one
    close = 100 * np.where(np.arange(24 * 14) % 2, 1.1, 1.0)
    got = sig("H09", series(close, start), {"min_distance_pct": 1, "stop_mult": 1})
    assert [h09.monday(pd.DatetimeIndex([x.bar]))[0] for x in got] == [T0 + 7 * DAY, T0 + 14 * DAY]
    df = series(close, start)
    df = df[df["open_time"] != T0 + 7 * DAY].reset_index(drop=True)  # the Monday 00:00 bar is missing: no such week
    assert all(x.bar >= T0 + 14 * DAY for x in sig("H09", df, {"min_distance_pct": 1, "stop_mult": 1}))


def test_h09_one_trade_per_week_and_out_at_its_end():
    close = np.full(24 * 14, 100.0)
    close[5:7], close[20:168], close[168:] = 97.0, 98.5, 98.5  # -3 %, back to 98.5, never at the open again
    df = series(close)
    s, = sig("H09", df, {"min_distance_pct": 1, "stop_mult": 2})
    assert (s.bar, s.legs, s.target_px, s.stop_px) == (T0 + 5 * H, (("v:A", 1),), 100.0, 97.0 - 6.0)
    close[7:168] = 98.0
    tr = trades("H09", {"v:A": series(close)}, {"min_distance_pct": 1, "stop_mult": 2})
    assert list(tr["exit_t"]) == [T0 + 7 * DAY] and list(tr["exit_reason"]) == ["time"]


def test_h09_a_trigger_in_the_last_bar_of_the_week_has_no_time_left():
    close = np.full(24 * 8, 100.0)
    close[167:] = 105.0
    assert sig("H09", series(close), {"min_distance_pct": 1, "stop_mult": 1}) == []
    close[166:] = 105.0
    assert [x.hold_bars for x in sig("H09", series(close), {"min_distance_pct": 1, "stop_mult": 1})] == [1]


# -- H10 -----------------------------------------------------------------------------------------------------------------

UP = [(100,) * 4, (100.5, 104, 100.5, 104)]  # impulse 100 -> 104, half = 102


def fib(rows, **kw):
    return sig("H10", frame(T0, "1h", rows), {**FIB, **kw})


def test_h10_each_level_is_its_own_set_and_down_mirrors_up():
    rows = [*UP, (104, 104, 102.3, 103)]
    assert len(fib(rows, level=0.382)) == 1 and fib(rows) == [] and fib(rows, level=0.618) == []
    down = [(100,) * 4, (99.5, 99.5, 96, 96), (96, 98.2, 96, 98)]
    s, = fib(down)
    assert (s.bar, s.legs, s.stop_px, s.target_px) == (T0 + 2 * H, (("v:A", -1),), 100.0, 96.0)


def test_h10_a_bar_through_the_swing_is_no_trade_or_a_stop():
    assert fib([*UP, (104, 104, 99, 102)]) == []  # touches the level and the start in one bar
    assert fib([*UP, (103, 103, 100, 101)]) == []  # the start itself counts as broken
    rows = [*UP, (104, 104, 101.8, 102), (102, 105, 99, 103), (103,) * 4]  # entry bar holds stop and target
    tr = trades("H10", {"v:A": frame(T0, "1h", rows)}, FIB)
    assert list(tr["exit_reason"]) == ["stop"] and tr["net_bps"].iloc[0] < -190


def test_h10_extreme_moves_on_and_the_wait_ends():
    s, = fib([*UP, (104, 108, 103.9, 108), (108, 108, 103.9, 105)])
    assert s.target_px == 108.0 and s.stop_px == 100.0 and s.bar == T0 + 3 * H
    flat = [(103.5,) * 4] * 48
    assert fib([*UP, *flat, (103, 103, 101.5, 102)]) == []
    assert len(fib([*UP, *flat[:-1], (103, 103, 101.5, 102)])) == 1


def test_h10_no_bar_belongs_to_two_impulses():
    rows = [*UP, (104, 104, 101.8, 102), (102, 104.5, 102, 104.5), (104.5, 104.5, 101, 102)]
    assert [x.bar for x in fib(rows)] == [T0 + 2 * H]  # 104.5 is 4.5 % above 100, but that low is used up
    # a slow rise is no impulse: 5 % in 50 bars never spans 3 % in 24
    assert fib([(p,) * 4 for p in np.linspace(100, 105, 51)] + [(102,) * 4]) == []


# -- H11 and the calendar ------------------------------------------------------------------------------------------------

def test_calendar_every_row_has_a_source_and_matches_new_york_time():
    df = events.load(h11.EVENTS_SHA256)
    pinned = SPECS["H11"]["data_spec"]["events"]
    assert pinned["sha256"] == h11.EVENTS_SHA256 == events.sha256()
    assert df["event"].value_counts().to_dict() == pinned["rows"]
    host = {"fomc": "https://www.federalreserve.gov/", "cpi": "https://www.bls.gov/", "nfp": "https://www.bls.gov/"}
    assert all(r.source.startswith(host[r.event]) for r in df.itertuples()) and df["checked"].str.len().eq(10).all()
    hours = df["release_local"].str[-5:]
    assert (hours == df["event"].map({"fomc": "14:00", "cpi": "08:30", "nfp": "08:30"})).all()
    utc = {(r.event, f"{r.release_utc:%Y-%m-%dT%H:%M}") for r in df.itertuples()}
    assert {("cpi", "2024-01-11T13:30"), ("cpi", "2024-07-11T12:30"), ("fomc", "2024-01-31T19:00"),
            ("fomc", "2024-03-20T18:00"), ("nfp", "2025-11-20T13:30"), ("cpi", "2025-10-24T12:30")} <= utc
    late = df[(df["release_utc"] >= "2025-10-01") & (df["release_utc"] < "2025-12-01") & (df["event"] != "fomc")]
    assert len(late) == 2  # the shutdown: no jobs report in October, no inflation report in November


def test_calendar_refuses_another_file_and_a_wrong_hour(tmp_path):
    text = events.content().decode()
    crlf = tmp_path / "crlf.csv"
    crlf.write_bytes(text.replace("\n", "\r\n").encode())
    assert len(events.load(h11.EVENTS_SHA256, crlf)) == 94
    bad = tmp_path / "bad.csv"
    bad.write_bytes(text.replace("2024-07-11T12:30", "2024-07-11T13:30").encode())  # summer time forgotten
    with pytest.raises(ValueError, match="pinned"):
        events.load(h11.EVENTS_SHA256, bad)
    with pytest.raises(ValueError, match="2024-07-11"):
        events.load(events.sha256(bad), bad)


@pytest.mark.parametrize(("release", "before", "after"), [("2024-01-31T19:00", 18, 19), ("2024-02-13T13:30", 12, 14)])
def test_h11_signal_only_at_a_close_after_the_release(release, before, after):
    day = pd.Timestamp(release[:10], tz="UTC")
    close = np.full(24, 100.0)
    close[after:] = 99.0
    p = {"min_move_pct": 0.5, "hold_bars": 4}
    df = series(close, day)
    s, = sig("H11", df, p)
    assert s.bar == day + after * H and s.bar >= pd.Timestamp(release, tz="UTC") and s.legs == (("v:A", -1),)
    for upto in range(1, after + 1):  # nothing while the reaction bar is not closed
        assert sig("H11", df.iloc[:upto], p) == []
    for hole in (before, after):
        assert sig("H11", df.drop(index=hole).reset_index(drop=True), p) == []
    close[after:] = 100.4  # below the threshold
    assert sig("H11", series(close, day), p) == [] and len(sig("H11", series(close, day), {**p, "min_move_pct": 0})) == 1
    assert sig("H11", series(np.full(24, 100.0), day), {**p, "min_move_pct": 0}) == []


# -- planted effects, through the engine and the evaluation ----------------------------------------------------------------

def planted(hid, seed, days):
    rng = np.random.default_rng(seed)
    n = days * 24
    noise = rng.normal(0, 0.002, n)
    if hid == "H09":  # pulled back to the week open, with one push away from it every week
        x = np.zeros(n)
        for i in range(1, n):
            push = rng.choice((-0.05, 0.05)) if i % 168 == 30 else 0.0
            x[i] = (0.0 if i % 168 == 0 else x[i - 1] * 0.97) + push + noise[i]
        return series(100 * np.exp(x))
    if hid == "H10":  # 5 % up in 10 bars, 70 % of it back in 10, then on to a new high and a rest longer than the wait
        leg = np.concatenate((np.full(10, 0.005), np.full(10, -0.0035), np.full(10, 0.005), np.zeros(50)))
        return series(100 * np.exp(np.cumsum(np.resize(leg, n) + noise / 4)))
    r = noise.copy()  # H11: the first reaction goes on for a day
    for release in h11.RELEASES:
        i = int((release.ceil("h") - T0) / H)
        if i + 25 < n:
            side = rng.choice((-1, 1))
            r[i] += side * 0.015
            r[i + 1:i + 25] += side * 0.001
    return series(100 * np.exp(np.cumsum(r)))


@pytest.mark.parametrize("hid", SETUPS)
def test_a_planted_effect_earns_and_passes_the_gate(hid):
    blocks = 6 if hid == "H09" else 12  # H10 and H11 trade seldom: 30 train trades need half a year
    frames = {k: planted(hid, i, 30 * blocks + 10) for i, k in enumerate(INST)}
    store, runs = Store(frames), []
    for k in range(blocks):
        window = (T0 + 30 * k * DAY, T0 + 30 * (k + 1) * DAY)
        for params in SETS[hid]:
            m = bars.run(SPECS[hid], params, window=window, hypothesis=SETUPS[hid], loader=store, gate_cuts=4)["metrics"]
            assert m["gate"]["known_answer"] == "passed" and m["gate"]["causality"] in ("passed", "untested"), m["gate"]
            runs.append({"id": len(runs) + 1, "params_hash": registry.params_hash(params), "fold": k, "params": params,
                         "window_start": window[0], "window_end": window[1], "status": "ok", "metrics": m})
    net = [x for r in runs for x in r["metrics"]["per_trade_net_bps"]]
    assert len(net) > 50 and np.mean(net) > 0
    res = evaluate(SPECS[hid], runs, family_trials=len(SETS[hid]))
    assert res["gate"] == "passed" and res["oos_trades"] > 0 and res["net_bps_retail"] > 0
