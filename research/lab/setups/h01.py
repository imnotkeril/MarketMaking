"""H01 v1 (F4-11): density bounce on Binance spot BTCUSDT / ETHUSDT, LAT-02 deep book (hypotheses/H01.yaml).

LAT-02 loader: per instrument and UTC day, the `depth@100ms` diffs rebuild the book (`lab.data.lat02.DepthBook`), every
level update goes to two `features.density.DensityTracker`s (k = 1.5 and 2.0 x the average 5-minute volume of the last 6
slots), every trade to both as a print. A trigger is the first time a live density has age >= 15 min, touches <= 3 and lies
within [entry_offset + 5, 100] bps of the mid (offset 10 and 20 tracked separately); the eaten / pulled cancel times of the
yaml are read from the same stream. The book is rebuilt from the hour before the window (warm-up: 6 volume slots, 15 min age).
A hole (update-id gap, missing file) resets the trackers; a signal never lives across a hole.

The result (tape, 250 ms top-5 books, triggers) is cached per instrument and day under `research/lab/data/.cache/h01`.

Deviations from the yaml, all forced by the engine interface (listed in results/event/H01.md):
- ONE clip (the outer one, at `entry_offset_bps` in front of the density), the full 16,000 USD; the half-distance clip is not
  modelled (the engine rests one limit per signal). Target = one maker limit at that entry +/- target_bps.
- cancels before the first fill (density pulled / eaten, 1-minute tape spike near it) are encoded as the order's life
  (`order_life_s`): the cancel lands at the event time, the rule's own effect. After the first fill only the stop
  (density -/+ 3 bps), the target and the 60 minute time exit act: `eaten / pulled` exits at market are not modelled.
"""
from __future__ import annotations

import heapq
import pickle
from pathlib import Path
from dataclasses import dataclass

import numpy as np
import pandas as pd

from lab.data import lat02
from lab.engine.event import EventHypothesis, MarketData, Signal
from lab.features.density import DensityTracker

VENUE = "binance_spot"
KS = (1.5, 2.0)
OFFSETS = (10, 20)
MIN_AGE_MS = 15 * 60_000
MAX_TOUCHES = 3
MAX_DIST_BPS = 100.0
ORDER_LIFE_S = 3600.0
TIME_EXIT_S = 3600.0
STOP_BEHIND = 3e-4
EATEN_SHARE = 0.5
PULLED_SHARE = 0.5
SPIKE_X = 3.0
SPIKE_BAND = 0.002
BOOK_EVERY_MS = 250
HOLE_MARGIN_S = 30.0
LAT_MS = 50
CACHE = Path(__file__).resolve().parents[1] / "data" / ".cache" / "h01"


@dataclass
class _Cand:
    t: int
    bid: bool
    price: float
    size: float
    traded0: float
    d: object = None
    cancel_ms: int | None = None
    open: bool = True


def _hours(start_ms, end_ms):
    t = (start_ms // 3_600_000 - 1) * 3_600_000
    while t < end_ms:
        yield pd.Timestamp(t, unit="ms", tz="UTC").strftime("%Y%m%d-%H")
        t += 3_600_000


def _stream(symbol, hour):
    """Depth and trade records of one hour merged by receive time: (r_ns, kind, payload)."""
    dep = [(rec.get("r", 0), 0, rec) for rec in lat02.records(symbol, "depth", hour)]
    trd = [(t[2], 1, t) for t in lat02.trades(symbol, hour)]
    return heapq.merge(dep, trd, key=lambda x: x[0])


def build(symbol, start, end):
    """Tape, books, triggers and holes of one instrument and window [start, end)."""
    s_ms, e_ms = int(pd.Timestamp(start).value // 1_000_000), int(pd.Timestamp(end).value // 1_000_000)
    book = lat02.DepthBook()
    trackers = {k: DensityTracker(k=k, vol_bars=6) for k in KS}
    cands: dict = {}  # (k, offset) -> list[_Cand]
    seen: dict = {}  # (k, offset, id(density)) -> True
    watch: dict = {}  # (k, bid, price) -> list[_Cand] of open candidates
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

    for hour in _hours(s_ms, e_ms):
        for r, kind, rec in _stream(symbol, hour):
            t = r // 1_000_000
            if t >= e_ms:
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
                if t >= s_ms:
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
                if was_valid:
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


def _triggers(trackers, cands, seen, watch, book, t):
    top = None
    for key in [k for k, lst in watch.items() if not any(c.open for c in lst)]:
        del watch[key]
    for k, tr in trackers.items():
        for d in tr.live.values():
            if d.age_ms(t) < MIN_AGE_MS or d.touches > MAX_TOUCHES:
                continue
            todo = [off for off in OFFSETS if (k, off, id(d)) not in seen]
            if not todo:
                continue
            if top is None:
                top = (max(book.sides[0]), min(book.sides[1]))
            mid = (top[0] + top[1]) / 2
            dist = abs(d.price - mid) / mid * 1e4
            if d.bid != (d.price < mid) or dist > MAX_DIST_BPS:
                continue
            for off in todo:
                if dist < off + 5:
                    continue
                seen[(k, off, id(d))] = True
                c = _Cand(t, d.bid, d.price, d.size, d.traded, d)
                cands.setdefault((k, off), []).append(c)
                watch.setdefault((k, d.bid, d.price), []).append(c)


_MEM: dict = {}


class H01(EventHypothesis):
    def load(self, conn, venue, symbol, start, end):  # noqa: ARG002 - LAT-02 files, no database
        key = (symbol, pd.Timestamp(start).value, pd.Timestamp(end).value)
        if key in _MEM:
            return _MEM[key]
        path = CACHE / f"{symbol}_{pd.Timestamp(start):%Y%m%dT%H%M}_{pd.Timestamp(end):%Y%m%dT%H%M}.pkl"
        if path.exists():
            tape, bk, cands, holes = pickle.loads(path.read_bytes())
        else:
            tape, bk, cands, holes = build(symbol, start, end)
            CACHE.mkdir(parents=True, exist_ok=True)
            path.write_bytes(pickle.dumps((tape, bk, cands, holes)))
        md = _Data(venue, symbol, tape, bk, cands=cands, holes=tuple(holes))
        _MEM.clear()
        _MEM[key] = md
        return md

    def signals(self, data, params):
        key = (float(params["density_min_x_vol5m"]), int(params["entry_offset_bps"]))
        off, tgt = key[1], float(params["target_bps"])
        tape_ts = data.tape["ts_local"].astype("datetime64[ns, UTC]").astype("int64").to_numpy() // 1_000_000
        px, qty = data.tape["px"].to_numpy(float), data.tape["qty"].to_numpy(float)
        cum = np.r_[0.0, np.cumsum(qty)]
        holes = np.array(sorted(data.holes) or [2**62], dtype=np.int64)
        out = []
        for t, bid, price, _size, cancel_ms in data.cands.get(key, []):
            cancel = _spike(tape_ts, px, cum, t, price, cancel_ms)
            life = ORDER_LIFE_S if cancel is None else min(ORDER_LIFE_S, (cancel - t) / 1000)
            if life < 1.0:
                continue
            nxt = int(holes[np.searchsorted(holes, t, side="right")]) if (holes > t).any() else None
            exit_s = TIME_EXIT_S
            if nxt is not None:
                exit_s = min(exit_s, (nxt - t) / 1000 - life - HOLE_MARGIN_S)
                if exit_s < 120:
                    continue
            lim = price * (1 + off / 1e4) if bid else price * (1 - off / 1e4)
            out.append(Signal(t=pd.Timestamp(t, unit="ms", tz="UTC"), side=1 if bid else -1, entry="limit", limit_px=lim,
                              stop_px=price * (1 - STOP_BEHIND) if bid else price * (1 + STOP_BEHIND),
                              target_px=lim * (1 + tgt / 1e4) if bid else lim * (1 - tgt / 1e4), time_exit_s=exit_s,
                              order_life_s=life, tag=f"dens={price:.8g}"))
        return out


def _spike(tape_ts, px, cum, t, price, cancel_ms):
    """Earliest of `cancel_ms` and the first tape spike near the density after t: 1-minute volume within 0.2 % of the density
    >= 3 x its average per minute of the previous 30 minutes (inf base: any volume), checked at each print of the band."""
    end = t + int(ORDER_LIFE_S * 1000) + LAT_MS
    if cancel_ms is not None:
        end = min(end, cancel_ms)
    lo = int(np.searchsorted(tape_ts, t - 31 * 60_000, side="left"))
    hi = int(np.searchsorted(tape_ts, end, side="right"))
    if hi <= lo:
        return cancel_ms
    ts, p, q = tape_ts[lo:hi], px[lo:hi], cum[lo + 1:hi + 1] - cum[lo:hi]
    band = np.abs(p - price) / price <= SPIKE_BAND
    cb = np.r_[0.0, np.cumsum(np.where(band, q, 0.0))]
    idx = np.flatnonzero(band & (ts >= t))
    if len(idx):
        i1 = idx + 1
        i60 = np.searchsorted(ts, ts[idx] - 60_000, side="right")
        i31 = np.searchsorted(ts, ts[idx] - 31 * 60_000, side="right")
        v60 = cb[i1] - cb[i60]
        base = (cb[i60] - cb[i31]) / 30.0
        hit = np.flatnonzero((v60 > 0) & (v60 >= SPIKE_X * base))
        if len(hit):
            spike = int(ts[idx[hit[0]]])
            return spike if cancel_ms is None else min(spike, cancel_ms)
    return cancel_ms


@dataclass(frozen=True)
class _Data(MarketData):
    cands: dict = None
    holes: tuple = ()


HYPOTHESIS = H01()
