"""Reader of the bar and settled-funding store (tables `bars`, `funding_hist`; filled by `python -m lab backfill`).

Nothing here fetches from the network. No look-ahead: `load` returns only bars that have closed by the time of the call,
`open_time` is the bar's **open**, so a bar is usable from `open_time + interval` on; `funding` returns only settled
rates, usable from `funding_time` on. Pin a run's input with `frame_hash`.
"""
from __future__ import annotations

import contextlib
import hashlib
import math
from collections.abc import Iterator
from datetime import datetime, timezone

import numpy as np
import pandas as pd
import psycopg2

from . import db, klines

VENUE = "binance_usdm"
VALUES = ["open", "high", "low", "close", "volume", "quote_volume", "trades", "taker_buy_volume"]
COLUMNS = ["open_time", *VALUES]
TIME = "datetime64[ns, UTC]"


def utc(t: str | datetime) -> datetime:
    """Aware UTC datetime; a naive value or a string without an offset is taken as UTC."""
    return klines._utc(t).astimezone(timezone.utc)


def step_seconds(interval: str) -> int:
    if interval not in klines.STEP:
        raise ValueError(f"interval {interval!r} not in {sorted(klines.STEP)}")
    return klines.STEP[interval]


def expected_times(interval: str, start: datetime, end: datetime, now: datetime) -> list[pd.Timestamp]:
    """Open times in [start, end) of the bars that are closed at `now`."""
    step = step_seconds(interval)
    first = math.ceil(start.timestamp() / step) * step
    stop = min(math.ceil(end.timestamp() / step), math.floor(now.timestamp() / step)) * step
    return [pd.Timestamp(s, unit="s", tz="UTC").as_unit("ns") for s in range(first, stop, step)]


@contextlib.contextmanager
def _reader(conn: psycopg2.extensions.connection | None) -> Iterator[psycopg2.extensions.connection]:
    """The caller's connection, else a read-only one that is closed afterwards."""
    if conn is not None:
        yield conn
        return
    own = db.connect()
    try:
        yield own
    finally:
        own.close()


def _typed(rows: list[tuple[object, ...]], columns: list[str]) -> pd.DataFrame:
    df = pd.DataFrame(rows, columns=columns)
    for c in columns:
        if c.endswith("_time"):
            df[c] = pd.to_datetime(df[c], utc=True).astype(TIME)
        else:
            df[c] = df[c].astype("int64" if c == "trades" else "float64")
    return df


def load(
    venue: str, symbol: str, interval: str, start: str | datetime, end: str | datetime,
    *, conn: psycopg2.extensions.connection | None = None,
) -> tuple[pd.DataFrame, list[pd.Timestamp]]:
    """Closed bars with open time in [start, end), sorted, and the open times expected there but absent.

    "Expected" is every grid time of the interval whose bar has closed by now, including times before the symbol was
    listed: the store does not know listing dates."""
    lo, hi = utc(start), utc(end)
    expected = expected_times(interval, lo, hi, datetime.now(timezone.utc))
    with _reader(conn) as c:
        rows = db.rows(
            c,
            f"SELECT ts, {', '.join(VALUES)} FROM bars WHERE venue = %s AND symbol = %s AND interval = %s "
            "AND ts >= %s AND ts < %s ORDER BY ts",
            (venue, symbol.upper(), interval, lo, hi),
        )
    frame = _typed(rows, COLUMNS)
    closed = frame["open_time"] + pd.Timedelta(seconds=step_seconds(interval)) <= pd.Timestamp.now(tz="UTC")
    frame = frame[closed].reset_index(drop=True)
    have = set(frame["open_time"])
    return frame, [t for t in expected if t not in have]


def funding(
    venue: str, symbol: str, start: str | datetime, end: str | datetime,
    *, conn: psycopg2.extensions.connection | None = None,
) -> pd.DataFrame:
    """Settled funding rates with funding_time in [start, end), sorted."""
    with _reader(conn) as c:
        rows = db.rows(
            c,
            "SELECT funding_time, rate FROM funding_hist WHERE venue = %s AND symbol = %s "
            "AND funding_time >= %s AND funding_time < %s AND funding_time <= now() ORDER BY funding_time",
            (venue, symbol.upper(), utc(start), utc(end)),
        )
    return _typed(rows, ["funding_time", "rate"])


def frame_hash(frame: pd.DataFrame) -> str:
    """SHA-256 of the column names and values; the same for any row order, index and time resolution."""
    ordered = frame.sort_values(list(frame.columns), kind="mergesort") if len(frame.columns) else frame
    h = hashlib.sha256()
    h.update(f"{len(ordered)}".encode())
    for name in ordered.columns:
        col = ordered[name]
        if isinstance(col.dtype, pd.DatetimeTZDtype) or col.dtype.kind == "M":
            kind, data = "t", col.dt.as_unit("ns").astype("int64").to_numpy("<i8").tobytes()
        elif col.dtype.kind in "iub":
            kind, data = "i", col.to_numpy("<i8").tobytes()
        elif col.dtype.kind == "f":
            values = col.to_numpy("<f8") + 0.0  # -0.0 -> 0.0
            values[np.isnan(values)] = np.nan  # one NaN bit pattern
            kind, data = "f", values.tobytes()
        else:
            kind, data = "s", "\x1f".join(map(str, col)).encode()
        h.update(f"\x00{name}\x00{kind}\x00".encode())
        h.update(data)
    return h.hexdigest()
