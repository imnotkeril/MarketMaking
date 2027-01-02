"""Inputs of the mover study: recorded top of book (read-only, one symbol and one day per query) and public klines.

Both are cached under `.cache/` (git-ignored). Quotes are sampled to 1 s: the last quote the host **received**
(`ts_local`) inside the second, i.e. what a live service knows at the end of that second.
"""
import time
import urllib.error
from datetime import datetime, timedelta, timezone
from pathlib import Path

import numpy as np
import pandas as pd

from lab.data import klines as K
from lab.data.db import connect, rows

VENUE = "binance_usdm"
CACHE = Path(__file__).resolve().parent / ".cache"
DAY = timedelta(days=1)
STALE_S = 16  # no quote of the symbol for longer than this = gap (the lab's hole rule)
BBO_FROM = datetime(2026, 12, 7, tzinfo=timezone.utc)
BBO_TO = datetime(2026, 12, 23, tzinfo=timezone.utc)
KLINE_FROM = datetime(2026, 10, 8, tzinfo=timezone.utc)
KLINE_TO = BBO_FROM
KLINE_SYMBOLS = [s + "USDT" for s in (
    "1000PEPE ADA AVAX BNB BTC DOGE ETH EVAA HYPE LINK LTC NVDA POWER SKHYNIX SNDK SOL SOXL STRK SUI XAG XAU XRP ZEC"
).split()] + ["BTCUSDC", "ETHUSDC"]


def days(start, end):
    d = start
    while d < end:
        yield d
        d += DAY


def bbo_symbols(conn, day):
    sql = "SELECT DISTINCT symbol FROM pf_bbo WHERE venue = %s AND ts >= %s AND ts < %s"
    return [r[0] for r in rows(conn, sql, (VENUE, day, day + DAY))]


def bbo_day(conn, symbol, day, *, pause=0.2):
    """(second of day, bid, ask) arrays for one symbol and UTC day."""
    path = CACHE / "bbo" / symbol / f"{day:%Y%m%d}.npz"
    if path.exists():
        with np.load(path) as z:
            return z["s"], z["bid"], z["ask"]
    margin = timedelta(minutes=1)
    sql = """SELECT extract(epoch FROM time_bucket('1 second', ts_local) - %(day)s)::int,
                    last(bid, ts_local), last(ask, ts_local)
             FROM pf_bbo WHERE venue = %(venue)s AND symbol = %(symbol)s AND ts >= %(lo)s AND ts < %(hi)s
               AND ts_local >= %(day)s AND ts_local < %(next)s
             GROUP BY time_bucket('1 second', ts_local) ORDER BY 1"""
    got = rows(conn, sql, {"venue": VENUE, "symbol": symbol, "day": day, "next": day + DAY,
                           "lo": day - margin, "hi": day + DAY + margin})
    a = np.array(got, dtype=float).reshape(-1, 3)
    s, bid, ask = a[:, 0].astype(np.int32), a[:, 1], a[:, 2]
    path.parent.mkdir(parents=True, exist_ok=True)
    np.savez_compressed(path, s=s, bid=bid, ask=ask)
    time.sleep(pause)  # leave the live database alone between queries
    return s, bid, ask


def bbo_grid(parts, n_days):
    """`parts`: {day offset: (s, bid, ask)} -> (bid, ask) on a 1 s grid, NaN inside gaps. A quote is carried forward for
    at most STALE_S seconds; a crossed or non-positive quote counts as missing."""
    n = n_days * 86400
    bid, ask = np.full(n, np.nan), np.full(n, np.nan)
    for off, (s, b, a) in parts.items():
        ok = (b > 0) & (a >= b)
        bid[off * 86400 + s[ok]] = b[ok]
        ask[off * 86400 + s[ok]] = a[ok]
    seen = np.where(~np.isnan(bid), np.arange(n), -1)
    last = np.maximum.accumulate(seen)
    use = (last >= 0) & (np.arange(n) - last <= STALE_S)
    out_bid, out_ask = np.full(n, np.nan), np.full(n, np.nan)
    out_bid[use], out_ask[use] = bid[last[use]], ask[last[use]]
    return out_bid, out_ask


_last_request = [0.0]


def polite_http(url, *, every_s=1.0):
    """At most one request per `every_s` (limit 1500 costs weight 10: about 600 of the 2400 per minute of this IP,
    which the recorders and the screener share). Waits out one 429; a 418 (ban) is raised."""
    for attempt in (1, 2):
        time.sleep(max(0.0, _last_request[0] + every_s - time.monotonic()))
        _last_request[0] = time.monotonic()
        try:
            return K._http(url)
        except urllib.error.HTTPError as e:
            if e.code == 400:  # symbol not listed
                return []
            if e.code != 429 or attempt == 2:
                raise
            time.sleep(float(e.headers.get("Retry-After") or 120))
    return []


def minute_frame(symbol, start, end):
    """1m bars on a full minute grid [start, end): open, close, quote_volume (NaN where the venue has no bar)."""
    df = K.klines(symbol, "1m", start, end, fetch=polite_http)
    grid = pd.date_range(start, end, freq="1min", inclusive="left").as_unit("ns")
    if df.empty:
        return pd.DataFrame(np.nan, index=grid, columns=["open", "close", "quote_volume"])
    return df.set_index("open_time")[["open", "close", "quote_volume"]].reindex(grid)


def volume_24h(frame):
    """Rolling 24 h quote volume ending with each bar; NaN until all 1440 bars are there (no short history)."""
    return frame["quote_volume"].rolling(1440, min_periods=1440).sum().to_numpy()
