"""F4-02 registry tests (scratch TimescaleDB via LAB_TEST_DSN)."""
import json
import os
import subprocess
import sys
import uuid

import psycopg2
import pytest
from conftest import LAB_DOWN, LAB_UP, RESEARCH, TEST_ENGINE, apply_sql

from lab import registry


def spec(hid=None, **kw):
    s = {
        "id": hid or f"T{uuid.uuid4().hex[:10]}",
        "version": 1,
        "family": "test-family",
        "statement": "Test hypothesis: noise has no edge.",
        "data_spec": {"source": "pf_bbo", "instruments": ["BTCUSDT"]},
        "grid": {"k": [1, 2, 3]},
        "objective": "sharpe",
        "exposure": {"rule1": "none"},
    }
    s.update(kw)
    return s


def run(conn, s, params, status="ok", **kw):
    return registry.record_run(conn, s["id"], s["version"], params, engine=TEST_ENGINE, status=status, **kw)


# --- pure hashing ---------------------------------------------------------------------------------------------------

def test_params_hash_is_canonical():
    assert registry.params_hash({"a": 1, "b": [1.0, 2.5]}) == registry.params_hash({"b": [1, 2.5], "a": 1.0})
    assert registry.params_hash({"a": 1}) != registry.params_hash({"a": 2})
    assert registry.params_hash({"a": True}) != registry.params_hash({"a": 1})


def test_validate_spec_rejects_missing_fields():
    s = spec()
    del s["grid"]
    with pytest.raises(registry.RegistryError, match="grid"):
        registry.validate_spec(s)
    with pytest.raises(registry.RegistryError, match="version"):
        registry.validate_spec(spec(version=0))


# --- database rules -------------------------------------------------------------------------------------------------

def test_register_is_idempotent_and_editable_until_first_run(db):
    s = spec()
    assert registry.register(db, s) == "inserted"
    assert registry.register(db, s) == "unchanged"
    assert registry.register(db, {**s, "statement": "edited before any run"}) == "updated"
    assert not registry.is_frozen(db, s["id"], 1)


def test_frozen_hypothesis_refuses_update_and_delete(db):
    s = spec()
    registry.register(db, s)
    run(db, s, {"k": 1})
    assert registry.is_frozen(db, s["id"], 1)
    with db.cursor() as cur, pytest.raises(psycopg2.Error, match="frozen"):
        cur.execute("UPDATE lab_hypotheses SET statement = 'changed' WHERE id = %s", (s["id"],))
    db.rollback()
    with db.cursor() as cur, pytest.raises(psycopg2.Error, match="frozen"):
        cur.execute("DELETE FROM lab_hypotheses WHERE id = %s", (s["id"],))
    db.rollback()
    with pytest.raises(registry.RegistryError, match="frozen"):
        registry.register(db, {**s, "grid": {"k": [1, 2, 3, 4]}})
    db.rollback()
    # A new version is the way to change it, and it starts with its own trial count.
    assert registry.register(db, {**s, "version": 2, "grid": {"k": [1, 2, 3, 4]}}) == "inserted"
    assert registry.trial_count(db, s["id"], 2) == 0
    assert registry.trial_count(db, s["id"], 1) == 1


def test_runs_are_append_only(db):
    s = spec()
    registry.register(db, s)
    rid = run(db, s, {"k": 1}, status="failed")
    for sql in ("UPDATE lab_runs SET status = 'ok' WHERE id = %s", "DELETE FROM lab_runs WHERE id = %s"):
        with db.cursor() as cur, pytest.raises(psycopg2.Error, match="append-only"):
            cur.execute(sql, (rid,))
        db.rollback()
    with db.cursor() as cur, pytest.raises(psycopg2.Error, match="append-only"):
        cur.execute("TRUNCATE lab_runs")
    db.rollback()
    with db.cursor() as cur:
        cur.execute("SELECT status FROM lab_runs WHERE id = %s", (rid,))
        assert cur.fetchone()[0] == "failed"
    db.rollback()


def test_trials_count_distinct_params_and_every_status(db):
    fam = f"fam-{uuid.uuid4().hex[:8]}"
    a, b = spec(family=fam), spec(family=fam)
    registry.register(db, a)
    registry.register(db, b)
    before = registry.trial_count(db)
    # Same params twice (two folds, key order and 1 vs 1.0 differ) = 1 trial.
    run(db, a, {"k": 1, "m": 2}, fold=0)
    run(db, a, {"m": 2.0, "k": 1}, fold=1)
    assert registry.trial_count(db, a["id"], 1) == 1
    # A failed run counts, and so does an aborted one.
    run(db, a, {"k": 2, "m": 2}, status="failed")
    run(db, a, {"k": 3, "m": 2}, status="aborted")
    assert registry.trial_count(db, a["id"], 1) == 3
    run(db, b, {"k": 1, "m": 2})
    assert registry.trial_count(db, b["id"], 1) == 1
    assert registry.trial_count(db, family=fam) == 4
    assert registry.trial_count(db) == before + 4
    with db.cursor() as cur:
        cur.execute("SELECT runs, ok_runs FROM lab_trials WHERE hypothesis_id = %s ORDER BY runs DESC", (a["id"],))
        assert cur.fetchall()[0] == (2, 2)
    db.rollback()


def test_run_rejects_unknown_status_and_unregistered_hypothesis(db):
    s = spec()
    with pytest.raises(registry.RegistryError):
        run(db, s, {"k": 1}, status="running")
    with pytest.raises(psycopg2.Error):
        run(db, s, {"k": 1})
    db.rollback()


def test_results_take_trials_from_runs(db):
    s = spec()
    registry.register(db, s)
    run(db, s, {"k": 1})
    run(db, s, {"k": 2}, status="failed")
    assert registry.save_result(db, s["id"], 1, verdict="reject", metrics={"dsr": 0.1}) == 2
    run(db, s, {"k": 3})
    assert registry.save_result(db, s["id"], 1, verdict="reject", metrics={"dsr": 0.2}) == 3
    with db.cursor() as cur:
        cur.execute("SELECT count(*), max(trials) FROM lab_results WHERE hypothesis_id = %s", (s["id"],))
        assert cur.fetchone() == (1, 3)
    db.rollback()


def test_list_marks_frozen(db):
    s, t = spec(family="list-fam"), spec(family="list-fam")
    registry.register(db, s)
    registry.register(db, t)
    run(db, s, {"k": 1})
    rows = {r["id"]: r for r in registry.list_hypotheses(db, "list-fam")}
    assert rows[s["id"]]["frozen"] and rows[s["id"]]["trials"] == 1
    assert not rows[t["id"]]["frozen"] and rows[t["id"]]["trials"] == 0


# --- CLI ------------------------------------------------------------------------------------------------------------

def _cli(dsn, *args):
    env = {**os.environ, "LAB_DSN": dsn, "PYTHONPATH": str(RESEARCH)}
    return subprocess.run([sys.executable, "-m", "lab", *args], capture_output=True, text=True, env=env, timeout=60,
                          check=False)


def test_cli_new_and_list(db, lab_dsn, tmp_path):
    s = spec(family=f"cli-{uuid.uuid4().hex[:6]}")
    import yaml

    f = tmp_path / "h.yaml"
    f.write_text(yaml.safe_dump(s), encoding="utf-8")
    bad = tmp_path / "bad.yaml"
    bad.write_text("id: X\n", encoding="utf-8")
    p = _cli(lab_dsn, "new", str(f))
    assert p.returncode == 0, p.stderr
    assert p.stdout.startswith("inserted") and s["id"] in p.stdout
    assert _cli(lab_dsn, "new", str(f)).stdout.startswith("unchanged")
    p = _cli(lab_dsn, "new", str(bad))
    assert p.returncode == 1 and "missing" in p.stderr
    p = _cli(lab_dsn, "list", "--family", s["family"], "--json")
    assert p.returncode == 0, p.stderr
    out = json.loads(p.stdout)
    assert [h["id"] for h in out["hypotheses"]] == [s["id"]]
    p = _cli(lab_dsn, "list", "--family", s["family"])
    assert p.returncode == 0 and s["id"] in p.stdout and "trials: global" in p.stdout


def test_main_dispatch_unknown_command(lab_dsn):
    p = _cli(lab_dsn, "nosuchcmd")
    assert p.returncode == 2 and "unknown command" in p.stderr
    p = _cli(lab_dsn, "--help")
    assert p.returncode == 0 and "new" in p.stdout and "list" in p.stdout


# --- migration ------------------------------------------------------------------------------------------------------

def test_down_then_up(db):
    def tables():
        with db.cursor() as cur:
            cur.execute("SELECT count(*) FROM pg_class WHERE relname IN"
                        " ('lab_hypotheses', 'lab_runs', 'lab_results', 'lab_trials', 'lab_trial_counts')")
            n = cur.fetchone()[0]
        db.rollback()
        return n

    assert tables() == 5
    apply_sql(db, LAB_DOWN)
    assert tables() == 0
    apply_sql(db, LAB_UP)
    apply_sql(db, LAB_UP)  # idempotent, like the other migrations
    assert tables() == 5
    s = spec()
    registry.register(db, s)
    run(db, s, {"k": 1})
    with db.cursor() as cur, pytest.raises(psycopg2.Error, match="append-only"):
        cur.execute("DELETE FROM lab_runs")
    db.rollback()
