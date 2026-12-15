"""Shared test setup for `research/lab/tests`.

Puts `research/` on the path so `import lab` works from any cwd. The `lab_db` fixture needs `LAB_TEST_DSN` pointing at
a scratch TimescaleDB (never the stack database); without it the database tests are skipped.
"""
import os
import sys
from pathlib import Path

import pytest

RESEARCH = Path(__file__).resolve().parents[2]
REPO = RESEARCH.parent
LAB_UP = REPO / "migrations" / "20260101000025_lab.up.sql"
LAB_DOWN = REPO / "migrations" / "20260101000025_lab.down.sql"
TEST_ENGINE = "test"

if str(RESEARCH) not in sys.path:
    sys.path.insert(0, str(RESEARCH))


def apply_sql(conn, path):
    with conn, conn.cursor() as cur:
        cur.execute(path.read_text(encoding="utf-8"))


def assert_scratch(conn):
    """Refuse to drop anything unless every stored run was written by these tests."""
    with conn.cursor() as cur:
        cur.execute("SELECT to_regclass('lab_runs') IS NOT NULL")
        if not cur.fetchone()[0]:
            return
        cur.execute("SELECT count(*) FROM lab_runs WHERE engine <> %s", (TEST_ENGINE,))
        n = cur.fetchone()[0]
    conn.rollback()
    if n:
        pytest.exit(f"LAB_TEST_DSN has {n} non-test lab runs: not a scratch database, refusing to drop", 2)


@pytest.fixture(scope="session")
def lab_dsn():
    dsn = os.environ.get("LAB_TEST_DSN")
    if not dsn:
        pytest.skip("LAB_TEST_DSN not set (scratch TimescaleDB needed)")
    return dsn


@pytest.fixture(scope="session")
def lab_db(lab_dsn):
    import psycopg2

    conn = psycopg2.connect(lab_dsn)
    assert_scratch(conn)
    apply_sql(conn, LAB_DOWN)
    apply_sql(conn, LAB_UP)
    yield conn
    conn.close()


@pytest.fixture
def db(lab_db):
    lab_db.rollback()
    yield lab_db
    lab_db.rollback()
