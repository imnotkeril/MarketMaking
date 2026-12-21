"""F4-16b: P2 / P3 fixes of the F4-15 review (docs/reviews/F4-review.md), each pinned by a test written before the fix.

R-17 OOS trades pooled by entry time, R-13 train trades cut by entry time (as the train hours), R-10 exact traded notional,
R-15 printed notional of the traded instruments only, R-07 code blob in the run + eval flags dirty / mixed code,
R-16 a pre-run spec update restarts `created_at`.
"""
import numpy as np
import pandas as pd
import pytest

from lab import eval as ev
from lab import registry
from lab import run as lab_run

from test_evaluate import DAY0, make_runs, spec


def _csv_run(tmp_path, rid, start, rows, name):
    """An event run whose trades CSV (the engine's output) carries entry times; rows = [(symbol, entry_t, net_bps, qty, px)]."""
    df = pd.DataFrame([{"symbol": s, "side": 1, "entry_t": t, "entry_px": px, "qty": q, "exit_t": t, "exit_px": px,
                        "net_bps": b, "exit_reason": "time"} for s, t, b, q, px in rows])
    p = tmp_path / f"{name}.csv"
    df.to_csv(p, index=False)
    return {"id": rid, "window_start": start, "window_end": start + pd.Timedelta(days=1), "output_path": str(p),
            "metrics": {"per_trade_net_bps": [r[2] for r in rows], "per_hour_net_bps": [0.0] * 24, "notional_usd": 1000.0,
                        "instruments": {"binance_usdm:AAA": {"trades": sum(r[0] == "AAA" for r in rows)},
                                        "binance_usdm:BBB": {"trades": sum(r[0] == "BBB" for r in rows)}}}}


# -- R-17 / R-13 / R-10 / R-15: trades carry their entry time and traded symbols ----------------------------------------

def test_r17_event_run_sorts_trades_by_entry_time_across_instruments(tmp_path):
    t = DAY0
    rows = [("AAA", t + pd.Timedelta(hours=5), 1.0, 1, 100), ("AAA", t + pd.Timedelta(hours=9), 3.0, 1, 100),
            ("BBB", t + pd.Timedelta(hours=2), 2.0, 1, 100), ("BBB", t + pd.Timedelta(hours=7), 4.0, 1, 100)]
    rd = ev.event_run_data(_csv_run(tmp_path, 1, t, rows, "a"), None)
    assert rd.trades.tolist() == [2.0, 1.0, 4.0, 3.0]
    assert np.all(np.diff(rd.trade_ts) >= 0)


def test_r17_oos_series_is_pooled_by_entry_time(tmp_path):
    """Two instruments' runs of one day: the pooled OOS series must be time ordered, not instrument by instrument."""
    sp = spec(sets=1)
    runs = make_runs(sp, [0.0], days=4, per_day=2)
    seen = {}

    def run_data(r):
        d = (ev._ts(r["window_start"]) - DAY0).days
        s = ev._ts(r["window_start"])
        ts = np.array([(s + pd.Timedelta(hours=h)).value for h in (10, 2)], dtype=np.int64)  # not sorted on purpose
        tr = np.array([d + 0.9, d + 0.1])
        seen[d] = tr
        order = np.argsort(ts, kind="mergesort")
        return ev.RunData(s, ev._ts(r["window_end"]), pd.Series(0.0, index=pd.date_range(s, periods=24, freq="h")),
                          tr[order], tr[order], trade_ts=ts[order])

    got = {}
    orig = ev.mean_ci

    def spy(x, seed):
        got.setdefault(seed, list(x))
        return orig(x, seed)

    ev.mean_ci = spy
    try:
        ev.evaluate(sp, runs, run_data=run_data, family_trials=1, parity="passed")
    finally:
        ev.mean_ci = orig
    series = next(iter(got.values()))
    assert series == sorted(series)  # days ascend, inside a day the early trade first


def test_r13_train_trades_are_cut_by_entry_time_like_the_train_hours():
    sp = spec(sets=2)
    runs = make_runs(sp, [0.0, 0.0], days=4, per_day=2)
    seen = []

    def run_data(r):
        s = ev._ts(r["window_start"])
        d = (s - DAY0).days
        ts = np.array([(s + pd.Timedelta(hours=h)).value for h in (3, 22)], dtype=np.int64)
        return ev.RunData(s, ev._ts(r["window_end"]), pd.Series(0.0, index=pd.date_range(s, periods=24, freq="h")),
                          np.array([d + 0.3, d + 0.8]), np.array([d + 0.3, d + 0.8]), trade_ts=ts)

    def spy(rule, train):
        seen.append([trs.copy() for _, _, trs in train])
        return None

    ev.evaluate(sp, runs, run_data=run_data, chooser=spy, parity="passed")
    # test day 2 (index in seen: fold 1): purge 1 h, train hours end at day 2 minus 1 h = 23:00 of day 1; the day-1 trade
    # at 22:00 entered before that and is train data (the old run-end rule dropped the whole of day 1)
    third = seen[1][0]
    assert 1.8 in [round(x, 6) for x in third]


def test_r10_event_traded_notional_is_the_sum_of_trade_notionals(tmp_path):
    t = DAY0
    rows = [("AAA", t + pd.Timedelta(hours=1), 1.0, 50.0, 200.0), ("BBB", t + pd.Timedelta(hours=2), 2.0, 10.0, 1000.0)]
    rd = ev.event_run_data(_csv_run(tmp_path, 1, t, rows, "n"), None)
    assert rd.traded_usd == pytest.approx(2 * (50 * 200 + 10 * 1000)) and rd.traded_exact is True
    assert rd.symbols == ("AAA", "BBB")


def test_r15_capacity_denominator_counts_traded_instruments_and_merges_overlaps():
    sp = spec(sets=1)
    runs = make_runs(sp, [0.0], days=4, per_day=10)
    seen = []

    def printed(windows):
        seen.append(windows)
        return 1.0

    m = ev.evaluate(sp, runs, family_trials=1, parity="passed", printed_usd=printed)
    assert m["capacity_share"] is not None
    w = seen[0][0]
    assert len(w) == 3 and tuple(w[2]) == ("BTCUSDT",)  # (start, end, traded symbols)


def test_r15_default_printed_usd_merges_overlapping_windows():
    day = ev.DAY
    got = ev.merge_windows([(DAY0, DAY0 + day, ("A",)), (DAY0 + pd.Timedelta(hours=12), DAY0 + day * 2, ("A", "B")),
                            (DAY0, DAY0 + day, ("A",))])
    assert got == {"A": [(DAY0, DAY0 + day * 2)], "B": [(DAY0 + pd.Timedelta(hours=12), DAY0 + day * 2)]}


# -- R-16 ----------------------------------------------------------------------------------------------------------------

class _Cur:
    def __init__(self, log):
        self.log = log

    def __enter__(self):
        return self

    def __exit__(self, *a):
        return False

    def execute(self, sql, args=None):
        self.log.append(sql)

    def fetchone(self):
        return ("oldhash",) if self.log and "SELECT spec_hash" in self.log[-1] else (False,)


class _Conn:
    def __init__(self):
        self.log = []

    def __enter__(self):
        return self

    def __exit__(self, *a):
        return False

    def cursor(self, **_):
        return _Cur(self.log)


def test_r16_pre_run_spec_update_restarts_created_at():
    c = _Conn()
    s = spec()
    assert registry.register(c, s) == "updated"
    upd = [q for q in c.log if q.startswith("UPDATE lab_hypotheses")][0]
    assert "created_at = now()" in upd


# -- R-07 ----------------------------------------------------------------------------------------------------------------

def test_r07_execute_puts_the_setup_code_blob_in_config_hash_and_metrics(monkeypatch):
    class Mod:
        pass

    def runner(spec, params, window, fold, conn, **o):
        return {"engine": "e", "status": "ok", "digest": "d", "config_hash": "cfg", "output_path": None, "metrics": {}}

    monkeypatch.setattr(lab_run, "resolve", lambda kind: runner)
    monkeypatch.setattr(lab_run, "code_blob", lambda hyp: "blob1")
    out = lab_run.execute({"kind": "event"}, {}, window=("a", "b"), options={"hypothesis": Mod()})
    assert out["metrics"]["code_blob"] == "blob1" and out["config_hash"] != "cfg"
    monkeypatch.setattr(lab_run, "code_blob", lambda hyp: "blob2")
    out2 = lab_run.execute({"kind": "event"}, {}, window=("a", "b"), options={"hypothesis": Mod()})
    assert out2["config_hash"] != out["config_hash"]


def test_r07_eval_flags_dirty_and_mixed_code_and_never_upgrades_to_evidence():
    sp = spec()
    runs = make_runs(sp, [0.0, 3.0, 0.0, 0.0], seed=1)
    ok = ev.evaluate(sp, runs, family_trials=4, parity="passed")
    assert ok["verdict"] == "evidence" and ok["code_ok"] is True
    for r in runs:
        r["build_commit"] = "abc-dirty" if r["id"] == 1 else "abc"
    m = ev.evaluate(sp, runs, family_trials=4, parity="passed")
    assert m["verdict"] == "no evidence" and any("dirty" in w for w in m["verdict_reasons"]) and m["code_ok"] is False
    for r in runs:
        r["build_commit"] = "abc"
        r["metrics"]["code_blob"] = "x" if r["id"] % 2 else "y"
    m = ev.evaluate(sp, runs, family_trials=4, parity="passed")
    assert m["verdict"] == "no evidence" and any("mixed" in w for w in m["verdict_reasons"])


# -- R-08: scratch runs are aux (counted as trials, never data) ----------------------------------------------------------

def test_r08_scratch_dsn_is_detected_from_the_environment(monkeypatch):
    monkeypatch.delenv("LAB_DSN", raising=False)
    assert registry.scratch_dsn() is False
    monkeypatch.setenv("LAB_DSN", "postgresql://scratch")
    assert registry.scratch_dsn() is True


def test_r08_aux_rows_keep_the_outcome_but_are_stored_as_aborted_with_a_marker():
    st, m = registry.as_aux("ok", {"trades": 7})
    assert st == "aborted" and m == {"trades": 7, "aux": "scratch", "aux_status": "ok"}  # counts as a trial, never data


def test_r08_db_writer_records_scratch_runs_as_aux(monkeypatch):
    seen = {}

    def fake(conn, hid, ver, params, **kw):
        seen.update(kw)
        return 1

    monkeypatch.setattr(registry, "record_run", fake)
    out = {"engine": "e", "status": "ok", "build_commit": "c", "config_hash": "h", "digest": "d", "metrics": {"trades": 3},
           "output_path": None}
    monkeypatch.setenv("LAB_DSN", "postgresql://scratch")
    lab_run.db_writer(None)({"id": "H", "version": 1}, {}, out, window=None, fold=None)
    assert seen["status"] == "aborted" and seen["metrics"]["aux"] == "scratch" and seen["metrics"]["aux_status"] == "ok"
    monkeypatch.delenv("LAB_DSN")
    lab_run.db_writer(None)({"id": "H", "version": 1}, {}, out, window=None, fold=None)
    assert seen["status"] == "ok" and "aux" not in seen["metrics"]
    lab_run.db_writer(None, aux=True)({"id": "H", "version": 1}, {}, out, window=None, fold=None)
    assert seen["status"] == "aborted"


def test_r08_eval_never_pools_aux_runs_even_when_stored_ok():
    sp = spec()
    runs = make_runs(sp, [0.0, 3.0, 0.0, 0.0], seed=1)
    base = ev.evaluate(sp, runs, family_trials=4, parity="passed")
    extra = make_runs(sp, [50.0, 50.0, 50.0, 50.0], seed=2, start_id=1000)
    for r in extra:
        r["metrics"]["aux"] = "scratch"
        r["params_hash"] = runs[0]["params_hash"]
    both = ev.evaluate(sp, runs + extra, family_trials=4, parity="passed")
    assert both["net_bps_retail"] == base["net_bps_retail"] and both["oos_trades"] == base["oos_trades"]
    assert both["runs_aux"] == len(extra) and base["runs_aux"] == 0
    aborted = [dict(r, status="aborted") for r in extra]
    assert ev.evaluate(sp, runs + aborted, family_trials=4, parity="passed")["oos_trades"] == base["oos_trades"]
