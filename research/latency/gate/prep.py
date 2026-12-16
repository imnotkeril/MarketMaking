"""LAT-05 prep: LAT-02 raw Binance spot recording -> replay rows of one block.

    python prep.py <data_dir> <symbol> <from> <to> <out_prefix> [--warmup-mins 15]

Writes `<out_prefix>.rows.gz` (input of `replay/`, see README) and `<out_prefix>.l1.npz`
(touch changes, for the analysis). One time axis for everything: the exchange's.

- Trades keep their exchange time `T`.
- `bookTicker` carries no exchange time. Its receive time `r` (container clock, behind the exchange
  by ~0.1-0.9 s) is moved onto the exchange axis with the offset `T - r` of the trades received on the
  same socket: median per 10 s bucket, interpolated. That also removes the median age of a message
  (~4 ms from Japan), so a book sits where the exchange published it and the whole latency is the one
  the paper venue is given. Buckets without trades fall back to the recorder's minute clock samples
  (`exchange_minus_local_ms`) minus the median age measured over the block.
- Deeper levels (2..1+DEPTH) come from the `depth@100ms` book rebuilt from its REST snapshot; they
  are at most 100 ms old and only fill in prices behind the touch of the `bookTicker`.
- Duplicates of a socket handover are dropped (update id / trade id not increasing).
"""

from __future__ import annotations

import argparse
import glob
import gzip
import heapq
import io
import json
import os
import sys
from datetime import datetime, timedelta, timezone

import numpy as np
import orjson
import zstandard

DEPTH = 5
BUCKET_NS = 10_000_000_000


def parse_t(s: str) -> datetime:
    return datetime.fromisoformat(s.replace("Z", "+00:00")).astimezone(timezone.utc)


def ns(d: datetime) -> int:
    return int(d.timestamp()) * 1_000_000_000 + d.microsecond * 1000


def hour_files(data: str, symbol: str, stream: str, start: datetime, end: datetime) -> list[str]:
    out = []
    h = start.replace(minute=0, second=0, microsecond=0)
    while h <= end:
        pat = os.path.join(data, h.strftime("%Y%m%d"), f"{symbol}-{stream}-{h.strftime('%Y%m%d-%H')}-*.jsonl.zst")
        out += sorted(glob.glob(pat), key=lambda p: int(p.rsplit("-", 1)[1].split(".")[0]))
        h += timedelta(hours=1)
    return out


def lines(path: str):
    with open(path, "rb") as fh:
        reader = io.BufferedReader(zstandard.ZstdDecompressor().stream_reader(fh, read_across_frames=True))
        while True:
            try:
                line = reader.readline()
            except zstandard.ZstdError:
                return  # torn tail of a hard kill
            if not line:
                return
            if line.endswith(b"\n"):
                yield line


def stream(paths: list[str], kind: int, lo: int, hi: int):
    for p in paths:
        for line in lines(p):
            o = orjson.loads(line)
            r = o["r"]
            if lo <= r < hi:
                yield (r, kind, o)


def clock_samples(data: str, start: datetime, end: datetime) -> tuple[np.ndarray, np.ndarray]:
    rs, offs = [], []
    d = start.date() - timedelta(days=1)
    while d <= end.date():
        p = os.path.join(data, f"meta-{d.strftime('%Y%m%d')}.jsonl")
        if os.path.exists(p):
            with open(p, "rb") as fh:
                for line in fh:
                    if b'"clock"' in line:
                        o = orjson.loads(line)
                        rs.append(o["r"])
                        offs.append(o["exchange_minus_local_ms"] * 1e6)
        d += timedelta(days=1)
    return np.array(rs, dtype=np.int64), np.array(offs)


def trade_offsets(paths: list[str], lo: int, hi: int) -> tuple[np.ndarray, np.ndarray, int]:
    """Median of T - r per 10 s bucket (ns), over the trades received in [lo, hi)."""
    buckets: dict[int, list[int]] = {}
    for r, _, o in stream(paths, 1, lo, hi):
        buckets.setdefault(r // BUCKET_NS, []).append(o["d"]["T"] * 1000 - r)
    keys = sorted(buckets)
    mids = np.array([k * BUCKET_NS + BUCKET_NS // 2 for k in keys], dtype=np.int64)
    meds = np.array([float(np.median(buckets[k])) for k in keys])
    return mids, meds, sum(len(v) for v in buckets.values())


class Depth:
    def __init__(self) -> None:
        self.bids: dict[float, tuple[str, str]] = {}
        self.asks: dict[float, tuple[str, str]] = {}
        self.last = -1  # lastUpdateId; -1 = no snapshot yet
        self.top_b: list[tuple[float, str, str]] = []
        self.top_a: list[tuple[float, str, str]] = []
        self.pending: list[dict] = []

    @staticmethod
    def _apply(side: dict, levels) -> None:
        for px, sz in levels:
            p = float(px)
            if float(sz) == 0.0:
                side.pop(p, None)
            else:
                side[p] = (px, sz)

    def snapshot(self, snap: dict) -> None:
        self.bids, self.asks = {}, {}
        self._apply(self.bids, snap["bids"])
        self._apply(self.asks, snap["asks"])
        self.last = snap["lastUpdateId"]
        for d in self.pending:
            self.diff(d)
        self.pending = []
        self._top()

    def diff(self, d: dict) -> None:
        if self.last < 0:
            self.pending.append(d)
            self.pending = self.pending[-200:]
            return
        if d["u"] <= self.last:
            return
        self._apply(self.bids, d["b"])
        self._apply(self.asks, d["a"])
        self.last = d["u"]
        self._top()

    def _top(self) -> None:
        n = DEPTH + 3
        self.top_b = [(p, *self.bids[p]) for p in heapq.nlargest(n, self.bids)]
        self.top_a = [(p, *self.asks[p]) for p in heapq.nsmallest(n, self.asks)]


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("data")
    ap.add_argument("symbol")
    ap.add_argument("start")
    ap.add_argument("end")
    ap.add_argument("out")
    ap.add_argument("--warmup-mins", type=int, default=15)
    a = ap.parse_args()
    sym = a.symbol.lower()
    t0 = parse_t(a.start) - timedelta(minutes=a.warmup_mins)
    t1 = parse_t(a.end)
    # receive window a bit wider than the exchange window: the offset is up to ~1 s
    lo, hi = ns(t0) - 3_000_000_000, ns(t1) + 3_000_000_000
    span0, span1 = t0 - timedelta(hours=1), t1 + timedelta(hours=1)
    # depth starts at the hour of t0: every hourly depth file opens with its snapshot
    f_bt = hour_files(a.data, sym, "bookTicker", span0, span1)
    f_tr = hour_files(a.data, sym, "trade", span0, span1)
    f_dp = hour_files(a.data, sym, "depth", span0, span1)

    tm, tmed, n_tr = trade_offsets(f_tr, lo, hi)
    crs, coffs = clock_samples(a.data, span0, span1)
    # median age of a trade message = clock offset - (T - r)
    clock_at_trades = np.interp(tm, crs, coffs) if len(crs) else np.zeros_like(tmed)
    age = float(np.median(clock_at_trades - tmed)) if len(tm) else 4e6

    def offset(r: int) -> float:
        k = np.searchsorted(tm, r)
        if 0 < k < len(tm) and tm[k] - tm[k - 1] <= 3 * BUCKET_NS:
            return float(np.interp(r, tm[k - 1 : k + 1], tmed[k - 1 : k + 1]))
        if 0 < k < len(tm) or (len(tm) and (k == 0 and tm[0] - r < BUCKET_NS or k == len(tm) and r - tm[-1] < BUCKET_NS)):
            return float(tmed[min(k, len(tm) - 1)])
        return float(np.interp(r, crs, coffs)) - age

    lo_x, hi_x = ns(t0) // 1000, ns(t1) // 1000  # exchange window, us
    depth = Depth()
    last_u = -1
    last_t = -1
    heap: list[tuple[int, int, str]] = []
    seq = 0
    n_book = n_trade = n_dup = 0
    hi_seen = 0
    l1_t, l1_b, l1_a = [], [], []
    prev_l1 = (None, None)
    # cache of the offset per 10 ms of receive time
    cache_key, cache_val = -1, 0.0

    out = gzip.open(a.out + ".rows.gz", "wt", compresslevel=1, newline="\n")

    def flush(until: int) -> None:
        while heap and heap[0][0] < until:
            out.write(heapq.heappop(heap)[2])

    merged = heapq.merge(stream(f_dp, 0, ns(t0.replace(minute=0, second=0, microsecond=0)), hi), stream(f_bt, 2, lo, hi), stream(f_tr, 1, lo, hi), key=lambda x: (x[0], x[1]))
    for r, kind, o in merged:
        if kind == 0:
            if "snap" in o:
                depth.snapshot(o["snap"])
            else:
                depth.diff(o["d"])
            continue
        d = o["d"]
        if kind == 1:
            if d["t"] <= last_t:
                n_dup += 1
                continue
            last_t = d["t"]
            at = d["T"]
            if not lo_x <= at < hi_x:
                continue
            side = "S" if d["m"] else "B"
            hi_seen = max(hi_seen, at)
            heapq.heappush(heap, (at, seq, f"T,{at},{d['T']},{d['p']},{d['q']},{side},{d['t']}\n"))
            n_trade += 1
        else:
            if d["u"] <= last_u:
                n_dup += 1
                continue
            last_u = d["u"]
            key = r // 10_000_000
            if key != cache_key:
                cache_key, cache_val = key, offset(r)
            at = (r + int(cache_val)) // 1000
            if not lo_x <= at < hi_x:
                continue
            b, bq, ak, aq = d["b"], d["B"], d["a"], d["A"]
            bf, af = float(b), float(ak)
            bids = [f"{b};{bq}"] + [f"{px};{sz}" for p, px, sz in depth.top_b if p < bf][:DEPTH]
            asks = [f"{ak};{aq}"] + [f"{px};{sz}" for p, px, sz in depth.top_a if p > af][:DEPTH]
            hi_seen = max(hi_seen, at)
            heapq.heappush(heap, (at, seq, f"B,{at},{'|'.join(bids)},{'|'.join(asks)}\n"))
            n_book += 1
            if (bf, af) != prev_l1:
                prev_l1 = (bf, af)
                l1_t.append(at)
                l1_b.append(bf)
                l1_a.append(af)
        seq += 1
        if seq % 4096 == 0:
            flush(hi_seen - 2_000_000)
    flush(1 << 62)
    out.close()
    np.savez_compressed(a.out + ".l1.npz", t=np.array(l1_t, dtype=np.int64), bid=np.array(l1_b), ask=np.array(l1_a))
    meta = {
        "symbol": sym,
        "from": a.start,
        "to": a.end,
        "warmup_mins": a.warmup_mins,
        "books": n_book,
        "trades": n_trade,
        "duplicates": n_dup,
        "trade_buckets": len(tm),
        "median_age_ms": round(age / 1e6, 2),
        "offset_vs_clock_ms_p50": round(float(np.median(tmed - clock_at_trades)) / 1e6, 2) if len(tm) else None,
    }
    with open(a.out + ".meta.json", "w") as fh:
        json.dump(meta, fh)
    print(json.dumps(meta), file=sys.stderr)


if __name__ == "__main__":
    main()
