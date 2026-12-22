"""H01 v2 (F4-18): density bounce on Binance USD-M perps SOL / XRP / DOGE / LINK / SUI, F4-14 deep-book recorder files.

Same rules and same 8-set grid as v1 (`setups/h01.py`, whose trigger, tape-spike and signal code is reused unchanged); only
the data differs: `lab.data.perps_rec` (USD-M `pu` book rule, 1000-level snapshots, millisecond exchange times, files on
D:, no database). Pre-registered in `research/f4_18/H01_v2.yaml`; run with `python -m f4_18` (research/f4_18/README.md).

Per instrument and UTC day the result (tape, 250 ms top-5 books, triggers, holes) is cached under
`research/lab/data/.cache/h01v2`, keyed by symbol, day and the build constants (a changed constant is a new cache key).
Each day is built from the hour before it (warm-up: 6 volume slots, 15 min age), so a cache entry never depends on the
neighbouring day and a day can be read without touching any later hour: `build` stops at the first record at or after `end`.

Deviations from the yaml are the same as v1 (one clip, pre-fill cancels as order life, no post-fill eaten / pulled exit) and
are listed in the yaml `rules` of the pre-registration. Funding is left out (holds <= 2 h; |rate| is ~1 bp per 8 h).
"""
from __future__ import annotations

import hashlib
import heapq
import pickle
from pathlib import Path

import pandas as pd

from lab.data import perps_rec
from lab.features.density import DensityTracker
from lab.setups import h01
from lab.setups.h01 import (  # noqa: PLC2701 - the v1 trigger / signal code is the same by design
    BOOK_EVERY_MS, EATEN_SHARE, KS, PULLED_SHARE, H01, _Cand, _Data, _hours, _triggers,
)

VENUE = "binance_usdm"
CACHE = Path(__file__).resolve().parents[1] / "data" / ".cache" / "h01v2"
# every constant that decides what `build` stores; part of the cache key
BUILD_CONST = (KS, h01.OFFSETS, h01.MIN_AGE_MS, h01.MAX_TOUCHES, h01.MAX_DIST_BPS, EATEN_SHARE, PULLED_SHARE, BOOK_EVERY_MS)
_MEM: dict = {}


def build(symbol, start, end, root=None, on_hour=None):
    """Tape, books, triggers and holes of one instrument and window [start, end). Reads hours from one before `start` up to
    the hour holding `end`; no record at or after `end` is used. `on_hour(hour)` is called for each hour read (tests)."""
    s_ms, e_ms = int(pd.Timestamp(start).value // 1_000_000), int(pd.Timestamp(end).value // 1_000_000)
    book = perps_rec.PerpsDepthBook()
    trackers = {k: DensityTracker(k=k, vol_bars=6) for k in KS}
    cands: dict = {}
    seen: dict = {}
    watch: dict = {}
    tape, books, holes = [], [], []
    valid = False
    last_book_ms = 0

    def reset(t):
        nonlocal trackers, valid
        holes.append(t)
        for lst in watch.values():
            for c in lst:
                if c.open:
                    c.cancel_ms = c.cancel_ms or t
                    c.open = False
        watch.clear()
        trackers = {k: DensityTracker(k=k, vol_bars=6) for k in KS}
        valid = False

    done = False
    for hour in _hours(s_ms, e_ms):
        if done:
            break
        if on_hour:
            on_hour(hour)
        dep = ((rec.get("r", 0), 0, rec) for rec in perps_rec.records(symbol, "depth", hour, root))
        trd = ((t[2], 1, t) for t in perps_rec.trades(symbol, hour, root))
        for r, kind, rec in heapq.merge(dep, trd, key=lambda x: x[0]):
            t = r // 1_000_000
            if t >= e_ms:
                done = True
                break
            if kind == 1:
                _tid, tx_us, rns, px, qty, maker = rec
                buy = not maker
                for tr in trackers.values():
                    tr.on_print(t, px, qty, buy)
                for lst in watch.values():
                    for c in lst:
                        if c.open and c.d.traded - c.traded0 >= EATEN_SHARE * c.size:
                            c.cancel_ms, c.open = t, False
                if t >= s_ms and qty > 0:  # zero-size prints exist on perps (dust rounding) and break the engine's fills
                    tape.append((tx_us, rns, px, qty, "buy" if buy else "sell"))
                continue
            if "snap" in rec:
                book.snapshot(rec["snap"])
                if book.sides is not None and not valid:
                    for tr in trackers.values():
                        tr.on_book(t, ((p, q) for p, q in book.sides[0].items()), ((p, q) for p, q in book.sides[1].items()))
                    valid = True
                continue
            d = rec["d"]
            was_valid = valid
            ok = book.apply(d)
            if not ok:
                if was_valid and book.sides is None:
                    reset(t)
                continue
            if not valid:
                continue  # first valid diff after a hole waits for the next snapshot
            for key, bid in (("b", True), ("a", False)):
                for p, q in d[key]:
                    p, q = float(p), float(q)
                    for k, tr in trackers.items():
                        tr.on_level(t, p, q, bid)
                        lst = watch.get((k, bid, p))
                        if lst:
                            for c in lst:
                                if c.open and c.d.size < PULLED_SHARE * c.size and c.size - c.d.size > c.d.traded - c.traded0 + 1e-12:
                                    c.cancel_ms, c.open = t, False
            _triggers(trackers, cands, seen, watch, book, t)
            if t >= s_ms and t - last_book_ms >= BOOK_EVERY_MS:
                last_book_ms = t
                bb = heapq.nlargest(5, book.sides[0].items())
                aa = heapq.nsmallest(5, book.sides[1].items())
                books.append((t * 1000, rec["r"], [x[0] for x in bb], [x[1] for x in bb], [x[0] for x in aa], [x[1] for x in aa]))
    tape_df = pd.DataFrame(tape, columns=["ts_us", "ts_local_ns", "px", "qty", "side"])
    tape_df["ts"] = pd.to_datetime(tape_df["ts_us"], unit="us", utc=True)
    tape_df["ts_local"] = pd.to_datetime(tape_df["ts_local_ns"], unit="ns", utc=True)
    tape_df = tape_df[["ts", "ts_local", "px", "qty", "side"]].sort_values("ts_local", kind="stable").reset_index(drop=True)
    bk = pd.DataFrame(books, columns=["ts_us", "r", "bid_px", "bid_sz", "ask_px", "ask_sz"])
    bk["ts"] = pd.to_datetime(bk["ts_us"], unit="us", utc=True)
    bk["ts_local"] = pd.to_datetime(bk["r"], unit="ns", utc=True)
    bk = bk[["ts", "ts_local", "bid_px", "bid_sz", "ask_px", "ask_sz"]]
    out = {key: [(c.t, c.bid, c.price, c.size, c.cancel_ms) for c in lst if c.t >= s_ms] for key, lst in cands.items()}
    return tape_df, bk, out, holes


def cache_path(symbol, start, end, cache=None):
    key = hashlib.sha256(repr(BUILD_CONST).encode()).hexdigest()[:8]
    s, e = pd.Timestamp(start), pd.Timestamp(end)
    return (cache or CACHE) / f"{symbol}_{s:%Y%m%dT%H%M}_{e:%Y%m%dT%H%M}_{key}.pkl"


class H01V2(H01):
    def load(self, conn, venue, symbol, start, end, root=None, cache=None):  # noqa: ARG002 - recorder files, no database
        key = (symbol, pd.Timestamp(start).value, pd.Timestamp(end).value, str(root))
        if key in _MEM:
            return _MEM[key]
        path = cache_path(symbol, start, end, cache)
        if path.exists():
            tape, bk, cands, holes = pickle.loads(path.read_bytes())
        else:
            tape, bk, cands, holes = build(symbol, start, end, root)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(pickle.dumps((tape, bk, cands, holes)))
        tape = tape[tape["qty"] > 0].reset_index(drop=True)  # entries cached before the filter in `build` still hold them
        md = _Data(venue, symbol, tape, bk, cands=cands, holes=tuple(holes))
        _MEM.clear()
        _MEM[key] = md
        return md


HYPOTHESIS = H01V2()
