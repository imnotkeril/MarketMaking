"""AL-07: status per hypothesis (`lab_status`, `python -m lab status`) and its column on the board."""
import uuid

import psycopg2
import pytest
from conftest import REPO, TEST_ENGINE, apply_sql

from lab import board, registry, status

UP = REPO / "migrations" / "20260101000033_lab_status.up.sql"
DOWN = REPO / "migrations" / "20260101000033_lab_status.down.sql"


def register(conn):
    s = {"id": f"S{uuid.uuid4().hex[:10]}", "version": 1, "family": "test-status", "statement": "test",
         "data_spec": {"source": "pf_bbo"}, "grid": {"k": [1]}, "objective": "sharpe", "exposure": {}}
    registry.register(conn, s)
    return s["id"]


def next_version(conn, hid):
    s = {"id": hid, "version": 2, "family": "test-status", "statement": "test", "data_spec": {"source": "pf_bbo"},
         "grid": {"k": [2]}, "objective": "sharpe", "exposure": {}}
    registry.register(conn, s)


@pytest.fixture
def without_table(db):
    apply_sql(db, DOWN)
    yield db


@pytest.fixture
def table(db):
    apply_sql(db, UP)
    yield db
    db.rollback()
    apply_sql(db, DOWN)  # lab_status references lab_hypotheses: the other modules drop that table


def cells(text):
    lines = [ln for ln in text.splitlines() if ln.startswith("|")]
    head, _, *rows = [[c.strip() for c in ln.split("|")[1:-1]] for ln in lines]
    return {r[0]: dict(zip(head, r, strict=True)) for r in rows}


def run_cli(conn, monkeypatch, *argv):
    monkeypatch.setattr(registry, "connect", lambda: conn)
    return status.main(list(argv))


def test_no_row_means_candidate_and_the_newest_row_counts(table, monkeypatch, capsys):
    hid = register(table)
    assert (hid, 1) not in status.latest(table)
    assert run_cli(table, monkeypatch) == 0
    assert cells(capsys.readouterr().out)[f"{hid}@v1"]["status"] == "candidate"
    assert run_cli(table, monkeypatch, hid, "paper", "--note", "first") == 0
    assert run_cli(table, monkeypatch, hid, "retired", "--note", "costs | changed") == 0
    capsys.readouterr()
    assert run_cli(table, monkeypatch, hid) == 0
    row = cells(capsys.readouterr().out)[f"{hid}@v1"]
    assert (row["status"], row["note"]) == ("retired", "costs / changed")
    assert status.latest(table)[(hid, 1)]["status"] == "retired"
    with table.cursor() as cur:
        cur.execute("SELECT count(*) FROM lab_status WHERE hypothesis_id = %s", (hid,))
        assert cur.fetchone()[0] == 2


def test_a_status_belongs_to_one_version_the_latest_by_default(table, monkeypatch, capsys):
    hid = register(table)
    next_version(table, hid)
    assert run_cli(table, monkeypatch, hid, "paper") == 0
    assert run_cli(table, monkeypatch, hid, "retired", "--version", "1") == 0
    got = status.latest(table)
    assert (got[(hid, 1)]["status"], got[(hid, 2)]["status"]) == ("retired", "paper")
    capsys.readouterr()


def test_unknown_names_are_refused_and_nothing_is_written(table, monkeypatch, capsys):
    hid = register(table)
    assert run_cli(table, monkeypatch, "NOPE", "paper") == 1
    assert run_cli(table, monkeypatch, hid, "paper", "--version", "7") == 1
    with pytest.raises(SystemExit):
        run_cli(table, monkeypatch, hid, "live")
    with pytest.raises(SystemExit):
        run_cli(table, monkeypatch, hid, "--note", "no status")
    assert (hid, 1) not in status.latest(table)
    capsys.readouterr()


def test_rows_cannot_be_changed_or_removed(table, monkeypatch, capsys):
    hid = register(table)
    run_cli(table, monkeypatch, hid, "paper")
    for sql in ("UPDATE lab_status SET status = 'retired'", "DELETE FROM lab_status", "TRUNCATE lab_status"):
        with table.cursor() as cur, pytest.raises(psycopg2.Error, match="append-only"):
            cur.execute(sql)
        table.rollback()
    capsys.readouterr()


def test_migration_up_down_up_and_twice(table):
    def there():
        with table.cursor() as cur:
            cur.execute("SELECT to_regclass('lab_status') IS NOT NULL,"
                        " (SELECT count(*) FROM pg_proc WHERE proname = 'lab_status_append_only_guard')")
            out = cur.fetchone()
        table.rollback()
        return out

    apply_sql(table, UP)  # idempotent
    assert there() == (True, 1)
    apply_sql(table, DOWN)
    apply_sql(table, DOWN)
    assert there() == (False, 0)
    apply_sql(table, UP)
    assert there() == (True, 1)


def test_the_board_shows_the_status_and_a_status_changes_no_verdict(table, monkeypatch, capsys):
    hid = register(table)
    registry.record_run(table, hid, 1, {"k": 1}, engine=TEST_ENGINE, status="ok")
    registry.save_result(table, hid, 1, verdict="evidence", metrics={"oos_trades": 40})
    key = f"{hid}@v1"

    def shown():
        rows = [r for r in board.fetch(table) if r[0] == hid]
        return cells(board.render(rows, status.latest(table)))[key]

    before = shown()
    run_cli(table, monkeypatch, hid, "retired")
    after = shown()
    assert (before.pop("status"), after.pop("status")) == ("candidate", "retired")
    assert before == after and after["verdict"] == "evidence"
    capsys.readouterr()


def test_the_board_marks_a_decay_flag():
    check = {"decay": True, "windows_looked_at": 3}
    rows = [("H01", 1, "f", "event", "no evidence", {"forward_check": check}, 1, 1),
            ("H02", 1, "f", "event", "no evidence", {"forward_check": {**check, "decay": False}}, 1, 1),
            ("H03", 1, "f", "event", "no evidence", {}, 1, 1)]
    by = cells(board.render(rows, {("H02", 1): {"status": "paper"}}))
    assert [by[f"H0{i}@v1"]["status"] for i in (1, 2, 3)] == ["candidate, DECAY (3 w)", "paper", "candidate"]
    assert cells(board.render(rows))["H01@v1"]["status"] == "-, DECAY (3 w)"


def test_a_database_without_the_table_still_works(without_table, monkeypatch, capsys):
    conn = without_table
    hid = register(conn)
    registry.save_result(conn, hid, 1, verdict="no evidence", metrics={})
    assert status.latest(conn) is None
    monkeypatch.setattr(registry, "connect", lambda: conn)
    assert board.main([]) == 0
    assert cells(capsys.readouterr().out)[f"{hid}@v1"]["status"] == "-"
    assert run_cli(conn, monkeypatch) == 0
    out = capsys.readouterr().out
    assert cells(out)[f"{hid}@v1"]["status"] == "-" and "20260101000033" in out
    assert run_cli(conn, monkeypatch, hid, "paper") == 1
    assert "20260101000033_lab_status.up.sql" in capsys.readouterr().out
