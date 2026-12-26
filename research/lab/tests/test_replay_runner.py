"""F4-05 replay runner: instance files, windows, parsing, dispatch, failed runs, and (Docker + live DB, read only) the
F3-21 grid-sol segment A digest and the repeat run.

Unit tests need nothing. The `replay` tests need Docker, the image `f332-rust:1.96` and the stack database (read only);
they are skipped when one is missing. Failed runs are stored in the scratch DB of `LAB_TEST_DSN` (else a recording writer).
"""
import copy
import json
import subprocess
from datetime import timezone
from pathlib import Path

import pandas as pd
import pytest
import yaml

from lab import registry
from lab import run as lab_run
from lab.engine import replay_runner as rr

REPO = rr.REPO
HYP = REPO / "research" / "lab" / "hypotheses"
F321 = REPO / "research" / "f3_plugins"
SEG_A = ("2026-12-07T01:49:00Z", "2026-12-07T15:22:00Z")  # research/f3_plugins/segments.txt, segment A


def spec(name="H05"):
    return registry.load_spec(HYP / f"{name}.yaml")


# -- instance files ---------------------------------------------------------------------------------------------------------

def test_h05_instance_differs_from_the_base_only_in_the_grid_keys_and_instruments():
    s = spec("H05")
    base = rr.load_base(s)
    params = {"spacing_bps": "80", "trend_stop_bps": "400"}
    insts = rr.instance_specs(s, base, params)
    assert [i[0] for i in insts] == ["grid-sol", "grid-sol-xrpusdt", "grid-sol-dogeusdt"]
    for label, inst, symbols in insts:
        changed = rr.diff_keys(base, inst)
        assert changed - {"id", "instruments"} == {"params.spacing_bps", "params.trend_stop_bps"}, (label, changed)
        assert inst["instruments"] == [f"binance_usdm:{symbols[0]}:perp"]
        assert inst["params"]["spacing_bps"] == "80" and inst["params"]["trend_stop_bps"] == "400"
        assert inst["limits"] == base["limits"] and inst["fee_tier"] == base["fee_tier"] and inst["latency"] == base["latency"]
    # the f3_21 set on the base's own instrument is the committed file, key for key
    same = rr.instance_specs(s, base, s["grid"]["f3_21_set"])[0][1]
    assert same == base


def test_instance_survives_a_yaml_round_trip_with_string_values(tmp_path):
    s = spec("H05")
    inst = rr.instance_specs(s, rr.load_base(s), {"spacing_bps": "50", "trend_stop_bps": "250"})[0][1]
    f = tmp_path / "i.yaml"
    f.write_text(yaml.safe_dump(inst, sort_keys=False), encoding="utf-8")
    assert yaml.safe_load(f.read_text(encoding="utf-8")) == inst
    assert isinstance(inst["params"]["spacing_bps"], str)


def test_pairs_stays_one_instance_with_both_legs():
    s = spec("H07")
    base = rr.load_base(s)
    (label, inst, symbols), = rr.instance_specs(s, base, {"entry_z": "2.5", "exit_z": "0"})
    assert label == "pairs-eth-btc" and symbols == ["ETHUSDT", "BTCUSDT"]
    assert rr.diff_keys(base, inst) == {"params.entry_z", "params.exit_z"}


def test_cross_fills_are_on_for_new_hypotheses_and_off_for_the_ones_registered_before():
    params = {"spacing_bps": "80", "trend_stop_bps": "400"}
    old = spec("H05")
    base = rr.load_base(old)
    assert all("paper_cross_fill" not in inst for _, inst, _ in rr.instance_specs(old, base, params))
    for new in ({**old, "version": 2}, {**old, "id": "H99"}):
        assert all(inst["paper_cross_fill"] is True for _, inst, _ in rr.instance_specs(new, base, params))
        off = {**new, "plugin": {**new["plugin"], "paper_cross_fill": False}}
        for _, inst, _ in rr.instance_specs(off, {**base, "paper_cross_fill": True}, params):
            assert "paper_cross_fill" not in inst
    with pytest.raises(rr.ReplayError, match="not true or false"):
        rr.instance_specs({**old, "plugin": {**old["plugin"], "paper_cross_fill": "no"}}, base, params)


def test_a_key_that_is_not_a_grid_axis_is_refused():
    s = spec("H05")
    with pytest.raises(rr.ReplayError, match="not grid axes"):
        rr.instance_specs(s, rr.load_base(s), {"levels": "9"})


def test_base_config_must_be_the_blob_the_spec_names():
    s = copy.deepcopy(spec("H05"))
    s["plugin"]["base_config_git_blob"] = "0" * 40
    with pytest.raises(rr.ReplayError, match="blob"):
        rr.load_base(s)


def test_every_plugin_hypothesis_builds_its_instances():
    for name in ("H05", "H06", "H07"):
        s = spec(name)
        base = rr.load_base(s)
        for params in lab_run.param_sets(s):
            for _, inst, _ in rr.instance_specs(s, base, params):
                assert rr.diff_keys(base, inst) - {"id", "instruments"} <= {f"params.{k}" for k in params}


# -- windows ----------------------------------------------------------------------------------------------------------------

def test_pieces_cut_at_segments_and_drop_short_ones():
    seg = [("2026-12-10T00:00:00Z", "2026-12-10T05:00:00Z"), ("2026-12-10T06:00:00Z", "2026-12-10T06:30:00Z"),
           ("2026-12-10T08:00:00Z", "2026-12-10T12:00:00Z")]
    keep, skipped = rr.pieces(("2026-12-10T01:00:00Z", "2026-12-10T10:00:00Z"), segments=seg)
    assert [(a.isoformat(), b.isoformat(), w) for a, b, w in keep] == [
        ("2026-12-10T01:00:00+00:00", "2026-12-10T05:00:00+00:00", 0),
        ("2026-12-10T08:00:00+00:00", "2026-12-10T10:00:00+00:00", 0)]
    assert len(skipped) == 1 and skipped[0]["from"] == "2026-12-10T06:00:00Z"


def test_warmup_is_spent_inside_the_piece_never_before_the_window():
    keep, skipped = rr.pieces(("2026-12-10T00:00:00Z", "2026-12-10T08:30:00Z"), segments=False, warmup=480)
    assert skipped and keep == []  # 510 min - 480 min < 1 h
    keep, skipped = rr.pieces(("2026-12-10T00:00:00Z", "2026-12-10T12:00:00Z"), segments=False, warmup=480)
    (a, b, w), = keep
    assert a.isoformat() == "2026-12-10T08:00:00+00:00" and w == 480 and not skipped  # data read: from a - 480 min = window start


def test_no_usable_piece_is_an_aborted_run_not_a_crash(tmp_path):
    s = spec("H07")  # warmup 480
    out = rr.run(s, {"entry_z": "2", "exit_z": "0.5"}, window=("2026-12-10T00:00:00Z", "2026-12-10T06:00:00Z"), segments=False,
                 out_dir=tmp_path, bin_name="none", commit="x")
    assert out["status"] == "aborted" and out["digest"] is None and "no usable piece" in out["metrics"]["error"]


# -- parsing ----------------------------------------------------------------------------------------------------------------

def fills_frame(rows):
    df = pd.DataFrame(rows, columns=["ts", "instrument", "side", "price", "qty", "role", "fee"])
    df["ts"] = pd.to_datetime(df["ts"], utc=True)
    return df


def test_trips_are_flat_to_flat_net_of_fees_and_the_open_rest_is_marked():
    f = fills_frame([("2026-12-10T00:00:00Z", "v:SOLUSDT:perp", "buy", "100", "2", "maker", "0.04"),
                     ("2026-12-10T00:10:00Z", "v:SOLUSDT:perp", "sell", "101", "2", "maker", "0.04"),
                     ("2026-12-10T00:20:00Z", "v:SOLUSDT:perp", "sell", "100", "1", "maker", "0.02")])
    # the second trip is still open: marked at its last fill price (F4-16), and to the piece total when it is given
    assert rr.trips(f) == pytest.approx([1.92, -0.02])
    assert rr.trips(f, total=1.5) == pytest.approx([1.92, -0.42])


def test_hourly_usd_is_the_equity_change_per_utc_hour_and_zero_outside():
    ts = pd.date_range("2026-12-10T00:30:00Z", "2026-12-10T03:00:00Z", freq="min", tz="UTC")
    eq = pd.DataFrame({"ts": ts, "equity": [10000 + i * 0.1 for i in range(len(ts))]})
    h = rr.hourly_usd(eq, pd.Timestamp("2026-12-10T00:30:00Z"), pd.Timestamp("2026-12-10T03:00:00Z"))
    assert len(h) == 3 and h.sum() == pytest.approx(eq["equity"].iloc[-1] - eq["equity"].iloc[0], abs=0.11)
    assert h.iloc[1] == pytest.approx(6.0, abs=0.11)  # 60 minutes x 0.1


def test_run_is_registered_for_kind_plugin():
    assert lab_run.RUNNERS["plugin"] == "lab.engine.replay_runner:run"
    assert lab_run.resolve("plugin") is rr.run


# -- `lab run --jobs` -------------------------------------------------------------------------------------------------------

def test_lab_run_hands_jobs_to_the_replay_runner_and_refuses_what_it_cannot_do(monkeypatch, capsys):
    import lab.data.db  # noqa: PLC0415

    seen = []

    def fake(spec, params, **options):
        seen.append(options.get("jobs"))
        return {"engine": "test", "status": "ok", "metrics": {}, "digest": "d", "config_hash": "c", "output_path": None}

    monkeypatch.setattr(lab_run, "resolve", lambda kind: fake)
    monkeypatch.setattr(lab.data.db, "connect", lambda *a, **k: None)
    args = ["H05", "--from", SEG_A[0], "--to", SEG_A[0].replace("T01", "T02"), "--dry-run"]
    assert lab_run.main(args) == 0 and lab_run.main([*args, "--jobs", "4"]) == 0 and seen == [1, 4]
    for bad in ("5", "0"):
        assert lab_run.main([*args, "--jobs", bad]) == 2
        assert "1 to 4" in capsys.readouterr().err
    assert lab_run.main(["H01", *args[1:], "--jobs", "2"]) == 2  # kind event
    assert "one at a time" in capsys.readouterr().err and seen == [1, 4]


# -- failed replay = failed run ---------------------------------------------------------------------------------------------

def test_a_failed_replay_is_stored_as_a_failed_run(monkeypatch, tmp_path, request):
    s = spec("H05")
    monkeypatch.setattr(rr, "binary", lambda repo=REPO, build=True: ("replay_none", "c0ffee"))

    def boom(*a, **k):
        raise rr.ReplayError("replay failed (x): database is gone")

    monkeypatch.setattr(rr, "run_replay", boom)
    stored = []
    # rows of these tests carry engine "test" (conftest.assert_scratch refuses a scratch DB holding any other engine)
    def as_test(w):
        return lambda spec, params, out, *, window, fold: w(spec, params, {**out, "engine": "test"}, window=window, fold=fold)

    write = as_test(lab_run.db_writer(request.getfixturevalue("db"))) if _has_dsn() else (
        lambda spec, params, out, *, window, fold: stored.append((params, out, fold)) or 1)
    if _has_dsn():
        registry.register(request.getfixturevalue("db"), s)
    out = lab_run.execute(s, {"spacing_bps": "30", "trend_stop_bps": "250"}, window=SEG_A, fold=3, write=write,
                          options={"segments": False, "out_dir": tmp_path})
    assert out["status"] == "failed" and "database is gone" in out["metrics"]["error"] and out["digest"] is None
    if _has_dsn():
        conn = request.getfixturevalue("db")
        with conn.cursor() as cur:
            cur.execute("SELECT status, fold, metrics->>'error', engine FROM lab_runs WHERE id = %s", (out["run_id"],))
            row = cur.fetchone()
        assert row[0] == "failed" and row[1] == 3 and "database is gone" in row[2]
    else:
        assert stored and stored[0][1]["status"] == "failed" and stored[0][2] == 3


def _has_dsn():
    import os  # noqa: PLC0415
    return bool(os.environ.get("LAB_TEST_DSN"))


def test_the_binary_is_keyed_by_the_rust_sources_not_by_the_commit(tmp_path, monkeypatch):
    def git(*args):
        subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", *args], cwd=tmp_path, check=True, capture_output=True)

    def commit(path, text):
        (tmp_path / path).parent.mkdir(exist_ok=True)
        (tmp_path / path).write_text(text, encoding="utf-8")
        git("add", ".")
        git("commit", "-qm", path)
        return rr.source_key(tmp_path)

    git("init", "-q")
    for p in ("migrations/1.sql", "Cargo.toml", "Cargo.lock"):
        (tmp_path / p).parent.mkdir(exist_ok=True)
        (tmp_path / p).write_text("1", encoding="utf-8")
    first = commit("crates/a.rs", "fn a() {}")
    assert commit("research.py", "1") == first
    second = commit("crates/a.rs", "fn b() {}")
    assert second != first and commit("migrations/1.sql", "2") not in (first, second)
    assert commit("crates/a.rs", "fn a() {}") != first  # the migration is another one now

    # a volume without this state of the sources: cleaned, then built, whatever a binary named after the commit says
    calls = []
    answers = iter((3, 0, 0))
    monkeypatch.setattr(rr, "_docker", lambda args, **kw: calls.append(args[-1]) or subprocess.CompletedProcess(args, next(answers), "", ""))
    rr.binary(tmp_path)
    assert calls[2].index("flock") < calls[2].index("cargo clean") < calls[2].index("cargo build")
    monkeypatch.setattr(rr, "_docker", lambda args, **kw: subprocess.CompletedProcess(args, 125, "", "no such image"))
    with pytest.raises(rr.ReplayError, match="no such image"):
        rr.binary(tmp_path)


# -- Docker + live database (read only) -------------------------------------------------------------------------------------

def _replay_available():
    try:
        if subprocess.run(["docker", "image", "inspect", rr.IMAGE], capture_output=True).returncode:
            return False
        from lab.data.db import connect  # noqa: PLC0415
        connect().close()
        return True
    except Exception:  # noqa: BLE001
        return False


replay = pytest.mark.skipif(not _replay_available(), reason="needs Docker image f332-rust:1.96 and the stack database")


@pytest.fixture(scope="module")
def data_conn():
    from lab.data.db import connect  # noqa: PLC0415
    c = connect()
    yield c
    c.close()


@pytest.fixture(scope="module")
def segment_a(data_conn, tmp_path_factory):
    """grid-sol, F3-21 set, segment A, twice (the same `replay` binary, own output directories)."""
    s = spec("H05")
    s = copy.deepcopy(s)
    s["data_spec"]["instruments"] = ["SOLUSDT"]  # F3-21 ran SOL only
    params = s["grid"]["f3_21_set"]
    outs = []
    for i in (1, 2):
        outs.append(rr.run(s, params, window=SEG_A, fold=i, conn=data_conn, segments=False,
                           out_dir=tmp_path_factory.mktemp(f"seg_a_{i}"), jobs=1))
    return s, outs


@replay
def test_f321_grid_sol_segment_a_reproduces_its_digest(segment_a):
    _, (first, _) = segment_a
    stored = json.loads((F321 / "results.json").read_text(encoding="utf-8"))["grid-sol"]["per_segment"]["A"]
    (rep,) = first["metrics"]["replays"]
    assert first["status"] == "ok"
    assert rep["digest"].startswith(stored["digest"]), (rep["digest"], stored)
    assert rep["fills"] == stored["fills"]
    assert first["metrics"]["pnl_usd"] == pytest.approx(stored["pnl"], abs=0.01)
    assert first["metrics"]["fees_usd"] == pytest.approx(stored["fees"], abs=0.01)


@replay
def test_a_sampled_run_done_twice_gives_the_same_digest_and_metrics(segment_a):
    _, (first, second) = segment_a
    assert first["digest"] == second["digest"] and first["config_hash"] == second["config_hash"]
    assert first["metrics"]["per_hour_net_bps"] == second["metrics"]["per_hour_net_bps"]
    m = first["metrics"]
    assert len(m["per_hour_net_bps"]) == 15  # 01:00 .. 15:00 UTC hours that touch 01:49 - 15:22
    assert m["trades"] >= 1 and m["fills"] == 235
    for h in (5, 30, 300):
        assert m[f"mean_markout_{h}s_bps"] is not None
    assert m["markout_maker_30s_n"] > 0


@replay
def test_segment_a_markouts_match_the_engine_s_own_within_a_tolerance(segment_a):
    """The replay engine's markouts (markouts.csv, 5 / 30 s) vs the ones from pf_book here: same sign and magnitude."""
    _, (first, _) = segment_a
    stored = json.loads((F321 / "results.json").read_text(encoding="utf-8"))["grid-sol"]["engine_maker_markouts"]["A"]
    m = first["metrics"]
    for h in ("5", "30"):
        assert m[f"markout_maker_{h}s_bps"] == pytest.approx(float(stored[h]["bps"]), abs=0.5)


def test_utc_helpers():
    assert rr._iso("2026-12-07T01:49:00Z") == "2026-12-07T01:49:00Z"  # noqa: SLF001
    assert rr._utc("2026-12-07T01:49:00Z").tzinfo == timezone.utc  # noqa: SLF001
    assert Path(rr.DEFAULT_OUT).parts[-3:] == ("f3_plugins", "out", "lab")


@replay
def test_three_instruments_cut_at_the_recorded_holes_through_lab_run(data_conn, tmp_path):
    """H05 on segment C (2 h, three perps) through `lab.run.execute`, window cut by `pf.segments` as `lab run` does it."""
    s = spec("H05")
    window = ("2026-12-11T22:43:00Z", "2026-12-12T00:45:00Z")
    out = lab_run.execute(s, {"spacing_bps": "30", "trend_stop_bps": "250"}, window=window, fold=0, conn=data_conn,
                          options={"out_dir": tmp_path})
    m = out["metrics"]
    assert out["status"] == "ok", m.get("error")
    assert out["build_commit"] and len(m["replays"]) >= 3 and {r["instance"] for r in m["replays"]} == {
        "grid-sol", "grid-sol-xrpusdt", "grid-sol-dogeusdt"}
    assert len(m["per_hour_net_bps"]) == 3 and out["digest"] and Path(out["output_path"]).is_dir()


@replay
def test_pairs_spends_its_warmup_inside_the_window(data_conn, tmp_path):
    s = spec("H07")
    window = ("2026-12-12T21:37:00Z", "2026-12-13T07:00:00Z")  # segment E start + 9 h 23 min
    out = rr.run(s, {"entry_z": "2", "exit_z": "0.5"}, window=window, fold=0, conn=data_conn, out_dir=tmp_path)
    assert out["status"] == "ok", out["metrics"].get("error")
    (rep,) = out["metrics"]["replays"]
    assert rep["from"] == "2026-12-13T05:37:00Z" and rep["warmup_mins"] == 480  # first order at or after 05:37, data from 21:37
    assert len(out["metrics"]["per_hour_net_bps"]) == 10


@replay
def test_three_instruments_give_the_same_digest_with_one_and_two_jobs(data_conn, tmp_path):
    s = spec("H05")
    window = ("2026-12-11T22:43:00Z", "2026-12-12T00:45:00Z")
    one, two = (lab_run.execute(s, {"spacing_bps": "30", "trend_stop_bps": "250"}, window=window, fold=0, conn=data_conn,
                                options={"out_dir": tmp_path / str(j), "jobs": j}) for j in (1, 2))
    assert one["status"] == two["status"] == "ok", (one["metrics"].get("error"), two["metrics"].get("error"))
    assert one["digest"] == two["digest"] and one["config_hash"] == two["config_hash"]
    assert one["metrics"]["per_hour_net_bps"] == two["metrics"]["per_hour_net_bps"] and len(two["metrics"]["replays"]) >= 3
