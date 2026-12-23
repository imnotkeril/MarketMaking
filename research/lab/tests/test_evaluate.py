"""F4-06 evaluation: `lab.eval` (walk-forward, statistics, verdict) and `lab.board`.

Check (plan): a synthetic edge is found, pure noise gets `no evidence` in >= 95 % of seeds, a test-fold row never reaches
parameter choice, adding trials lowers DSR, eval twice = same numbers. Database tests need `LAB_TEST_DSN` (scratch TSDB).
"""
import json

import numpy as np
import pandas as pd
import pytest

import test_bars_engine as tb
from lab import board, registry
from lab import eval as ev
from lab import run as lab_run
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


# -- in sample beside out of sample (AL-01) ---------------------------------------------------------------------------

def _by_hand(sp, value, *, days=4, per_day=(12, 12, 12, 24)):
    """A chosen-set study worked out by hand: on day d every set has `per_day[d]` trades whose mean is exactly
    `value(set, d)`."""
    def run_data(r):
        d = (ev._ts(r["window_start"]) - DAY0).days
        noise = np.random.default_rng(d).normal(0.0, 1.0, per_day[d])
        x = value(r["params"]["k"], d) + noise - noise.mean()
        start = ev._ts(r["window_start"])
        ts = np.full(len(x), (start + pd.Timedelta(hours=1)).value)
        hours = pd.Series(0.0, index=pd.date_range(start, periods=24, freq="h"))
        return ev.RunData(start, ev._ts(r["window_end"]), hours, x, x, trade_ts=ts)

    return ev.evaluate(sp, make_runs(sp, [0.0] * sp["grid"]["sets"], days=days), run_data=run_data, parity="passed")


def test_every_fold_shows_the_in_sample_mean_of_the_chosen_set_beside_the_oos_mean():
    # set 2 earns d + 1 on day d, set 1 loses 1: set 2 is chosen every time. Test day t: train = days 0..t-1.
    m = _by_hand(spec(sets=2), lambda k, d: d + 1.0 if k == 2 else -1.0)
    assert [f["chosen"] for f in m["folds"]] == [1, 1, 1]
    assert [f["is_mean_bps"] for f in m["folds"]] == pytest.approx([1.0, 1.5, 2.0])
    assert [f["is_trades"] for f in m["folds"]] == [12, 24, 36]
    assert [f["oos_mean_bps"] for f in m["folds"]] == pytest.approx([2.0, 3.0, 4.0])
    assert [f["oos_trades"] for f in m["folds"]] == [12, 12, 24]
    assert [f["oos_is_ratio"] for f in m["folds"]] == pytest.approx([2.0, 2.0, 2.0])
    # over all folds: both means weigh a fold by its OOS trades, so the OOS one is the headline number
    s = m["is_oos"]
    assert (s["folds"], s["oos_trades"]) == (3, 48)
    assert s["is_mean_bps"] == pytest.approx((1.0 * 12 + 1.5 * 12 + 2.0 * 24) / 48)
    assert s["oos_mean_bps"] == pytest.approx(3.25) and s["oos_mean_bps"] == pytest.approx(m["net_bps_retail"])
    assert s["oos_is_ratio"] == pytest.approx(3.25 / 1.625)
    assert "information only" in s["note"] and not any(k.startswith("is_") for k in m["verdict_inputs"])


def test_no_ratio_without_a_positive_in_sample_mean_and_none_on_a_skipped_fold():
    m = _by_hand(spec(sets=1), lambda k, d: -2.0 if d < 3 else 5.0)
    assert [f["is_mean_bps"] for f in m["folds"]] == pytest.approx([-2.0, -2.0, -2.0])
    assert [f["oos_is_ratio"] for f in m["folds"]] == [None, None, None]
    assert m["is_oos"]["oos_is_ratio"] is None and m["is_oos"]["is_mean_bps"] == pytest.approx(-2.0)
    none = _by_hand(spec(sets=1), lambda k, d: 1.0, per_day=(4, 4, 4, 4))  # 4 trades a day, 10 needed on train
    assert none["folds"][0]["chosen"] is None and none["folds"][0]["is_mean_bps"] is None
    assert none["folds"][0]["oos_mean_bps"] is None and none["folds"][0]["oos_is_ratio"] is None


def test_every_set_has_a_row_on_the_same_oos_blocks_and_none_is_chosen_by_it():
    # set 3 is the lonely good one on the test days of the last block only; train never favours it
    def value(k, d):
        return {1: -1.0, 2: d + 1.0, 3: 50.0 if d == 3 else -5.0}[k]

    m = _by_hand(spec(sets=3), value)
    rows = m["oos_by_set"]
    assert [r["params"] for r in rows] == [{"k": 1}, {"k": 2}, {"k": 3}]
    assert [r["trades"] for r in rows] == [48, 48, 48] and [r["blocks"] for r in rows] == [3, 3, 3]
    assert [r["net_bps"] for r in rows] == pytest.approx([-1.0, 3.25, (-5 * 24 + 50 * 24) / 48])
    assert [r["folds_chosen"] for r in rows] == [0, 3, 0]
    for r in rows:
        assert r["net_bps_ci"][0] <= r["net_bps"] <= r["net_bps_ci"][1]
    assert "not used to choose" in m["oos_by_set_note"]
    assert [f["chosen"] for f in m["folds"]] == [1, 1, 1]
    text = "\n".join(ev.info_lines(m))
    assert "not used to choose" in text and '{"k": 3}' in text


# -- by market regime (AL-06) -----------------------------------------------------------------------------------------

def _regime_by_hour(times):
    """Known labels: calm before 12:00, wild after, unknown on the last day; the trend is up on even days."""
    t = pd.DatetimeIndex(times)
    vol = np.where(t >= DAY0 + pd.Timedelta(days=9), "unknown", np.where(t.hour < 12, "calm", "wild"))
    return pd.DataFrame({"volatility": vol, "trend": np.where(t.day % 2 == 0, "up", "down")}, index=t)


def _timed_study(kind="event", regime=_regime_by_hour, times=True):
    """One set, 10 days, 40 trades a day at known times: +2 bps before 12:00 and -1 after, plus noise."""
    sp = spec(sets=1)

    def run_data(r):
        start = ev._ts(r["window_start"])
        at = np.sort(np.random.default_rng(start.day).integers(0, 86400, 40))
        x = np.where(at < 43200, 2.0, -1.0) + np.random.default_rng(start.day + 1).normal(0, 0.5, 40)
        hours = pd.Series(0.0, index=pd.date_range(start, periods=24, freq="h"))
        return ev.RunData(start, ev._ts(r["window_end"]), hours, x, x, trade_ts=start.value + at * 10**9 if times else None)

    return ev.evaluate({**sp, "kind": kind}, make_runs(sp, [0.0]), run_data=run_data, parity="passed", regime=regime)


def test_the_parts_of_a_regime_table_add_up_to_the_total():
    m = _timed_study()
    g = m["by_regime"]
    for name, labels in (("volatility", ["calm", "normal", "wild", "unknown"]), ("trend", ["up", "down", "flat", "unknown"])):
        rows = g[name]
        assert [r["label"] for r in rows] == labels
        assert sum(r["trades"] for r in rows) == m["oos_trades"] > 0
        assert sum(r["sum_bps"] for r in rows) == pytest.approx(m["oos_trades"] * m["net_bps_retail"])
        assert sum(r["oos_hours_share"] for r in rows) == pytest.approx(1.0)
    calm, normal, wild, unknown = g["volatility"]
    assert calm["net_bps"] == pytest.approx(2.0, abs=0.15) and wild["net_bps"] == pytest.approx(-1.0, abs=0.15)
    assert calm["net_bps_ci"][0] < calm["net_bps"] < calm["net_bps_ci"][1]
    assert unknown["trades"] == 40 and unknown["oos_hours_share"] == pytest.approx(1 / m["oos_days"])
    assert normal == {"label": "normal", "trades": 0, "net_bps": None, "sum_bps": 0.0, "net_bps_ci": None, "oos_hours_share": 0.0}
    assert (g["market"]["symbol"], g["label_time"]) == ("BTCUSDT", "entry") and "no verdict input" in g["note"]
    text = ev.info_lines(m)
    assert sum(line.startswith(("  volatility ", "  trend ")) for line in text) == 8


def test_regime_labels_change_nothing_else_and_are_optional():
    with_, without = _timed_study(), _timed_study(regime=None)
    assert without["by_regime"] is None and with_.pop("by_regime") and not without.pop("by_regime")
    assert json.dumps(with_, sort_keys=True) == json.dumps(without, sort_keys=True)
    assert not any("regime" in line for line in ev.info_lines(without))


def test_a_part_with_few_trades_has_no_interval_and_a_plugin_says_exit():
    def regime(times):  # one hour of the day is wild
        t = pd.DatetimeIndex(times)
        return pd.DataFrame({"volatility": np.where(t.hour == 3, "wild", "calm"), "trend": "flat"}, index=t)

    g = _timed_study("plugin", regime)["by_regime"]
    wild = g["volatility"][2]
    assert 0 < wild["trades"] < ev.MIN_TRADES and wild["net_bps"] is not None and wild["net_bps_ci"] is None
    assert wild["oos_hours_share"] == pytest.approx(1 / 24)
    assert g["label_time"] == "exit" and "exit" in g["label_time_note"]


def test_trades_without_a_time_are_unknown():
    g = _timed_study(times=False)["by_regime"]
    for name in ("volatility", "trend"):
        assert [r["trades"] for r in g[name]][:3] == [0, 0, 0] and g[name][3]["trades"] > 0


def test_regime_loader_reads_the_whole_look_back_and_nothing_later(monkeypatch):
    asked = []

    def load(venue, symbol, interval, start, end, *, conn=None):
        asked.append((venue, symbol, interval, start, end))
        t = pd.date_range(start, end, freq="h", inclusive="left")
        t = t[t < DAY0]  # the store ends at DAY0
        return pd.DataFrame({"open_time": t, "close": 100 * np.exp(0.001 * np.arange(len(t)))}), []

    monkeypatch.setattr("lab.data.bars.load", load)
    times = pd.DatetimeIndex([DAY0 + pd.Timedelta(minutes=30), DAY0 - pd.Timedelta(hours=5), DAY0 + pd.Timedelta(hours=2)])
    got = ev.regime_loader("connection")(times)
    assert list(got["trend"]) == ["up", "up", "unknown"] and got["volatility"].iloc[1] != "unknown"
    assert asked == [("binance_usdm", "BTCUSDT", "1h", DAY0 - pd.Timedelta(hours=5 + 2208), times.max())]
    assert ev.regime_loader(None) is None


# -- forward check against the registered interval (AL-07) ------------------------------------------------------------

def _forward_run(before, after, *, times=True, start=DAY0, days=10):
    """One run with `before` trades ahead of the registration (day 5) and `after` trades behind it."""
    cut = start + pd.Timedelta(days=days // 2)
    ts = np.concatenate([start.value + np.arange(len(before)) * 10**9, cut.value + np.arange(len(after)) * 10**9])
    x = np.concatenate([before, after]).astype(float)
    rd = ev.RunData(start, start + pd.Timedelta(days=days), pd.Series(dtype=float), x, x,
                    trade_ts=ts.astype(np.int64) if times else None)
    return rd, cut


def _normal(mean, n, seed, sd=10.0):
    return np.random.default_rng(seed).normal(mean, sd, n)


def test_a_planted_decay_is_reported():
    rd, cut = _forward_run(_normal(20, 200, 1), np.concatenate([_normal(20, 30, 2), _normal(-20, 30, 3)]))
    f = ev.forward_check([rd], cut, seed=5)
    assert f["decay"] is True and f["windows_looked_at"] == 2 == len(f["windows"])
    assert f["windows"][-1]["net_bps_ci"][1] < f["reference"]["net_bps_ci"][0]
    assert [w["trades"] for w in f["windows"]] == [30, 30] and (f["reference"]["trades"], f["forward_trades"]) == (200, 60)
    assert f["windows"][0]["to"] < f["windows"][1]["from"] and f["pending_trades"] == 0


def test_only_the_newest_full_window_can_raise_the_flag():
    after = np.concatenate([_normal(-20, 30, 2), _normal(20, 30, 3), _normal(-50, 29, 4)])  # old dip, young tail
    rd, cut = _forward_run(_normal(20, 200, 1), after)
    f = ev.forward_check([rd], cut, seed=5)
    assert f["decay"] is False and (f["windows_looked_at"], f["pending_trades"]) == (2, 29)


def test_without_a_full_window_or_a_reference_there_is_no_number_but_a_reason():
    rd, cut = _forward_run(_normal(20, 200, 1), _normal(-20, 29, 2))
    f = ev.forward_check([rd], cut, seed=5)
    assert f["decay"] is None and f["windows"] == [] and f["windows_looked_at"] == 0 and "29" in f["reason"]
    rd, cut = _forward_run(_normal(20, 29, 1), _normal(-20, 30, 2))
    f = ev.forward_check([rd], cut, seed=5)
    assert f["decay"] is None and f["reference"]["net_bps"] is None and "before registration" in f["reason"]
    rd, cut = _forward_run(np.full(40, 3.0), _normal(-20, 30, 2))  # no variance: no interval
    assert ev.forward_check([rd], cut, seed=5)["decay"] is None
    assert ev.forward_check([rd], None, seed=5) is None


def test_a_run_without_trade_times_counts_on_one_side_only():
    before = _forward_run(_normal(20, 40, 1), [], times=False, days=1)
    after = _forward_run(_normal(-20, 40, 2), [], times=False, start=DAY0 + pd.Timedelta(days=3), days=1)
    across = _forward_run(_normal(0, 7, 3), [], times=False, start=DAY0 + pd.Timedelta(days=1), days=2)
    cut = DAY0 + pd.Timedelta(days=2)
    f = ev.forward_check([before[0], across[0], after[0]], cut, seed=5)
    assert (f["reference"]["trades"], f["forward_trades"], f["untimed_across_registration"]) == (40, 40, 7)
    assert f["decay"] is True


@pytest.mark.parametrize("reference", [30, 200])
def test_noise_raises_the_flag_in_at_most_5_percent_of_seeds(reference):
    flags = 0
    for seed in range(300):
        x = np.random.default_rng(seed).normal(0, 10, reference + 90)
        rd, cut = _forward_run(x[:reference], x[reference:])
        f = ev.forward_check([rd], cut, seed=seed)
        assert f["decay"] is not None
        flags += f["decay"]
    assert flags <= 15, flags


def test_the_forward_check_informs_only():
    sp = spec(sets=1)

    def run_data(r):
        start = ev._ts(r["window_start"])
        x = _normal(20 if start < DAY0 + pd.Timedelta(days=7) else -20, 40, start.day)
        hours = pd.Series(0.0, index=pd.date_range(start, periods=24, freq="h"))
        return ev.RunData(start, ev._ts(r["window_end"]), hours, x, x, trade_ts=start.value + np.arange(40) * 10**9)

    def study(created):
        return ev.evaluate(sp, make_runs(sp, [0.0]), run_data=run_data, parity="passed", created_at=created)

    with_, without = study(DAY0 + pd.Timedelta(days=7)), study(None)
    assert without["forward_check"] is None and with_["forward_check"]["decay"] is True
    forward = [k for k in with_ if k.startswith("forward_")]
    assert json.dumps({k: v for k, v in with_.items() if k not in forward}, sort_keys=True) \
        == json.dumps({k: v for k, v in without.items() if k not in forward}, sort_keys=True)
    text = "\n".join(ev.info_lines(with_))
    assert "DECAY" in text and "no verdict input" in text and "4 windows" in text

def test_excursions_are_summed_up_when_the_runs_have_them_and_none_for_old_runs():
    sp = spec(sets=1)
    runs = make_runs(sp, [1.0], days=4, per_day=12)
    assert ev.evaluate(sp, runs, parity="passed")["mae_mfe"] is None  # stored before the engines wrote them
    for r in runs:
        r["metrics"] |= {"per_trade_mae_bps": [-5.0] * 12, "per_trade_mfe_bps": [7.0] * 12}
    m = ev.evaluate(sp, runs, parity="passed")
    assert m["mae_mfe"]["mae_bps"]["n"] == m["oos_trades"] > 0 and m["mae_mfe"]["mfe_bps"]["p50"] == 7.0
    assert "information only" in m["mae_mfe"]["note"]


def test_every_kind_reads_the_build_commit_so_a_dirty_tree_is_seen(monkeypatch):
    sp = spec(sets=1)
    runs = [dict(r, build_commit="abc-dirty") for r in make_runs(sp, [1.0], days=4, per_day=12)]
    monkeypatch.setattr(ev, "load_hypothesis", lambda *a: (sp, DAY0, sp["family"]))
    monkeypatch.setattr(ev, "load_runs", lambda conn, hid, ver, cols=ev.RUN_COLS: [{c: r.get(c) for c in cols} for r in runs])
    monkeypatch.setattr(ev, "family_sharpes", lambda *a, **k: {})
    monkeypatch.setattr(ev, "board_rows", lambda conn: [])
    monkeypatch.setattr(registry, "trial_count", lambda *a, **k: 1)
    _, m = ev.run_eval(None, "T01", parity="passed")
    assert m["code_issue"] == "4 run(s) from a dirty tree" and m["verdict"] != "evidence"


def test_board_names_the_sharpe_period_and_shows_the_gate():
    rows = [("H09", 1, "f", "bars", "no evidence", {"sharpe": 0.1, "sharpe_period": "day", "gate": "passed"}, 1, 1),
            ("H02", 1, "g", "event", "no evidence", {"sharpe": 0.02, "sharpe_period": "hour"}, 1, 1)]
    head, _, *lines = board.render(rows).splitlines()
    cells = [[c.strip() for c in ln.split("|")[1:-1]] for ln in (head, *lines)]
    assert "Sharpe/h" not in head
    by = {row[0]: dict(zip(cells[0], row, strict=True)) for row in cells[1:]}
    assert (by["H09@v1"]["Sharpe per period"], by["H09@v1"]["gate"]) == ("0.100/d", "passed")
    assert (by["H02@v1"]["Sharpe per period"], by["H02@v1"]["gate"]) == ("0.020/h", "-")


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


# -- kind `bars` -------------------------------------------------------------------------------------------------------------

BARS_T0 = pd.Timestamp("2026-01-01", tz="UTC")


def _bars_study(sp, hyp, *, drift, seed=0, days=60, write=None):
    """Every (block, set) of `days` synthetic days through the runner: lab_runs-shaped rows."""
    df, fund = tb.market(days=days, seed=seed, drift=drift)
    store, rows = tb.Store({tb.A: df}, {tb.A: fund}), []

    def keep(s, params, out, *, window, fold):
        rows.append({"id": len(rows) + 1, "params_hash": registry.params_hash(params), "params": params, "fold": fold,
                     "window_start": window[0], "window_end": window[1], "status": out["status"], "engine": TEST_ENGINE,
                     "metrics": out["metrics"], "output_path": None, "created_at": window[0]})
        return len(rows)

    for fold, window in lab_run.run_windows(sp, BARS_T0, BARS_T0 + pd.Timedelta(days=days)):
        for p in param_sets(sp):
            out = lab_run.execute(sp, p, window=window, fold=fold, write=write or keep, options={"hypothesis": hyp, "loader": store})
            assert out["status"] == "ok", out["metrics"]
    return rows


class _NoGateAnswer(tb.Spike):
    def known_answer(self):
        return None


def test_bars_60_days_from_a_spec_to_a_verdict():
    """A planted drift of 1 % after a volume spike, six blocks of ten days: found, on the right side, with the gate."""
    sp = tb.spec()
    m = ev.evaluate(sp, _bars_study(sp, tb.Spike(), drift=0.01), family_trials=2)
    assert m["verdict"] == "evidence", m["verdict_reasons"]
    assert m["gate"] == m["verdict_inputs"]["gate"] == "passed" and m["engine_parity"] is None
    assert len(m["folds"]) == 5 and {f["chosen"] for f in m["folds"]} == {0} and m["ignored_runs"] == []
    f = m["folds"][0]
    assert pd.Timestamp(f["test_from"]) - pd.Timestamp(f["train_to"]) == pd.Timedelta(hours=6)  # purge = the longest hold
    assert pd.Timestamp(f["test_to"]) - pd.Timestamp(f["test_from"]) == pd.Timedelta(days=10)
    assert (m["sharpe_period"], m["oos_days"]) == ("hour", 50) and 1200 <= m["oos_hours"] <= 1206
    assert m["sharpe_annual"] == pytest.approx(m["sharpe"] * 8760 ** 0.5)
    assert m["net_bps_chosen"] > m["net_bps_retail"]  # vip3 pays less, same trades
    b = m["bars"]
    assert b["profit_factor"] > 1 and 0.5 < b["win_rate"] <= 1 and b["max_drawdown_bps"] > 0
    assert sum(x["trades"] for x in b["by_hour"].values()) == sum(x["trades"] for x in b["by_weekday"].values()) == m["oos_trades"]
    assert b["edge_over_random_bps"] > 20
    assert m["sample_trades"] and m["sample_trades"][0]["exit_reason"] == "time"
    registry.canonical_json(m)


@pytest.mark.parametrize("hyp", [_NoGateAnswer, tb.NextClose])
def test_bars_without_a_passed_gate_never_yield_evidence(hyp):
    sp = tb.spec()
    m = ev.evaluate(sp, _bars_study(sp, hyp(), drift=0.01), family_trials=2)
    v = m["verdict_inputs"]
    assert v["ci_lo"] > 0 and v["dsr"] >= 0.95 and v["q"] <= 0.1 and m["oos_trades"] >= 30  # everything else is there
    assert m["verdict"] == "no evidence" and any("bars gate" in w for w in m["verdict_reasons"])


def test_bars_gate_must_be_recorded_by_every_run_for_one_code():
    sp = tb.spec()
    rows = _bars_study(sp, tb.Spike(), drift=0.01)
    assert ev.bars_gate(rows) == "passed" and ev.bars_gate([]) == "missing"

    def swap(gate):
        return [{**r, "metrics": {**r["metrics"], "gate": gate}} if r["id"] == 3 else r for r in rows]

    good = rows[2]["metrics"]["gate"]
    for gate, why in ((None, "missing"), ({**good, "code": None}, "missing"), ({**good, "code": "x"}, "different code"),
                      ({**good, "causality": "failed"}, "causality failed"), ({**good, "causality": "untested"}, "untested"),
                      ({**good, "known_answer": "missing"}, "known answer missing")):
        m = ev.evaluate(sp, swap(gate), family_trials=2)
        assert why in m["gate"] and m["verdict"] == "no evidence", why
    base = {"ci_lo": 1.0, "ci_hi": 2.0, "dsr": 0.99, "pbo": 0.0, "q": 0.01, "oos_trades": 99, "kind": "bars", "grid_sets": 2}
    assert ev.verdict({**base, "gate": "passed"})[0] == "evidence"
    assert ev.verdict(base) == ("no evidence", ["bars gate missing"])
    assert ev.verdict({**base, "gate": "passed", "pbo": None})[0] == "no evidence"  # a grid without a PBO
    assert ev.verdict({**base, "gate": "passed", "pbo": None, "grid_sets": 1})[0] == "evidence"


def test_bars_noise_gets_no_evidence():
    sp = tb.spec()
    out = []
    for seed in range(8):
        m = ev.evaluate(sp, _bars_study(sp, tb.Spike(), drift=0.0, seed=100 + seed), family_trials=2)
        out.append(m["verdict"])
        assert m["gate"] == "passed" and m["oos_trades"] >= 30
    assert "evidence" not in out  # noise minus 14 bps of costs: no evidence or negative


def _bars_runs(sp, blocks, *, period="hour", tail=0, value=lambda b, i: 0.0, mean=0.0, sd=10.0, seed=0, per_block=30):
    """Bars-shaped rows without the engine. `value(block, i)` = series value of period i (counted from the block start)."""
    rng, rows = np.random.default_rng(seed), []
    size = {"hour": 24, "day": 1}[period] * sp["walk_forward"]["test_days"]
    for b in range(blocks):
        s = BARS_T0 + b * pd.Timedelta(days=sp["walk_forward"]["test_days"])
        for p in param_sets(sp):
            t = np.sort(rng.integers(0, size * (3600 if period == "hour" else 86400) - 86400, per_block)) + int(s.timestamp())
            x = rng.normal(mean, sd, per_block)
            rows.append({"id": len(rows) + 1, "params_hash": registry.params_hash(p), "params": p, "fold": b, "status": "ok",
                         "window_start": s, "window_end": s + pd.Timedelta(days=sp["walk_forward"]["test_days"]),
                         "engine": TEST_ENGINE, "output_path": None, "created_at": s, "metrics": {
                             "trades": per_block, "series_period": period, "per_trade_net_bps": x.tolist(),
                             "per_trade_net_bps_vip3": (x + 3.6).tolist(), "per_trade_entry": t.tolist(),
                             "per_trade_exit": (t + 3600).tolist(), "per_period_net_bps": [value(b, i) for i in range(size + tail)],
                             "gate": {"code": "c", "known_answer": "passed", "causality": "passed"}}})
    return rows


def test_bars_a_series_after_its_block_is_added_not_cut():
    sp = tb.spec(axes={"side": {"values": [1]}})
    rows = _bars_runs(sp, 4, tail=5, value=lambda b, i: 100.0 if i >= 240 else 1.0)  # 5 h after each block: 100 bps each
    m = ev.evaluate(sp, rows, family_trials=1)
    eq = {e["ts"]: e["net_bps"] for e in m["oos_equity"]}
    assert len(eq) == 3 * 240 + 5 and m["oos_equity"][-1]["net_bps"] == pytest.approx(3 * 240 + 3 * 5 * 100)
    first_overlap = (BARS_T0 + pd.Timedelta(days=20)).isoformat()
    assert eq[first_overlap] == pytest.approx(240 + 101)  # the tail of block 1 on top of the first hour of block 2
    assert m["oos_equity"][-1]["fold"] is None


def test_bars_longer_than_an_hour_use_a_daily_series():
    sp = tb.spec(interval="1d", hold_min=3 * 1440, window_min=1440, test_days=20,
                 objective=None) | {"objective": "the set with the largest Sharpe of daily net P&L"}
    rng = np.random.default_rng(3)
    noise = rng.normal(0.5, 1.0, (6, 20))
    rows = _bars_runs(sp, 6, period="day", value=lambda b, i: float(noise[b, i]))
    m = ev.evaluate(sp, rows, family_trials=2)
    assert m["objective_rule"] == ["sharpe_daily", 0] and m["sharpe_period"] == "day"
    x = noise[1:].ravel()
    assert m["sharpe"] == pytest.approx(x.mean() / x.std(ddof=1)) and m["sharpe_annual"] == pytest.approx(m["sharpe"] * 365 ** 0.5)
    assert (m["oos_periods"], m["oos_hours"], m["oos_days"]) == (100, 2400, 100)
    f = m["folds"][0]
    assert pd.Timestamp(f["test_from"]) - pd.Timestamp(f["train_to"]) == pd.Timedelta(days=3)
    with pytest.raises(ValueError, match="objective not understood"):  # the text must name the series that is used
        ev.objective({**sp, "objective": "the set with the largest Sharpe of hourly net P&L"})


def test_bars_blocks_off_the_grid_are_ignored_and_a_delayed_exit_is_not_train_data():
    sp = tb.spec()
    rows = _bars_runs(sp, 3)
    shift = pd.Timedelta(days=1)
    odd = {**rows[0], "id": 90, "window_start": rows[0]["window_start"] + shift, "window_end": rows[0]["window_end"] + shift}
    short = {**rows[0], "id": 91, "window_end": rows[0]["window_end"] - shift}
    assert ev.evaluate(sp, [*rows, odd, short], family_trials=2)["ignored_runs"] == [90, 91]
    late = rows[0]["metrics"]["per_trade_exit"]
    late[0] = int((BARS_T0 + pd.Timedelta(days=11)).timestamp())  # closes inside the next block
    seen = []

    def spy(rule, train):
        seen.append([len(trs) for _, _, trs in train])
        return ev.choose(rule, train)

    ev.evaluate(sp, rows, family_trials=2, chooser=spy)
    assert seen[0] == [29, 30] and seen[1][0] == 60  # known only from the second fold on


def test_bars_purge_is_the_same_in_the_engine_and_in_the_evaluation():
    from lab.engine import bars  # noqa: PLC0415

    for kw in ({}, {"hold_min": 90, "window_min": 700}, {"interval": "1d", "hold_min": 5000, "window_min": 10080},
               {"interval": "4h", "hold_min": 480, "window_min": 0}):
        sp = tb.spec(**kw)
        step = ev.folds_of(sp).step
        assert bars.plan(sp).purge == np.ceil(ev.purge_hours(sp) * ev.H / step) * step


def test_family_sharpes_put_hourly_and_daily_trials_on_one_scale():
    hourly, daily = tb.spec(), tb.spec(interval="1d", hold_min=1440)
    scan = tb.scan_spec()
    a = _bars_runs(hourly, 1, value=lambda b, i: float(i % 2))[0]
    d = _bars_runs(daily, 1, period="day", value=lambda b, i: float(i % 2))[0]
    old = make_runs(spec(sets=1), [1.0], days=1)[0]
    rows = [(h, 1, r["params_hash"], n, r["window_start"], r["window_end"], "ok", r["metrics"], sp)
            for n, (h, r, sp) in enumerate((("BH", a, hourly), ("BD", d, daily), ("EV", old, spec()), ("SC", a, scan)))]

    class Conn:
        def cursor(self):
            return self

        def __enter__(self):
            return self

        def __exit__(self, *x):
            return False

        def execute(self, *x):
            pass

        def fetchall(self):
            return rows

    per_h = {k[0]: v for k, v in ev.family_sharpes(Conn(), "F").items()}
    per_d = {k[0]: v for k, v in ev.family_sharpes(Conn(), "F", step=ev.DAY).items()}
    assert set(per_h) == {"BH", "BD", "EV"}  # a scan has no returns
    hrs = np.asarray(old["metrics"]["per_hour_net_bps"])
    assert per_h["EV"] == ev._sharpe(hrs) and per_d["BH"] == pytest.approx(per_h["BH"] * 24 ** 0.5)
    assert per_h["BD"] == pytest.approx(per_d["BD"] / 24 ** 0.5)


def test_a_scan_never_gets_evidence():
    great = {"ci_lo": 5.0, "ci_hi": 9.0, "dsr": 1.0, "pbo": 0.0, "q": 0.0, "oos_trades": 999, "gate": "passed",
             "parity": "passed", "repriced": True, "code_issue": None}
    assert ev.verdict({**great, "kind": "scan"}) == ("no evidence", ["a scan only nominates candidates"])
    assert ev.verdict({**great, "kind": "scan", "ci_lo": -9, "ci_hi": -5})[0] == "no evidence"
    sp = tb.scan_spec()
    rows = [{"id": n, "params_hash": registry.params_hash(p), "params": p, "status": "ok", "metrics": m,
             "window_start": BARS_T0, "window_end": BARS_T0 + pd.Timedelta(days=700)} for n, (p, m) in enumerate(tb.scan_rows(sp))]
    m = ev.evaluate(sp, rows)
    assert (m["verdict"], m["family_size"], m["candidates_ok"], m["nominated"]) == ("no evidence", 12, 12, 12)
    assert m["data_from"].startswith("2026-01-01") and m["p_value"] is None


def test_the_extra_bar_numbers_never_change_the_verdict(monkeypatch):
    sp = tb.spec()
    rows = _bars_runs(sp, 6, mean=8.0, value=lambda b, i: 0.1 + (i % 5) / 10)
    a = ev.evaluate(sp, rows, family_trials=2)
    monkeypatch.setattr(ev, "bars_extra", lambda *x: {"win_rate": -1, "profit_factor": -1})
    b = ev.evaluate(sp, rows, family_trials=2)
    assert {k: v for k, v in a.items() if k != "bars"} == {k: v for k, v in b.items() if k != "bars"}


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


def test_bars_go_from_registration_to_a_stored_verdict(db):
    sp = {**tb.spec(), "id": "TBDB", "family": "TEST-TBDB"}
    assert registry.register(db, sp) == "inserted"

    def write(s, params, out, *, window, fold):  # as db_writer, with the test engine name the fixture expects
        return registry.record_run(db, s["id"], s["version"], params, engine=TEST_ENGINE, status=out["status"], fold=fold,
                                   window=window, build_commit="abc", config_hash=out["config_hash"], digest=out["digest"],
                                   metrics=out["metrics"])

    _bars_study(sp, tb.Spike(), drift=0.01, write=write)
    _, m = ev.run_eval(db, "TBDB")
    assert m["verdict"] == "evidence", m["verdict_reasons"]
    assert m["trials_family"] == 2 and m["runs_used"] == 12
    ev.write(db, sp, m)
    assert {r["key"]: r["verdict"] for r in ev.board_rows(db)}["TBDB@v1"] in ("evidence", "no evidence")  # q of the whole board
    registry.record_run(db, "TBDB", 1, {"side": 1}, engine=TEST_ENGINE, status="ok", window=(BARS_T0, BARS_T0 + pd.Timedelta(
        days=10)), build_commit="abc-dirty", metrics=ev.load_runs(db, "TBDB", 1)[0]["metrics"])
    m = ev.run_eval(db, "TBDB")[1]
    assert m["verdict"] == "no evidence" and "dirty" in m["code_issue"]


def test_a_scan_is_counted_per_candidate_and_stays_without_evidence_on_the_board(db):
    sp = {**tb.scan_spec(), "id": "TSDB", "family": "TEST-TSDB"}
    registry.register(db, sp)

    def write(s, params, out, *, window, fold):
        return registry.record_run(db, s["id"], s["version"], params, engine=TEST_ENGINE, status=out["status"], fold=fold,
                                   window=window, metrics=out["metrics"])

    lab_run.record_scan(sp, tb.scan_rows(sp), window=(BARS_T0, BARS_T0 + pd.Timedelta(days=700)), write=write)
    assert registry.trial_count(db, family="TEST-TSDB") == 12
    s, m = ev.run_eval(db, "TSDB")
    assert m["verdict"] == "no evidence" and m["family_size"] == m["trials_family"] == 12
    ev.write(db, s, m)
    assert {r["key"]: r["verdict"] for r in ev.board_rows(db)}["TSDB@v1"] == "no evidence"
    assert "TSDB@v1" in board.render(board.fetch(db))
