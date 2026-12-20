"""F4-13g: H02 engine parity pieces that need no database or replay container."""
import json
from decimal import Decimal

import pandas as pd
import yaml

from lab.engine import event as ev
from lab.parity import compare_h02 as C
from lab.parity import h02_setup

MIN5 = 300_000


def _tape(mirrored=False):
    """The scripted tape of `brk.rs` tests (prices x100 of H02's 100 scale): level bars 0..12, break in slot 39."""
    highs = [10100, 10200, 11000, 10200, 10100, 10200, 11000, 10200, 10100, 10540, 10540, 10540, 10540]
    lows = [9900, 9950, 10000, 9950, 9900, 9950, 10000, 9950, 9900, 10460, 10460, 10460, 10460]
    rows = []

    def at(ms, px, qty):
        rows.append((ms, 20000 - px if mirrored else px, qty, "sell" if mirrored else "buy"))

    for k, (hi, lo) in enumerate(zip(highs, lows)):
        mid = (hi + lo) / 2
        for s in range(3):
            base = (k * 3 + s) * MIN5
            at(base + 10_000, mid, 1)
            if s == 1:
                at(base + 60_000, hi, 1)
                at(base + 120_000, lo, 1)
            at(base + 290_000, mid, 1)
    at(39 * MIN5 + 10_000, 11010, 2)
    at(39 * MIN5 + 20_000, 11005, 1)
    t = pd.to_datetime([r[0] for r in rows], unit="ms", utc=True)
    return pd.DataFrame({"ts": t, "ts_local": t, "px": [float(r[1]) for r in rows], "qty": [float(r[2]) for r in rows],
                         "side": [r[3] for r in rows]})


def _md(tape):
    return ev.MarketData("binance_usdm", "SOLUSDT", tape, pd.DataFrame())


def test_setup_gives_the_same_trade_plan_as_the_rust_twin_test():
    # brk.rs `should_plan_a_long_on_a_break_and_its_mirror_short`: ref 11010, stop 10987.98, target 11054.04
    start, end = pd.Timestamp("1970-01-01T00:00Z"), pd.Timestamp(40 * MIN5, unit="ms", tz="UTC")
    params = {"stop": "tight", "target_r": 2.0, "consolidation_h": 1}
    for mirrored, side, ref in ((False, 1, 11010.0), (True, -1, 8990.0)):
        sigs = h02_setup.signals(_md(_tape(mirrored)), start, end, params, start)
        assert len(sigs) == 1, mirrored
        s = sigs[0]
        assert (s.side, s.clock, s.entry) == (side, "ts", "market")
        assert abs(s.stop_px - ref * (1 - side * 0.002)) < 1e-6 and abs(s.target_px - ref * (1 + side * 0.004)) < 1e-6
        assert abs(s.qty * ref - 80_000) < 1e-3
        assert (s.time_exit_s, s.impulse_s) == (3600.0, 120.0) and abs(s.impulse_min - 0.5 * 0.002 * ref) < 1e-9
        assert s.t == pd.Timestamp(39 * MIN5 + 10_000, unit="ms", tz="UTC")


def test_setup_is_off_the_24h_volume_gate_and_the_lab_class_keeps_it():
    from lab.setups.h02 import H02

    assert h02_setup.HYPOTHESIS.vol24_gate is False and H02.vol24_gate is True


def test_trade_before_trade_from_is_dropped_but_its_level_is_used():
    start, end = pd.Timestamp("1970-01-01T00:00Z"), pd.Timestamp(40 * MIN5, unit="ms", tz="UTC")
    params = {"stop": "tight", "target_r": 2.0, "consolidation_h": 1}
    late = pd.Timestamp(39 * MIN5 + 15_000, unit="ms", tz="UTC")
    assert h02_setup.signals(_md(_tape()), start, end, params, late) == []


def test_grid_and_instance_files(tmp_path):
    sets = C.grid_sets(C.spec_h02())
    assert len(sets) == 8 and sets[0] == {"stop": "tight", "target_r": 2.0, "consolidation_h": 1}
    assert sets[7] == {"stop": "wide", "target_r": 4.0, "consolidation_h": 2}
    btc = yaml.safe_load(C.instance_file(sets[7], "BTCUSDT", 8, tmp_path).read_text())
    sol = yaml.safe_load(C.instance_file(sets[0], "SOLUSDT", 1, tmp_path).read_text())
    assert (btc["params"]["stop_pct"], btc["params"]["target_r"], btc["params"]["consolidation_h"]) == ("0.1", "4", 2)
    assert btc["params"]["max_notional_usd"] == "320000" and btc["instruments"] == ["binance_usdm:BTCUSDT:perp"]
    assert (sol["params"]["stop_pct"], sol["params"]["max_notional_usd"], sol["strategy"]) == ("0.2", "80000", "brk")


def test_merge_keeps_h04_and_adds_h02_under_their_keys(tmp_path):
    from lab.eval import parity_record

    allp, h02 = tmp_path / "result.json", tmp_path / "result_h02.json"
    allp.write_text(json.dumps({"status": "passed", "hypothesis": "H04 v1", "sets": {}}), encoding="utf-8")
    h02.write_text(json.dumps({"status": "passed", "hypothesis": "H02 v1", "sets": {}}), encoding="utf-8")
    C.merge(h02, allp)
    assert parity_record("H04", 1, allp)[0] == "passed" and parity_record("H02", 1, allp)[0] == "passed"
    assert parity_record("H03", 1, allp) == ("pending", None)
    C.merge(h02, allp)  # idempotent
    assert sorted(json.loads(allp.read_text())["hypotheses"]) == ["H02@v1", "H04@v1"]


def test_exchange_clock_makes_ts_local_the_non_decreasing_exchange_time():
    t = pd.to_datetime(["2026-12-13T04:00:01Z", "2026-12-13T04:00:03Z", "2026-12-13T04:00:02Z"], utc=True)
    tl = pd.to_datetime(["2026-12-13T04:00:01.1Z", "2026-12-13T04:00:03.1Z", "2026-12-13T04:00:03.2Z"], utc=True)
    md = ev.MarketData("binance_usdm", "X", pd.DataFrame({"ts": t, "ts_local": tl, "px": [1.0] * 3, "qty": [1.0] * 3, "side": ["buy"] * 3}), pd.DataFrame())
    out = h02_setup.exchange_clock(md).tape["ts_local"]
    assert [x.second for x in out] == [1, 3, 3]
    assert Decimal(1)  # keep Decimal import honest
