"""F4-18p: perps recorder reader, USD-M book, H01 v2 setup, frozen config, dev / hold-out split, report.

All data is synthetic and lives in pytest temp dirs; nothing reads D:/mm-record-perps or a database.
"""
import json
import shutil
import sys
from datetime import date
from pathlib import Path

import pandas as pd
import pytest
import zstandard

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from f4_18 import harness as h  # noqa: E402
from lab import registry  # noqa: E402
from lab.data import perps_rec  # noqa: E402
from lab.run import param_sets  # noqa: E402
from lab.setups import h01v2  # noqa: E402

MS_H = 3_600_000


def ms_of(day, hh=0, mm=0, ss=0):
    return int(pd.Timestamp(f"{day} {hh:02d}:{mm:02d}:{ss:02d}", tz="UTC").value // 1_000_000)


def write_hour(root, symbol, kind, hour, lines, run=1):
    p = Path(root) / hour[:8] / f"{symbol.lower()}-{kind}-{hour}-{run}.jsonl.zst"
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_bytes(zstandard.ZstdCompressor().compress(("\n".join(json.dumps(x) for x in lines) + "\n").encode()))


def rec_depth(t_ms, U, u, pu, b=(), a=()):
    return {"r": t_ms * 1_000_000, "m": 0, "d": {"e": "depthUpdate", "E": t_ms, "T": t_ms, "U": U, "u": u, "pu": pu,
                                                  "b": [[str(p), str(q)] for p, q in b], "a": [[str(p), str(q)] for p, q in a]}}


def rec_snap(t_ms, last_id, bids, asks):
    return {"r": t_ms * 1_000_000, "m": 0, "snap": {"lastUpdateId": last_id, "bids": [[str(p), str(q)] for p, q in bids],
                                                    "asks": [[str(p), str(q)] for p, q in asks]}}


def rec_trade(t_ms, tid, px, qty, maker):
    return {"r": t_ms * 1_000_000, "m": 0, "d": {"e": "trade", "E": t_ms, "T": t_ms, "t": tid, "p": str(px), "q": str(qty), "m": maker}}


def synth_session(root, symbol="SOLUSDT", day="2026-12-17", density_at=(1, 0, 30), break_at=None, hours=(0, 1)):
    """Hours `hours` of `day`: a quiet book at 100.00, a print every 10 s, a diff every 30 s on the chain `pu == last u`;
    at `density_at` (hh, mm, ss) a 500-size ask appears 60 bps above the mid. `break_at` = (hh, mm, ss): a diff whose `pu`
    skips one id (lost updates)."""
    uid = 100
    tid = 1
    for hh in hours:
        hour = f"{day.replace('-', '')}-{hh:02d}"
        dep, trd = [], []
        base = ms_of(day, hh)
        if hh == hours[0]:
            dep.append(rec_snap(base, 100, [(99.99, 5), (99.98, 5)], [(100.01, 5), (100.02, 5)]))
        for k in range(0, 3600, 30):
            t = base + k * 1000 + 10
            b = [(99.99, 5 + (k // 30) % 2)]
            a = []
            if (hh, k // 60, k % 60) == density_at:
                a = [(100.60, 500)]
            pu = uid
            if break_at and (hh, k // 60, k % 60) == break_at:
                pu = uid + 7
            uid += 1
            dep.append(rec_depth(t, uid, uid, pu, b, a))
        for k in range(0, 3600, 10):
            trd.append(rec_trade(base + k * 1000 + 5, tid, 100.00, 1.0, bool((k // 10) % 2)))
            tid += 1
        write_hour(root, symbol, "depth", hour, dep)
        write_hour(root, symbol, "trade", hour, trd)


# -- book rule and reader -------------------------------------------------------------------------------------------------

def test_pu_chain_with_gaps_in_ids_and_straddling_first_diff():
    bk = perps_rec.PerpsDepthBook()
    bk.snapshot({"lastUpdateId": 100, "bids": [["10.0", "1"], ["9.9", "2"]], "asks": [["10.1", "1"]]})
    assert not bk.apply({"U": 90, "u": 99, "pu": 80, "b": [["9.0", "9"]], "a": []})  # already in the snapshot
    assert 9.0 not in bk.sides[0]
    assert bk.apply({"U": 95, "u": 105, "pu": 94, "b": [["10.0", "0"]], "a": []})  # pu <= L <= u
    assert bk.apply({"U": 130, "u": 140, "pu": 105, "b": [], "a": [["10.05", "3"]]})  # ids skip, pu == last u
    assert bk.top() == (9.9, 10.05)


def test_pu_break_invalidates_until_next_snapshot():
    bk = perps_rec.PerpsDepthBook()
    bk.snapshot({"lastUpdateId": 100, "bids": [["10.0", "1"]], "asks": [["10.1", "1"]]})
    assert bk.apply({"U": 101, "u": 102, "pu": 100, "b": [], "a": []})
    assert not bk.apply({"U": 106, "u": 107, "pu": 104, "b": [], "a": []})
    assert bk.sides is None
    assert not bk.apply({"U": 108, "u": 109, "pu": 107, "b": [], "a": []})  # still waiting
    bk.snapshot({"lastUpdateId": 109, "bids": [["10.0", "2"]], "asks": [["10.1", "2"]]})
    assert bk.sides is not None and bk.apply({"U": 110, "u": 111, "pu": 109, "b": [["10.0", "3"]], "a": []})


def test_snapshot_replays_diffs_seen_before_it():
    bk = perps_rec.PerpsDepthBook()
    for d in ({"U": 99, "u": 101, "pu": 98, "b": [["9.5", "4"]], "a": []}, {"U": 102, "u": 103, "pu": 101, "b": [], "a": [["10.2", "7"]]}):
        assert not bk.apply(d)  # no snapshot yet
    bk.snapshot({"lastUpdateId": 100, "bids": [["10.0", "1"]], "asks": [["10.1", "1"]]})
    assert bk.sides[0][9.5] == 4.0 and bk.sides[1][10.2] == 7.0 and bk.update_id == 103


def test_trades_are_converted_to_microseconds_and_coverage_needs_both_kinds(tmp_path):
    synth_session(tmp_path, hours=(0,))
    write_hour(tmp_path, "XRPUSDT", "depth", "20261217-00", [rec_snap(ms_of("2026-12-17"), 1, [(1, 1)], [(2, 1)])])
    t = next(perps_rec.trades("SOLUSDT", "20261217-00", tmp_path))
    assert t[1] == (ms_of("2026-12-17") + 5) * 1000 and t[3] == 100.0
    cov = perps_rec.coverage(("SOLUSDT", "XRPUSDT"), tmp_path)
    assert list(cov["20261217"]) == ["SOLUSDT"]  # XRP has depth but no trade file


# -- setup ----------------------------------------------------------------------------------------------------------------

def test_h01v2_build_finds_an_old_density_and_stops_at_the_window_end(tmp_path):
    synth_session(tmp_path, hours=(0, 1, 2))  # hour 2 must never be read for a window ending at 02:00
    seen = []
    tape, bk, cands, holes = h01v2.build("SOLUSDT", "2026-12-17 01:00", "2026-12-17 02:00", tmp_path, on_hour=seen.append)
    assert seen == ["20261217-00", "20261217-01"]
    assert holes == []
    c = cands[(1.5, 10)]
    assert len(c) == 1 and c[0][1] is False and c[0][2] == 100.6 and c[0][4] is None
    assert set(cands) == {(1.5, 10), (1.5, 20), (2.0, 10), (2.0, 20)}
    assert tape["ts"].min() >= pd.Timestamp("2026-12-17 01:00", tz="UTC") and tape["ts"].max() < pd.Timestamp("2026-12-17 02:00", tz="UTC")
    assert (c[0][0] - ms_of("2026-12-17", 1, 0, 30)) >= 15 * 60_000  # age rule: at least 15 min after the density appeared


def test_h01v2_pu_break_is_a_hole_and_cancels_the_open_order(tmp_path):
    synth_session(tmp_path, hours=(0, 1), break_at=(1, 30, 0))
    _t, _b, cands, holes = h01v2.build("SOLUSDT", "2026-12-17 01:00", "2026-12-17 02:00", tmp_path)
    assert len(holes) == 1 and holes[0] == ms_of("2026-12-17", 1, 30, 0) + 10
    assert cands[(1.5, 10)][0][4] == holes[0]


def test_h01v2_cache_is_per_day_and_keyed_by_build_constants(tmp_path):
    synth_session(tmp_path / "d", hours=(0, 1))
    cache = tmp_path / "c"
    a, b = pd.Timestamp("2026-12-17 01:00", tz="UTC"), pd.Timestamp("2026-12-17 02:00", tz="UTC")
    h01v2._MEM.clear()
    md = h01v2.HYPOTHESIS.load(None, h01v2.VENUE, "SOLUSDT", a, b, root=tmp_path / "d", cache=cache)
    p = h01v2.cache_path("SOLUSDT", a, b, cache)
    assert p.exists() and p.name.startswith("SOLUSDT_20261217T0100_20261217T0200_")
    shutil.rmtree(tmp_path / "d")  # the second read must come from the cache, not from files
    h01v2._MEM.clear()
    md2 = h01v2.HYPOTHESIS.load(None, h01v2.VENUE, "SOLUSDT", a, b, root=tmp_path / "d", cache=cache)
    assert md2.cands == md.cands and len(md2.tape) == len(md.tape)
    sig = h01v2.HYPOTHESIS.signals(md, param_sets(h.load_spec())[0])
    assert len(sig) == 1 and sig[0].side == -1 and sig[0].entry == "limit"  # ask density: short, limit entry


def test_zero_size_prints_are_dropped_from_a_built_and_from_a_cached_tape(tmp_path):
    synth_session(tmp_path / "d", hours=(0, 1))
    base = ms_of("2026-12-17", 1)
    path = tmp_path / "d" / "20261217" / "solusdt-trade-20261217-01-1.jsonl.zst"
    lines = [rec_trade(base + 1000, 9_000_001, 100.0, 0.0, True), rec_trade(base + 2000, 9_000_002, 100.0, 2.0, False)]
    write_hour(tmp_path / "d", "SOLUSDT", "trade", "20261217-01", lines, run=2)  # a second run file of the same hour
    tape, *_ = h01v2.build("SOLUSDT", "2026-12-17 01:00", "2026-12-17 02:00", tmp_path / "d")
    assert len(tape) and (tape["qty"] > 0).all() and path.exists()
    a, b = pd.Timestamp("2026-12-17 01:00", tz="UTC"), pd.Timestamp("2026-12-17 02:00", tz="UTC")
    stale = tape.copy()
    stale.loc[0, "qty"] = 0.0
    cache = tmp_path / "c"
    cache.mkdir()
    import pickle
    h01v2.cache_path("SOLUSDT", a, b, cache).write_bytes(pickle.dumps((stale, pd.DataFrame(columns=["ts", "ts_local", "bid_px", "bid_sz", "ask_px", "ask_sz"]), {}, [])))
    h01v2._MEM.clear()
    md = h01v2.HYPOTHESIS.load(None, h01v2.VENUE, "SOLUSDT", a, b, cache=cache)
    assert (md.tape["qty"] > 0).all() and len(md.tape) == len(tape) - 1


# -- frozen config ----------------------------------------------------------------------------------------------------------

def test_spec_is_h01_version_2_with_the_v1_grid_and_a_sane_split():
    s = h.load_spec()
    v1 = registry.load_spec(registry.HYPOTHESES_DIR / "H01.yaml")
    assert (s["id"], s["version"], s["family"], s["kind"]) == ("H01", 2, v1["family"], "event")
    assert param_sets(s) == param_sets(v1) and len(param_sets(s)) == 8
    assert s["objective"] == v1["objective"]
    sp = h.split_of(s)
    assert sp["dev_from"] == date(2026, 12, 15) and sp["dev_to"] == sp["holdout_from"] == date(2026, 12, 26)
    assert len(h.days_between(sp["dev_from"], sp["dev_to"])) == 11 and len(h.days_between(sp["holdout_from"], sp["holdout_to"])) == 4
    assert s["family_trials"]["expected"] == 16
    assert s["data_spec"]["venue"] == "binance_usdm" and len(s["data_spec"]["instruments"]) == 5


def test_split_rejects_overlapping_dates():
    s = h.load_spec()
    s["split"]["holdout_from"] = "2026-12-25"
    with pytest.raises(h.HarnessError):
        h.split_of(s)


def test_the_committed_freeze_lists_every_frozen_file():
    # F4-18 was closed on 2026-12-26: the record is history, not a gate on live code (it matches the files up to 3bbc3df)
    lines = h.FROZEN_PATH.read_text(encoding="utf-8").splitlines()
    assert [ln.split("  ", 1)[1] for ln in lines] == list(h.FROZEN_FILES)


def test_verify_detects_a_changed_frozen_file(tmp_path):
    repo = tmp_path / "repo"
    for rel in h.FROZEN_FILES:
        (repo / rel).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(h.REPO / rel, repo / rel)
    frozen = tmp_path / "FROZEN.sha256"
    frozen.write_text("\n".join(h.freeze_lines(repo)) + "\n", encoding="utf-8")
    assert h.verify(repo, frozen) == []
    p = repo / "research/lab/setups/h01v2.py"
    p.write_text(p.read_text(encoding="utf-8") + "\n# tweak\n", encoding="utf-8")
    assert h.verify(repo, frozen) == ["research/lab/setups/h01v2.py: changed after the freeze"]
    assert "missing" in h.verify(repo, tmp_path / "nope")[0]
    # line endings do not matter
    p.write_bytes((h.REPO / "research/lab/setups/h01v2.py").read_bytes().replace(b"\r\n", b"\n").replace(b"\n", b"\r\n"))
    assert h.verify(repo, frozen) == []


# -- split guard and stages -------------------------------------------------------------------------------------------------

def test_guard_window_blocks_the_other_part():
    sp = h.split_of(h.load_spec())
    a, b = h.window_of(date(2026, 12, 25))
    h.guard_window("dev", a, b, sp)
    a2, b2 = h.window_of(date(2026, 12, 26))
    for stage in ("dev", "dry-run"):
        with pytest.raises(h.HarnessError):
            h.guard_window(stage, a2, b2, sp)
    with pytest.raises(h.HarnessError):
        h.guard_window("holdout", a, b, sp)
    h.guard_window("holdout", a2, b2, sp)
    with pytest.raises(h.HarnessError):
        h.guard_window("holdout", *h.window_of(date(2026, 12, 30)), sp)


def test_dev_stage_never_reads_a_holdout_hour(tmp_path, monkeypatch):
    spec = h.load_spec()
    root = tmp_path / "data"
    for day in ("2026-12-24", "2026-12-25", "2026-12-26", "2026-12-27"):
        for s in spec["data_spec"]["instruments"][:3]:
            synth_session(root, s, day, hours=(0, 1, 2, 3, 22, 23))
    asked = []
    real = perps_rec.records
    monkeypatch.setattr(perps_rec, "records", lambda sym, kind, hour, r=None, torn=None: (asked.append(hour), real(sym, kind, hour, r, torn))[1])
    h01v2._MEM.clear()
    res, table = h.stage_dev(spec, root, tmp_path / "out", tmp_path / "cache", jobs=1, dry=True, until=date(2026, 12, 28), log=lambda *_: None)
    assert res["days"] == ["2026-12-24", "2026-12-25"]  # clamped inside dev even though 12-26 / 12-27 exist
    assert asked and max(asked) < "20261226-00", max(asked)
    assert res["dry_run"] and not (tmp_path / "out" / "dev" / "choice.json").exists()
    assert len(table) == 8
    rep = (tmp_path / "out" / "dry_run" / "REPORT.md").read_text(encoding="utf-8")
    assert rep.startswith("# DRY RUN - NOT A VERDICT") and "Hold-out" in rep and "not read" in rep


def test_holdout_refuses_without_choice_or_twice(tmp_path):
    spec = h.load_spec()
    out = tmp_path / "out"
    with pytest.raises(h.HarnessError, match="no dev choice"):
        h.stage_holdout(spec, tmp_path, out, tmp_path / "c", log=lambda *_: None)
    (out / "dev").mkdir(parents=True)
    (out / "dev" / "choice.json").write_text(json.dumps({"provenance": {"spec_hash": "other"}, "chosen_index": 0}))
    with pytest.raises(h.HarnessError, match="different spec"):
        h.stage_holdout(spec, tmp_path, out, tmp_path / "c", log=lambda *_: None)
    (out / "dev" / "choice.json").write_text(json.dumps({"provenance": {"spec_hash": registry.spec_hash(spec)}, "chosen_index": None}))
    with pytest.raises(h.HarnessError, match="nothing chosen"):
        h.stage_holdout(spec, tmp_path, out, tmp_path / "c", log=lambda *_: None)
    (out / "holdout").mkdir()
    (out / "holdout" / "done.json").write_text("{}")
    with pytest.raises(h.HarnessError, match="read once"):
        h.stage_holdout(spec, tmp_path, out, tmp_path / "c", log=lambda *_: None)


def fake_cov(days, syms=5, hours=24):
    names = ["SOLUSDT", "XRPUSDT", "DOGEUSDT", "LINKUSDT", "SUIUSDT"][:syms]
    return {d.strftime("%Y%m%d"): {s: {f"{d:%Y%m%d}-{k:02d}" for k in range(hours)} for s in names} for d in days}


def test_readiness(monkeypatch):
    spec = h.load_spec()
    sp = h.split_of(spec)
    all_days = h.days_between(sp["dev_from"], sp["holdout_to"])
    after = date(2026, 12, 30)
    monkeypatch.setattr(perps_rec, "coverage", lambda syms, root=None: fake_cov(all_days))
    assert h.readiness(spec, today=after)["ready"]
    r = h.readiness(spec, today=date(2026, 12, 29))
    assert not r["ready"] and "not complete" in r["why"][0]
    missing = {date(2026, 12, d) for d in (15, 16, 17, 18, 19, 20, 21, 22)}  # recorder down: dev too short
    monkeypatch.setattr(perps_rec, "coverage", lambda syms, root=None: fake_cov([d for d in all_days if d not in missing]))
    r = h.readiness(spec, today=after)
    assert not r["ready"] and r["dev_days"] == 3 and any("dev has 3" in w for w in r["why"]) and any("in all" in w for w in r["why"])
    monkeypatch.setattr(perps_rec, "coverage", lambda syms, root=None: fake_cov(all_days, syms=2))  # too few instruments a day
    assert not h.readiness(spec, today=after)["ready"]
    monkeypatch.setattr(perps_rec, "coverage", lambda syms, root=None: fake_cov(all_days, hours=19))  # < 20 h a day
    assert h.readiness(spec, today=after)["dev_days"] == 0


def test_readiness_says_early_when_the_split_can_no_longer_be_filled(monkeypatch):
    spec = h.load_spec()
    sp = h.split_of(spec)
    all_days = h.days_between(sp["dev_from"], sp["holdout_to"])
    today = date(2026, 12, 23)

    def recorded(*lost):
        days = [d for d in all_days if d < today and d.day not in lost]
        monkeypatch.setattr(perps_rec, "coverage", lambda syms, root=None: fake_cov(days))
        return h.readiness(spec, today=today)

    r = recorded(15)  # 7 days recorded; 12-23 to 12-25 and the hold-out can still come: 10 + 4
    assert not r["ready"] and r["best_case"] == {"dev_days": 10, "holdout_days": 4} and r["out_of_reach"] == []
    r = recorded(15, 18)  # 9 + 4 = 13 of 14
    assert len(r["out_of_reach"]) == 1 and "13 usable days in all" in r["out_of_reach"][0]
    r = recorded(15, 18, 19, 21)  # what really happened: 7 of 8 dev days and 11 of 14 at best
    assert r["best_case"] == {"dev_days": 7, "holdout_days": 4}
    assert [w.split(",")[0] for w in r["out_of_reach"]] == ["dev can reach 7 usable days at best", "11 usable days in all at best"]
    with pytest.raises(h.HarnessError, match="amendment"):
        h.require_ready(r)
    assert h.readiness(spec, today=date(2026, 12, 30))["best_case"]["holdout_days"] == 0  # a day that is over and was not recorded is lost


# -- selection, statistics, report -----------------------------------------------------------------------------------------

def trades_of(per_set, gross_add=2.0):
    rows = []
    for i, xs in per_set.items():
        for k, x in enumerate(xs):
            rows.append({"set": i, "day": "2026-12-17", "symbol": "SOLUSDT", "net_bps": x, "gross_bps": x + gross_add, "net_bps_vip3": x + 1,
                         "net_usd": x * 1.6, "exit_t": pd.Timestamp("2026-12-17 03:00", tz="UTC") + pd.Timedelta(minutes=k), "exit_reason": "target" if x > 0 else "stop"})
    return pd.DataFrame(rows, columns=["set", "day", "symbol", "net_bps", "gross_bps", "net_bps_vip3", "net_usd", "exit_t", "exit_reason"])


def test_choose_set_needs_ten_trades_and_ties_go_to_the_lower_index():
    spec = h.load_spec()
    sets = param_sets(spec)
    a = [5.0, -3.0] * 6  # same series twice: tie
    t = trades_of({0: [9.0] * 3, 1: a, 2: a, 3: [20.0, 1.0] * 4})
    assert h.choose_set(spec, t, sets) == 1  # set 0 has 3 trades, 3 has 8
    assert h.choose_set(spec, trades_of({0: [1.0] * 9}), sets) is None


def test_set_table_counts():
    spec = h.load_spec()
    sets = param_sets(spec)
    t = trades_of({0: [4.0, -2.0, 6.0]})
    cnt = pd.DataFrame([{"set": 0, "day": "d", "symbol": "SOLUSDT", "signals": 7}])
    tab = h.set_table(t, sets, cnt)
    r = tab.iloc[0]
    assert r["trades"] == 3 and r["signals"] == 7 and abs(r["mean_net_bps"] - 8 / 3) < 1e-9 and tab.iloc[1]["trades"] == 0


def test_hold_stats_verdicts():
    spec = h.load_spec()
    hours = (pd.Timestamp("2026-12-26", tz="UTC"), pd.Timestamp("2026-12-30", tz="UTC"))
    rng = pd.Series(range(40)).apply(lambda i: 30.0 + (i % 7) - 3).tolist()
    good = h.hold_stats(spec, trades_of({0: rng}), 0, [0.1, 0.2, 0.05], hours)
    assert good["trades"] == 40 and good["ci_lo"] > 0 and good["mean_gross_bps"] > good["mean_net_bps_retail"]
    few = h.hold_stats(spec, trades_of({0: rng[:12]}), 0, [], hours)
    assert few["verdict"] == "no evidence" and any("too few trades" in r for r in few["reasons"])
    bad = h.hold_stats(spec, trades_of({0: [-20.0 + (i % 5) for i in range(40)]}, gross_add=-1.0), 0, [], hours)
    assert bad["verdict"] == "negative" and any("kill rule" in r for r in bad["reasons"])
    none = h.hold_stats(spec, trades_of({}), 0, [], hours)
    assert none["trades"] == 0 and none["verdict"] == "no evidence"


def test_report_template_dry_and_final(tmp_path):
    spec = h.load_spec()
    sets = param_sets(spec)
    t = trades_of({0: [4.0, -2.0, 6.0]})
    tab = h.set_table(t, sets, pd.DataFrame())
    prov = {"spec_hash": "a" * 64, "commit": "abc1234567", "dirty": False, "run_at": "now", "frozen_problems": []}
    dev = {"dry_run": True, "days": ["2026-12-16", "2026-12-17"], "chosen_index": None, "chosen_params": None, "provenance": prov}
    rep = h.render_report(spec, dev, tab, None, t)
    assert rep.splitlines()[0] == "# DRY RUN - NOT A VERDICT" and "none (no set has enough dev trades)" in rep
    dev2 = {**dev, "dry_run": False, "chosen_index": 0, "chosen_params": sets[0]}
    hold = {"days": ["2026-12-26", "2026-12-29"], "set": 0, "provenance": prov, "exit_reasons": {"stop": 1}, "per_symbol": [],
            "stats": h.hold_stats(spec, t, 0, [], (pd.Timestamp("2026-12-26", tz="UTC"), pd.Timestamp("2026-12-30", tz="UTC")))}
    rep2 = h.render_report(spec, dev2, tab, hold, t)
    assert "DRY RUN" not in rep2 and "**Verdict: no evidence**" in rep2 and "read once" in rep2


def test_cli_verify_ready_and_freeze_refusal(tmp_path, capsys):
    from f4_18.__main__ import main

    assert main(["freeze"]) == 2  # already frozen: a re-freeze is an amendment
    assert main(["ready", "--root", str(tmp_path)]) == 1
    assert '"ready": false' in capsys.readouterr().out
    capsys.readouterr()
    for cmd in ("dry-run", "dev", "holdout", "run"):  # closed 2026-12-26: nothing may read the recorded days any more
        assert main([cmd, "--root", str(tmp_path), "--out", str(tmp_path / "o")]) == 2
        assert "H01 v2 is closed" in capsys.readouterr().err
    assert not (tmp_path / "o").exists()
