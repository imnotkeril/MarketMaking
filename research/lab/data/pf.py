"""`pf_*` (perps) data for the lab (F4-01): usable segments, prints, 1 s / 1 m bars, book at t, 20-level span.

Clocks. `ts` is the venue's time, `ts_local` the host's receive time; `replay` runs on `ts_local`. The host clock was about
1.7 s behind until LAT-01 (2026-12-12 ~09:04Z), which is why F3-21's segment D starts at 07:59 while its first book has
`ts` 07:59:01.6 (`ts_local` 07:58:59.9). Segments are therefore cut on `ts_local`, as F3-21 did.
"""
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone

import numpy as np
import pandas as pd

from .db import frame, rows

HOLE_S = 16.0  # book gap over this = hole (F3-21: gaps of 5-16 s inside segments are reconnects the host rides out)
MIN_SEGMENT = timedelta(hours=1)
MARGIN = timedelta(minutes=1)  # ts vs ts_local differ by a few seconds at most


@dataclass(frozen=True)
class Run:
    first: datetime  # first and last book of an unbroken run, on the chosen clock
    last: datetime
    books: int


@dataclass(frozen=True)
class Segment:
    start: datetime
    end: datetime

    @property
    def hours(self):
        return (self.end - self.start).total_seconds() / 3600


def _utc(t):
    if isinstance(t, str):
        t = datetime.fromisoformat(t.replace("Z", "+00:00"))
    return t if t.tzinfo else t.replace(tzinfo=timezone.utc)


def _ceil_minute(t):
    f = t.replace(second=0, microsecond=0)
    return f if f == t else f + timedelta(minutes=1)


def _floor_minute(t):
    return t.replace(second=0, microsecond=0)


def book_runs(conn, venue, since, until, *, symbols=None, hole_s=HOLE_S, clock="ts_local"):
    """Unbroken runs of `pf_book` rows of a venue (any of `symbols`, default all): a gap over `hole_s` ends a run.

    Reads one hour past `until` and before `since`, so a run that crosses a bound is seen whole.
    """
    assert clock in ("ts", "ts_local")
    since, until = _utc(since), _utc(until)
    lo, hi = since - timedelta(hours=1), until + timedelta(hours=1)
    sym = "AND symbol = ANY(%(symbols)s)" if symbols else ""
    sql = f"""
        WITH t AS (SELECT {clock} AS c FROM pf_book WHERE venue = %(venue)s AND ts >= %(lo_ts)s AND ts < %(hi_ts)s
                   AND {clock} >= %(lo)s AND {clock} < %(hi)s {sym}),
        g AS (SELECT c, CASE WHEN c - lag(c) OVER w > make_interval(secs => %(hole)s) THEN 1 ELSE 0 END AS brk
              FROM t WINDOW w AS (ORDER BY c)),
        r AS (SELECT c, sum(brk) OVER (ORDER BY c) AS run FROM g)
        SELECT min(c), max(c), count(*) FROM r GROUP BY run ORDER BY 1"""
    params = {"venue": venue, "lo": lo, "hi": hi, "lo_ts": lo - MARGIN, "hi_ts": hi + MARGIN, "hole": hole_s,
              "symbols": list(symbols) if symbols else None}
    return [Run(a, b, n) for a, b, n in rows(conn, sql, params)]


def segments_from_runs(runs, since, until, *, min_len=MIN_SEGMENT):
    """Runs cut to whole minutes inside [since, until), at least `min_len` long (F3-21's rule)."""
    since, until = _utc(since), _utc(until)
    out = []
    for r in runs:
        start = max(_ceil_minute(r.first), since)
        end = min(_floor_minute(r.last), until)
        if end - start >= min_len:
            out.append(Segment(start, end))
    return out


def segments(conn, venue="binance_usdm", since="2026-12-07T00:00:00Z", until=None, **kw):
    """Usable segments of a venue's books. `until` defaults to the last whole UTC hour."""
    until = _utc(until) if until else datetime.now(timezone.utc).replace(minute=0, second=0, microsecond=0)
    min_len = kw.pop("min_len", MIN_SEGMENT)
    return segments_from_runs(book_runs(conn, venue, since, until, **kw), since, until, min_len=min_len)


def holes(runs, *, since=None, until=None):
    """Gaps between consecutive runs: (last book before, first book after, seconds)."""
    out = [(a.last, b.first, (b.first - a.last).total_seconds()) for a, b in zip(runs, runs[1:])]
    if since is not None:
        out = [h for h in out if h[1] > _utc(since)]
    if until is not None:
        out = [h for h in out if h[0] < _utc(until)]
    return out


# -- prints and bars ---------------------------------------------------------------------------------------------------

def prints(conn, venue, symbol, start, end, *, clock="ts"):
    """Every print of one instrument with `clock` in [start, end), in recorded order (time, then trade id)."""
    assert clock in ("ts", "ts_local")
    start, end = _utc(start), _utc(end)
    df = frame(conn, f"""
        SELECT ts, ts_local, px, qty, side, trade_id FROM pf_trades
        WHERE venue = %s AND symbol = %s AND ts >= %s AND ts < %s AND {clock} >= %s AND {clock} < %s
        ORDER BY {clock}, length(trade_id), trade_id""",
        (venue, symbol, start - MARGIN, end + MARGIN, start, end))
    for c in ("ts", "ts_local"):
        df[c] = pd.to_datetime(df[c], utc=True)
    return df


def bars(trades, freq="1min", *, clock="ts", start=None, end=None):
    """OHLCV bars from prints. A bar opening at o holds exactly the prints with o <= clock < o + freq, so it never uses
    a print at or after its close. Bars are complete only: one that starts before `start` or closes after `end` (the
    bounds the prints were read with) is dropped. Minutes without prints have no bar.

    Columns: open, high, low, close, volume, buy_volume, sell_volume, notional, trades, last (time of the last print);
    index = bar open time, `close_time` = open + freq.
    """
    step = pd.Timedelta(freq)
    if trades.empty:
        return pd.DataFrame(columns=["open", "high", "low", "close", "volume", "buy_volume", "sell_volume", "notional",
                                     "trades", "last", "close_time"])
    t = trades[clock]
    key = t.dt.floor(step)
    buy = trades["side"].eq("buy")
    g = trades.assign(_k=key, _buy=trades["qty"].where(buy, 0.0), _sell=trades["qty"].where(~buy, 0.0),
                      _n=trades["px"] * trades["qty"], _t=t).groupby("_k", sort=True)
    out = pd.DataFrame({
        "open": g["px"].first(), "high": g["px"].max(), "low": g["px"].min(), "close": g["px"].last(),
        "volume": g["qty"].sum(), "buy_volume": g["_buy"].sum(), "sell_volume": g["_sell"].sum(),
        "notional": g["_n"].sum(), "trades": g["px"].size(), "last": g["_t"].max(),
    })
    out.index.name = "open_time"
    out["close_time"] = out.index + step
    if start is not None:
        out = out[out.index >= pd.Timestamp(_utc(start))]
    if end is not None:
        out = out[out["close_time"] <= pd.Timestamp(_utc(end))]
    return out


# -- books -------------------------------------------------------------------------------------------------------------

def books(conn, venue, symbol, start, end, *, clock="ts_local"):
    """Every book of one instrument with `clock` in [start, end), sorted by `clock`."""
    assert clock in ("ts", "ts_local")
    start, end = _utc(start), _utc(end)
    df = frame(conn, f"""
        SELECT ts, ts_local, seq, bid_px, bid_sz, ask_px, ask_sz FROM pf_book
        WHERE venue = %s AND symbol = %s AND ts >= %s AND ts < %s AND {clock} >= %s AND {clock} < %s ORDER BY {clock}""",
        (venue, symbol, start - MARGIN, end + MARGIN, start, end))
    for c in ("ts", "ts_local"):
        df[c] = pd.to_datetime(df[c], utc=True)
    return df


def book_at(conn, venue, symbol, t, *, clock="ts_local", max_age_s=HOLE_S):
    """The last book with `clock` <= t and at most `max_age_s` old, as a dict, or None. Never a book after t."""
    assert clock in ("ts", "ts_local")
    t = _utc(t)
    age = timedelta(seconds=max_age_s)
    found = frame(conn, f"""
        SELECT ts, ts_local, seq, bid_px, bid_sz, ask_px, ask_sz FROM pf_book
        WHERE venue = %s AND symbol = %s AND ts >= %s AND ts < %s AND {clock} <= %s AND {clock} >= %s
        ORDER BY {clock} DESC LIMIT 1""",
        (venue, symbol, t - age - MARGIN, t + MARGIN, t, t - age))
    return None if found.empty else found.iloc[0].to_dict()


def asof(book_frame, times, *, clock="ts_local", max_age_s=HOLE_S):
    """For each time, the index (into `book_frame`) of the last book at or before it within `max_age_s`, else -1."""
    c = book_frame[clock].to_numpy(dtype="datetime64[ns]")
    q = pd.to_datetime(pd.Series(times), utc=True).dt.tz_localize(None).to_numpy(dtype="datetime64[ns]")
    i = np.searchsorted(c, q, side="right") - 1
    ok = (i >= 0) & ((q - c[np.maximum(i, 0)]) <= np.timedelta64(int(max_age_s * 1e9), "ns"))
    return np.where(ok, i, -1)


def level_span_bps(conn, start, end, *, venue=None):
    """Median distance from mid to the deepest recorded level, per side, in bps, per instrument (books in [start, end))."""
    v = "AND venue = %(venue)s" if venue else ""
    return frame(conn, f"""
        WITH b AS (SELECT venue, symbol, (bid_px[1] + ask_px[1]) / 2 AS mid,
                          bid_px[array_length(bid_px, 1)] AS deep_bid, ask_px[array_length(ask_px, 1)] AS deep_ask,
                          array_length(bid_px, 1) AS levels
                   FROM pf_book WHERE ts >= %(start)s AND ts < %(end)s {v})
        SELECT venue, symbol, count(*) AS books, percentile_disc(0.5) WITHIN GROUP (ORDER BY levels) AS levels,
               round(percentile_cont(0.5) WITHIN GROUP (ORDER BY (mid - deep_bid) / mid * 1e4)::numeric, 2) AS bid_bps,
               round(percentile_cont(0.5) WITHIN GROUP (ORDER BY (deep_ask - mid) / mid * 1e4)::numeric, 2) AS ask_bps
        FROM b GROUP BY 1, 2 ORDER BY 1, 2""", {"start": _utc(start), "end": _utc(end), "venue": venue})
