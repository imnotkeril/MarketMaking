"""Read-only access to the stack's TimescaleDB for the lab (F4-01).

Connection: `LAB_DATA_DSN` (libpq DSN) if set, else 127.0.0.1:${MM_TSDB_PORT:-5434} with the credentials of the repo `.env`
(this checkout's, else the main checkout's when running in a git worktree). The password is read, never printed.
Every session is read-only (`default_transaction_read_only`), with a modest work_mem and no parallel workers, so a lab
query cannot write and does not crowd out the live services.
"""
import os
from pathlib import Path

import pandas as pd
import psycopg2

REPO = Path(__file__).resolve().parents[3]
OPTIONS = "-c default_transaction_read_only=on -c work_mem=32MB -c max_parallel_workers_per_gather=0 -c statement_timeout=900000"
WRITE_OPTIONS = "-c work_mem=64MB -c max_parallel_workers_per_gather=0 -c statement_timeout=3600000"


def main_checkout(repo=REPO):
    """The main checkout of a git worktree (`.git` is a file there), else `repo` itself."""
    git = repo / ".git"
    if git.is_file():
        gitdir = Path(git.read_text(encoding="utf-8").split(":", 1)[1].strip())
        if not gitdir.is_absolute():
            gitdir = (repo / gitdir).resolve()
        return gitdir.parents[2]  # <main>/.git/worktrees/<name>
    return repo


def _env():
    env = {}
    for root in dict.fromkeys((REPO, main_checkout())):
        path = root / ".env"
        if path.exists():
            for line in path.read_text(encoding="utf-8").splitlines():
                line = line.strip()
                if line and not line.startswith("#") and "=" in line:
                    k, v = line.split("=", 1)
                    env.setdefault(k.strip(), v.strip().strip('"').strip("'"))
            break
    env.update({k: v for k, v in os.environ.items() if k.startswith(("POSTGRES_", "MM_TSDB"))})
    return env


def connect(dsn=None, *, readonly=True):
    """Read-only by default. `readonly=False` is for `lab.data.archive` only (it writes into schema lab_archive)."""
    dsn = dsn or os.environ.get("LAB_DATA_DSN")
    options = OPTIONS if readonly else WRITE_OPTIONS
    if dsn:
        conn = psycopg2.connect(dsn, options=options)
    else:
        e = _env()
        if "POSTGRES_PASSWORD" not in e:
            raise RuntimeError("no database credentials: set LAB_DATA_DSN or POSTGRES_PASSWORD, or keep the repo .env")
        conn = psycopg2.connect(
            host=e.get("MM_TSDB_HOST", "127.0.0.1"), port=int(e.get("MM_TSDB_PORT", "5434")),
            user=e.get("POSTGRES_USER", "mm_bot"), password=e["POSTGRES_PASSWORD"], dbname=e.get("POSTGRES_DB", "mm_bot"),
            options=options,
        )
    conn.set_session(readonly=readonly, autocommit=readonly)
    return conn


def frame(conn, sql, params=None):
    """Run one SELECT and return a DataFrame (column names from the cursor)."""
    with conn.cursor() as cur:
        cur.execute(sql, params)
        cols = [d[0] for d in cur.description]
        return pd.DataFrame(cur.fetchall(), columns=cols)


def rows(conn, sql, params=None):
    with conn.cursor() as cur:
        cur.execute(sql, params)
        return cur.fetchall()
