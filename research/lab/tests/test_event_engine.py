"""F4-04 event engine: known-answer trades on synthetic tapes, truncation, rule 1 / rule 2 fills, fees from the yaml, dispatch."""
import math

import numpy as np
import pandas as pd
import pytest
import yaml

from lab import run as lab_run
from lab.engine import event as ev
from lab.engine.event import Config, EventHypothesis, MarketData, Signal, simulate

T0 = pd.Timestamp("2026-12-10T12:00:00Z")
REPO_FEES = ev.FEES_DIR


def at(s):
    return T0 + pd.Timedelta(seconds=s)


def tape(rows):
    """rows: (seconds, px, qty, side)."""
    df = pd.DataFrame(rows, columns=["s", "px", "qty", "side"])
    df["ts"] = df["s"].map(at)
    df["ts_local"] = df["ts"]
    return df[["ts", "ts_local", "px", "qty", "side"]]


def books(spec, step=1.0):
    """spec: list of (from_s, to_s, bid, ask, size): one single... 3-level book every `step` seconds, 0.1 apart."""
    out = []
    for a, b, bid, ask, sz in spec:
        s = a
        while s < b:
            out.append({"ts": at(s), "ts_local": at(s), "bid_px": [bid, bid - 0.1, bid - 0.2], "bid_sz": [sz] * 3,
                        "ask_px": [ask, ask + 0.1, ask + 0.2], "ask_sz": [sz] * 3})
            s += step
    return pd.DataFrame(out)


def cfg(**kw):
    base = {"venue": "binance_usdm", "symbol": "BTCUSDT", "latency_ms": 50.0, "notional_usd": 100.0}
    base.update(kw)
    return Config(**base)


def yaml_tier(venue, tier):
    doc = yaml.safe_load((REPO_FEES / f"{venue}.yaml").read_text(encoding="utf-8"))
    return next(r for r in doc["tiers"] if r["id"] == tier)


# -- known answer: market long, rule 2 entry, stop gapped through ---------------------------------------------------------

def gap_data():
    tp = tape([
        (0.0, 100.0, 1, "sell"),
        (1.0, 100.15, 5, "buy"),   # decision print (first at or after the signal 0.5); the order arrives at 1.05
        (2.0, 100.2, 5, "buy"),
        (3.0, 100.0, 1, "sell"),
        (5.0, 99.9, 1, "sell"),
        (10.0, 98.0, 1, "sell"),   # gaps through the stop 99.5 -> trigger at 10.0
        (10.5, 97.95, 2, "sell"),  # first sell print after the exit order arrives (10.0 + 50 ms)
        (10.6, 97.9, 3, "sell"),
        (20.0, 98.0, 1, "buy"),
    ])
    bk = books([(-5, 10, 99.9, 100.1, 10), (10, 30, 97.9, 98.1, 10)])
    fund = pd.DataFrame({"funding_time": [at(6)], "rate": [0.0001]})
    return MarketData("binance_usdm", "BTCUSDT", tp, bk, fund)


def test_known_answer_stop_gapped_through():
    md = gap_data()
    sig = Signal(t=at(0.5), side=1, entry="market", stop_px=99.5, qty=1.0)
    tr, cnt = simulate(md, [sig], cfg())
    assert len(tr) == 1 and cnt["signals"] == 1
    t = tr.iloc[0]
    assert t["entry_t"] == at(1.05)  # stamped at arrival
    assert t["entry_px"] == pytest.approx(100.2)  # worse of book 100.1 and the buy prints from arrival (100.2)
    assert t["exit_reason"] == "stop"
    assert t["exit_t"] == at(10.05)
    # sell taker arriving 10.05: book bid 97.9 (book of t=10), sell prints 97.95 -> the worse (lower) = 97.9
    assert t["exit_px"] == pytest.approx(97.9)
    gross = (97.9 - 100.2) / 100.2 * 1e4
    assert t["gross_bps"] == pytest.approx(gross)
    _, tk = (float(yaml_tier("binance_usdm", "retail")["maker_bps"]), float(yaml_tier("binance_usdm", "retail")["taker_bps"]))
    fee = (100.2 + 97.9) * tk / 1e4 / 100.2 * 1e4
    assert t["fee_bps"] == pytest.approx(fee)
    assert t["funding_bps"] == pytest.approx(1.0)  # long pays 1 bp held across 6 s
    assert t["net_bps"] == pytest.approx(gross - fee - 1.0)
    # markout 5 s: mid of the book at 6.05 s = 100.0
    assert t["markout_5s_bps"] == pytest.approx((100.0 - 100.2) / 100.2 * 1e4)
    assert math.isnan(t["markout_300s_bps"])  # no book that late: no number, not a made-up one


def test_rule2_book_worse_than_prints_short_entry():
    tp = tape([(0, 100, 1, "buy"), (1.0, 99.95, 5, "sell"), (2, 99.9, 1, "sell"), (3, 99.0, 1, "sell"), (4, 99.1, 1, "sell")])
    bk = books([(-5, 10, 99.8, 100.2, 10)])  # bid 99.8 worse for a seller than the 99.95 prints
    md = MarketData("binance_usdm", "BTCUSDT", tp, bk)
    tr, _ = simulate(md, [Signal(t=at(0.5), side=-1, time_exit_s=1.5, qty=1.0)], cfg())
    assert tr.iloc[0]["entry_px"] == pytest.approx(99.8)
    assert tr.iloc[0]["exit_reason"] == "time"
    # time exit due 2.55 (1.05 + 1.5): triggered by the 3.0 print, arrives 3.05; no buy print: book ask
    assert tr.iloc[0]["exit_t"] == at(3.05) and tr.iloc[0]["exit_px"] == pytest.approx(100.2)


def test_order_arrives_latency_after_decision_print():
    tp = tape([(0.0, 100, 1, "buy"), (0.04, 100.1, 1, "buy"), (0.7, 100.3, 1, "buy"), (5, 100, 1, "sell")])
    md = MarketData("binance_usdm", "BTCUSDT", tp, books([(-5, 10, 99.9, 100.05, 10)]))
    tr, _ = simulate(md, [Signal(t=at(0.0), side=1, qty=1.0)], cfg())
    # decided on the 0.0 print, arrives 0.05: the 0.04 print is before arrival, the 0.7 one prices it
    assert tr.iloc[0]["entry_t"] == at(0.05)
    assert tr.iloc[0]["entry_px"] == pytest.approx(100.3)


def test_signal_while_busy_is_skipped():
    md = gap_data()
    sigs = [Signal(t=at(0.5), side=1, stop_px=99.5, qty=1.0), Signal(t=at(4.0), side=1, qty=1.0)]
    tr, cnt = simulate(md, sigs, cfg())
    assert len(tr) == 1 and cnt["skipped_busy"] == 1


# -- rule 1: passive fills ---------------------------------------------------------------------------------------------

def test_limit_touched_not_traded_through_stays_unfilled():
    tp = tape([(0, 100, 1, "buy"), (1, 99.7, 3, "sell"), (2, 99.5, 50, "sell"), (3, 99.5, 50, "sell"),
               (4, 99.6, 1, "buy"), (100, 99.8, 1, "buy")])
    md = MarketData("binance_usdm", "BTCUSDT", tp, books([(-5, 120, 99.4, 99.6, 10)]))
    sig = Signal(t=at(0.5), side=1, entry="limit", limit_px=99.5, target_px=100.5, order_life_s=60, qty=1.0)
    tr, cnt = simulate(md, [sig], cfg())
    assert tr.empty
    assert cnt["unfilled"] == 1 and cnt["limit_orders"] == 1
    assert cnt["touch_rule_changed"] == 1  # a touch rule would have filled it


def test_limit_fill_capped_by_printed_size_and_maker_fees():
    tp = tape([(0, 100, 1, "buy"), (1, 99.5, 9, "sell"), (2, 99.4, 0.3, "sell"),  # only 0.3 trades through
               (3, 99.6, 1, "buy"), (4, 100.5, 5, "buy"),  # touch of the target, no fill
               (5, 100.6, 5, "buy"), (6, 100.0, 1, "sell")])
    md = MarketData("binance_usdm", "BTCUSDT", tp, books([(-5, 20, 99.4, 99.6, 10)]))
    sig = Signal(t=at(0.5), side=1, entry="limit", limit_px=99.5, target_px=100.5, order_life_s=2.5, qty=1.0)
    tr, cnt = simulate(md, [sig], cfg(fee_tiers=("retail", "vip3")))
    t = tr.iloc[0]
    assert t["qty"] == pytest.approx(0.3) and t["qty_wanted"] == 1.0
    assert t["entry_t"] == at(2) and t["entry_px"] == 99.5
    assert t["exit_reason"] == "target" and t["exit_t"] == at(5) and t["exit_px"] == 100.5
    assert t["maker_entry"] and t["maker_exit_share"] == 1.0
    for tier, sfx in (("retail", ""), ("vip3", "_vip3")):
        mk = float(yaml_tier("binance_usdm", tier)["maker_bps"])
        fee = (99.5 + 100.5) * mk / 99.5
        assert t[f"fee_bps{sfx}"] == pytest.approx(fee)
        assert t[f"net_bps{sfx}"] == pytest.approx((100.5 - 99.5) / 99.5 * 1e4 - fee)


# -- fees match the yaml ------------------------------------------------------------------------------------------------

@pytest.mark.parametrize("venue", ["binance_usdm", "okx_swap", "binance_spot", "bybit_linear"])
def test_fees_match_yaml(venue):
    doc = yaml.safe_load((REPO_FEES / f"{venue}.yaml").read_text(encoding="utf-8"))
    for row in doc["tiers"]:
        for sym in ("BTCUSDT", "ADAUSDT"):
            grp = next((g for g, s in (doc.get("groups") or {}).items() if sym in s), "default")
            want = [float(v[grp] if grp in v else v["default"]) if isinstance(v, dict) else float(v)
                    for v in (row["maker_bps"], row["taker_bps"])]
            assert ev.fee_bps(venue, row["id"], sym) == tuple(want)


def test_fee_groups_resolved():
    assert ev.fee_bps("bybit_linear", "pro6", "BTCUSDT") == (0.0, 1.25)
    assert ev.fee_bps("bybit_linear", "pro6", "ADAUSDT") == (0.0, 1.5)
    with pytest.raises(KeyError):
        ev.fee_bps("binance_usdm", "nope", "BTCUSDT")


def test_settled_funding_takes_last_rate_before_settlement():
    rows = pd.DataFrame({"ts": [at(0), at(5), at(11)], "rate": [0.1, 0.2, 0.9],
                         "funding_time": [at(10), at(10), at(10)]})
    s = ev.settled_funding(rows)
    assert len(s) == 1 and s.iloc[0]["rate"] == 0.2


# -- truncating the future leaves past trades identical -----------------------------------------------------------------

class Momentum(EventHypothesis):
    """Every 5 min: side of the last 60 s move; stop / target 10 bps, time exit 120 s. Reads data before t only."""

    def signals(self, data, params):
        out = []
        if data.tape.empty:
            return out
        t = data.tape["ts"].iloc[0].ceil("5min")
        end = data.tape["ts"].iloc[-1]
        while t <= end:
            past = data.until(t).tape
            win = past[past["ts"] >= t - pd.Timedelta(seconds=60)]
            if len(win) > 1:
                side = 1 if win["px"].iloc[-1] >= win["px"].iloc[0] else -1
                px = win["px"].iloc[-1]
                k = params.get("bps", 10) / 1e4
                out.append(Signal(t=t, side=side, stop_px=px * (1 - side * k), target_px=px * (1 + side * k),
                                  time_exit_s=120, entry=params.get("entry", "market"),
                                  limit_px=px * (1 - side * 2e-4) if params.get("entry") == "limit" else None,
                                  order_life_s=60))
            t += pd.Timedelta(minutes=5)
        return out


def walk_data(hours=2, seed=7):
    rng = np.random.default_rng(seed)
    n = hours * 3600 * 2
    s = np.cumsum(rng.uniform(0.2, 0.8, n))
    s = s[s < hours * 3600]
    px = 100 * np.exp(np.cumsum(rng.normal(0, 2e-4, len(s))))
    side = np.where(rng.random(len(s)) < 0.5, "buy", "sell")
    qty = rng.exponential(0.5, len(s))
    tp = tape(list(zip(s, np.round(px, 4), qty, side, strict=True)))
    secs = np.arange(0, hours * 3600)
    mid = np.interp(secs, s, px)
    bk = pd.DataFrame({"ts": [at(x) for x in secs], "bid_px": [[m - 0.01, m - 0.02] for m in mid],
                       "bid_sz": [[2.0, 2.0]] * len(secs), "ask_px": [[m + 0.01, m + 0.02] for m in mid],
                       "ask_sz": [[2.0, 2.0]] * len(secs)})
    bk["ts_local"] = bk["ts"]
    fund = pd.DataFrame({"funding_time": [at(3600)], "rate": [0.0002]})
    return MarketData("binance_usdm", "BTCUSDT", tp, bk, fund)


@pytest.mark.parametrize("entry", ["market", "limit"])
def test_truncating_future_leaves_past_trades_identical(entry):
    md = walk_data()
    hyp = Momentum()
    full, _ = simulate(md, hyp.signals(md, {"entry": entry}), cfg())
    cut = at(3600 + 17)
    short_md = md.until(cut)
    part, _ = simulate(short_md, hyp.signals(short_md, {"entry": entry}), cfg())
    assert len(full) > 5
    done = full[(full["exit_t"] < cut) & (full["exit_reason"] != "end")]
    assert len(done) > 2
    got = part.iloc[:len(done)]
    mk = [c for c in full.columns if c.startswith("markout_")]
    pd.testing.assert_frame_equal(done.drop(columns=mk).reset_index(drop=True),
                                  got.drop(columns=mk).reset_index(drop=True))
    early = done["entry_t"] + pd.Timedelta(seconds=310) < cut  # markouts that need no data past the cut
    pd.testing.assert_frame_equal(done[early].reset_index(drop=True), got[early.to_numpy()].reset_index(drop=True))
    if len(part) > len(done):  # a trade open at the cut is closed at the last print and marked as such
        assert part.iloc[len(done):]["exit_reason"].isin(["end", "stop", "target", "time"]).all()
        assert (part.iloc[len(done):]["exit_t"] < cut).all()


def test_run_is_deterministic_and_has_hourly_returns():
    md = walk_data()
    spec = {"id": "HX", "version": 1, "kind": "event",
            "data_spec": {"venue": "binance_usdm", "instruments": ["BTCUSDT"]},
            "engine": {"latency_ms": {"value": 50}, "notional_usd": {"value": 100}, "deposit_usd": 100,
                       "fees": {"verdict_tier": "retail", "beside": ["vip3"]}}}
    window = (at(0), at(7200))
    a = ev.run(spec, {"bps": 10}, window=window, hypothesis=Momentum(), data={("binance_usdm", "BTCUSDT"): md})
    b = ev.run(spec, {"bps": 10}, window=window, hypothesis=Momentum(), data={("binance_usdm", "BTCUSDT"): md})
    assert a["status"] == "ok" and a["digest"] == b["digest"] and a["config_hash"] == b["config_hash"]
    m = a["metrics"]
    assert len(m["per_hour_net_bps"]) == 2
    assert len(m["per_trade_net_bps"]) == m["trades"] > 0
    inst = m["instruments"]["binance_usdm:BTCUSDT"]
    assert inst["fee_tiers"] == ["retail", "vip3"]
    assert inst["mean_net_bps_vip3"] > inst["mean_net_bps_retail"]
    assert sum(m["per_hour_net_bps"]) == pytest.approx(sum(m["per_trade_net_bps"]), rel=0.05)  # entry vs 100 notional
    assert inst["study_successes"] <= inst["study_triggers"]


def test_event_study_success_subset_of_trigger():
    idx = pd.RangeIndex(4)
    trig = pd.Series([True, False, True, True], index=idx)
    assert ev.event_study(trig, pd.Series([True, False, False, True], index=idx))["hit_rate"] == pytest.approx(2 / 3)
    with pytest.raises(ValueError):
        ev.event_study(trig, pd.Series([False, True, False, False], index=idx))


# -- lab.run dispatch ---------------------------------------------------------------------------------------------------

def test_param_sets_first_axis_slowest():
    spec = {"grid": {"axes": {"a": {"values": [1, 2]}, "b": {"values": ["x", "y", "z"]}}}}
    sets = lab_run.param_sets(spec)
    assert len(sets) == 6 and sets[0] == {"a": 1, "b": "x"} and sets[3] == {"a": 2, "b": "x"}


def test_dispatch_writes_one_row_per_run_and_stores_failures(monkeypatch):
    md = walk_data(hours=1)
    spec = {"id": "HX", "version": 1, "kind": "event",
            "data_spec": {"venue": "binance_usdm", "instruments": ["BTCUSDT"]}, "engine": {}}
    rows = []

    def write(spec, params, out, *, window, fold):
        rows.append((spec["id"], params, out["status"], out["digest"], fold, window))
        return len(rows)

    opts = {"hypothesis": Momentum(), "data": {("binance_usdm", "BTCUSDT"): md}}
    out = lab_run.execute(spec, {"bps": 10}, window=(at(0), at(3600)), fold=0, write=write, options=opts)
    assert out["status"] == "ok" and out["run_id"] == 1 and out["engine"] == "event"
    monkeypatch.setitem(lab_run.RUNNERS, "boom", "math:sqrt")
    bad = lab_run.execute({**spec, "kind": "boom"}, {"bps": 10}, window=(at(0), at(3600)), fold=1, write=write)
    assert bad["status"] == "failed" and "TypeError" in bad["metrics"]["error"]
    assert [r[2] for r in rows] == ["ok", "failed"]
    with pytest.raises(Exception, match="no runner"):
        lab_run.execute({**spec, "kind": "nope"}, {}, window=(at(0), at(1)))


def test_lab_runs_row_on_scratch_db(db):
    """Needs LAB_TEST_DSN (scratch TimescaleDB); skipped otherwise."""
    from lab import registry  # noqa: PLC0415

    spec = {"id": "HT_EV", "version": 1, "family": "TEST", "statement": "event engine test", "kind": "event",
            "data_spec": {"venue": "binance_usdm", "instruments": ["BTCUSDT"]}, "grid": {"axes": {"bps": {"values": [10]}}},
            "objective": "none", "exposure": {}, "engine": {}}
    registry.register(db, spec)
    md = walk_data(hours=1)
    opts = {"hypothesis": Momentum(), "data": {("binance_usdm", "BTCUSDT"): md}}

    def write(spec, params, out, *, window, fold):  # same as db_writer, with the test engine name the fixture expects
        return registry.record_run(db, spec["id"], spec["version"], params, engine="test", status=out["status"],
                                   fold=fold, window=window, digest=out["digest"], metrics=out["metrics"])

    out = lab_run.execute(spec, {"bps": 10}, window=(at(0), at(3600)), fold=0, write=write, options=opts)
    with db.cursor() as cur:
        cur.execute("SELECT status, digest, metrics->'trades' FROM lab_runs WHERE id = %s", (out["run_id"],))
        status, dig, n = cur.fetchone()
    assert status == "ok" and dig == out["digest"] and n == out["metrics"]["trades"]


# -- F4-13b: decision at the bar-closing print, order arrives `latency` later, never better than the book there ------------

def _close_print_data():
    df = tape([
        (59.9, 100.0, 1, "buy"),
        (61.0, 100.0, 1, "sell"),   # exchange 61.0 closes the bar ending at 60; recorded late below
        (61.2, 100.5, 1, "buy"),
    ])
    df.loc[1, "ts_local"] = at(61.3)
    df.loc[2, "ts_local"] = at(61.25)  # arrives first but its exchange time 61.2 also closes the bar
    df = df.sort_values("ts_local", kind="stable").reset_index(drop=True)
    bk = books([(0, 61.3, 99.9, 100.1, 10), (61.3, 70, 100.4, 100.6, 10)], step=0.1)
    return MarketData("binance_usdm", "BTCUSDT", df, bk)


def test_exchange_clock_signal_decides_at_closing_print_and_fills_at_arrival():
    md = _close_print_data()
    sig = Signal(t=at(60), side=1, entry="market", time_exit_s=1.0, qty=1.0, clock="ts")
    tr, _ = simulate(md, [sig], cfg(), fees={"retail": (0.0, 0.0)})
    # decision print = first in recorded order with exchange ts >= 60: the one recorded at 61.25 -> arrival 61.30
    assert tr.iloc[0]["entry_t"] == at(61.30)
    # book at arrival = the last one strictly before 61.30 (ask 100.1); the buy print 100.5 is not at / after arrival
    assert tr.iloc[0]["entry_px"] >= 100.1


def test_taker_price_never_better_than_book_at_arrival():
    df = tape([(0.0, 100.0, 1, "sell"), (1.0, 99.0, 5, "buy"), (3.0, 99.0, 1, "sell")])
    bk = books([(0, 10, 99.9, 100.1, 10)])
    md = MarketData("binance_usdm", "BTCUSDT", df, bk)
    tr, _ = simulate(md, [Signal(t=at(0.5), side=1, entry="market", time_exit_s=1.0, qty=1.0)], cfg(),
                     fees={"retail": (0.0, 0.0)})
    assert tr.iloc[0]["entry_px"] >= 100.1
    assert tr.iloc[0]["entry_t"] == at(1.0) + pd.Timedelta(milliseconds=50)


def test_r14_exit_exactly_at_funding_time_still_pays():
    # the venue charges the position open at the funding timestamp; an exit stamped at that instant held it
    ft = int(at(10).value)
    tr = {"side": 1, "entry_px": 100.0, "qty": 1.0, "_fills": [(int(at(0).value), 1.0, 100.0, False)],
          "_exits": [(ft, 1.0, 100.0, False)]}
    ev._costs(tr, {"retail": (0.0, 0.0)}, np.array([ft]), np.array([0.0001]))
    assert tr["funding_bps"] == pytest.approx(1.0)
    tr = {"side": 1, "entry_px": 100.0, "qty": 1.0, "_fills": [(int(at(0).value), 1.0, 100.0, False)],
          "_exits": [(ft - 1, 1.0, 100.0, False)]}
    ev._costs(tr, {"retail": (0.0, 0.0)}, np.array([ft]), np.array([0.0001]))
    assert tr["funding_bps"] == 0.0


def test_r11_hourly_returns_are_in_bps_of_a_fixed_deposit():
    spec = {"id": "HX", "version": 1, "kind": "event", "data_spec": {"venue": "binance_usdm", "instruments": ["BTCUSDT"]},
            "engine": {"notional_usd": {"value": 100}}}
    cfg_ = ev.config_from_spec(spec, "binance_usdm", "BTCUSDT", {})
    assert cfg_.deposit_usd == 16_000.0 and cfg_.notional_usd == 100.0
    spec["engine"]["deposit_usd"] = 500
    assert ev.config_from_spec(spec, "binance_usdm", "BTCUSDT", {}).deposit_usd == 500.0
    h = ev.hourly(pd.DataFrame({"exit_t": [at(10)], "net_usd": [8.0]}), at(0), at(3600), notional=16_000.0)
    assert h.iloc[0] == pytest.approx(5.0)


def test_r06_trade_open_across_a_recording_hole_is_closed_at_the_first_print_after_it():
    md = gap_data()  # prints at 0 1 2 3 5 10 10.5 10.6 20 s; the feed is down from 5 s to 10 s
    sig = Signal(t=at(0.5), side=1, entry="market", qty=1.0, hole_exit_ms=int(at(10).value // 1_000_000))
    tr, _ = simulate(md, [sig], cfg())
    t = tr.iloc[0]
    assert t["exit_reason"] == "hole" and t["exit_t"] == at(10.05)
    # without the hole info the trade just rides on (no stop / target / time exit here) until the data ends
    tr, _ = simulate(md, [Signal(t=at(0.5), side=1, entry="market", qty=1.0)], cfg())
    assert tr.iloc[0]["exit_reason"] == "end"


def test_r12_no_impulse_rule_is_resolved_by_the_engine():
    md = gap_data()  # long arrives at 1.05, first print at the fill is 100.2 (reference); nothing above it within 5 s
    weak = Signal(t=at(0.5), side=1, entry="market", qty=1.0, impulse_s=5.0, impulse_min=0.1)
    tr, _ = simulate(md, [weak], cfg())
    assert tr.iloc[0]["exit_reason"] == "no_impulse" and tr.iloc[0]["exit_t"] == at(10.05)  # first print past fill + 5 s
    ok = Signal(t=at(0.5), side=1, entry="market", qty=1.0, impulse_s=5.0, impulse_min=0.0)  # a zero move is enough
    tr, _ = simulate(md, [ok], cfg())
    assert tr.iloc[0]["exit_reason"] == "end"
    short = Signal(t=at(0.5), side=-1, entry="market", qty=1.0, impulse_s=5.0, impulse_min=0.2)  # 100.2 -> 99.9 = 0.3 down
    tr, _ = simulate(md, [short], cfg())
    assert tr.iloc[0]["exit_reason"] == "end"


# -- worst and best open P&L (AL-08) -----------------------------------------------------------------------------------

def _excursion_market(side):
    first = "buy" if side > 0 else "sell"
    return MarketData("binance_usdm", "BTCUSDT",
                      tape([(1, 100, 1, first), (2, 100, 1000, first), (10, 97, 1, "sell"), (20, 106, 1, "buy"),
                            (101, 102, 1, "buy"), (102, 102, 1000, "sell" if side > 0 else "buy"), (200, 150, 1, "buy")]),
                      books([(0, 100, 100.0, 100.0, 50.0), (100, 210, 102.0, 102.0, 50.0)]))


@pytest.mark.parametrize(("side", "worst", "best"), [(1, -300.0, 600.0), (-1, -600.0, 300.0)])
def test_mae_and_mfe_of_a_taker_trade_by_hand(side, worst, best):
    # in at 100, held 100 s over prints between 97 and 106, out near 102; the 150 print comes after the exit
    tr, _ = simulate(_excursion_market(side), [Signal(at(0.5), side, time_exit_s=100)], cfg())
    row = tr.iloc[0]
    assert row["entry_px"] == pytest.approx(100.0) and row["exit_reason"] == "time"
    assert (row["mae_bps"], row["mfe_bps"]) == pytest.approx((worst, best))


def test_the_run_metrics_hold_the_excursions_and_their_distribution():
    class Once(EventHypothesis):
        def signals(self, data, params):
            return [Signal(at(0.5), 1, time_exit_s=100)]

    spec = {"id": "T", "data_spec": {"venue": "binance_usdm", "instruments": ["BTCUSDT"]}}
    out = ev.run(spec, {}, window=(T0, T0 + pd.Timedelta(hours=1)), hypothesis=Once(),
                 data={("binance_usdm", "BTCUSDT"): _excursion_market(1)})
    m = out["metrics"]
    assert m["per_trade_mae_bps"] == pytest.approx([-300.0]) and m["per_trade_mfe_bps"] == pytest.approx([600.0])
    assert m["mae_bps"]["n"] == 1 and m["mae_bps"]["p50"] == pytest.approx(-300.0) and m["mfe_bps"]["max"] == pytest.approx(600.0)
    assert m["instruments"]["binance_usdm:BTCUSDT"]["mfe_bps"]["mean"] == pytest.approx(600.0)


def _after_fill(rows, sig, ask=100.0, qty_at_fill=1000):
    """Prints `rows` (seconds, px[, qty]) after a taker fill at 2 s on a print of 100; the book stays at 100 / `ask`."""
    s = sig.side
    first, against = ("buy", "sell") if s > 0 else ("sell", "buy")
    prints = [(1, 100, 1, first), (2, 100, qty_at_fill, first)]
    prints += [(r[0], r[1], r[2] if len(r) > 2 else 1, against) for r in rows]
    bid, ask = (100.0, ask) if s > 0 else (200.0 - ask, 100.0)
    md = MarketData("binance_usdm", "BTCUSDT", tape(prints), books([(0, 210, bid, ask, 50.0)]))
    tr, _ = simulate(md, [sig], cfg())
    return tr.iloc[0]


@pytest.mark.parametrize("side", [1, -1])
def test_the_print_that_fills_the_target_is_not_credited_beyond_it(side):
    target, beyond, dip = (101.0, 103.0, 99.0) if side > 0 else (99.0, 97.0, 101.0)
    row = _after_fill([(10, dip), (20, beyond, 10)], Signal(at(0.5), side, target_px=target, qty=1.0))
    assert row["exit_reason"] == "target"
    assert (row["mae_bps"], row["mfe_bps"]) == pytest.approx((-100.0, 100.0))


def test_a_print_beyond_the_target_counts_while_part_of_the_position_is_still_open():
    row = _after_fill([(10, 103.0, 1), (20, 101.5, 5)], Signal(at(0.5), 1, target_px=101.0, qty=2.0))
    assert row["exit_reason"] == "target" and row["mfe_bps"] == pytest.approx(300.0)


def test_prints_seen_while_flat_between_two_entry_fills_are_not_held():
    # 1 of 2 filled, the target takes it (flat, the entry order still rests), the second unit fills, the target takes that too
    md = MarketData("binance_usdm", "BTCUSDT",
                    tape([(1, 100.5, 1, "buy"), (2, 99.9, 1, "sell"), (3, 102, 5, "buy"), (4, 103, 1, "buy"),
                          (5, 99, 1, "sell"), (6, 101.5, 5, "buy")]), books([(0, 10, 99.9, 100.1, 50.0)]))
    tr, _ = simulate(md, [Signal(at(0.5), 1, entry="limit", limit_px=100.0, target_px=101.0, qty=2.0)], cfg())
    row = tr.iloc[0]
    assert row["exit_reason"] == "target" and row["qty"] == pytest.approx(2.0)
    assert (row["mae_bps"], row["mfe_bps"]) == pytest.approx((-100.0, 100.0))


@pytest.mark.parametrize("side", [1, -1])
def test_a_trade_that_never_goes_against_or_never_in_favour(side):
    up, far = (101.0, 104.0) if side > 0 else (99.0, 96.0)
    down, low = (99.0, 96.0) if side > 0 else (101.0, 104.0)
    good = _after_fill([(10, up), (20, far)], Signal(at(0.5), side, qty=1.0))
    assert good["exit_reason"] == "end" and (good["mae_bps"], good["mfe_bps"]) == pytest.approx((0.0, 400.0))
    bad = _after_fill([(10, down), (20, low)], Signal(at(0.5), side, qty=1.0))
    assert (bad["mae_bps"], bad["mfe_bps"]) == pytest.approx((-400.0, 0.0))


def test_a_one_print_trade_has_one_price_and_no_zero_is_added():
    # filled from the book at 100.2 on the only print at 100 and marked there: never in favour, mfe below zero as in `bars`
    row = _after_fill([], Signal(at(0.5), 1, qty=1.0), ask=100.2, qty_at_fill=1)
    assert row["entry_px"] == pytest.approx(100.2) and row["exit_reason"] == "end"
    assert (row["mae_bps"], row["mfe_bps"]) == pytest.approx((-0.2 / 100.2 * 1e4,) * 2)


def test_mae_is_never_positive_as_in_bars():
    # filled from the book at 100.2, every print after it higher: nothing ever went against the trade
    md = MarketData("binance_usdm", "BTCUSDT", tape([(1, 100, 1, "buy"), (2, 101, 1, "sell"), (10, 102, 1, "sell")]),
                    books([(0, 20, 100.0, 100.2, 50.0)]))
    tr, _ = simulate(md, [Signal(at(0.5), 1, qty=1.0)], cfg())
    row = tr.iloc[0]
    assert row["entry_px"] == pytest.approx(100.2)
    assert (row["mae_bps"], row["mfe_bps"]) == pytest.approx((0.0, 1.8 / 100.2 * 1e4))


def test_a_gap_through_the_stop_counts_the_exit_fill():
    # in at 100.2; prints go down to the trigger 98.0, the fill is 97.9; nothing above the entry was ever seen
    tr, _ = simulate(gap_data(), [Signal(at(0.5), 1, stop_px=99.5, qty=1.0)], cfg())
    row = tr.iloc[0]
    assert row["exit_reason"] == "stop" and row["exit_px"] == pytest.approx(97.9)
    assert (row["mae_bps"], row["mfe_bps"]) == pytest.approx(((97.9 - 100.2) / 100.2 * 1e4, 0.0))


def test_a_partly_filled_entry_is_held_from_its_first_fill():
    # 2 of 3 units, both at the limit 100; open at the end of the data
    md = MarketData("binance_usdm", "BTCUSDT",
                    tape([(1, 100.5, 1, "buy"), (2, 99.9, 1, "sell"), (3, 102, 1, "buy"), (4, 99, 1, "sell"),
                          (5, 101, 1, "buy")]), books([(0, 10, 99.9, 100.1, 50.0)]))
    tr, _ = simulate(md, [Signal(at(0.5), 1, entry="limit", limit_px=100.0, qty=3.0)], cfg())
    row = tr.iloc[0]
    assert row["exit_reason"] == "end" and row["qty"] == pytest.approx(2.0)
    assert (row["mae_bps"], row["mfe_bps"]) == pytest.approx((-100.0, 200.0))


def test_an_entry_over_several_prints_is_measured_from_its_average():
    # 1 unit at 100 and 1 at 101, entry 100.5: the first print is adverse by 50 cents, the last one as good
    md = MarketData("binance_usdm", "BTCUSDT", tape([(1, 100, 1, "buy"), (1.5, 100, 1, "buy"), (2, 101, 1, "buy")]),
                    books([(0, 10, 99.9, 100.0, 50.0)]))
    tr, _ = simulate(md, [Signal(at(0.5), 1, qty=2.0)], cfg())
    row = tr.iloc[0]
    assert row["entry_px"] == pytest.approx(100.5)
    assert (row["mae_bps"], row["mfe_bps"]) == pytest.approx((-0.5 / 100.5 * 1e4, 0.5 / 100.5 * 1e4))
