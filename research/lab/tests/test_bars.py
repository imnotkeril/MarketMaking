"""Bar store: reader, hash and `python -m lab backfill` against a fake venue (no network).

Database tests need `LAB_TEST_DSN` (scratch TimescaleDB) and skip without it.
"""
from __future__ import annotations

import email.message
import os
import urllib.error
import urllib.parse
from collections.abc import Iterator
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pandas as pd
import psycopg2
import pytest

from lab import backfill
from lab.data import bars, db, klines

REPO = Path(__file__).resolve().parents[3]
UP = REPO / "migrations" / "20260101000032_bars.up.sql"
DOWN = REPO / "migrations" / "20260101000032_bars.down.sql"
UTC = timezone.utc
T0 = datetime(2025, 3, 3, tzinfo=UTC)
H = timedelta(hours=1)
NOW = datetime(2025, 4, 1, tzinfo=UTC)


def ms(t: datetime) -> int:
    return int(t.timestamp() * 1000)


def raw_bar(t: datetime, step: timedelta, k: int) -> list[object]:
    o = 100 + k * 0.1
    return [ms(t), f"{o:.2f}", f"{o + 1:.2f}", f"{o - 1:.2f}", f"{o + 0.5:.2f}", "12.345", ms(t + step) - 1,
            "1234.5678", 10 + k, "6.1", "610.0", "0"]


def series(n: int, start: datetime = T0, step: timedelta = H) -> list[list[object]]:
    return [raw_bar(start + k * step, step, k) for k in range(n)]


class Venue:
    """The three public endpoints over in-memory data. `fail` is a queue of exceptions raised before answering."""

    def __init__(self, bar_rows: dict[tuple[str, str], list[list[object]]] | None = None,
                 funding: dict[str, list[tuple[datetime, float]]] | None = None) -> None:
        self.bar_rows = bar_rows or {}
        self.funding = funding or {}
        self.fail: list[BaseException | None] = []
        self.urls: list[str] = []

    def __call__(self, url: str) -> object:
        self.urls.append(url)
        if self.fail:
            error = self.fail.pop(0)
            if error is not None:
                raise error
        if url in backfill.TIME_URLS.values():
            return {"serverTime": ms(NOW)}
        q = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(url).query))
        lo, hi, limit = int(q["startTime"]), int(q["endTime"]), int(q["limit"])
        if url.startswith(backfill.FUNDING_URL):
            rows = [{"symbol": q["symbol"], "fundingTime": ms(t), "fundingRate": str(r)}
                    for t, r in self.funding.get(q["symbol"], []) if lo <= ms(t) <= hi]
        else:
            rows = [r for r in self.bar_rows.get((q["symbol"], q["interval"]), []) if lo <= r[0] <= hi]
        return rows[:limit]


def http_error(code: int, retry_after: str | None = None) -> urllib.error.HTTPError:
    headers = email.message.Message()
    if retry_after:
        headers["Retry-After"] = retry_after
    return urllib.error.HTTPError("http://venue", code, "refused", headers, None)


# ---------------------------------------------------------------- without a database

def test_429_backs_off_honouring_retry_after() -> None:
    venue, slept = Venue(), []
    venue.fail = [http_error(429, "7"), http_error(418, "30"), http_error(429)]
    call = backfill.polite(venue, slept.append)
    assert call(backfill.TIME_URLS["usdm"]) == {"serverTime": ms(NOW)}
    assert slept == [backfill.KLINE_PAUSE, 7.0, 30.0, 180.0]


def test_backoff_gives_up_and_long_ban_stops_at_once() -> None:
    venue, slept = Venue(), []
    venue.fail = [TimeoutError()] * backfill.TRIES
    with pytest.raises(backfill.Unavailable):
        backfill.polite(venue, slept.append)(backfill.TIME_URLS["usdm"])
    assert len(venue.urls) == backfill.TRIES
    slept.clear()
    venue.fail = [http_error(418, "7200")]
    with pytest.raises(backfill.Unavailable):
        backfill.polite(venue, slept.append)(backfill.TIME_URLS["usdm"])
    assert slept == [backfill.KLINE_PAUSE]


def test_client_error_is_not_retried() -> None:
    venue = Venue()
    venue.fail = [http_error(400)]
    with pytest.raises(urllib.error.HTTPError):
        backfill.polite(venue, lambda _: None)(backfill.TIME_URLS["usdm"])
    assert len(venue.urls) == 1


@pytest.mark.parametrize(("row", "reason"), [
    ((10, 9, 11, 10, 1), "high < low"),
    ((12, 11, 9, 10, 1), "outside"),
    ((10, 11, 9, 8, 1), "outside"),
    ((0, 11, 0, 10, 1), "non-positive"),
    ((10, float("nan"), 9, 10, 1), "non-finite"),
    ((10, 11, 9, 10, -1), "negative volume"),
])
def test_bad_reason(row: tuple[float, float, float, float, float], reason: str) -> None:
    assert reason in backfill.bad_reason(row, True)
    assert backfill.bad_reason((10, 11, 9, 10, 0), True) is None


def test_expected_times_exclude_the_forming_bar_and_align_to_the_grid() -> None:
    times = bars.expected_times("1h", T0 + timedelta(minutes=30), T0 + 10 * H, now=T0 + timedelta(hours=3, minutes=59))
    assert times == [pd.Timestamp(T0 + k * H) for k in (1, 2)]
    with pytest.raises(ValueError):
        bars.expected_times("1w", T0, T0 + H, NOW)


def test_chunks_split_at_gaps_and_at_the_page_limit() -> None:
    times = [pd.Timestamp(T0 + k * H) for k in (0, 1, 2, 3, 4, 9)]
    assert backfill.chunks(times, 3600, 3) == [(T0, T0 + 3 * H), (T0 + 3 * H, T0 + 5 * H), (T0 + 9 * H, T0 + 10 * H)]


def test_frame_hash_ignores_row_order_index_and_resolution_but_not_values() -> None:
    frame = pd.DataFrame({"open_time": pd.to_datetime([ms(T0), ms(T0 + H)], unit="ms", utc=True),
                          "close": [1.5, float("nan")], "trades": [3, 4]})
    shuffled = frame.iloc[::-1].set_axis([7, 9])
    shuffled["open_time"] = shuffled["open_time"].astype(bars.TIME)
    assert bars.frame_hash(shuffled) == bars.frame_hash(frame)
    changed = frame.copy()
    changed.loc[0, "close"] = 1.5000001
    assert bars.frame_hash(changed) != bars.frame_hash(frame)
    assert bars.frame_hash(frame.rename(columns={"close": "open"})) != bars.frame_hash(frame)
    # a golden value: a change of the encoding would silently unpin earlier runs
    assert bars.frame_hash(frame) == GOLDEN_HASH


# ---------------------------------------------------------------- with a scratch database

STACK_TABLES = ("_sqlx_migrations", "fills", "md_book", "pf_book")


def assert_scratch_store(conn: psycopg2.extensions.connection) -> None:
    """Refuse to drop the store unless this is neither the stack database nor a store holding non-test symbols."""
    with conn, conn.cursor() as cur:
        for table in STACK_TABLES:
            cur.execute("SELECT to_regclass(%s) IS NOT NULL", (f"public.{table}",))
            if cur.fetchone()[0]:
                pytest.fail(f"LAB_TEST_DSN has table {table}: not a scratch database, refusing to drop")
        for table in ("bars", "funding_hist"):
            cur.execute("SELECT to_regclass(%s) IS NOT NULL", (table,))
            if cur.fetchone()[0]:
                cur.execute(f"SELECT count(*) FROM {table} WHERE symbol NOT LIKE 'TEST%%'")
                if cur.fetchone()[0]:
                    pytest.fail(f"LAB_TEST_DSN: {table} holds non-test symbols, refusing to drop")


def apply(conn: psycopg2.extensions.connection, path: Path) -> None:
    with conn, conn.cursor() as cur:
        cur.execute(path.read_text(encoding="utf-8"))


@pytest.fixture
def store() -> Iterator[psycopg2.extensions.connection]:
    """A fresh, empty store; the yielded connection reads what was committed."""
    dsn = os.environ.get("LAB_TEST_DSN")
    if not dsn:
        pytest.skip("LAB_TEST_DSN not set (scratch TimescaleDB needed)")
    conn = psycopg2.connect(dsn)
    assert_scratch_store(conn)
    for path in (DOWN, UP, UP):  # applying the up file twice must succeed
        apply(conn, path)
    conn.autocommit = True
    yield conn
    conn.close()


def run(venue: Venue, *args: str, now: datetime | None = NOW) -> int:
    def connect(dsn: str | None = None, *, readonly: bool = True) -> psycopg2.extensions.connection:
        return db.connect(os.environ["LAB_TEST_DSN"], readonly=readonly)

    return backfill.main(list(args), fetch=venue, sleep=lambda _: None, now=now, connect=connect)


def window(end: datetime, symbol: str = "TESTUSDT", interval: str = "1h") -> list[str]:
    return ["--symbols", symbol, "--intervals", interval, "--from", T0.isoformat(), "--to", end.isoformat()]


def count(conn: psycopg2.extensions.connection, table: str = "bars") -> int:
    return db.rows(conn, f"SELECT count(*) FROM {table}")[0][0]


def test_without_write_nothing_is_fetched_or_stored(store, capsys) -> None:
    venue = Venue({("TESTUSDT", "1h"): series(48)})
    assert run(venue, *window(T0 + 48 * H)) == 0
    assert venue.urls == [] and count(store) == 0 and count(store, "funding_hist") == 0
    assert "48 to fetch in 1 requests" in capsys.readouterr().out


def test_stored_bars_equal_klines_output_and_second_run_inserts_nothing(store, tmp_path, capsys) -> None:
    venue = Venue({("TESTUSDT", "1h"): series(7 * 24)})
    end = T0 + timedelta(days=7)
    assert run(venue, *window(end), "--no-funding", "--write") == 0
    frame, missing = bars.load(bars.VENUE, "testusdt", "1h", T0, end, conn=store)
    expected = klines.klines("TESTUSDT", "1h", T0, end, fetch=venue, cache=tmp_path, now=NOW)
    assert missing == []
    assert list(frame.columns) == bars.COLUMNS
    assert str(frame["open_time"].dtype) == bars.TIME
    pd.testing.assert_frame_equal(frame, expected[bars.COLUMNS], check_dtype=False, check_exact=True)
    assert bars.frame_hash(frame) == bars.frame_hash(expected[bars.COLUMNS])

    venue.urls.clear()
    capsys.readouterr()
    assert run(venue, *window(end), "--no-funding", "--write") == 0
    assert venue.urls == [] and count(store) == 7 * 24
    assert "0 new, 168 already stored" in capsys.readouterr().out


def test_resumes_after_an_interruption(store) -> None:
    venue = Venue({("TESTUSDT", "1h"): series(3200)})  # three pages of 1500
    args = [*window(T0 + 3200 * H), "--no-funding", "--write"]
    later = T0 + 4000 * H
    venue.fail = [None] + [ConnectionError()] * backfill.TRIES
    assert run(venue, *args, now=later) == 1
    assert count(store) == 1500
    venue.urls.clear()
    assert run(venue, *args, now=later) == 0
    assert count(store) == 3200
    assert len(venue.urls) == 2  # only what was not stored


def test_forming_bar_is_not_stored(store) -> None:
    venue = Venue({("TESTUSDT", "1h"): series(10)})
    now = T0 + 5 * H + timedelta(minutes=30)
    assert run(venue, *window(T0 + 10 * H), "--no-funding", "--write", now=now) == 0
    assert count(store) == 5
    # just closed but inside the settle margin: not yet
    assert run(venue, *window(T0 + 10 * H), "--no-funding", "--write", now=T0 + 6 * H + timedelta(seconds=1)) == 0
    assert count(store) == 5


def test_venue_clock_decides_what_is_closed(store) -> None:
    venue = Venue({("TESTUSDT", "1h"): series(800)})  # NOW is 29 days = 696 bars after T0
    assert run(venue, *window(T0 + 800 * H), "--no-funding", "--write", now=None) == 0
    assert venue.urls[0] == backfill.TIME_URLS["usdm"]
    assert count(store) == 695  # the last one closed at NOW, inside the settle margin


def test_bad_bar_and_hole_are_reported_and_not_stored(store, capsys) -> None:
    rows = series(24)
    rows[3][2], rows[3][3] = "90", "110"  # high < low
    del rows[10:12]
    venue = Venue({("TESTUSDT", "1h"): rows})
    assert run(venue, *window(T0 + 24 * H), "--no-funding", "--write") == 1
    out = capsys.readouterr().out
    assert "1 bad bars not stored: 2025-03-03 03:00 high < low" in out
    assert "2 missing bars: 2025-03-03 10:00 .. 2025-03-03 11:00" in out
    assert count(store) == 21
    _, missing = bars.load(bars.VENUE, "TESTUSDT", "1h", T0, T0 + 24 * H, conn=store)
    assert missing == [pd.Timestamp(T0 + k * H) for k in (3, 10, 11)]
    assert run(venue, *window(T0 + 24 * H), "--no-funding", "--write") == 1  # still reported, still not stored
    assert count(store) == 21


def test_late_listing_is_a_visible_note_not_an_error(store, capsys) -> None:
    venue = Venue({("TESTUSDT", "1h"): series(14, start=T0 + 10 * H)})
    assert run(venue, *window(T0 + 24 * H), "--no-funding", "--write") == 0
    assert "history starts at 2025-03-03 10:00: 10 bars before it" in capsys.readouterr().out
    assert count(store) == 14


def test_nothing_at_all_and_unknown_symbol_are_errors_and_others_go_on(store, capsys) -> None:
    venue = Venue({("TESTBUSDT", "1h"): series(5)})
    venue.fail = [http_error(400)]
    args = ["--symbols", "TESTAUSDT,TESTBUSDT,TESTCUSDT", "--intervals", "1h", "--from", T0.isoformat(),
            "--to", (T0 + 5 * H).isoformat(), "--no-funding", "--write"]
    assert run(venue, *args) == 1
    out = capsys.readouterr().out
    assert "HTTP 400" in out and "no bars at all" in out
    assert "errors in TESTAUSDT 1h, TESTCUSDT 1h" in out
    assert count(store) == 5


def test_funding_only_settled_idempotent_and_extends_both_ways(store, capsys) -> None:
    times = [T0 + k * timedelta(hours=8) + timedelta(milliseconds=k % 3) for k in range(30)]
    venue = Venue({("TESTUSDT", "1d"): series(20, step=timedelta(days=1))},
                  {"TESTUSDT": [(t, 0.0001 * k) for k, t in enumerate(times)]})
    now = T0 + timedelta(days=5, hours=1)  # settlements 0..15 have happened
    args = ["--symbols", "TESTUSDT", "--intervals", "1d", "--from", (T0 + timedelta(days=2)).isoformat(),
            "--to", (T0 + timedelta(days=9)).isoformat(), "--write"]
    assert run(venue, *args, now=now) == 0
    assert count(store, "funding_hist") == 10  # 6..15
    assert run(venue, *args, now=now) == 0
    assert count(store, "funding_hist") == 10
    # an earlier --from and a later clock: front and tail are fetched
    args[5] = T0.isoformat()
    assert run(venue, *args, now=T0 + timedelta(days=8, hours=1)) == 0
    assert count(store, "funding_hist") == 25
    frame = bars.funding(bars.VENUE, "TESTUSDT", T0 + timedelta(hours=8), T0 + timedelta(hours=24), conn=store)
    assert list(frame.columns) == ["funding_time", "rate"]
    assert str(frame["funding_time"].dtype) == bars.TIME
    assert frame["rate"].tolist() == [0.0001, 0.0002]


def test_funding_is_paged_and_a_hole_is_reported(store, capsys, monkeypatch) -> None:
    monkeypatch.setattr(backfill, "FUNDING_LIMIT", 4)
    times = [T0 + k * timedelta(hours=8) for k in range(12) if k not in (5, 6)]
    venue = Venue({("TESTUSDT", "1d"): series(4, step=timedelta(days=1))}, {"TESTUSDT": [(t, 0.0001) for t in times]})
    args = ["--symbols", "TESTUSDT", "--intervals", "1d", "--from", T0.isoformat(),
            "--to", (T0 + timedelta(days=4)).isoformat(), "--write"]
    assert run(venue, *args) == 1
    assert count(store, "funding_hist") == 10
    assert "1 funding holes: after 2025-03-04 08:00 until 2025-03-05 08:00" in capsys.readouterr().out


def test_spot_market_has_its_own_venue_page_limit_and_clock(store, tmp_path) -> None:
    day = timedelta(days=1)
    first, end = T0 - 1200 * day, T0
    venue = Venue({("TESTUSDT", "1d"): series(1200, start=first, step=day)}, {"TESTUSDT": [(first, 0.0001)]})
    base = ["--symbols", "TESTUSDT", "--intervals", "1d", "--from", first.isoformat(), "--write", "--to"]
    args = [*base, end.isoformat(), "--market", "spot"]
    later = end + 5 * day
    assert run(venue, *args, now=later) == 0
    assert len(venue.urls) == 2  # 1000 bars a page on spot
    assert all(u.startswith(klines.URLS["spot"]) for u in venue.urls)
    assert count(store, "funding_hist") == 0
    frame, missing = bars.load("binance_spot", "TESTUSDT", "1d", first, end, conn=store)
    expected = klines.klines("TESTUSDT", "1d", first, end, market="spot", fetch=venue, cache=tmp_path, now=later)
    assert missing == [] and len(frame) == 1200 and bars.frame_hash(frame) == bars.frame_hash(expected[bars.COLUMNS])
    # the futures venue stays separate: nothing there, and filling it does not touch the spot rows
    assert bars.load(bars.VENUE, "TESTUSDT", "1d", first, end, conn=store)[0].empty
    assert run(venue, *base, (first + 3 * day).isoformat(), "--no-funding", now=later) == 0
    assert count(store) == 1203
    venue.urls.clear()
    assert run(venue, *args, now=later) == 0 and venue.urls == []
    assert run(venue, *base, (first + 3 * day).isoformat(), "--market", "spot", now=None) == 0
    assert venue.urls == [backfill.TIME_URLS["spot"]]


def test_reader_range_is_half_open_and_empty_frames_keep_types(store) -> None:
    venue = Venue({("TESTUSDT", "1h"): series(10)})
    assert run(venue, *window(T0 + 10 * H), "--no-funding", "--write") == 0
    frame, missing = bars.load(bars.VENUE, "TESTUSDT", "1h", T0 + 2 * H, T0 + 5 * H, conn=store)
    assert frame["open_time"].tolist() == [pd.Timestamp(T0 + k * H) for k in (2, 3, 4)]
    assert missing == []
    empty, missing = bars.load(bars.VENUE, "TESTZUSDT", "1h", T0, T0 + 2 * H, conn=store)
    assert empty.empty and len(missing) == 2
    assert empty.dtypes.to_dict() == frame.dtypes.to_dict()


def test_write_needs_the_migration(store, capsys) -> None:
    apply(store, DOWN)
    venue = Venue()
    assert run(venue, *window(T0 + H), "--write") == 1
    assert venue.urls == [] and "apply migrations" in capsys.readouterr().out
    assert run(venue, *window(T0 + H)) == 0  # the plan still works


GOLDEN_HASH = "649c26531af4287e075222fdbed1e15823633d867e5f6100653ec5b57daf8437"


@pytest.mark.parametrize("args", [["--from", "2025-03-03", "--to", "2025-03-03"], ["--from", "yesterday"],
                                  ["--from", "2025-03-03", "--intervals", "1w"],
                                  ["--from", "2025-03-03", "--market", "spot", "--funding"]])
def test_bad_arguments_exit_2_before_any_connection(args: list[str]) -> None:
    def connect(*a: object, **k: object) -> None:
        raise AssertionError("connected")

    with pytest.raises(SystemExit) as e:
        backfill.main(["--symbols", "TESTUSDT", "--write", *args], connect=connect)
    assert e.value.code == 2
