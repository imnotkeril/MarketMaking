"""Fake DB-API connections for loader tests (no database, no network)."""
from __future__ import annotations


class CopyCursor:
    """psycopg2-like cursor: `mogrify` + `copy_expert` answer with canned CSV text; records the SQL it was asked."""

    def __init__(self, conn):
        self.conn = conn

    def __enter__(self):
        return self

    def __exit__(self, *a):
        return False

    def mogrify(self, sql, params=None):
        return (sql % tuple(repr(p) for p in (params or ()))).encode()

    def copy_expert(self, sql, buf):
        self.conn.sql.append(sql)
        buf.write(self.conn.csv)

    def close(self):
        pass


class CopyConn:
    def __init__(self, csv_text: str):
        self.csv = csv_text
        self.sql: list[str] = []

    def cursor(self):
        return CopyCursor(self)


class PlainCursor:
    """Plain DB-API cursor: `execute` records (sql, params), `fetchall` returns canned rows."""

    def __init__(self, conn):
        self.conn = conn

    def __enter__(self):
        return self

    def __exit__(self, *a):
        return False

    def execute(self, sql, params=None):
        self.conn.calls.append((sql, params))

    def fetchall(self):
        return list(self.conn.rows)

    def close(self):
        pass


class PlainConn:
    def __init__(self, rows):
        self.rows = rows
        self.calls: list[tuple] = []

    def cursor(self):
        return PlainCursor(self)

    def __enter__(self):
        return self

    def __exit__(self, *a):
        return False
