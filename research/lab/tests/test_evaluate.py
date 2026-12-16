"""F4-06 evaluation: `lab.eval` (walk-forward, statistics, verdict) and `lab.board`.

Check (plan): a synthetic edge is found, pure noise gets `no evidence` in >= 95 % of seeds, a test-fold row never reaches
parameter choice, adding trials lowers DSR, eval twice = same numbers. Database tests need `LAB_TEST_DSN` (scratch TSDB).
"""
import json

import numpy as np
import pandas as pd
import pytest

from lab import board, registry
from lab import eval as ev
from lab.run import param_sets
from conftest import TEST_ENGINE

DAY0 = pd.Timestamp("2026-12-01", tz="UTC")


def spec(sets=4, objective="On the train part of each fold, pick the set with the largest t-statistic of per-trade net bps"
         " at the retail tier (mean / standard deviation x sqrt(trades)), among sets with >= 10 train trades; ties go to"
         " the lower set index.", kind="event", hid="T01"):
    s = {"id": hid, "version": 1, "family": f"TEST-{hid}", "kind": kind, "statement": "test\nsynthetic",
         "data_spec": {"venue": "binance_usdm", "instruments": ["BTCUSDT"]},
         "grid": {"sets": sets, "axes": {"k": {"values": list(range(1, sets + 1))}}},
         "objective": objective, "exposure": {}, "horizon": {"max_hold_min": 60, "feature_window_min": 30},
         "engine": {"fees": {"verdict_tier": "retail", "beside": ["vip3"]}}}
    return registry._normalise(s)


def make_runs(sp, means, *, days=10, per_day=40, sd=10.0, seed=0, start_id=1):
    """One event-shaped `ok` run per (set, UTC day): trades ~ N(mean of the set, sd), hours = trades summed by hour."""
    rng = np.random.default_rng(seed)
    runs, rid = [], start_id
    for d in range(days):
        s = DAY0 + pd.Timedelta(days=d)
        for i, p in enumerate(param_sets(sp)):
            tr = rng.normal(means[i], sd, per_day)
            hrs = np.bincount(rng.integers(0, 24, per_day), weights=tr, minlength=24)
            runs.append({"id": rid, "params_hash": registry.params_hash(p), "params": p, "fold": d,
                         "window_start": s, "window_end": s + pd.Timedelta(days=1), "status": "ok", "engine": TEST_ENGINE,
                         "output_path": None, "created_at": s,
                         "metrics": {"trades": per_day, "per_trade_net_bps": tr.round(6).tolist(),
                                     "per_hour_net_bps": hrs.round(6).tolist(), "notional_usd": 1000.0,
                                     "instruments": {"binance_usdm:BTCUSDT": {
                                         "trades": per_day, "mean_net_bps_retail": float(tr.mean()),
                                         "mean_net_bps_vip3": float(tr.mean()) + 2.0}}}})
            rid += 1
    return runs


# -- the plan's check -------------------------------------------------------------------------------------------------

def test_synthetic_edge_is_found():
    sp = spec()
    runs = make_runs(sp, [0.0, 3.0, 0.0, 0.0], seed=1)
    m = ev.evaluate(sp, runs, family_trials=4, parity="passed", created_at=DAY0 + pd.Timedelta(days=7))
    assert m["verdict"] == "evidence", m["verdict_reasons"]
    assert m["oos_trades"] >= 30 and m["net_bps_retail_ci"][0] > 0
    assert m["dsr"] >= 0.95 and m["pbo"] <= 0.2 and m["bh_q"] <= 0.10
    assert {f["chosen"] for f in m["folds"] if f["chosen"] is not None} == {1}
    assert m["net_bps_chosen"] == pytest.approx(m["net_bps_retail"] + 2.0)  # vip3 beside, same trades
    assert m["forward_trades"] == 3 * 40 and m["forward_since"].startswith("2026-12-08")
    assert m["oos_equity"][-1]["net_bps"] == pytest.approx(sum(m["oos_equity"][i]["net_bps"] - (
        m["oos_equity"][i - 1]["net_bps"] if i else 0) for i in range(len(m["oos_equity"]))))
    assert m["mde_bps"] is not None and 0 < m["mde_bps"] < m["net_bps_retail"]


def test_pure_noise_gets_no_evidence_in_95_percent_of_seeds():
    sp = spec()
    out = []
    for seed in range(300):  # 2.5 % of noise lands below a 95 % CI by design ("negative"), ~1 % more from block under-coverage
        runs = make_runs(sp, [0.0, 0.0, 0.0, 0.0], days=6, per_day=20, seed=1000 + seed)
        out.append(ev.evaluate(sp, runs, family_trials=4, parity="passed")["verdict"])
    share = out.count("no evidence") / len(out)
    assert share >= 0.95, (share, {v: out.count(v) for v in set(out)})


def test_test_fold_rows_never_reach_parameter_choice():
    """Hours and trades carry the number of their day; the chooser must only ever see days before its test day."""
    sp = spec()
    seen = []

    def run_data(r):
        d = (ev._ts(r["window_start"]) - DAY0).days
        h = pd.Series(float(d), index=pd.date_range(ev._ts(r["window_start"]), periods=24, freq="h"))
        t = np.full(12, float(d))
        return ev.RunData(ev._ts(r["window_start"]), ev._ts(r["window_end"]), h, t, t)

    def spy(rule, train):
        seen.append([(idx, hrs.copy(), trs.copy()) for idx, hrs, trs in train])
        return ev.choose(rule, train)

    m = ev.evaluate(sp, make_runs(sp, [0, 0, 0, 0], days=8), run_data=run_data, chooser=spy, parity="passed")
    assert len(seen) == len(m["folds"]) == 7
    for f, train in zip(m["folds"], seen, strict=True):
        test_day = (pd.Timestamp(f["test_from"]) - DAY0).days
        for _, hrs, trs in train:
            assert len(hrs) and hrs.max() < test_day  # purge 1 h: the last train hour is the day before, minus 1 h
            assert len(hrs) == test_day * 24 - 1
            assert not len(trs) or trs.max() < test_day - 0.5  # the day before the test ends inside the purge


def test_adding_trials_lowers_dsr():
    sp = spec()
    runs = make_runs(sp, [0.0, 1.5, 0.0, 0.0], seed=3)
    few = ev.evaluate(sp, runs, family_trials=4, parity="passed")
    many = ev.evaluate(sp, runs, family_trials=400, parity="passed")
    assert many["dsr"] < few["dsr"]
    rng = np.random.default_rng(0)
    x = rng.normal(0.1, 1, 500)
    vals = [ev.dsr(x, n, [0.0, 0.05, -0.05])[0] for n in (1, 2, 10, 100, 1000)]
    assert all(a > b for a, b in zip(vals, vals[1:], strict=False))


def test_eval_twice_gives_the_same_numbers():
    sp = spec()
    runs = make_runs(sp, [0.0, 1.0, 0.5, 0.0], seed=4)
    a = ev.evaluate(sp, runs, family_trials=4, parity="pending")
    b = ev.evaluate(sp, list(reversed(runs)), family_trials=4, parity="pending")
    assert json.dumps(a, sort_keys=True) == json.dumps(b, sort_keys=True)


# -- rules and pieces ---------------------------------------------------------------------------------------------------

def test_verdict_rule_known_answers():
    good = {"ci_lo": 0.5, "ci_hi": 3.0, "dsr": 0.97, "pbo": 0.1, "q": 0.05, "oos_trades": 30, "kind": "event",
            "parity": "passed", "repriced": None}
    assert ev.verdict(good) == ("evidence", [])
    for k, v in (("ci_lo", 0.0), ("dsr", 0.94), ("pbo", 0.21), ("q", 0.11), ("oos_trades", 29), ("parity", "pending")):
        assert ev.verdict({**good, k: v})[0] == "no evidence", k
    assert ev.verdict({**good, "pbo": None})[0] == "evidence"  # no grid tried
    assert ev.verdict({**good, "kind": "plugin", "repriced": False})[0] == "no evidence"
    assert ev.verdict({**good, "kind": "plugin", "repriced": True, "parity": None})[0] == "evidence"
    assert ev.verdict({**good, "ci_lo": -3.0, "ci_hi": -0.1})[0] == "negative"


def test_too_few_trades_fold_is_skipped_and_failed_runs_are_not_data():
    sp = spec()
    runs = make_runs(sp, [0.0, 0.0, 0.0, 0.0], days=4, per_day=3)
    runs.append({**runs[0], "id": 999, "status": "failed", "metrics": {"error": "x"}})
    m = ev.evaluate(sp, runs, family_trials=4, parity="passed")
    assert m["folds"][0]["chosen"] is None and "skipped" in m["folds"][0]  # 3 train trades < 10
    assert m["runs_total"] == len(runs) and m["runs_used"] == len(runs) - 1
    assert m["verdict"] == "no evidence"


def test_multi_day_runs_are_ignored_and_objective_parsing():
    sp = spec()
    runs = make_runs(sp, [0, 0, 0, 0], days=3)
    runs.append({**runs[0], "id": 500, "window_end": DAY0 + pd.Timedelta(days=2)})
    m = ev.evaluate(sp, runs, family_trials=4, parity="passed")
    assert m["ignored_runs"] == [500]
    assert ev.objective(sp) == ("tstat", 10)
    assert ev.objective(spec(objective="pick the set with the largest Sharpe of hourly net P&L at the retail tier")) == \
        ("sharpe_hourly", 0)
    with pytest.raises(ValueError):
        ev.objective(spec(objective="pick the nicest one"))
    assert ev.purge_hours({"horizon": {"max_hold_min": 1440, "feature_window_min": 60}}) == 24
    assert ev.purge_hours({"horizon": {"max_hold_min": 60, "feature_window_min": 720}}) == 12


def test_choose_ties_go_to_the_lower_index_and_sharpe_objective():
    z = np.zeros(48)
    assert ev.choose(("sharpe_hourly", 0), [(0, z, z), (1, z, z), (2, z, z)]) == 0
    up = np.r_[np.ones(24), np.full(24, 2.0)]
    assert ev.choose(("sharpe_hourly", 0), [(0, z, z), (1, up, z)]) == 1
    assert ev.choose(("tstat", 10), [(0, z, np.ones(5)), (1, z, np.ones(9))]) is None


def test_null_statistics_have_variance_and_constant_series_give_none():
    rng = np.random.default_rng(1)
    x = rng.normal(0, 1, 300)
    sr, lo, hi = ev.sharpe_ci(x, 7)
    assert lo < sr < hi and hi - lo > 0
    assert ev.sharpe_ci(np.ones(50), 7) == (None, None, None)
    assert ev.dsr(np.zeros(50), 10, [0.1, 0.2]) == (None, None)
    mean, lo, hi, p = ev.mean_ci(x, 3)
    assert lo < mean < hi and 0 < p < 1


def test_bh_q_across_the_board():
    q = ev.board_q({"A@v1": 0.01, "B@v1": 0.04, "C@v1": 0.5, "D@v1": None})
    assert q["A@v1"] == pytest.approx(0.04) and q["B@v1"] == pytest.approx(0.08) and q["D@v1"] == 1.0


# -- plugin repricing (rule 2 and the chosen tier, left to F4-06 by F4-05) -------------------------------------------------

def _fills(rows):
    df = pd.DataFrame(rows, columns=["ts", "instrument", "side", "price", "qty", "role", "fee"])
    df["ts"] = pd.to_datetime(df["ts"], utc=True, format="ISO8601")
    return df


def _prints(rows):
    df = pd.DataFrame(rows, columns=["ts_local", "px", "side"])
    df["ts_local"] = pd.to_datetime(df["ts_local"], utc=True, format="ISO8601")
    return df


def test_taker_fills_take_the_worse_of_replay_and_first_print():
    f = _fills([("2026-12-10T00:00:00Z", "b:SOLUSDT:perp", "buy", "100", "1", "taker", "0.05"),
                ("2026-12-10T00:01:00Z", "b:SOLUSDT:perp", "sell", "101", "1", "taker", "0.05"),
                ("2026-12-10T00:02:00Z", "b:SOLUSDT:perp", "buy", "100", "1", "maker", "0.02"),
                ("2026-12-10T00:03:00Z", "b:SOLUSDT:perp", "sell", "102", "1", "taker", "0.05")])
    p = _prints([("2026-12-09T23:59:59Z", 99.0, "buy"),  # before the fill: ignored
                 ("2026-12-10T00:00:00.5Z", 100.3, "buy"),  # first buy print after: worse -> used
                 ("2026-12-10T00:01:00.2Z", 100.5, "buy"),  # wrong side for the sell
                 ("2026-12-10T00:01:01Z", 100.8, "sell"),  # worse for the sell -> used
                 ("2026-12-10T00:02:00.1Z", 99.0, "buy"),  # maker fill: untouched
                 ("2026-12-10T00:03:00.1Z", 102.5, "sell")])  # better for the sell: replay price kept
    px = ev.reprice_fills(f, {"SOLUSDT": p})
    assert px.tolist() == [100.3, 100.8, 100.0, 102.0]
    trips = ev.plugin_trips(f, px, f["fee"].astype(float).to_numpy())
    assert len(trips) == 2
    assert trips[0][1] == pytest.approx(100.8 - 100.3 - 0.10) and trips[0][2] == pytest.approx((100.3 + 100.8) / 2)


def test_plugin_run_is_repriced_from_its_outputs(tmp_path):
    d = tmp_path / "inst_A"
    d.mkdir()
    (d / "summary.json").write_text("{}", encoding="utf-8")
    (d / "equity.csv").write_text("ts,equity\n2026-12-10T00:00:00Z,10000\n", encoding="utf-8")
    (d / "fills.csv").write_text(
        "ts,client_id,instrument,side,price,qty,role,fee,remaining\n"
        "2026-12-10T00:10:00Z,1,binance_usdm:SOLUSDT:perp,buy,100,10,taker,0.5,0\n"
        "2026-12-10T01:10:00Z,2,binance_usdm:SOLUSDT:perp,sell,101,10,maker,0.202,0\n", encoding="utf-8")
    run = {"id": 1, "window_start": "2026-12-10T00:00:00Z", "window_end": "2026-12-10T04:00:00Z", "output_path": str(tmp_path),
           "metrics": {"trades": 1, "deposit_usd": 10000, "per_hour_net_bps": [0, 9.298, 0, 0], "replays": [{"dir": "inst_A"}]}}
    p = _prints([("2026-12-10T00:10:00.3Z", 100.2, "buy")])
    rd = ev.plugin_run_data(run, "vip3", "binance_usdm", prints_loader=lambda s, a, b: p)
    assert rd.repriced is True
    assert rd.hours.iloc[0] == pytest.approx(-0.2 * 10 / 10000 * 1e4)  # 2 USD worse in the entry hour
    half = (100.2 * 10 + 101 * 10) / 2
    assert rd.sample[0]["net_bps"] == pytest.approx((1010 - 1002 - 0.702) / half * 1e4, abs=1e-3)
    assert rd.trades[0] == pytest.approx((1010 - 1002 - 0.702) / 10000 * 1e4)  # bps of the deposit (F4-16)
    vip3 = 1002 * 3.2e-4 + 1010 * 1.2e-4
    assert rd.trades_chosen[0] == pytest.approx((1010 - 1002 - vip3) / 10000 * 1e4)
    no_data = ev.plugin_run_data(run, "vip3", "binance_usdm", prints_loader=None)
    assert no_data.repriced is False


def test_board_renders_sorted_rows():
    rows = [("H02", 1, "f", "event", "no evidence", {"dsr": 0.2, "oos_trades": 40}, 8, 46),
            ("H05", 1, "g", "plugin", "evidence", {"dsr": 0.97, "net_bps_retail": 1.5, "net_bps_retail_ci": [0.2, 2.9]}, 6, 46),
            ("H03", 1, "f", "event", "no evidence", {"dsr": 0.6}, 8, 46),
            ("H07", 1, "h", "plugin", None, None, 0, 46)]
    out = board.render(rows).splitlines()
    assert out[0].startswith("| hypothesis |") and len(out) == 6
    assert [ln.split("|")[1].strip() for ln in out[2:]] == ["H05@v1", "H03@v1", "H02@v1", "H07@v1"]
    assert "1.50 [0.20, 2.90]" in out[2] and "not evaluated" in out[5]


# -- database (scratch TimescaleDB) -----------------------------------------------------------------------------------------

def _store(db, sp, runs):
    registry.register(db, sp)
    ids = {}
    for r in runs:
        ids[r["id"]] = registry.record_run(db, sp["id"], sp["version"], r["params"], engine=TEST_ENGINE, status=r["status"],
                                           fold=r["fold"], window=(r["window_start"], r["window_end"]),
                                           metrics=r["metrics"])
    return ids


def test_eval_writes_lab_results_and_rewrites_board_q(db):
    a, b = spec(hid="TEVA"), spec(hid="TEVB")
    _store(db, a, make_runs(a, [0.0, 3.0, 0.0, 0.0], seed=11))
    _store(db, b, make_runs(b, [0.0, 0.0, 0.0, 0.0], seed=12, per_day=15))
    spec_a, ma = ev.run_eval(db, "TEVA", parity="passed")
    ev.write(db, spec_a, ma)
    spec_a2, ma2 = ev.run_eval(db, "TEVA", parity="passed")
    assert json.dumps(ma, sort_keys=True) == json.dumps(ma2, sort_keys=True)  # eval twice = same numbers
    assert ma["trials_family"] == 4 and ma["trials_global"] >= 8
    q_alone = ma["bh_q"]
    spec_b, mb = ev.run_eval(db, "TEVB", parity="passed")
    ev.write(db, spec_b, mb)
    rows = {r["key"]: r for r in ev.board_rows(db)}
    assert rows["TEVA@v1"]["metrics"]["bh_m"] >= 2
    assert rows["TEVA@v1"]["metrics"]["bh_q"] >= q_alone  # one more test on the board, q of A rewritten
    assert rows["TEVA@v1"]["verdict"] == rows["TEVA@v1"]["metrics"]["verdict"]
    with db.cursor() as cur:
        cur.execute("SELECT trials FROM lab_results WHERE hypothesis_id = 'TEVA'")
        assert cur.fetchone()[0] == 4
    table = board.render(board.fetch(db))
    assert "TEVA@v1" in table and "TEVB@v1" in table
    db.rollback()
