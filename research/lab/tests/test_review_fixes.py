"""F4-16: fixes of the F4-15 review (docs/reviews/F4-review.md), each pinned by a test written before the fix.

R-01 plugin trips are marked (open inventory at the piece end is a trip), R-02 engine parity is per hypothesis version,
R-03 `lab run --dry-run` shows no trial outcome, R-04 plugin trips carry funding; R-05 / R-09 trivial P2s of eval.py.
"""
import json

import numpy as np
import pandas as pd
import pytest

from lab import eval as ev
from lab import registry
from lab import run as lab_run
from lab.engine import replay_runner as rr

from test_evaluate import DAY0, _fills, make_runs, spec

INST = "binance_usdm:SOLUSDT:perp"


# -- R-01: survivor bias of flat-to-flat trips -------------------------------------------------------------------------

def test_r01_review_example_open_inventory_is_a_marked_losing_trip():
    """buy 100 / sell 100.5 / buy 99 / buy 98, last price 95: the review's example must give a negative mean."""
    f = _fills([("2026-12-10T00:00:00Z", INST, "buy", "100", "1", "maker", "0"),
                ("2026-12-10T00:01:00Z", INST, "sell", "100.5", "1", "maker", "0"),
                ("2026-12-10T00:02:00Z", INST, "buy", "99", "1", "maker", "0"),
                ("2026-12-10T00:03:00Z", INST, "buy", "98", "1", "maker", "0")])
    px = f["price"].astype(float).to_numpy()
    trips = ev.plugin_trips(f, px, np.zeros(4), mark={INST: 95.0}, end=pd.Timestamp("2026-12-10T01:00:00Z"))
    assert len(trips) == 2
    assert trips[0][1] == pytest.approx(0.5) and trips[0][3] is False
    assert trips[1][3] is True and trips[1][0] == pd.Timestamp("2026-12-10T01:00:00Z")
    assert sum(t[1] for t in trips) == pytest.approx(-6.5)  # the marked P&L of the same fills
    bps = [t[1] / t[2] * 1e4 for t in trips]
    assert np.mean(bps) < 0


def test_r01_trips_add_up_to_the_piece_total_when_it_is_given():
    f = _fills([("2026-12-10T00:00:00Z", INST, "buy", "100", "1", "maker", "0.02"),
                ("2026-12-10T00:01:00Z", INST, "sell", "101", "1", "maker", "0.02"),
                ("2026-12-10T00:02:00Z", INST, "sell", "102", "1", "maker", "0.02")])
    px = f["price"].astype(float).to_numpy()
    trips = ev.plugin_trips(f, px, np.full(3, 0.02), total=-3.0)
    assert trips[0][1] == pytest.approx(0.96)
    assert trips[-1][3] is True and sum(t[1] for t in trips) == pytest.approx(-3.0)
    # flat at the end: a residual (funding after the last flat point) goes into the last trip, no extra trip
    flat = ev.plugin_trips(f.iloc[:2], px[:2], np.full(2, 0.02), total=0.9)
    assert len(flat) == 1 and flat[0][1] == pytest.approx(0.9)


def test_r01_replay_runner_trips_are_marked_too():
    f = _fills([("2026-12-10T00:00:00Z", INST, "buy", "100", "2", "maker", "0.04"),
                ("2026-12-10T00:10:00Z", INST, "sell", "101", "2", "maker", "0.04"),
                ("2026-12-10T00:20:00Z", INST, "sell", "100", "1", "maker", "0.02")])
    assert rr.trips(f, total=1.0) == pytest.approx([1.92, -0.92])


def _piece(tmp_path, *, pnl, funding_rows, fills_rows):
    d = tmp_path / "inst_A"
    d.mkdir()
    (d / "summary.json").write_text(json.dumps({"to": "2026-12-10T04:00:00Z", "stats": {"pnl": str(pnl)}}),
                                    encoding="utf-8")
    eq = "ts,equity,realized,unrealized,fees,funding,equity_retail\n" + "".join(
        f"{t},10000,0,0,0,{v},10000\n" for t, v in funding_rows)
    (d / "equity.csv").write_text(eq, encoding="utf-8")
    (d / "fills.csv").write_text("ts,client_id,instrument,side,price,qty,role,fee,remaining\n" + "".join(
        f"{t},{i},{INST},{s},{p},{q},maker,{fee},0\n" for i, (t, s, p, q, fee) in enumerate(fills_rows)), encoding="utf-8")
    return {"id": 1, "window_start": "2026-12-10T00:00:00Z", "window_end": "2026-12-10T04:00:00Z",
            "output_path": str(tmp_path), "metrics": {"trades": 1, "deposit_usd": 10000, "per_hour_net_bps": [0, 0, 0, 0],
                                                      "replays": [{"dir": "inst_A"}]}}


def test_r01_r04_plugin_run_marks_the_open_rest_and_books_funding_to_its_trip(tmp_path):
    """Trip 1 pays 0.5 funding, then a long is left open into a fall: the per-trade series must sum to the piece P&L."""
    fills = [("2026-12-10T00:10:00Z", "buy", "100", "10", "0.2"),
             ("2026-12-10T01:10:00Z", "sell", "101", "10", "0.202"),
             ("2026-12-10T02:10:00Z", "buy", "100", "10", "0.2")]
    # cumulative funding of equity.csv (P&L sign): -0.5 at 00:30 (trip 1 open), -0.8 at 03:00 (the open long)
    funding = [("2026-12-10T00:00:00Z", 0), ("2026-12-10T00:30:00Z", -0.5), ("2026-12-10T03:00:00Z", -0.8)]
    trip1 = 1010 - 1000 - 0.402 - 0.5
    pnl = trip1 + (-0.2 + 10 * (97 - 100)) - 0.3  # the long marked at 97 by the replay, 0.3 more funding
    run = _piece(tmp_path, pnl=pnl, funding_rows=funding, fills_rows=fills)
    rd = ev.plugin_run_data(run, None, "binance_usdm", prints_loader=lambda s, a, b: pd.DataFrame(
        columns=["ts_local", "px", "side"]))
    assert rd.repriced is True and len(rd.trades) == 2
    assert rd.trades[0] == pytest.approx(trip1 / 10000 * 1e4)  # bps of the deposit; funding of trip 1 in trip 1 (R-04)
    assert rd.trades[1] == pytest.approx((pnl - trip1) / 10000 * 1e4)
    assert rd.trades.sum() == pytest.approx(pnl)  # 1 bps of 10000 = 1 USD: the series adds up to the piece P&L
    marked = [s for s in rd.sample if s.get("marked")]
    assert len(marked) == 1 and marked[0]["net_bps"] == pytest.approx((pnl - trip1) / 1000 * 1e4, abs=1e-3)


def test_r01_many_small_winners_and_one_big_marked_loser_give_a_negative_mean(tmp_path):
    """bps of each trip's own notional would be +: nine 1-unit winners of +50 bps vs one 100-unit loser of -100 bps."""
    rows, t = [], pd.Timestamp("2026-12-10T00:00:00Z")
    for i in range(9):
        rows += [((t + pd.Timedelta(minutes=2 * i)).isoformat(), "buy", "100", "1", "0"),
                 ((t + pd.Timedelta(minutes=2 * i + 1)).isoformat(), "sell", "100.5", "1", "0")]
    rows += [((t + pd.Timedelta(minutes=30)).isoformat(), "buy", "100", "100", "0")]
    pnl = 9 * 0.5 - 100 * 1.0  # the long marked 1 USD lower
    run = _piece(tmp_path, pnl=pnl, funding_rows=[(t.isoformat(), 0)], fills_rows=rows)
    rd = ev.plugin_run_data(run, None, "binance_usdm", prints_loader=lambda s, a, b: pd.DataFrame(
        columns=["ts_local", "px", "side"]))
    per_notional = [s["net_bps"] for s in rd.sample]
    assert np.mean(per_notional) > 0  # the old unit hides the loss
    assert rd.trades.mean() < 0 and rd.trades.sum() == pytest.approx(pnl)


def test_r01_h05_like_grid_cannot_hide_losses():
    """Every flat trip wins, the inventory left at each piece end loses more: the CI must not be above 0."""
    trades = []
    rng = np.random.default_rng(0)
    for _ in range(20):
        f = _fills([("2026-12-10T00:00:00Z", INST, "buy", "100", "1", "maker", "0"),
                    ("2026-12-10T00:01:00Z", INST, "sell", "100.5", "1", "maker", "0"),
                    ("2026-12-10T00:02:00Z", INST, "buy", "99", "1", "maker", "0"),
                    ("2026-12-10T00:03:00Z", INST, "buy", "98", "1", "maker", "0")])
        px = f["price"].astype(float).to_numpy()
        trips = ev.plugin_trips(f, px, np.zeros(4), mark={INST: 95.0 + rng.normal(0, 0.5)})
        trades += [t[1] / t[2] * 1e4 for t in trips]
    mean, lo, hi, p = ev.mean_ci(trades, 1)
    assert mean < 0 and lo < 0 and p > 0.5


# -- R-02: parity per hypothesis version --------------------------------------------------------------------------------

def test_r02_parity_of_h04_does_not_unlock_other_hypotheses(tmp_path):
    p = tmp_path / "result.json"
    p.write_text(json.dumps({"status": "passed", "hypothesis": "H04 v1", "sets": {}}), encoding="utf-8")
    assert ev.parity_record("H04", 1, p)[0] == "passed" and ev.parity_record("H04", 1, p)[1]
    assert ev.parity_record("H03", 1, p) == ("pending", None)
    assert ev.parity_record("H04", 2, p) == ("pending", None)
    keyed = tmp_path / "keyed.json"
    keyed.write_text(json.dumps({"hypotheses": {"H01@v1": {"status": "failed"}, "H04 v1": {"status": "passed"}}}),
                     encoding="utf-8")
    assert ev.parity_record("H01", 1, keyed)[0] == "failed"
    assert ev.parity_record("H04", 1, keyed)[0] == "passed"
    assert ev.parity_record("H02", 1, keyed)[0] == "pending"
    assert ev.parity_record("H02", 1, tmp_path / "missing.json") == ("pending", None)
    assert ev.parity_status("plugin", "H05", 1, p) is None


def test_r02_evaluate_reads_the_record_of_its_own_id_and_stores_the_digest(tmp_path, monkeypatch):
    p = tmp_path / "result.json"
    p.write_text(json.dumps({"status": "passed", "hypothesis": "H04 v1"}), encoding="utf-8")
    monkeypatch.setattr(ev, "PARITY_FILE", p)
    sp = spec()  # T01
    runs = make_runs(sp, [0.0, 3.0, 0.0, 0.0], seed=1)
    m = ev.evaluate(sp, runs, family_trials=4)
    assert m["engine_parity"] == "pending" and "engine parity pending" in m["verdict_reasons"]
    sp4 = spec(hid="H04")
    m4 = ev.evaluate(sp4, make_runs(sp4, [0.0, 3.0, 0.0, 0.0], seed=1), family_trials=4)
    assert m4["engine_parity"] == "passed" and m4["verdict"] == "evidence"
    assert m4["verdict_inputs"]["parity_digest"] == ev.parity_record("H04", 1, p)[1]


# -- R-03: dry runs are not hidden trials -------------------------------------------------------------------------------

def test_r03_dry_run_is_a_short_smoke_test_of_one_set():
    sets = [{"k": 1}, {"k": 2}, {"k": 3}]
    assert lab_run.dry_run_sets(sets, "2026-12-10T00:00:00Z", "2026-12-10T01:00:00Z") == [{"k": 1}]
    with pytest.raises(registry.RegistryError, match="dry run"):
        lab_run.dry_run_sets(sets, "2026-12-10T00:00:00Z", "2026-12-11T00:00:00Z")


def test_r03_dry_run_prints_no_trades_or_pnl():
    out = {"status": "ok", "digest": "abcdef0123456789", "metrics": {"trades": 17, "pnl_usd": 3.2,
                                                                       "per_trade_net_bps": [1.0]}}
    dry = lab_run.report_line({"id": "H05"}, {"k": 1}, out, dry=True)
    assert "trades" not in dry and "17" not in dry and "3.2" not in dry and "dry run" in dry
    assert "trades=17" in lab_run.report_line({"id": "H05"}, {"k": 1}, out, dry=False)


def test_r03_cli_refuses_a_long_dry_run_before_touching_any_database(monkeypatch):
    def boom(*_a, **_k):
        raise AssertionError("no database for a refused dry run")

    from lab.data import db as datadb  # noqa: PLC0415

    monkeypatch.setattr(registry, "connect", boom)
    monkeypatch.setattr(datadb, "connect", boom)
    monkeypatch.setattr(lab_run, "execute", boom)
    rc = lab_run.main(["H05", "--from", "2026-12-07T00:00:00Z", "--to", "2026-12-08T00:00:00Z", "--dry-run"])
    assert rc == 2


# -- P2 in the same files -----------------------------------------------------------------------------------------------

def test_r05_constant_series_has_no_ci_and_p_one():
    assert ev.mean_ci(np.full(10, 46.0), 1) == (46.0, None, None, 1.0)


def test_r09_unrepriced_plugin_run_has_no_fake_trades(tmp_path):
    run = {"id": 1, "window_start": "2026-12-10T00:00:00Z", "window_end": "2026-12-10T02:00:00Z", "output_path": None,
           "metrics": {"trades": 12, "mean_net_bps_retail": 5.0, "per_hour_net_bps": [0, 0]}}
    rd = ev.plugin_run_data(run, None, "binance_usdm", prints_loader=None)
    assert rd.repriced is False and len(rd.trades) == 0 and len(rd.trades_chosen) == 0

