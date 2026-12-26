"""Typed read-only loaders of the recorded market-data tables, with symbol, venue and time-range filters.

Tables (columns as in `migrations/`):
  md_book / mdx_book     recorder books: `ts`, `recv_ts`, `bid_px[] bid_sz[] ask_px[] ask_sz[]` (NUMERIC), `venue`, `symbol`
  md_trades / mdx_trades recorder prints: `ts`, `recv_ts`, `price`, `size`, `side` ('BUY' | 'SELL' = aggressor)
  pf_book                platform books: `ts`, `ts_local`, DOUBLE PRECISION arrays
  pf_bbo                 platform best bid / offer: `bid`, `ask`, `bid_sz`, `ask_sz`
  pf_trades              platform prints: `px`, `qty`, `side` ('buy' | 'sell')
The `*` of mdx_* is the second recorder (MEXC); a `schema` (e.g. 'golden', 'public') qualifies the table.

Nothing here opens a connection or writes: pass a read-only DB-API connection (`lab.data.db.connect()`). Times are `ts` in
float seconds since the epoch (UTC) in the returned arrays; the range filter is half open, `t0 <= ts < t1`, and `t0` / `t1` may be
epoch seconds, a `datetime` or an ISO string. Large results use psycopg2's COPY when the cursor has it, else `fetchall`.
"""
from __future__ import annotations

import io
from dataclasses import dataclass
from datetime import datetime, timezone
from typing import Any, Literal

import numpy as np

Kind = Literal["book", "trades", "bbo"]
TimeLike = float | int | str | datetime


@dataclass(frozen=True)
class TableSpec:
    """Column names of one market-data table."""

    name: str
    kind: Kind
    local_col: str  # host receive time column
    px: str = "price"
    qty: str = "size"
    buy: str = "side = 'BUY'"  # SQL predicate: the aggressor is the buyer


SPECS: dict[str, TableSpec] = {
    "md_book": TableSpec("md_book", "book", "recv_ts"),
    "mdx_book": TableSpec("mdx_book", "book", "recv_ts"),
    "pf_book": TableSpec("pf_book", "book", "ts_local"),
    "md_trades": TableSpec("md_trades", "trades", "recv_ts"),
    "mdx_trades": TableSpec("mdx_trades", "trades", "recv_ts"),
    "pf_trades": TableSpec("pf_trades", "trades", "ts_local", px="px", qty="qty", buy="side = 'buy'"),
    "pf_bbo": TableSpec("pf_bbo", "bbo", "ts_local"),
}


@dataclass(frozen=True)
class Book:
    """Top-N book snapshots: `t` (n,) epoch seconds; `bp`, `bs`, `ap`, `as_` (n, levels) best level first."""

    t: np.ndarray
    bp: np.ndarray
    bs: np.ndarray
    ap: np.ndarray
    as_: np.ndarray

    def as_dict(self) -> dict[str, np.ndarray]:
        """The study layout: keys t, bp, bs, ap, as."""
        return {"t": self.t, "bp": self.bp, "bs": self.bs, "ap": self.ap, "as": self.as_}

    @property
    def mid(self) -> np.ndarray:
        """Mid price of the best level."""
        return (self.bp[:, 0] + self.ap[:, 0]) / 2


@dataclass(frozen=True)
class Trades:
    """Public prints: `t` epoch seconds, price, size, `buy` 1.0 where the aggressor bought."""

    t: np.ndarray
    px: np.ndarray
    sz: np.ndarray
    buy: np.ndarray

    def as_dict(self) -> dict[str, np.ndarray]:
        return {"t": self.t, "px": self.px, "sz": self.sz, "buy": self.buy}


@dataclass(frozen=True)
class Prices:
    """One price series on two clocks (milliseconds): `t_ex` venue time, `t_loc` host receive time, and `px`."""

    t_ex: np.ndarray
    t_loc: np.ndarray
    px: np.ndarray

    def as_dict(self) -> dict[str, np.ndarray]:
        return {"t_ex": self.t_ex, "t_loc": self.t_loc, "px": self.px}


def to_datetime(t: TimeLike) -> datetime | str:
    """Epoch seconds -> aware UTC datetime; datetimes and ISO strings pass through."""
    if isinstance(t, (int, float, np.floating, np.integer)):
        return datetime.fromtimestamp(float(t), tz=timezone.utc)
    return t


def qualified(table: str, schema: str | None = None) -> str:
    """'schema.table' (or the bare table); the table must be one of `SPECS`."""
    if table not in SPECS:
        raise ValueError(f"unknown market-data table {table!r}; known: {', '.join(SPECS)}")
    return f"{schema}.{table}" if schema else table


def _where(venue: str | None, symbol: str, t0: TimeLike, t1: TimeLike, ts: str = "ts") -> tuple[str, list[Any]]:
    cond, params = ["symbol = %s"], [symbol]
    if venue is not None:
        cond.insert(0, "venue = %s")
        params.insert(0, venue)
    cond += [f"{ts} >= %s", f"{ts} < %s"]
    params += [to_datetime(t0), to_datetime(t1)]
    return " AND ".join(cond), params


def book_query(table: str, symbol: str, t0: TimeLike, t1: TimeLike, *, venue: str | None = None, levels: int = 10,
               schema: str | None = None) -> tuple[str, list[Any]]:
    """SQL + params of a top-`levels` book read: t, then (bid_px, bid_sz, ask_px, ask_sz) per level, ordered by ts."""
    spec = SPECS[table]
    if spec.kind != "book":
        raise ValueError(f"{table} is not a book table")
    cols = ", ".join(f"bid_px[{i}]::float8, bid_sz[{i}]::float8, ask_px[{i}]::float8, ask_sz[{i}]::float8"
                     for i in range(1, levels + 1))
    where, params = _where(venue, symbol, t0, t1)
    return (f"SELECT extract(epoch FROM ts)::float8, {cols} FROM {qualified(table, schema)} WHERE {where} ORDER BY ts", params)


def trades_query(table: str, symbol: str, t0: TimeLike, t1: TimeLike, *, venue: str | None = None,
                 schema: str | None = None) -> tuple[str, list[Any]]:
    """SQL + params of a prints read: t, price, size, buyer-aggressor flag, ordered by ts."""
    spec = SPECS[table]
    if spec.kind != "trades":
        raise ValueError(f"{table} is not a trades table")
    where, params = _where(venue, symbol, t0, t1)
    return (f"SELECT extract(epoch FROM ts)::float8, {spec.px}::float8, {spec.qty}::float8, ({spec.buy})::int "
            f"FROM {qualified(table, schema)} WHERE {where} ORDER BY ts", params)


def price_query(table: str, symbol: str, t0: TimeLike, t1: TimeLike, *, venue: str, schema: str | None = None,
                ex_col: str = "ts", loc_col: str | None = None) -> tuple[str, list[Any]]:
    """SQL + params of a price series with two clocks in ms (`t_ex`, `t_loc`, `px`): trade price, bbo mid or level-1 book mid."""
    spec = SPECS[table]
    loc = loc_col or spec.local_col
    ms = lambda c: f"(extract(epoch from {c})*1000)::float8"  # noqa: E731
    px = {"trades": f"{spec.px}::float8" if spec.px != "px" else "px", "bbo": "(bid+ask)/2",
          "book": "((bid_px[1]+ask_px[1])/2)::float8"}[spec.kind]
    where, params = _where(venue, symbol, t0, t1, ts=ex_col)
    return (f"SELECT {ms(ex_col)}, {ms(loc)}, {px} FROM {qualified(table, schema)} WHERE {where} ORDER BY {ex_col}", params)


def run_query(conn: Any, sql: str, params: list[Any], ncols: int) -> np.ndarray:
    """Execute a SELECT and return its rows as a float64 array of shape (n, ncols).

    With psycopg2 the rows go through `COPY (...) TO STDOUT` (fast for millions of book rows); any other DB-API cursor uses
    `fetchall`. The connection is used as given (read-only is the caller's business, see `lab.data.db.connect`).
    """
    cur = conn.cursor()
    try:
        if hasattr(cur, "copy_expert") and hasattr(cur, "mogrify"):
            inner = cur.mogrify(sql, params)
            inner = inner.decode() if isinstance(inner, bytes) else inner
            buf = io.StringIO()
            cur.copy_expert(f"COPY ({inner}) TO STDOUT WITH CSV", buf)
            text = buf.getvalue()
            if not text.strip():
                return np.empty((0, ncols))
            import pandas as pd  # noqa: PLC0415 - NULL levels arrive as empty csv fields, read_csv maps them to NaN

            return pd.read_csv(io.StringIO(text), header=None).to_numpy(dtype=np.float64)
        cur.execute(sql, params)
        return np.array(cur.fetchall(), dtype=np.float64).reshape(-1, ncols)
    finally:
        close = getattr(cur, "close", None)
        if close:
            close()


def fetch_book(conn: Any, table: str, symbol: str, t0: TimeLike, t1: TimeLike, *, venue: str | None = None, levels: int = 10,
               schema: str | None = None) -> Book:
    """Book snapshots of `symbol` in [t0, t1) from `table` (md_book, mdx_book or pf_book)."""
    sql, params = book_query(table, symbol, t0, t1, venue=venue, levels=levels, schema=schema)
    a = run_query(conn, sql, params, 1 + 4 * levels)
    lv = a[:, 1:].reshape(len(a), levels, 4)
    return Book(t=a[:, 0], bp=lv[:, :, 0], bs=lv[:, :, 1], ap=lv[:, :, 2], as_=lv[:, :, 3])


def fetch_trades(conn: Any, table: str, symbol: str, t0: TimeLike, t1: TimeLike, *, venue: str | None = None,
                 schema: str | None = None) -> Trades:
    """Prints of `symbol` in [t0, t1) from `table` (md_trades, mdx_trades or pf_trades)."""
    sql, params = trades_query(table, symbol, t0, t1, venue=venue, schema=schema)
    a = run_query(conn, sql, params, 4)
    return Trades(t=a[:, 0], px=a[:, 1], sz=a[:, 2], buy=a[:, 3])


def fetch_prices(conn: Any, table: str, symbol: str, t0: TimeLike, t1: TimeLike, *, venue: str, schema: str | None = None,
                 ex_col: str = "ts", loc_col: str | None = None) -> Prices:
    """One price series (trade price / bbo mid / book mid) with venue and host clocks in ms; non-finite or non-positive prices dropped."""
    sql, params = price_query(table, symbol, t0, t1, venue=venue, schema=schema, ex_col=ex_col, loc_col=loc_col)
    a = run_query(conn, sql, params, 3)
    ok = np.isfinite(a[:, 2]) & (a[:, 2] > 0)
    a = a[ok]
    return Prices(t_ex=a[:, 0], t_loc=a[:, 1], px=a[:, 2])
