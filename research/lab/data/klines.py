"""Binance public klines (REST, no key) with a per-day file cache (F4-01). Paper only: market data, nothing else.

`klines(symbol, interval, start, end)` returns the **closed** bars whose open time is in [start, end): a bar still open
at the moment of the call is never returned. Whole past UTC days are cached as `.cache/klines/<market>/<symbol>/
<interval>/<YYYYMMDD>.csv.gz` (git-ignored); the current day is always fetched and never cached.
"""
import gzip
import json
import time
import urllib.parse
import urllib.request
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pandas as pd

CACHE = Path(__file__).resolve().parent / ".cache" / "klines"
URLS = {"usdm": "https://fapi.binance.com/fapi/v1/klines", "spot": "https://api.binance.com/api/v3/klines"}
LIMIT = {"usdm": 1500, "spot": 1000}
STEP = {"1m": 60, "3m": 180, "5m": 300, "15m": 900, "30m": 1800, "1h": 3600, "2h": 7200, "4h": 14400, "6h": 21600,
        "8h": 28800, "12h": 43200, "1d": 86400}
COLUMNS = ["open_time", "open", "high", "low", "close", "volume", "close_time", "quote_volume", "trades",
           "taker_buy_volume", "taker_buy_quote_volume"]
DAY = timedelta(days=1)


def _http(url):
    req = urllib.request.Request(url, headers={"User-Agent": "mm-lab-research"})
    with urllib.request.urlopen(req, timeout=20) as resp:
        return json.loads(resp.read().decode())


def _utc(t):
    if isinstance(t, str):
        t = datetime.fromisoformat(t.replace("Z", "+00:00"))
    return t if t.tzinfo else t.replace(tzinfo=timezone.utc)


def _fetch_range(market, symbol, interval, start, end, fetch):
    """Raw rows with open time in [start, end), paged by the venue limit."""
    out, ms, stop = [], int(start.timestamp() * 1000), int(end.timestamp() * 1000)
    while ms < stop:
        q = urllib.parse.urlencode({"symbol": symbol.upper(), "interval": interval, "startTime": ms,
                                    "endTime": stop - 1, "limit": LIMIT[market]})
        page = fetch(f"{URLS[market]}?{q}")
        if not page:
            break
        out += [r for r in page if r[0] < stop]
        ms = page[-1][0] + STEP[interval] * 1000
        if len(page) < LIMIT[market]:
            break
        time.sleep(0.2)
    return out


def _frame(raw):
    df = pd.DataFrame([r[:11] for r in raw], columns=COLUMNS)
    if df.empty:
        return df
    for c in ("open_time", "close_time"):
        df[c] = pd.to_datetime(df[c], unit="ms", utc=True)
    for c in ("open", "high", "low", "close", "volume", "quote_volume", "taker_buy_volume", "taker_buy_quote_volume"):
        df[c] = df[c].astype(float)
    df["trades"] = df["trades"].astype(int)
    return df.drop_duplicates("open_time").sort_values("open_time").reset_index(drop=True)


def klines(symbol, interval, start, end, *, market="usdm", fetch=_http, cache=CACHE, now=None):
    if interval not in STEP:
        raise ValueError(f"interval {interval!r} not in {sorted(STEP)}")
    start, end = _utc(start), _utc(end)
    now = _utc(now) if now else datetime.now(timezone.utc)
    end = min(end, now)
    parts = []
    day = start.replace(hour=0, minute=0, second=0, microsecond=0)
    while day < end:
        nxt = day + DAY
        path = cache / market / symbol.upper() / interval / f"{day:%Y%m%d}.csv.gz"
        if nxt <= now and path.exists():
            parts.append(pd.read_csv(path, parse_dates=["open_time", "close_time"]))
        else:
            df = _frame(_fetch_range(market, symbol, interval, day, min(nxt, now), fetch))
            if nxt <= now and not df.empty:
                path.parent.mkdir(parents=True, exist_ok=True)
                with gzip.open(path, "wt", newline="") as f:
                    f.write(df.to_csv(index=False))
            parts.append(df)
        day = nxt
    if not parts:
        return _frame([])
    df = pd.concat([p for p in parts if not p.empty] or [_frame([])], ignore_index=True)
    if df.empty:
        return df
    for c in ("open_time", "close_time"):  # one resolution whether a day came from the cache or the venue
        df[c] = pd.to_datetime(df[c], utc=True).astype("datetime64[ns, UTC]")
    closed = df["open_time"] + pd.Timedelta(seconds=STEP[interval]) <= pd.Timestamp(now)
    keep = closed & (df["open_time"] >= pd.Timestamp(start)) & (df["open_time"] < pd.Timestamp(end))
    return df[keep].reset_index(drop=True)

