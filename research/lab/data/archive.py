"""Copy whole UTC days of `pf_book` / `pf_bbo` into schema `lab_archive` (F4-01, the Q-F4-1 fallback).

    python -m lab.data.archive --oldest                 # the oldest recorded day of each table
    python -m lab.data.archive --day 2026-12-07 [--table pf_book]
    python -m lab.data.archive --verify                 # every copied day against its source, read-only

The sources keep their 30-day retention; the copies have none. Writes only into `lab_archive` (tables created on first
use, compressed like the sources: segment by venue, symbol; order by ts DESC); never drops, deletes or alters a source
table or its policies. Idempotent: a day listed in `lab_archive.copied_days` is skipped. A day is copied in one
REPEATABLE READ transaction (rows + ledger row), so a failed run leaves nothing behind, and the copied count must equal
the source count of the same snapshot. Only whole past UTC days are copied.
"""
import argparse
import time
from datetime import date, datetime, timedelta, timezone

from psycopg2 import extensions

from . import db

TABLES = ("pf_book", "pf_bbo")
BEST_BID = {"pf_book": "bid_px[1]::numeric", "pf_bbo": "bid::numeric"}  # numeric: an exact sum in any row order


def setup(conn, table):
    assert table in TABLES
    with conn, conn.cursor() as cur:
        cur.execute("CREATE SCHEMA IF NOT EXISTS lab_archive")
        cur.execute("""CREATE TABLE IF NOT EXISTS lab_archive.copied_days (
            tbl text NOT NULL, day date NOT NULL, rows bigint NOT NULL, seconds double precision NOT NULL,
            copied_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY (tbl, day))""")
        cur.execute(f"CREATE TABLE IF NOT EXISTS lab_archive.{table} (LIKE public.{table} INCLUDING DEFAULTS)")
        cur.execute(f"SELECT create_hypertable('lab_archive.{table}', by_range('ts', INTERVAL '1 day'), if_not_exists => TRUE)")
        cur.execute(f"CREATE INDEX IF NOT EXISTS {table}_sym_ts ON lab_archive.{table} (venue, symbol, ts DESC)")
        cur.execute("SELECT compression_enabled FROM timescaledb_information.hypertables "
                    "WHERE hypertable_schema = 'lab_archive' AND hypertable_name = %s", (table,))
        if not cur.fetchone()[0]:
            cur.execute(f"ALTER TABLE lab_archive.{table} SET (timescaledb.compress, "
                        "timescaledb.compress_segmentby = 'venue, symbol', timescaledb.compress_orderby = 'ts DESC')")


def copied(conn, table, day):
    """Rows the ledger holds for (table, day), else None (also before the first copy made the ledger). Reads only."""
    with conn, conn.cursor() as cur:
        cur.execute("SELECT to_regclass('lab_archive.copied_days') IS NOT NULL")
        if not cur.fetchone()[0]:
            return None
        cur.execute("SELECT rows FROM lab_archive.copied_days WHERE tbl = %s AND day = %s", (table, day))
        row = cur.fetchone()
    return row[0] if row else None


def copy_day(conn, table, day):
    """Copies one UTC day; returns (status, rows, seconds, compressed bytes of the archive chunk).
    A day already in the ledger is skipped before any DDL, so a rerun writes nothing."""
    assert table in TABLES
    if day + timedelta(days=1) > datetime.now(timezone.utc).date():
        raise ValueError(f"{day} is not a whole past UTC day")
    done = copied(conn, table, day)
    if done is not None:
        return "skipped", done, 0.0, chunk_bytes(conn, table, day)
    setup(conn, table)
    lo, hi = day, day + timedelta(days=1)
    t0 = time.monotonic()
    conn.set_isolation_level(extensions.ISOLATION_LEVEL_REPEATABLE_READ)
    try:
        with conn, conn.cursor() as cur:
            cur.execute(f"SELECT count(*) FROM lab_archive.{table} WHERE ts >= %s AND ts < %s", (lo, hi))
            if cur.fetchone()[0]:
                raise RuntimeError(f"lab_archive.{table} has rows of {day} but no ledger row: check by hand")
            cur.execute(f"SELECT count(*) FROM public.{table} WHERE ts >= %s AND ts < %s", (lo, hi))
            source = cur.fetchone()[0]
            cur.execute(f"INSERT INTO lab_archive.{table} SELECT * FROM public.{table} WHERE ts >= %s AND ts < %s", (lo, hi))
            if cur.rowcount != source or source == 0:
                raise RuntimeError(f"{table} {day}: copied {cur.rowcount} rows, source has {source}")
            seconds = time.monotonic() - t0
            cur.execute("INSERT INTO lab_archive.copied_days (tbl, day, rows, seconds) VALUES (%s, %s, %s, %s)",
                        (table, day, source, seconds))
    finally:
        conn.set_isolation_level(extensions.ISOLATION_LEVEL_READ_COMMITTED)
    with conn, conn.cursor() as cur:
        cur.execute(f"SELECT compress_chunk(c, if_not_compressed => TRUE) FROM show_chunks('lab_archive.{table}') c")
    return "copied", source, time.monotonic() - t0, chunk_bytes(conn, table, day)


def chunk_bytes(conn, table, day):
    rows = db.rows(conn, """
        SELECT coalesce(sum(s.after_compression_total_bytes), 0) FROM chunk_compression_stats(%s) s
        JOIN timescaledb_information.chunks c ON c.chunk_schema = s.chunk_schema AND c.chunk_name = s.chunk_name
        WHERE c.range_start >= %s AND c.range_start < %s""", (f"lab_archive.{table}", day, day + timedelta(days=1)))
    conn.commit()
    return int(rows[0][0])


def verify(conn, table, day):
    """Per (venue, symbol): rows, first / last ts and the sum of the best bid, source vs copy. Empty list = equal.
    A day the source no longer holds (retention) is returned as None."""
    q = (f"SELECT venue, symbol, count(*), min(ts), max(ts), sum({BEST_BID[table]}) FROM {{}}.{table} "
         "WHERE ts >= %s AND ts < %s GROUP BY 1, 2 ORDER BY 1, 2")
    args = (day, day + timedelta(days=1))
    src, dst = db.rows(conn, q.format("public"), args), db.rows(conn, q.format("lab_archive"), args)
    if not src:
        return None
    return [(a, b) for a, b in zip(src, dst) if a != b] + ([("rows", len(src), len(dst))] if len(src) != len(dst) else [])


def ledger(conn):
    if not db.rows(conn, "SELECT to_regclass('lab_archive.copied_days') IS NOT NULL")[0][0]:
        return []
    return db.rows(conn, "SELECT tbl, day, rows, seconds, copied_at FROM lab_archive.copied_days ORDER BY 1, 2")


def oldest_day(conn, table):
    first = db.rows(conn, f"SELECT min(ts) FROM public.{table}")[0][0]
    conn.commit()  # no open transaction before the isolation level changes
    return first.astimezone(timezone.utc).date()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--day", type=date.fromisoformat)
    ap.add_argument("--oldest", action="store_true")
    ap.add_argument("--verify", action="store_true")
    ap.add_argument("--table", action="append", choices=TABLES)
    a = ap.parse_args()
    tables = a.table or list(TABLES)
    if a.verify:
        conn = db.connect()
        for tbl, day, n, secs, _ in ledger(conn):
            diff = verify(conn, tbl, day)
            print(f"{tbl} {day}: {n} rows, {'source gone' if diff is None else 'equal' if not diff else diff}")
        return
    if not (a.day or a.oldest):
        ap.error("give --day, --oldest or --verify")
    ro, rw = db.connect(), None  # the writable session is opened only when a day really has to be copied
    for table in tables:
        day = a.day or oldest_day(ro, table)
        done = copied(ro, table, day)
        if done is not None:
            status, n, secs, size = "skipped", done, 0.0, chunk_bytes(ro, table, day)
        else:
            rw = rw or db.connect(readonly=False)
            status, n, secs, size = copy_day(rw, table, day)
        print(f"{table} {day}: {status}, {n} rows, {secs:.1f} s, archive chunk {size / 1e6:.1f} MB compressed")


if __name__ == "__main__":
    main()
