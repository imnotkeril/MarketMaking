"""F4-01 data layer checks.

Real-data tests read the stack database (read-only session) and the LAT-02 files. They fail when either is missing;
set LAB_DATA_OFFLINE=1 to skip them on purpose (synthetic tests still run).
"""
import os
import random
from datetime import datetime, timedelta, timezone

import numpy as np
import pandas as pd
import pytest

from lab.data import db, klines, lat02, pf

REPO = db.REPO
OFFLINE = os.environ.get("LAB_DATA_OFFLINE") == "1"
UTC = timezone.utc


def utc(s):
    return datetime.fromisoformat(s.replace("Z", "+00:00"))


@pytest.fixture(scope="module")
def conn():
    if OFFLINE:
        pytest.skip("LAB_DATA_OFFLINE=1")
    c = db.connect()
    yield c
    c.close()


# -- segments -----------------------------------------------------------------------------------------------------------

def f321_segments():
    text = (REPO / "research" / "f3_plugins" / "segments.txt").read_text(encoding="utf-8")
    rows = [line.split() for line in text.splitlines() if line and not line.startswith("#")]
    return [(label, utc(a), utc(b)) for label, a, b in rows]


def test_f3_21_segments_reproduced_exactly(conn):
    expected = f321_segments()
    first = db.rows(conn, "SELECT min(ts) FROM pf_book WHERE venue = 'binance_usdm'")[0][0]
    if first > expected[0][1]:
        pytest.skip(f"pf_book starts {first}: retention dropped segment A, nothing left to reproduce")
    got = pf.segments(conn, "binance_usdm", "2026-12-07T00:00:00Z", "2026-12-15T00:00:00Z")
    assert [(s.start, s.end) for s in got] == [(a, b) for _, a, b in expected]
    # The venue clock gives a different D (first book 07:59:01.6 by `ts`): F3-21 cut on the host clock.
    by_ts = pf.segments(conn, "binance_usdm", "2026-12-07T00:00:00Z", "2026-12-15T00:00:00Z", clock="ts")
    assert [s.start for s in by_ts][3] == utc("2026-12-12T08:00:00Z")


def test_segments_from_runs_rules():
    t0 = utc("2026-12-07T01:48:17.5Z")
    runs = [
        pf.Run(t0, t0 + timedelta(hours=2, seconds=30), 1),  # ceil start, floor end
        pf.Run(utc("2026-12-07T05:00:00Z"), utc("2026-12-07T05:59:30Z"), 1),  # 59 min: too short
        pf.Run(utc("2026-12-07T08:00:00Z"), utc("2026-12-08T03:00:00Z"), 1),  # crosses `until`: cut there
    ]
    got = pf.segments_from_runs(runs, "2026-12-07T00:00:00Z", "2026-12-07T23:30:00Z")
    assert [(s.start, s.end) for s in got] == [
        (utc("2026-12-07T01:49:00Z"), utc("2026-12-07T03:48:00Z")),
        (utc("2026-12-07T08:00:00Z"), utc("2026-12-07T23:30:00Z")),
    ]
    assert pf.holes(runs)[0][2] == pytest.approx((runs[1].first - runs[0].last).total_seconds())


# -- bars -----------------------------------------------------------------------------------------------------------------

def synthetic_prints(n=4000, seed=1, start="2026-12-13T00:00:00Z", span_s=900):
    rng = np.random.default_rng(seed)
    ts = pd.Timestamp(start) + pd.to_timedelta(np.sort(rng.uniform(0, span_s, n)), unit="s")
    ts = ts.append(pd.DatetimeIndex([pd.Timestamp(start) + pd.Timedelta(seconds=60)]))  # a print exactly on a boundary
    df = pd.DataFrame({"ts": ts, "px": 100 + rng.normal(0, 0.1, n + 1).cumsum(), "qty": rng.uniform(0.1, 2, n + 1),
                       "side": rng.choice(["buy", "sell"], n + 1)})
    df["ts_local"] = df["ts"]
    df["trade_id"] = [str(i) for i in range(len(df))]
    return df.sort_values("ts", kind="stable").reset_index(drop=True)


def assert_bars_closed(trades, b, freq, clock="ts"):
    step = pd.Timedelta(freq)
    assert (b["close_time"] == b.index + step).all()
    assert (b["last"] < b["close_time"]).all(), "a bar holds a print at or after its close"
    for o, row in b.iterrows():
        inside = trades[(trades[clock] >= o) & (trades[clock] < o + step)]
        assert row["trades"] == len(inside)
        assert row["volume"] == pytest.approx(inside["qty"].sum())
        assert row["close"] == inside["px"].iloc[-1] and row["open"] == inside["px"].iloc[0]


@pytest.mark.parametrize("freq", ["1s", "1min"])
def test_bars_never_use_a_later_print_synthetic(freq):
    trades = synthetic_prints()
    b = pf.bars(trades, freq)
    assert len(b) > 10
    assert_bars_closed(trades, b, freq)
    boundary = pd.Timestamp("2026-12-13T00:01:00Z")
    if freq == "1min":
        assert b.loc[boundary, "open"] == trades.loc[trades["ts"] == boundary, "px"].iloc[0]  # opens, not closes, a bar
    # Causality: cut the tape at T and scramble everything after it; every bar closed by T is unchanged.
    for cut in pd.date_range("2026-12-13T00:02:30Z", periods=6, freq="97s"):
        later = trades["ts"] >= cut
        scrambled = trades.copy()
        scrambled.loc[later, "px"] = scrambled.loc[later, "px"] * 3 + 7
        scrambled.loc[later, "qty"] = scrambled.loc[later, "qty"][::-1].to_numpy()
        for other in (pf.bars(trades[~later], freq), pf.bars(scrambled, freq)):
            closed = b[b["close_time"] <= cut]
            pd.testing.assert_frame_equal(other.loc[closed.index], closed)


def test_bars_drop_incomplete_bars():
    trades = synthetic_prints(start="2026-12-13T00:00:30Z", span_s=200)
    b = pf.bars(trades, "1min", start="2026-12-13T00:00:30Z", end="2026-12-13T00:03:50Z")
    assert list(b.index) == list(pd.date_range("2026-12-13T00:01:00Z", periods=2, freq="1min"))


def test_bars_on_recorded_prints(conn):
    start, end = utc("2026-12-13T10:00:00Z"), utc("2026-12-13T10:20:00Z")
    trades = pf.prints(conn, "binance_usdm", "BTCUSDT", start, end)
    assert len(trades) > 1000
    assert trades["ts"].is_monotonic_increasing and trades["ts"].min() >= start and trades["ts"].max() < end
    for freq in ("1s", "1min"):
        b = pf.bars(trades, freq, start=start, end=end)
        assert (b["last"] < b["close_time"]).all()
        assert b["volume"].sum() == pytest.approx(trades["qty"].sum())
        cut = pd.Timestamp("2026-12-13T10:11:00Z")
        early = pf.bars(trades[trades["ts"] < cut], freq, start=start, end=end)
        closed = b[b["close_time"] <= cut]
        pd.testing.assert_frame_equal(early.loc[closed.index], closed)
    m = pf.bars(trades, "1min", start=start, end=end)
    assert len(m) == 20


# -- books ----------------------------------------------------------------------------------------------------------------

def test_book_at_is_never_after_t(conn):
    start, end = utc("2026-12-13T10:00:00Z"), utc("2026-12-13T10:05:00Z")
    frame = pf.books(conn, "binance_usdm", "ETHUSDT", start, end)
    assert len(frame) > 250 and frame["ts_local"].is_monotonic_increasing
    assert len(frame["bid_px"].iloc[0]) == 20
    rng = random.Random(4)
    times = [start + timedelta(seconds=rng.uniform(20, 280)) for _ in range(8)]
    idx = pf.asof(frame, times)
    for t, i in zip(times, idx):
        got = pf.book_at(conn, "binance_usdm", "ETHUSDT", t)
        assert got is not None and got["ts_local"] <= t and t - got["ts_local"] <= timedelta(seconds=pf.HOLE_S)
        assert i >= 0 and frame["ts_local"].iloc[i] == got["ts_local"]
        if i + 1 < len(frame):
            assert frame["ts_local"].iloc[i + 1] > t
    # Inside a hole there is no book.
    assert pf.book_at(conn, "binance_usdm", "ETHUSDT", utc("2026-12-12T15:00:00Z")) is None


def test_asof_synthetic():
    f = pd.DataFrame({"ts_local": pd.to_datetime(["2026-12-13T00:00:00Z", "2026-12-13T00:00:01Z", "2026-12-13T00:00:30Z"])})
    q = pd.to_datetime(["2026-12-12T23:59:59Z", "2026-12-13T00:00:01Z", "2026-12-13T00:00:20Z", "2026-12-13T00:00:31Z"])
    assert list(pf.asof(f, q)) == [-1, 1, -1, 2]  # exact time included; 19 s old is past the 16 s limit


# -- LAT-02 -----------------------------------------------------------------------------------------------------------------

def test_depth_book_rules():
    b = lat02.DepthBook()
    assert not b.apply({"U": 9, "u": 10, "b": [["99", "1"]], "a": []})  # before the snapshot: kept for replay
    b.snapshot({"lastUpdateId": 9, "bids": [["100", "1"], ["99", "2"]], "asks": [["101", "1"]]})
    assert b.update_id == 10 and b.sides[0][99.0] == 1.0  # the early diff was replayed
    assert b.apply({"U": 11, "u": 12, "b": [["100", "0"]], "a": [["100.5", "3"]]})
    assert b.top() == (99.0, 100.5)
    assert not b.apply({"U": 11, "u": 12, "b": [], "a": []})  # old: ignored, book stays valid
    assert b.sides is not None
    assert not b.apply({"U": 14, "u": 15, "b": [], "a": []})  # 13 missing: broken until the next snapshot
    assert b.sides is None


def test_lat02_rebuilt_book_equals_bookticker_on_a_sampled_hour():
    if OFFLINE:
        pytest.skip("LAB_DATA_OFFLINE=1")
    common = sorted(set(lat02.hours("btcusdt")) & set(lat02.hours("ethusdt")))
    candidates = [h for h in common if "20261213-00" <= h < "20261215-00"]
    assert len(candidates) >= 20, f"LAT-02 files missing under {lat02.data_dir()}"
    hour = random.Random(20261214).choice(candidates)
    for symbol in ("btcusdt", "ethusdt"):
        matched, mismatched, rebuilt, _ = lat02.compare_hour(symbol, hour)
        assert rebuilt > 30000, (symbol, hour, rebuilt)  # 100 ms diffs: about 36,000 an hour
        assert matched > 1000 and mismatched == 0, (symbol, hour, matched, mismatched)


# -- klines -----------------------------------------------------------------------------------------------------------------

def fake_venue(calls):
    def fetch(url):
        calls.append(url)
        q = dict(x.split("=") for x in url.split("?", 1)[1].split("&"))
        start, stop = int(q["startTime"]), int(q["endTime"]) + 1
        out = []
        for ms in range(start - start % 3_600_000, stop, 3_600_000):
            if start <= ms < stop:
                out.append([ms, "1", "2", "0.5", "1.5", "10", ms + 3_599_999, "15", 3, "4", "6", "0"])
        return out[: int(q["limit"])]
    return fetch


def test_klines_cache_and_closed_bars_only(tmp_path):
    calls = []
    now = utc("2026-12-15T10:30:00Z")
    df = klines.klines("BTCUSDT", "1h", "2026-12-14T00:00:00Z", "2026-12-16T00:00:00Z", fetch=fake_venue(calls),
                       cache=tmp_path, now=now)
    assert len(df) == 24 + 10  # yesterday + today's closed hours; 10:00 is still open
    assert df["open_time"].max() == pd.Timestamp("2026-12-15T09:00:00Z")
    assert (tmp_path / "usdm" / "BTCUSDT" / "1h" / "20261214.csv.gz").exists()
    assert not (tmp_path / "usdm" / "BTCUSDT" / "1h" / "20261215.csv.gz").exists()  # today is never cached
    n = len(calls)
    again = klines.klines("BTCUSDT", "1h", "2026-12-14T00:00:00Z", "2026-12-15T00:00:00Z", fetch=fake_venue(calls),
                          cache=tmp_path, now=now)
    assert len(calls) == n and len(again) == 24
    pd.testing.assert_frame_equal(again, df.iloc[:24].reset_index(drop=True))


# -- lab_archive (Q-F4-1 fallback) ------------------------------------------------------------------------------------------

def test_archived_days_equal_their_source(conn):
    from lab.data import archive

    days = archive.ledger(conn)
    if not days:
        pytest.skip("nothing archived yet (python -m lab.data.archive --oldest)")
    checked = 0
    for table, day, n, _, _ in days:
        diff = archive.verify(conn, table, day)
        if diff is None:
            continue  # the source dropped that day already: the copy is all that is left
        assert diff == [], (table, day, diff[:3])
        assert db.rows(conn, f"SELECT count(*) FROM lab_archive.{table} WHERE ts >= %s AND ts < %s",
                       (day, day + timedelta(days=1)))[0][0] == n
        checked += 1
    assert not db.rows(conn, "SELECT job_id FROM timescaledb_information.jobs WHERE hypertable_schema = 'lab_archive' "
                             "AND proc_name = 'policy_retention'"), "the archive must have no retention policy"


def test_archive_rerun_writes_nothing(conn):
    """A copied day is skipped before any DDL: in this read-only session any write would raise."""
    from lab.data import archive

    days = archive.ledger(conn)
    if not days:
        pytest.skip("nothing archived yet (python -m lab.data.archive --oldest)")
    for table, day, n, _, _ in days:
        status, rows, secs, size = archive.copy_day(conn, table, day)
        assert (status, rows, secs) == ("skipped", n, 0.0) and size > 0
