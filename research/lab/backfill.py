"""`python -m lab backfill`: closed bars and settled funding from Binance public REST (no keys) into the store.

    python -m lab backfill --symbols BTCUSDT ETHUSDT --from 2024-01-01            # plan only, writes nothing
    python -m lab backfill --symbols BTCUSDT ETHUSDT --from 2024-01-01 --write
    python -m lab backfill --market spot --symbols BTCUSDT --intervals 1d --from 2017-08-01 --write

`--market usdm` (default) is the USD-M futures venue `binance_usdm`; `--market spot` is `binance_spot`, which has no funding.

Without `--write` it prints what would be fetched (no requests, read-only session). With `--write` it fetches only what
the tables do not hold, so an interrupted run resumes and a second run inserts nothing. Bars are committed one request
at a time; the funding of one symbol in one transaction. The database is `LAB_DATA_DSN`, else the repo `.env` one.

Bad data is reported, never repaired: bars that fail `bad_reason` are not stored, holes are listed, and the exit code is
then 1. Missing history before the first bar of a symbol (listed after `--from`) is a note, not an error.

No look-ahead: a bar is stored only once `open + interval` is SETTLE seconds behind the venue clock, a funding rate only
once its settlement time has passed.
"""
from __future__ import annotations

import argparse
import http.client
import math
import re
import time
import urllib.error
import urllib.parse
from collections.abc import Callable
from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone

import pandas as pd
import psycopg2
from psycopg2.extras import execute_values

from .data import bars, db, klines

VENUES = {"usdm": bars.VENUE, "spot": "binance_spot"}
FUNDING_URL = "https://fapi.binance.com/fapi/v1/fundingRate"
TIME_URLS = {"usdm": "https://fapi.binance.com/fapi/v1/time", "spot": "https://api.binance.com/api/v3/time"}
FUNDING_LIMIT = 1000
# Venue limits: USD-M klines at limit 1500 weigh 10 of 2400 per minute and IP (0.5 s = half of it, the rest is left to
# the other processes on this IP), spot klines weigh far less of a separate limit; funding history above limit 200 allows 100 requests per 5 minutes.
KLINE_PAUSE = 0.5
FUNDING_PAUSE = 3.2
TRIES = 6
MAX_WAIT = 900.0  # a longer Retry-After ends the run; it resumes later
SETTLE = timedelta(seconds=10)
MAX_FUNDING_GAP = timedelta(hours=8, minutes=5)  # the longest settlement interval of the venue
LISTED = 5  # ranges or bars printed per finding

Fetch = Callable[[str], object]
Sleep = Callable[[float], None]
Connect = Callable[..., "psycopg2.extensions.connection"]


class Unavailable(RuntimeError):
    """The venue keeps refusing or failing: stop the whole run."""


def polite(fetch: Fetch, sleep: Sleep) -> Fetch:
    """Pauses before each request; backs off on 429 / 418 (honouring Retry-After), 5xx and network errors."""

    def call(url: str) -> object:
        sleep(FUNDING_PAUSE if url.startswith(FUNDING_URL) else KLINE_PAUSE)
        for attempt in range(TRIES):
            try:
                return fetch(url)
            except urllib.error.HTTPError as e:
                if e.code not in (418, 429) and e.code < 500:
                    raise
                after = e.headers.get("Retry-After") if e.headers else None
                default = 2.0**attempt if e.code >= 500 else (120.0 if e.code == 418 else 60.0) * (attempt + 1)
                wait = float(after) if after and after.isdigit() else default
                reason = f"HTTP {e.code}"
                if wait > MAX_WAIT:
                    raise Unavailable(f"{reason}: the venue asks to wait {wait:.0f} s") from e
            except (urllib.error.URLError, TimeoutError, ConnectionError, http.client.HTTPException) as e:
                wait, reason = 2.0**attempt, type(e).__name__
            if attempt + 1 < TRIES:
                print(f"  {reason}: retry in {wait:.0f} s", flush=True)
                sleep(wait)
        raise Unavailable(f"{reason}: gave up after {TRIES} tries")

    return call


def bad_reason(row: tuple[float, float, float, float, float], on_grid: bool) -> str | None:
    """Why a bar (open, high, low, close, volume) must not be stored, else None."""
    o, h, low, c, volume = row
    if not on_grid:
        return "open time off the interval grid"
    if not all(math.isfinite(v) for v in row):
        return "non-finite value"
    if min(o, h, low, c) <= 0:
        return "non-positive price"
    if h < low:
        return "high < low"
    if not (low <= o <= h and low <= c <= h):
        return "open or close outside [low, high]"
    if volume < 0:
        return "negative volume"
    return None


def chunks(times: list[pd.Timestamp], step: int, limit: int) -> list[tuple[datetime, datetime]]:
    """[start, end) windows of at most `limit` bars covering the sorted open times `times`."""
    out: list[tuple[datetime, datetime]] = []
    delta = timedelta(seconds=step)
    first = last = None
    for t in times:
        if first is not None and (t - last != delta or t - first >= delta * limit):
            out.append((first, last + delta))
            first = None
        first = t if first is None else first
        last = t
    if first is not None:
        out.append((first, last + delta))
    return out


def ranges(times: list[pd.Timestamp], step: int) -> str:
    spans = chunks(times, step, len(times) + 1)
    text = ", ".join(
        f"{a:%Y-%m-%d %H:%M} .. {b - timedelta(seconds=step):%Y-%m-%d %H:%M}" for a, b in spans[:LISTED]
    )
    return text + (f", +{len(spans) - LISTED} more ranges" if len(spans) > LISTED else "")


@dataclass
class Result:
    stored: int = 0
    present: int = 0
    notes: list[str] = field(default_factory=list)
    errors: list[str] = field(default_factory=list)


def _has_table(conn: psycopg2.extensions.connection, table: str) -> bool:
    return bool(db.rows(conn, "SELECT to_regclass(%s) IS NOT NULL", (table,))[0][0])


def stored_times(
    conn: psycopg2.extensions.connection, sql: str, params: tuple[object, ...],
) -> list[pd.Timestamp]:
    return [pd.Timestamp(r[0]).tz_convert("UTC").as_unit("ns") for r in db.rows(conn, sql, params)]


def stored_bar_times(
    conn: psycopg2.extensions.connection, venue: str, symbol: str, interval: str, start: datetime, end: datetime,
) -> list[pd.Timestamp]:
    return stored_times(
        conn,
        "SELECT ts FROM bars WHERE venue = %s AND symbol = %s AND interval = %s AND ts >= %s AND ts < %s ORDER BY ts",
        (venue, symbol, interval, start, end),
    )


def stored_funding_times(
    conn: psycopg2.extensions.connection, symbol: str, start: datetime, end: datetime,
) -> list[pd.Timestamp]:
    return stored_times(
        conn,
        "SELECT funding_time FROM funding_hist WHERE venue = %s AND symbol = %s "
        "AND funding_time >= %s AND funding_time < %s ORDER BY funding_time",
        (bars.VENUE, symbol, start, end),
    )


def backfill_bars(
    write: psycopg2.extensions.connection, read: psycopg2.extensions.connection,
    symbol: str, interval: str, start: datetime, end: datetime, now: datetime, fetch: Fetch, market: str = "usdm",
) -> Result:
    venue = VENUES[market]
    step = bars.step_seconds(interval)
    expected = bars.expected_times(interval, start, end, now)
    have = set(stored_bar_times(read, venue, symbol, interval, start, end))
    todo = [t for t in expected if t not in have]
    res = Result(present=len(expected) - len(todo))
    bad: dict[pd.Timestamp, str] = {}
    for lo, hi in chunks(todo, step, klines.LIMIT[market]):
        frame = klines._frame(klines._fetch_range(market, symbol, interval, lo, hi, fetch))
        good = []
        for r in frame.itertuples(index=False):
            t = r.open_time.as_unit("ns")
            if not lo <= t < hi:  # never a forming bar, whatever the venue returns
                continue
            values = (r.open, r.high, r.low, r.close, r.volume)
            reason = bad_reason(values, int(t.timestamp() * 1000) % (step * 1000) == 0)
            if reason:
                bad[t] = f"{t:%Y-%m-%d %H:%M} {reason} (o={r.open} h={r.high} l={r.low} c={r.close} v={r.volume})"
                continue
            good.append((
                venue, symbol, interval, t.to_pydatetime(), *map(float, values),
                float(r.quote_volume), int(r.trades), float(r.taker_buy_volume),
            ))
            have.add(t)
        if good:
            with write, write.cursor() as cur:
                new = execute_values(
                    cur,
                    f"INSERT INTO bars (venue, symbol, interval, ts, {', '.join(bars.VALUES)}) VALUES %s "
                    "ON CONFLICT DO NOTHING RETURNING 1",
                    good, page_size=len(good), fetch=True,
                )
            res.stored += len(new)

    if bad:
        shown = "; ".join(list(bad.values())[:LISTED])
        res.errors.append(f"{len(bad)} bad bars not stored: {shown}")
    if not have and not bad:
        if expected:
            res.errors.append(f"no bars at all in the range ({len(expected)} expected)")
        return res
    first = min([*have, *bad])
    front = [t for t in expected if t < first]
    holes = [t for t in expected if t > first and t not in have and t not in bad]
    if front:
        res.notes.append(f"history starts at {first:%Y-%m-%d %H:%M}: {len(front)} bars before it are not at the venue")
    if holes:
        res.errors.append(f"{len(holes)} missing bars: {ranges(holes, step)}")
    return res


def funding_segments(have: list[pd.Timestamp], start: datetime, end: datetime) -> list[tuple[datetime, datetime]]:
    """[start, end) windows not covered by the stored settlement times: front, gaps over the longest interval, tail."""
    if not have:
        return [(start, end)] if start < end else []
    ms = timedelta(milliseconds=1)
    out = [(start, have[0])] if have[0] - start > MAX_FUNDING_GAP else []
    out += [(a + ms, b) for a, b in zip(have, have[1:]) if b - a > MAX_FUNDING_GAP]
    if have[-1] + ms < end:
        out.append((have[-1] + ms, end))
    return out


def fetch_funding(symbol: str, start: datetime, end: datetime, fetch: Fetch) -> list[tuple[int, float]]:
    """(settlement time in ms, rate) with time in [start, end), paged; the venue returns ascending order."""
    out: list[tuple[int, float]] = []
    ms, stop = math.ceil(start.timestamp() * 1000), math.ceil(end.timestamp() * 1000)
    while ms < stop:
        q = urllib.parse.urlencode(
            {"symbol": symbol, "startTime": ms, "endTime": stop - 1, "limit": FUNDING_LIMIT})
        page = fetch(f"{FUNDING_URL}?{q}")
        if not page:
            break
        out += [(int(x["fundingTime"]), float(x["fundingRate"])) for x in page]
        if len(page) < FUNDING_LIMIT:
            break
        ms = int(page[-1]["fundingTime"]) + 1
    return [r for r in out if r[0] < stop]


def backfill_funding(
    write: psycopg2.extensions.connection, read: psycopg2.extensions.connection,
    symbol: str, start: datetime, end: datetime, now: datetime, fetch: Fetch,
) -> Result:
    end = min(end, now)
    have = stored_funding_times(read, symbol, start, end)
    res = Result(present=len(have))
    rows: list[tuple[str, str, datetime, float]] = []
    bad = 0
    for lo, hi in funding_segments(have, start, end):
        for ms, rate in fetch_funding(symbol, lo, hi, fetch):
            t = datetime.fromtimestamp(ms / 1000, timezone.utc)
            if t > now:  # not settled
                continue
            if not math.isfinite(rate):
                bad += 1
                continue
            rows.append((bars.VENUE, symbol, t, rate))
    if rows:
        with write, write.cursor() as cur:
            new = execute_values(
                cur,
                "INSERT INTO funding_hist (venue, symbol, funding_time, rate) VALUES %s "
                "ON CONFLICT DO NOTHING RETURNING 1",
                rows, page_size=len(rows), fetch=True,
            )
        res.stored = len(new)
    if bad:
        res.errors.append(f"{bad} non-finite funding rates not stored")
    times = stored_funding_times(read, symbol, start, end)
    if not times:
        if start < end - MAX_FUNDING_GAP:
            res.errors.append("no settled funding at all in the range")
        return res
    if times[0] - start > MAX_FUNDING_GAP:
        res.notes.append(f"funding starts at {times[0]:%Y-%m-%d %H:%M}")
    holes = [(a, b) for a, b in zip(times, [*times[1:], pd.Timestamp(end)]) if b - a > MAX_FUNDING_GAP]
    if holes:
        shown = ", ".join(f"after {a:%Y-%m-%d %H:%M} until {b:%Y-%m-%d %H:%M}" for a, b in holes[:LISTED])
        res.errors.append(f"{len(holes)} funding holes: {shown}")
    return res


def plan(
    read: psycopg2.extensions.connection | None, symbols: list[str], intervals: list[str],
    start: datetime, end: datetime, now: datetime, funding: bool, market: str = "usdm",
) -> None:
    """Prints what a `--write` run would ask for. No requests, no writes."""
    venue = VENUES[market]
    has_bars = read is not None and _has_table(read, "bars")
    has_funding = read is not None and _has_table(read, "funding_hist")
    if not (has_bars and has_funding):
        print("store tables not readable (database down or migration not applied): assuming nothing is stored")
    klines_total = funding_total = 0
    for symbol in symbols:
        for interval in intervals:
            expected = bars.expected_times(interval, start, end, now)
            have = set(stored_bar_times(read, venue, symbol, interval, start, end)) if has_bars else set()
            todo = [t for t in expected if t not in have]
            n = len(chunks(todo, bars.step_seconds(interval), klines.LIMIT[market]))
            klines_total += n
            print(f"{symbol} {interval}: {len(expected)} closed bars, {len(expected) - len(todo)} stored, "
                  f"{len(todo)} to fetch in {n} requests")
        if funding:
            have_f = stored_funding_times(read, symbol, start, min(end, now)) if has_funding else []
            segments = funding_segments(have_f, start, min(end, now))
            # estimate at one settlement per 8 h; symbols settling every 4 h need about twice as many pages
            n = sum(max(1, math.ceil((b - a) / timedelta(hours=8) / FUNDING_LIMIT)) for a, b in segments)
            funding_total += n
            print(f"{symbol} funding: {len(have_f)} stored, about {n} requests")
    seconds = klines_total * KLINE_PAUSE + funding_total * FUNDING_PAUSE
    print(f"plan: {klines_total} kline + about {funding_total} funding requests, at least {seconds / 60:.1f} min of "
          "pauses. Nothing fetched or written; add --write to run.")


def _parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(prog="python -m lab backfill", description=__doc__.splitlines()[0])
    ap.add_argument("--symbols", nargs="+", required=True, help="BTCUSDT ETHUSDT (spaces or commas)")
    ap.add_argument("--intervals", nargs="+", default=["1h", "1d"])
    ap.add_argument("--from", dest="start", required=True, help="UTC date or datetime, inclusive")
    ap.add_argument("--to", dest="end", help="UTC date or datetime, exclusive (default: now)")
    ap.add_argument("--market", choices=sorted(VENUES), default="usdm", help="usdm (default) or spot")
    ap.add_argument("--funding", action=argparse.BooleanOptionalAction, help="default: on for usdm; spot has none")
    ap.add_argument("--write", action="store_true", help="fetch and insert; without it only the plan is printed")
    return ap


def _split(values: list[str]) -> list[str]:
    return list(dict.fromkeys(v for value in values for v in value.split(",") if v))


def main(
    argv: list[str], *, fetch: Fetch | None = None, sleep: Sleep = time.sleep, now: datetime | None = None,
    connect: Connect = db.connect,
) -> int:
    ap = _parser()
    a = ap.parse_args(argv)
    symbols = _split([s.upper() for s in a.symbols])
    intervals = _split(a.intervals)
    if not symbols or any(not re.fullmatch(r"[A-Z0-9_]+", s) for s in symbols):
        ap.error("bad --symbols")
    if not intervals or any(i not in klines.STEP for i in intervals):
        ap.error(f"--intervals must be among {', '.join(klines.STEP)}")
    if a.market == "spot" and a.funding:
        ap.error("--funding: the spot market has no funding")
    funding = a.market == "usdm" if a.funding is None else a.funding
    try:
        start = bars.utc(a.start)
        end = bars.utc(a.end) if a.end else None
    except ValueError as e:
        ap.error(f"bad date: {e}")
    if end is not None and end <= start:
        ap.error("--to must be after --from")

    local = now or datetime.now(timezone.utc)
    if not a.write:
        try:
            read = connect()
        except (psycopg2.Error, RuntimeError) as e:
            print(f"no database ({type(e).__name__})")
            read = None
        try:
            plan(read, symbols, intervals, start, end or local, local - SETTLE, funding, a.market)
        finally:
            if read is not None:
                read.close()
        return 0

    call = polite(fetch or klines._http, sleep)
    read = connect()
    write = None
    failed: list[str] = []
    stored = 0
    try:
        if not (_has_table(read, "bars") and _has_table(read, "funding_hist")):
            print("tables bars / funding_hist are missing: apply migrations/20260101000032_bars.up.sql first")
            return 1
        write = connect(readonly=False)
        target = write.get_dsn_parameters()
        print(f"writing {VENUES[a.market]} to {target.get('host')}:{target.get('port')}/{target.get('dbname')}")
        if now is None:  # the venue clock decides what has closed; a fast local clock must not
            server = datetime.fromtimestamp(call(TIME_URLS[a.market])["serverTime"] / 1000, timezone.utc)
            local = min(server, datetime.now(timezone.utc))
        cutoff = local - SETTLE
        stop = end or cutoff
        for symbol in symbols:
            jobs = [(i, lambda i=i: backfill_bars(write, read, symbol, i, start, stop, cutoff, call, a.market))
                    for i in intervals]
            if funding:
                jobs.append(("funding", lambda: backfill_funding(write, read, symbol, start, stop, cutoff, call)))
            for name, job in jobs:
                label = f"{symbol} {name}"
                try:
                    res = job()
                except urllib.error.HTTPError as e:  # a refused request (unknown symbol ...): the others go on
                    res = Result(errors=[f"HTTP {e.code} from the venue"])
                stored += res.stored
                print(f"{label}: {res.stored} new, {res.present} already stored", flush=True)
                for text in res.notes:
                    print(f"  note: {text}")
                for text in res.errors:
                    print(f"  ERROR: {text}")
                if res.errors:
                    failed.append(label)
    except Unavailable as e:
        print(f"stopped: {e}. Committed rows stay; run the same command again to resume.")
        return 1
    finally:
        read.close()
        if write is not None:
            write.close()
    print(f"done: {stored} rows inserted; " + (f"errors in {', '.join(failed)}" if failed else "no errors"))
    return 1 if failed else 0
