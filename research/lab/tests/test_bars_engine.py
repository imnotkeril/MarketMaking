"""Bars engine (kind `bars`): fills, legs, missing bars, funding, train slice, look-ahead gate, run path. Synthetic frames only."""
import copy
import json
import sys
import types
from dataclasses import replace

import numpy as np
import pandas as pd
import pytest
import yaml

from lab import registry
from lab import run as lab_run
from lab.engine import bars
from lab.engine.bars import BarData, BarExit, BarSignal, Costs, KnownAnswer, frame, funding_frame

T0 = pd.Timestamp("2026-01-01", tz="UTC")
H = pd.Timedelta(hours=1)
DAY = pd.Timedelta(days=1)
A, B = "binance_usdm:AAA", "binance_usdm:BBB"


def spec(*, interval="1h", instruments=("AAA",), test_days=10, hold_min=360, window_min=60, axes=None, **engine):
    axes = axes or {"side": {"values": [1, -1]}}
    s = {"id": "TB1", "version": 1, "family": "TEST-BARS", "kind": "bars", "statement": "synthetic bars",
         "data_spec": {"venue": "binance_usdm", "instruments": list(instruments), "interval": interval, "from": "2026-01-01"},
         "engine": {"fees": {"verdict_tier": "retail", "beside": ["vip3"]}, "slippage_bps": {"value": 2, "assumed": True},
                    "notional_usd": 1000, "deposit_usd": 10000, **engine},
         "horizon": {"max_hold_min": hold_min, "feature_window_min": window_min}, "walk_forward": {"test_days": test_days},
         "grid": {"axes": axes}, "exposure": {"bars_only": "no queue, no intrabar path"},
         "objective": "the set with the largest t-statistic of per-trade net bps among sets with >= 10 train trades"}
    s["grid"]["sets"] = len(lab_run.param_sets(s))
    return registry._normalise(s)


class Store:
    """Synthetic `lab.data.bars`: the same two functions over given frames."""

    def __init__(self, frames, funding=None):
        self.frames, self.rates, self.calls = frames, funding or {}, 0

    def load(self, venue, symbol, interval, start, end, *, conn=None):  # noqa: ARG002
        self.calls += 1
        df = self.frames[f"{venue}:{symbol}"]
        return df[(df["open_time"] >= start) & (df["open_time"] < end)].reset_index(drop=True), []

    def funding(self, venue, symbol, start, end, *, conn=None):  # noqa: ARG002
        df = self.rates.get(f"{venue}:{symbol}", funding_frame([]))
        return df[(df["funding_time"] >= start) & (df["funding_time"] < end)].reset_index(drop=True)


def market(days=60, seed=0, *, drift=0.0, every=8, vol=0.002, interval="1h", start=T0 - 5 * DAY):
    """Random walk; about one bar in `every` has a volume spike and the 6 bars after it drift by `drift` in total."""
    step = pd.Timedelta(seconds=bars.STEP[interval])
    n = int((days * DAY + 10 * DAY) / step)
    rng = np.random.default_rng(seed)
    mark = rng.random(n) < 1 / every
    r = rng.normal(0, vol, n)
    for i in np.flatnonzero(mark):
        r[i + 1:i + 7] += drift / 6
    c = 100 * np.exp(np.cumsum(r))
    o = np.concatenate(([100.0], c[:-1]))
    w = np.abs(rng.normal(0, vol / 2, (2, n)))
    df = pd.DataFrame({"open_time": pd.date_range(start, periods=n, freq=step), "open": o, "high": np.maximum(o, c) * (1 + w[0]),
                       "low": np.minimum(o, c) * (1 - w[1]), "close": c, "volume": np.where(mark, 1000.0, 10.0),
                       "quote_volume": 1.0, "trades": 1, "taker_buy_volume": 1.0})
    fund = funding_frame([(t, 1e-4) for t in pd.date_range(start, start + n * step, freq="8h")])
    return df, fund


class Spike(bars.BarsHypothesis):
    """Trade in direction `side` after a volume spike, hold 6 bars."""

    def signals(self, data, params, state):
        return [BarSignal(t, ((k, params["side"]),), hold_bars=6)
                for k, b in data.bars.items() for t in b.loc[b["volume"] > 500, "open_time"]]

    def known_answer(self):
        # spike in bar 0, in at 01:00 at 100, out at 07:00 at 110, no slippage: 10 units, +100 USD, fees 5 bps x (1000 + 1100)
        df = frame(T0, "1h", [(100,) * 4] * 6 + [(100, 110, 100, 110), (110,) * 4, (110,) * 4])
        df["volume"] = [1000.0] + [1.0] * 8
        return KnownAnswer(BarData("1h", {A: df}), {"side": 1}, ({"entry_t": T0 + H, "exit_t": T0 + 7 * H, "net_bps": 989.5},),
                           slippage_bps=0.0)


class Fixed(bars.BarsHypothesis):
    """Returns prepared signals: for tests of the engine around them."""

    def __init__(self, signals):
        self.out = signals

    def signals(self, data, params, state):
        return self.out


def go(sp, hyp, store, window, params=None, **kw):
    return bars.run(sp, params or {"side": 1}, window=window, hypothesis=hyp, loader=store, **kw)


def one(rows, sig, *, slip=0.0, taker=0.0, hold=99, interval="1h", fund=None, t0=T0):
    """Simulate one signal on instrument A: the trade as a dict."""
    data = BarData(interval, {A: frame(t0, interval, rows)}, {A: funding_frame(fund)} if fund else {})
    tr, cnt, pnl, _ = bars.simulate(data, sig if isinstance(sig, list) else [sig], Costs({"r": {A: taker}}, slip, 1000.0, hold))
    if len(tr):
        assert pnl.sum() == pytest.approx(tr["net_usd"].sum(), abs=1e-9)  # the marked series adds up to the trades
    return (tr.iloc[0].to_dict() if len(tr) else None), cnt


def px_out(tr):
    return json.loads(tr["legs"])[0]["exit_px"]


FLAT = (100,) * 4


# -- fills -------------------------------------------------------------------------------------------------------------

def test_two_leg_trade_by_hand():
    """2000 USD gross, long 60 % A / short 40 % B, slippage 10 bps, taker 5 bps. Signal at the close of 06:00, in at 07:00.
      A: open 200, bought at 200.2: 1200 / 200.2 = 5.994005994; sold at 09:00, open 210, at 209.79: +57.482517
      B: open 100, sold at 99.9: 800 / 99.9 = 8.008008008; bought back, open 95, at 95.095:         +38.478478
      funding 08:00: A is long, rate +0.0002, price 204: pays 5.994005994 x 204 x 0.0002 =          -0.244555
                     B is short, rate -0.0003, price 98: pays 8.008008008 x 98 x 0.0003 =           -0.235435
      fees: A (1200 + 1257.482517) x 5e-4 = 1.228741; B (800 + 761.521522) x 5e-4 = 0.780761
      net 93.471503 USD = 467.3575 bps of the gross notional"""
    a = frame(T0, "1h", [(200,) * 4] * 8 + [(204, 210, 204, 210), (210,) * 4, (210,) * 4])
    b = frame(T0, "1h", [(100,) * 4] * 8 + [(98, 98, 95, 95), (95,) * 4, (95,) * 4])
    store = Store({A: a, B: b}, {A: funding_frame([(T0 + 8 * H, 0.0002)]), B: funding_frame([(T0 + 8 * H, -0.0003)])})
    sp = spec(instruments=("AAA", "BBB"), slippage_bps=10, notional_usd=2000, fees={"verdict_tier": "retail"})
    hyp = Fixed([BarSignal(T0 + 6 * H, ((A, 0.6), (B, -0.4)), key="pair"), BarExit(T0 + 8 * H, "pair")])
    m = go(sp, hyp, store, (T0, T0 + 10 * DAY))["metrics"]
    assert m["trades"] == 1 and m["exit_reasons"] == {"signal": 1}
    assert m["per_trade_net_bps"][0] == pytest.approx(467.3575, abs=1e-3)
    assert m["per_trade_entry"] == [int((T0 + 7 * H).timestamp())] and m["per_trade_exit"] == [int((T0 + 9 * H).timestamp())]
    legs = {x["instrument"]: x for x in json.loads(m["sample_trades"][0]["legs"])}
    assert legs[A]["funding_usd"] == pytest.approx(0.244555, abs=1e-6)
    assert legs[B]["funding_usd"] == pytest.approx(0.235435, abs=1e-6)
    assert sum(m["per_period_net_bps"]) == pytest.approx(93.471503 / 10000 * 1e4, abs=1e-4)
    assert m["instruments"][A]["trades"] == m["instruments"][B]["trades"] == 1


def test_signal_at_the_close_fills_at_the_next_open_with_slippage_and_fee():
    tr, _ = one([FLAT, (101, 103, 101, 103), (103,) * 4], BarSignal(T0, ((A, 1),), hold_bars=1), slip=10, taker=5)
    leg = json.loads(tr["legs"])[0]
    assert tr["entry_t"] == T0 + H and leg["entry_px"] == pytest.approx(101 * 1.001)
    assert tr["exit_t"] == T0 + 2 * H and leg["exit_px"] == pytest.approx(103 * 0.999)
    assert tr["net_bps"] == pytest.approx(tr["gross_bps"] - tr["slippage_bps"] - tr["fee_bps"] - tr["funding_bps"])


@pytest.mark.parametrize(("side", "stop", "target"), [(1, 95, 105), (-1, 105, 95)])
def test_stop_goes_before_target_also_in_the_entry_bar(side, stop, target):
    both = (100, 106, 94, 100)
    sig = BarSignal(T0, ((A, side),), stop_px=stop, target_px=target)
    tr, _ = one([FLAT, both, FLAT], sig)  # the entry bar holds both
    assert (tr["exit_reason"], px_out(tr), tr["bars_held"]) == ("stop", stop, 0)
    tr, _ = one([FLAT, FLAT, both, FLAT], sig)
    assert (tr["exit_reason"], px_out(tr), tr["bars_held"]) == ("stop", stop, 1)
    only = (100, 106, 99, 100) if side > 0 else (100, 101, 94, 100)
    tr, _ = one([FLAT, only, FLAT], sig)
    assert (tr["exit_reason"], px_out(tr)) == ("target", target)


def test_gap_through_the_stop_fills_at_the_open_and_through_the_target_at_the_target():
    sig = BarSignal(T0, ((A, 1),), stop_px=95.0, target_px=105.0)
    tr, _ = one([FLAT, FLAT, (90, 92, 89, 91)], sig)
    assert (tr["exit_reason"], px_out(tr)) == ("stop", 90)  # nobody got 95
    tr, _ = one([FLAT, FLAT, (108, 109, 107, 108)], sig)
    assert (tr["exit_reason"], px_out(tr)) == ("target", 105)  # never better than the target
    tr, _ = one([FLAT, (108, 109, 107, 108), FLAT], sig)  # opened beyond it: in and out at the open
    assert (tr["exit_reason"], px_out(tr), tr["gross_bps"]) == ("target", 108, 0)
    short = BarSignal(T0, ((A, -1),), stop_px=105.0)
    tr, _ = one([FLAT, FLAT, (110, 112, 109, 111)], short)
    assert px_out(tr) == 110


def test_hold_is_capped_by_the_horizon_and_one_position_per_key():
    rows = [FLAT] * 12
    tr, _ = one(rows, BarSignal(T0, ((A, 1),), hold_bars=9), hold=4)
    assert (tr["exit_reason"], tr["bars_held"]) == ("time", 4)
    sigs = [BarSignal(T0 + i * H, ((A, 1),), hold_bars=3) for i in range(8)]
    _, cnt = one(rows, sigs)
    # in at 1, out at the open of 4, where the signal of bar 3 can enter again; in at 4, out at 7, in at 7
    assert cnt["signals"] == 8 and cnt["skipped_busy"] == 5


def test_bad_signals_are_errors():
    with pytest.raises(ValueError, match="one leg"):
        one([FLAT] * 3, BarSignal(T0, ((A, 1), (B, -1)), stop_px=1.0))
    with pytest.raises(ValueError, match="not an instrument"):
        one([FLAT] * 3, BarSignal(T0, ((B, 1),)))
    with pytest.raises(ValueError, match="grid"):
        one([FLAT] * 3, BarSignal(T0 + H / 2, ((A, 1),)))


# -- missing bars and bars without trades ------------------------------------------------------------------------------

def pair(rows_a, rows_b, signals):
    data = BarData("1h", {A: frame(T0, "1h", rows_a), B: frame(T0, "1h", rows_b)})
    tr, cnt, pnl, _ = bars.simulate(data, signals, Costs({"r": {A: 0.0, B: 0.0}}, 0.0, 1000.0, 99))
    assert pnl.sum() == pytest.approx(tr["net_usd"].sum() if len(tr) else 0)
    return tr, cnt


def test_a_missing_leg_means_no_entry():
    sig = [BarSignal(T0, ((A, 1), (B, -1)), key="p")]
    tr, cnt = pair([FLAT] * 4, [FLAT, None, FLAT, FLAT], sig)
    assert tr.empty and cnt["skipped_missing_entry_bar"] == 1
    tr, cnt = pair([FLAT] * 4, [None, FLAT, FLAT, FLAT], sig)
    assert tr.empty and cnt["skipped_missing_signal_bar"] == 1


def test_a_missing_leg_delays_the_whole_exit_to_the_first_common_bar():
    sig = [BarSignal(T0, ((A, 1), (B, -1)), key="p"), BarExit(T0 + H, "p")]
    tr, cnt = pair([FLAT] * 3 + [(110,) * 4] * 3, [FLAT, FLAT, None, None, (90,) * 4, (80,) * 4], sig)
    t = tr.iloc[0]
    assert t["exit_t"] == T0 + 4 * H and t["exit_reason"] == "signal" and t["delayed"] and cnt["delayed_exits"] == 1
    assert t["gross_bps"] == pytest.approx((0.1 + 0.1) / 2 * 1e4)  # both legs at 04:00: 110 and 90


def test_a_leg_that_never_comes_back_is_marked_not_filled():
    sig = [BarSignal(T0, ((A, 1), (B, -1)), key="p"), BarExit(T0 + H, "p")]
    tr, cnt = pair([FLAT] * 3 + [(110,) * 4] * 3, [FLAT, (100, 100, 95, 95)], sig)
    t = tr.iloc[0]
    assert (t["exit_reason"], bool(t["marked"]), cnt["marked_trades"]) == ("end", True, 1)
    assert t["gross_bps"] == pytest.approx((0.1 + 0.05) / 2 * 1e4)  # last closes: 110 and 95


def test_a_stop_in_a_hole_is_decided_by_the_next_bar():
    tr, _ = one([FLAT, FLAT, None, (90, 91, 89, 90), FLAT], BarSignal(T0, ((A, 1),), stop_px=95.0))
    assert (tr["exit_reason"], px_out(tr), tr["bars_held"]) == ("stop", 90, 2)


def flat_after(df, stop):
    """The contract stops trading at `stop`: the venue goes on serving flat bars with no volume."""
    df = df.copy()
    dead = df["open_time"] >= stop
    last = df.loc[~dead, "close"].iloc[-1]
    df.loc[dead, ["open", "high", "low", "close"]] = last
    df.loc[dead, ["volume", "quote_volume", "trades", "taker_buy_volume"]] = 0
    return df, last


def test_bars_without_trades_give_no_entry_and_no_exit():
    """A trade open when trading ends is valued at the last traded close and marked; no fill on the flat bars after it."""
    df, fund = market(days=10, seed=3)
    stop = T0 + 3 * DAY
    df, last = flat_after(df, stop)
    sigs = [BarSignal(stop - 3 * H, ((A, 1),), hold_bars=6),  # open when trading ends, its time exit is a flat bar
            BarSignal(stop + 10 * H, ((A, 1),), hold_bars=6, key="later")]  # decided on a flat bar
    seen = []

    class Spy(Fixed):
        def signals(self, data, params, state):
            seen.append(data.bars[A]["open_time"].max())
            return [s for s in self.out if s.bar <= data.bars[A]["open_time"].max() or s.key]

    m = go(spec(), Spy(sigs), Store({A: df}, {A: fund}), (T0, T0 + 10 * DAY))["metrics"]
    assert m["trades"] == 1 and m["marked_trades"] == 1 and m["exit_reasons"] == {"end": 1}
    assert m["skipped_missing_signal_bar"] == 1
    assert json.loads(m["sample_trades"][0]["legs"])[0]["exit_px"] == pytest.approx(last * (1 - 2e-4))
    assert m["per_trade_exit"] == [int(stop.timestamp())]  # the close of the last bar with trades
    assert max(seen) == stop - H  # the setup does not see the flat bars either
    assert m["instruments"][A]["untraded_bars"] > 0 and m["instruments"][A]["missing_bars"] == 7 * 24


def test_impossible_prices_count_as_bad_and_repeated_bars_are_an_error():
    df, fund = market(days=10)
    df.loc[200, "low"] = df.loc[200, "high"] + 1
    m = go(spec(), Spike(), Store({A: df}, {A: fund}), (T0, T0 + 10 * DAY))["metrics"]
    assert m["instruments"][A]["bad_bars"] == 1
    with pytest.raises(ValueError, match="unique"):
        go(spec(), Spike(), Store({A: pd.concat([df[:200], df[199:]])}, {A: fund}), (T0, T0 + 10 * DAY))


# -- funding ------------------------------------------------------------------------------------------------------------

def test_funding_by_sign_for_every_settlement_held_through():
    rows = [FLAT] * 12
    fund = [(T0 + H, 0.01), (T0 + 2 * H, 0.001), (T0 + 4 * H, 0.002), (T0 + 5 * H, 0.05)]
    # in at 01:00 (that settlement is not ours), out at 04:00 (that one is)
    for side in (1, -1):
        tr, _ = one(rows, BarSignal(T0, ((A, side),), hold_bars=3), fund=fund)
        assert tr["funding_bps"] == pytest.approx(side * 30) and tr["net_bps"] == pytest.approx(-side * 30)


def test_funding_after_an_exit_inside_a_bar_is_charged_but_not_credited():
    hit = (100, 101, 90, 100)
    fund = [(T0 + DAY + 8 * H, 0.001), (T0 + 2 * DAY, 0.01)]
    long, _ = one([FLAT, hit, FLAT], BarSignal(T0, ((A, 1),), stop_px=95.0), interval="1d", fund=fund)
    assert long["funding_bps"] == pytest.approx(10)  # 08:00 may have been held: a cost is assumed; midnight was not
    short, _ = one([FLAT, (100, 110, 99, 100), FLAT], BarSignal(T0, ((A, -1),), stop_px=105.0), interval="1d", fund=fund)
    assert short["funding_bps"] == 0


def test_missing_funding_is_an_error_unless_the_spec_says_none():
    df, _ = market(days=10)
    with pytest.raises(ValueError, match="no settled funding"):
        go(spec(), Spike(), Store({A: df}), (T0, T0 + 10 * DAY))
    m = go(spec(funding="none (spot)"), Spike(), Store({A: df}), (T0, T0 + 10 * DAY))["metrics"]
    assert m["trades"] > 0 and m["mean_funding_bps"] == 0


# -- spec ----------------------------------------------------------------------------------------------------------------

def test_missing_slippage_is_an_error_not_zero():
    sp = spec()
    del sp["engine"]["slippage_bps"]
    df, fund = market(days=10)
    out = lab_run.execute(sp, {"side": 1}, window=(T0, T0 + 10 * DAY),
                          options={"hypothesis": Spike(), "loader": Store({A: df}, {A: fund})})
    assert out["status"] == "failed" and "slippage_bps is missing" in out["metrics"]["error"]
    assert bars.plan(spec(slippage_bps=0)).slippage_bps == 0  # stated zero is allowed
    for bad in (-1, "2", True, None):
        with pytest.raises(ValueError, match="slippage"):
            bars.plan(spec(slippage_bps=bad))


def test_plan_checks_and_series_period():
    assert bars.plan(spec()).period == "hour" and bars.plan(spec(interval="4h")).period == "day"
    p = bars.plan(spec(interval="1d", hold_min=3 * 1440, window_min=60))
    assert (p.period, p.hold_bars, p.purge) == ("day", 3, 3 * DAY)
    assert bars.plan(spec(hold_min=90, window_min=600)).purge == 10 * H
    for change, text in ((("horizon", {"max_hold_min": 30, "feature_window_min": 0}), "shorter than one bar"),
                         (("walk_forward", {}), "test_days"), (("walk_forward", {"test_days": 1.5}), "whole"),
                         (("grid", {"axes": {"interval": {"values": ["1h", "1d"]}}}), "grid axis")):
        with pytest.raises(ValueError, match=text):
            bars.plan({**spec(), change[0]: change[1]})


def test_blocks_follow_the_grid():
    got = bars.blocks(spec(), T0 + 10 * DAY, T0 + 35 * DAY)
    assert got == [(1, (T0 + 10 * DAY, T0 + 20 * DAY)), (2, (T0 + 20 * DAY, T0 + 30 * DAY))]
    with pytest.raises(ValueError, match="block grid"):
        bars.blocks(spec(), T0 + 3 * DAY, T0 + 35 * DAY)
    with pytest.raises(ValueError, match="no whole block"):
        bars.blocks(spec(), T0, T0 + 5 * DAY)


# -- train slice, look-ahead ---------------------------------------------------------------------------------------------

class Learner(Spike):
    """Records what `fit` sees and picks the side that worked on the train slice."""
    seen = []  # class attribute on purpose: survives the copies the engine makes

    def fit(self, train, params):
        b = train.bars[A]
        Learner.seen.append((b.copy(), train.funding[A].copy()))
        self.memory = "lost"
        if b.empty:
            return None
        ahead = np.log(b["close"].shift(-6) / b["close"])[b["volume"] > 500].mean()
        return {"side": 1 if ahead > 0 else -1}

    def signals(self, data, params, state):
        assert not hasattr(self, "memory")  # nothing travels from fit to signals but the state
        return super().signals(data, state, None) if state else []


def test_the_train_slice_holds_no_test_bar_and_selects():
    Learner.seen.clear()
    sp = spec(hold_min=360, window_min=1440)  # purge 24 h (look-back 24 h - 1 min, hold 6 h)
    df, fund = market(days=60, seed=5, drift=-0.02)
    out = go(sp, Learner(), Store({A: df}, {A: fund}), (T0 + 20 * DAY, T0 + 30 * DAY))
    b, f = Learner.seen[0]
    limit = T0 + 20 * DAY - DAY
    assert b["open_time"].min() == T0 and b["open_time"].max() + H == limit  # last train bar closes at start - purge
    assert f["funding_time"].max() < limit
    assert out["metrics"]["fit"]["state"] == {"side": -1} and out["metrics"]["mean_net_bps_retail"] > 0
    assert out["metrics"]["train"]["to"] == limit.isoformat()
    # the test block cannot change the selection
    noisy = df.copy()
    late = noisy["open_time"] >= limit
    noisy.loc[late, ["open", "high", "low", "close"]] *= 3
    again = go(sp, Learner(), Store({A: noisy}, {A: fund}), (T0 + 20 * DAY, T0 + 30 * DAY))
    assert again["metrics"]["fit"] == out["metrics"]["fit"]
    first = go(sp, Learner(), Store({A: df}, {A: fund}), (T0, T0 + 10 * DAY))  # first block: nothing to train on
    assert Learner.seen[-1][0].empty and first["metrics"]["trades"] == 0
    rolling = {**sp, "walk_forward": {"test_days": 10, "train_days": 5}}
    go(rolling, Learner(), Store({A: df}, {A: fund}), (T0 + 20 * DAY, T0 + 30 * DAY))
    assert Learner.seen[-1][0]["open_time"].min() == limit - 5 * DAY


def test_perturbing_future_bars_never_changes_past_entries():
    df, fund = market(days=10, seed=7)
    costs = Costs({"r": {A: 5.0}}, 2.0, 1000.0, 6)
    data = BarData("1h", {A: df}, {A: fund})
    base, *_ = bars.simulate(data, Spike().signals(data, {"side": 1}, None), costs)
    rng = np.random.default_rng(0)
    for cut in (T0 + DAY, T0 + 4 * DAY + 5 * H, T0 + 8 * DAY):
        future = bars._perturb(data, cut, rng, 0.7)
        got, *_ = bars.simulate(future, Spike().signals(future, {"side": 1}, None), costs)
        a, b = (x[x["exit_t"] < cut].drop(columns="_sig") for x in (base, got))
        assert len(a) > 5
        pd.testing.assert_frame_equal(a, b)  # closed trades: identical in every column
        early = [x.loc[x["entry_t"] < cut, "entry_t"].tolist() for x in (base, got)]
        assert early[0] == early[1]  # and every entry before the cut is the same


class NextClose(Spike):
    def signals(self, data, params, state):
        b = data.bars[A]
        return [BarSignal(t, ((A, 1),), hold_bars=2) for t in b.loc[b["close"].shift(-1) > b["close"] * 1.002, "open_time"]]


class WholeSample(Spike):
    def signals(self, data, params, state):
        b = data.bars[A]
        return [BarSignal(t, ((A, 1),), hold_bars=2) for t in b.loc[b["close"] < b["close"].mean(), "open_time"]]


class LeakingStop(Spike):
    def signals(self, data, params, state):
        b = data.bars[A].set_index("open_time")
        low = b["low"][::-1].rolling(6, min_periods=1).min()[::-1]  # the low of the next bars
        return [replace(s, stop_px=float(low[s.bar]) * 0.999) for s in super().signals(data, params, state)]


class LeakingExit(Spike):
    def signals(self, data, params, state):
        b = data.bars[A]
        top = b["close"] > b["close"].shift(-1)  # leaves right before a fall
        return super().signals(data, params, state) + [BarExit(t, A) for t in b.loc[top, "open_time"]]


class FundingAtTheClose(Spike):
    def known_answer(self):
        return None

    def signals(self, data, params, state):
        f = data.funding[A]
        return [BarSignal(t - H, ((A, 1 if r > 0 else -1),), hold_bars=2) for t, r in zip(f["funding_time"], f["rate"], strict=True)]


@pytest.mark.parametrize("leak", [NextClose, WholeSample, LeakingStop, LeakingExit, FundingAtTheClose])
def test_a_leaking_setup_is_caught(leak):
    df, fund = market(days=20, seed=11)
    gate = go(spec(), leak(), Store({A: df}, {A: fund}), (T0 + 10 * DAY, T0 + 20 * DAY))["metrics"]["gate"]
    assert gate["causality"] == "failed" and "changed when later data" in gate["violation"]


def test_the_gate_of_a_causal_setup():
    df, fund = market(days=20, seed=11)
    win, store = (T0 + 10 * DAY, T0 + 20 * DAY), Store({A: df}, {A: fund})
    gate = go(spec(), Spike(), store, win)["metrics"]["gate"]
    assert gate["causality"] == "passed" and gate["known_answer"] == "passed" and gate["cuts"] >= 4 and len(gate["code"]) == 64

    class NoAnswer(Spike):
        def known_answer(self):
            return None

    class WrongAnswer(Spike):
        def known_answer(self):
            return replace(super().known_answer(), trades=({"net_bps": 990.0},))

    assert go(spec(), NoAnswer(), store, win)["metrics"]["gate"]["known_answer"] == "missing"
    assert go(spec(), WrongAnswer(), store, win)["metrics"]["gate"]["known_answer"].startswith("failed")
    silent = go(spec(), Fixed([]), store, win)["metrics"]
    assert silent["gate"]["causality"] == "untested" and silent["trades"] == 0


def test_engine_known_answer_notices_a_broken_engine(monkeypatch):
    assert bars.engine_known_answer.__wrapped__() == "passed"
    monkeypatch.setattr(bars, "_funding", lambda *a: [])
    assert bars.engine_known_answer.__wrapped__().startswith("failed")


# -- series, digest, baseline --------------------------------------------------------------------------------------------

@pytest.mark.parametrize(("interval", "hold_min"), [("1h", 1800), ("1d", 4 * 1440)])
def test_an_exit_after_the_window_is_counted(interval, hold_min):
    df, fund = market(days=30, seed=2, interval=interval)
    end = T0 + 10 * DAY
    step = pd.Timedelta(seconds=bars.STEP[interval])
    sig = BarSignal(end - 2 * step, ((A, 1),))  # in at the last bar of the window, out after it
    m = go(spec(interval=interval, hold_min=hold_min), Fixed([sig, replace(sig, bar=end - step)]), Store({A: df}, {A: fund}),
           (T0, end))["metrics"]
    assert m["trades"] == 1  # a fill at the window end belongs to the next block
    assert m["trades_exit_after_window"] == 1 and m["per_trade_exit"][0] > end.timestamp()
    in_window = 240 if interval == "1h" else 10
    assert len(m["per_period_net_bps"]) > in_window
    assert sum(m["per_period_net_bps"]) == pytest.approx(m["per_trade_net_bps"][0] * 1000 / 10000, abs=1e-3)
    assert any(m["per_period_net_bps"][in_window:])


def test_digest_and_config_hash_pin_data_and_code():
    df, fund = market(days=20, seed=4)
    win = (T0 + 10 * DAY, T0 + 20 * DAY)

    def full(d, f, hyp=Spike):
        return lab_run.execute(spec(), {"side": 1}, window=win, options={"hypothesis": hyp(), "loader": Store({A: d}, {A: f})})

    a, b = full(df, fund), full(df, fund)
    assert a["status"] == "ok", a["metrics"].get("error")
    assert (a["digest"], a["config_hash"]) == (b["digest"], b["config_hash"])
    assert a["metrics"]["code_blob"] and set(a) >= {"engine", "status", "metrics", "digest", "config_hash", "output_path"}
    old = df.copy()
    old.loc[old["open_time"] == T0 + DAY, "volume"] += 1  # one value of the train slice
    assert full(old, fund)["config_hash"] != a["config_hash"]
    rate = fund.copy()
    rate.loc[rate["funding_time"] == T0 + DAY, "rate"] += 1e-9
    assert full(df, rate)["config_hash"] != a["config_hash"]
    json.dumps(a["metrics"], allow_nan=False)
    registry.canonical_json(a["metrics"])


def test_random_entry_baseline_is_seeded_and_near_the_costs_on_noise():
    df, fund = market(days=20, seed=4)
    runs = [go(spec(), Spike(), Store({A: df}, {A: fund}), (T0 + 10 * DAY, T0 + 20 * DAY))["metrics"]["baseline_random"]
            for _ in range(2)]
    assert runs[0] == runs[1]
    assert -40 < runs[0]["mean_net_bps"] < 15  # 14 bps of costs, noise around it


def test_cached_loader_gives_the_same_run_and_loads_once():
    df, fund = market(days=30, seed=4)
    sp, store = spec(), Store({A: df}, {A: fund})
    span = bars.data_span(bars.plan(sp), T0 + 10 * DAY, T0 + 30 * DAY)
    kept = bars.Cached(*span, source=store)
    for s in (10, 20):
        win = (T0 + s * DAY, T0 + (s + 10) * DAY)
        assert go(sp, Spike(), kept, win)["digest"] == go(sp, Spike(), Store({A: df}, {A: fund}), win)["digest"]
    assert store.calls == 1


# -- run path ------------------------------------------------------------------------------------------------------------

def test_dispatch_and_dry_run_limit_in_bars(tmp_path):
    assert lab_run.resolve("bars") is bars.run
    sets = [{"side": 1}, {"side": -1}]
    assert lab_run.dry_run_sets(sets, "2026-01-01", "2026-01-03", spec()) == sets[:1]  # 48 bars of 1h
    with pytest.raises(registry.RegistryError, match="48 bars"):
        lab_run.dry_run_sets(sets, "2026-01-01", "2026-01-04", spec())
    assert lab_run.dry_run_sets(sets, "2026-01-01", "2026-02-01", spec(interval="1d", hold_min=1440)) == sets[:1]
    with pytest.raises(registry.RegistryError, match="dry run"):  # the other kinds keep their two hours
        lab_run.dry_run_sets(sets, "2026-01-01", "2026-01-03", {**spec(), "kind": "event"})
    assert lab_run.run_windows({"kind": "event"}, "a", "b", 3) == [(3, ("a", "b"))]


def _write_yaml(path, sp):
    path.write_text(yaml.safe_dump(sp, sort_keys=False), encoding="utf-8")
    return str(path)


def test_cli_runs_blocks_from_a_yaml_and_opens_the_data_only_to_run(tmp_path, monkeypatch, capsys):
    df, fund = market(days=30, seed=4)
    from lab.data import db as datadb  # noqa: PLC0415

    opened, rows = [], []
    monkeypatch.setattr(datadb, "connect", lambda *a, **k: opened.append(1) or "conn")
    monkeypatch.setattr(bars, "reader", lambda: Store({A: df}, {A: fund}))
    path = _write_yaml(tmp_path / "TB1.yaml", spec())
    hashes = {"hash": None}

    class Reg:
        def __enter__(self):
            return self

        def __exit__(self, *a):
            return False

        def cursor(self):
            return self

        def execute(self, *a):
            pass

        def fetchone(self):
            return (hashes["hash"],) if hashes["hash"] else None

    monkeypatch.setattr(registry, "connect", lambda *a: Reg())

    def write(s, p, out, *, window, fold):
        rows.append((fold, window, p, out))
        return len(rows)

    monkeypatch.setattr(lab_run, "db_writer", lambda reg: write)
    args = [path, "--module", "test_bars_engine_impl", "--from", "2026-01-01", "--to", "2026-01-25"]
    monkeypatch.setitem(sys.modules, "test_bars_engine_impl", types.SimpleNamespace(HYPOTHESIS=Spike()))
    assert lab_run.main(args) == 2 and not opened  # not registered: no data connection
    assert lab_run.main([*args[:-1], "2026-01-05", "--dry-run"]) == 2 and not opened  # too long for a dry run
    hashes["hash"] = registry.spec_hash(registry.load_spec(path))
    assert lab_run.main(args) == 0 and opened == [1]
    assert [(f, p["side"]) for f, _, p, _ in rows] == [(0, 1), (0, -1), (1, 1), (1, -1)]
    assert rows[2][1] == (T0 + 10 * DAY, T0 + 20 * DAY)
    assert "shorter than one test block" in capsys.readouterr().out
    n = len(rows)
    assert lab_run.main([*args[:-1], "2026-01-02", "--dry-run"]) == 0 and len(rows) == n
    out = capsys.readouterr().out
    assert "outcome hidden" in out and "trades" not in out


# -- scans ---------------------------------------------------------------------------------------------------------------

def scan_spec(coins=("A", "B", "C", "D")):
    n = len(coins) * (len(coins) - 1) // 2
    return registry._normalise({"id": "TS1", "version": 1, "family": "TEST-SCAN", "kind": "scan", "statement": "pairs",
                                "data_spec": {"venue": "binance_usdm", "instruments": list(coins)}, "objective": "none: a scan",
                                "exposure": {}, "grid": {"sets": 2 * n, "axes": {"pair": {"pairs_of": list(coins)},
                                                                                 "interval": {"values": ["1h", "1d"]}}}})


def scan_rows(sp, p=0.001):
    good = {"p": p, "q": p, "beta": 1.0, "half_life_bars": 5.0, "hurst": 0.4, "net_edge_bps": 20.0, "n_bars": 1000}
    return [(c, dict(good)) for c in lab_run.param_sets(sp)]


def test_scan_stores_every_declared_candidate_as_one_run():
    sp = scan_spec()
    sets = lab_run.param_sets(sp)
    assert len(sets) == 12 and sets[0] == {"pair": "A/B", "interval": "1h"} and sets[-1] == {"pair": "C/D", "interval": "1d"}
    rows, stored = scan_rows(sp), []
    rows[3] = (rows[3][0], {"error": "too few bars"})

    def write(s, p, out, *, window, fold):
        stored.append((registry.params_hash(p), out["status"], out["engine"]))
        return len(stored)

    outs = lab_run.record_scan(sp, rows, window=(T0, T0 + DAY), config_hash="c", write=write)
    assert len(stored) == len({h for h, *_ in stored}) == 12 and [o["run_id"] for o in outs] == list(range(1, 13))
    assert [s for _, s, _ in stored].count("failed") == 1 and {e for *_, e in stored} == {"scan"}
    n = len(stored)
    for broken in (rows[1:], rows + rows[:1], [*rows[1:], ({"pair": "X/Y", "interval": "1h"}, rows[0][1])],
                   [(rows[0][0], {"p": 0.1}), *rows[1:]]):
        with pytest.raises(registry.RegistryError):
            lab_run.record_scan(sp, broken, window=(T0, T0 + DAY), write=write)
    with pytest.raises(registry.RegistryError, match="kind `scan` only"):
        lab_run.record_scan({**sp, "kind": "bars"}, rows, window=(T0, T0 + DAY), write=write)
    with pytest.raises(registry.RegistryError, match="grid.sets"):
        lab_run.record_scan({**sp, "grid": {**sp["grid"], "sets": 12.5}}, rows, window=(T0, T0 + DAY), write=write)
    assert len(stored) == n  # nothing is written by a refused scan


def test_lab_run_refuses_a_scan(tmp_path, capsys):
    path = _write_yaml(tmp_path / "TS1.yaml", scan_spec())
    assert lab_run.main([path, "--from", "2026-01-01", "--to", "2026-01-02"]) == 2
    assert "lab scan" in capsys.readouterr().err


def test_setup_objects_are_copied():
    hyp = Fixed([])
    before = copy.deepcopy(vars(hyp))
    df, fund = market(days=10)
    go(spec(), hyp, Store({A: df}, {A: fund}), (T0, T0 + 10 * DAY))
    assert vars(hyp) == before


# -- worst and best open P&L (AL-08) -----------------------------------------------------------------------------------

def test_mae_and_mfe_of_a_buy_and_a_sell_come_from_high_and_low():
    """In at the open of bar 1 (100), out at the open of bar 4 (104): highest 110, lowest 95; bar 4 is not held."""
    rows = [FLAT, (100, 103, 98, 101), (101, 110, 99, 105), (105, 106, 95, 104), (104, 130, 80, 90)]
    for weight, worst, best in ((1, -500.0, 1000.0), (-1, -1000.0, 500.0)):
        tr, _ = one(rows, BarSignal(T0, ((A, weight),), hold_bars=3))
        assert (tr["mae_bps"], tr["mfe_bps"]) == pytest.approx((worst, best))


def test_the_exit_bar_counts_only_what_can_be_known_or_is_worse():
    # stop at 96 inside bar 2: nothing beyond the stop is held, and the high of that bar is not credited (it may come later)
    tr, _ = one([FLAT, (100, 103, 99, 101), (102, 120, 90, 95)], BarSignal(T0, ((A, 1),), stop_px=96.0))
    assert tr["exit_reason"] == "stop" and (tr["mae_bps"], tr["mfe_bps"]) == pytest.approx((-400.0, 300.0))
    # target at 108: never better than the target, and the low of that bar may have come first
    tr, _ = one([FLAT, (100, 103, 99, 101), (102, 120, 97, 110)], BarSignal(T0, ((A, 1),), target_px=108.0))
    assert tr["exit_reason"] == "target" and (tr["mae_bps"], tr["mfe_bps"]) == pytest.approx((-300.0, 800.0))


def test_open_pnl_is_measured_from_the_fill_so_slippage_shows():
    tr, _ = one([FLAT, FLAT, FLAT], BarSignal(T0, ((A, 1),), hold_bars=1), slip=10.0)
    assert (tr["mae_bps"], tr["mfe_bps"]) == pytest.approx((-0.1 / 100.1 * 1e4,) * 2)
