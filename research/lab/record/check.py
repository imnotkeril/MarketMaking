"""Checks the perps recording: id gaps, reconnects, size per day, book rebuild, disk projection.

    python research/lab/record/check.py [--since 2026-12-16T09:00] [--until ...] [--data D:/...]

Times are UTC, by receive time. The depth book of every symbol is rebuilt continuously from
the first snapshot and the `pu`-chained diffs. Each later hourly snapshot is rolled forward
through the diffs to the same `u` as the continuous book, and the top LEVELS levels of both
sides must be equal: that is the "rebuilt top of book = recorded book" test. Exit code 1 when
there is an unexplained gap or a different book.
"""

import argparse
import heapq
import json
import os
import shutil
import sys
from collections import Counter, deque
from datetime import datetime, timezone
from pathlib import Path

import zstandard

DATA = Path(os.environ.get("PERPS_DATA", "D:/mm-record-perps/data"))
KINDS = ("trade", "depth")
LEVELS = 10
CAP_GB, MIN_FREE_GB = 60, 25


def read_lines(path, torn):
    """Lines of every complete zstd frame; a tail cut by a kill is counted and skipped."""
    raw = path.read_bytes()
    dctx = zstandard.ZstdDecompressor()
    while raw:
        frame = dctx.decompressobj()
        try:
            out = frame.decompress(raw)
        except zstandard.ZstdError:
            torn[path.name] += 1
            return
        if not frame.eof:
            torn[path.name] += 1
            return
        yield from out.decode().splitlines()
        raw = frame.unused_data


def parse_time(text):
    return int(datetime.fromisoformat(text).replace(tzinfo=timezone.utc).timestamp() * 1e9)


def stamp(ns):
    return datetime.fromtimestamp(ns / 1e9, timezone.utc).strftime("%Y-%m-%d %H:%M:%S")


def quantile(values, q):
    values = sorted(values)
    return values[min(len(values) - 1, int(q * len(values)))] if values else float("nan")


class Book:
    """USD-M local book: snapshot, then diffs chained by `pu`.

    After a snapshot with lastUpdateId L, diffs with u <= L are already in it; the first diff
    applied must have pu <= L (U <= L <= u in Binance's words), every later one pu == last u.
    Diff sizes are absolute, so applying the diff that straddles L gives the book at its u.
    """

    def __init__(self, snap=None):
        self.sides = None  # [bids, asks] as {price: size} once a snapshot is applied
        self.update_id = 0
        self.chained = False  # a diff has been applied since the snapshot
        if snap is not None:
            self.sides = [
                {float(p): float(q) for p, q in snap["bids"]},
                {float(p): float(q) for p, q in snap["asks"]},
            ]
            self.update_id = snap["lastUpdateId"]

    def apply(self, d):
        if self.sides is None or d["u"] <= self.update_id:
            return
        linked = d["pu"] == self.update_id if self.chained else d["pu"] <= self.update_id
        if not linked:
            self.sides = None  # missed updates: wait for the next snapshot
            return
        for side, key in zip(self.sides, ("b", "a")):
            for price, size in d[key]:
                if float(size) == 0.0:
                    side.pop(float(price), None)
                else:
                    side[float(price)] = float(size)
        self.update_id = d["u"]
        self.chained = True

    def top(self, n=LEVELS):
        bids, asks = self.sides
        return (
            [(p, bids[p]) for p in heapq.nlargest(n, bids)],
            [(p, asks[p]) for p in heapq.nsmallest(n, asks)],
        )


class Rebuild:
    """Continuous book of one symbol plus the check of every snapshot against it."""

    def __init__(self):
        self.book = Book()
        self.recent = deque(maxlen=3000)  # diffs that may arrive before their snapshot
        self.pending = None  # snapshot book not yet at the continuous book's update id
        self.ok, self.bad, self.unusable = 0, 0, 0
        self.bad_rows = []

    def snapshot(self, snap, r, counted):
        fresh = Book(snap)
        for d in self.recent:
            fresh.apply(d)
        if fresh.sides is None:
            if counted:
                self.unusable += 1
            return
        self.pending = (fresh, r, counted)
        self.settle()

    def diff(self, d):
        self.recent.append(d)
        self.book.apply(d)
        if self.pending:
            self.pending[0].apply(d)
            if self.pending[0].sides is None:
                self.unusable += self.pending[2]
                self.pending = None
            else:
                self.settle()

    def settle(self):
        fresh, r, counted = self.pending
        if self.book.sides is None:
            self.book, self.pending = fresh, None  # start or after a gap: adopt it
            return
        if fresh.update_id != self.book.update_id:
            return  # the snapshot is ahead of the diffs read so far: compare later
        if counted:
            if fresh.top() == self.book.top():
                self.ok += 1
            else:
                self.bad += 1
                self.bad_rows.append((r, fresh.top(1), self.book.top(1)))
        self.book, self.pending = fresh, None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--since")
    ap.add_argument("--until")
    ap.add_argument("--data", type=Path, default=DATA)
    ap.add_argument("--sample-s", type=float, default=1.0, help="depth coverage sampling step")
    args = ap.parse_args()
    since = parse_time(args.since) if args.since else 0
    until = parse_time(args.until) if args.until else 2**63

    events = []
    for path in sorted(args.data.glob("meta-*.jsonl")):
        for line in path.read_text(encoding="utf-8").splitlines():
            try:
                events.append(json.loads(line))
            except ValueError:
                pass
    events = [e for e in events if since <= e["r"] < until]
    # Anything that explains a hole in the data.
    causes = [e["r"] for e in events if e["ev"] in ("start", "disconnect", "stop", "disk_stop", "disk_resume")]

    files = sorted(args.data.glob("2*/*.jsonl.zst"))
    hour_of = lambda p: p.name.split("-", 2)[2]  # <YYYYMMDD-HH>-<run>.jsonl.zst
    torn, rows, size, day_size = Counter(), Counter(), Counter(), Counter()
    first_r, last_r = 2**63, 0
    gaps, stats = [], {}
    symbols = sorted({p.name.split("-")[0] for p in files})

    for symbol in symbols:
        last_id, last_recv = {}, {}
        rebuild = Rebuild()
        cover = {n: [[], []] for n in (100, 1000, 10**9)}
        next_sample = 0
        max_silence = Counter()
        hours = sorted({hour_of(p)[:11] for p in files if p.name.startswith(symbol + "-")})
        for hour in hours:
            for kind in KINDS:
                paths = sorted(args.data.glob(f"{hour[:8]}/{symbol}-{kind}-{hour}-*.jsonl.zst"))
                for path in paths:
                    used = False
                    for line in read_lines(path, torn):
                        row = json.loads(line)
                        r = row["r"]
                        if r >= until:
                            continue
                        if "snap" in row:
                            rebuild.snapshot(row["snap"], r, counted=r >= since)
                            continue
                        d = row["d"]
                        if r < since:
                            # The book is rebuilt from before the window, nothing is counted.
                            if kind == "depth":
                                rebuild.diff(d)
                            continue
                        used = True
                        rows[kind] += 1
                        first_r, last_r = min(first_r, r), max(last_r, r)
                        if kind in last_recv:
                            max_silence[kind] = max(max_silence[kind], (r - last_recv[kind]) / 1e9)
                        last_recv[kind] = r
                        new_id = d["t"] if kind == "trade" else d["u"]
                        prev = last_id.get(kind)
                        if prev is not None:
                            broken = d["pu"] != prev[0] if kind == "depth" else new_id != prev[0] + 1
                            if broken:
                                explained = any(prev[1] - 10e9 <= c <= r + 10e9 for c in causes)
                                missing = new_id - prev[0] - 1 if kind == "trade" else None
                                gaps.append((symbol, kind, prev[1], r, prev[0], d.get("pu", new_id), missing, explained))
                        last_id[kind] = (new_id, r)
                        if kind != "depth":
                            continue
                        rebuild.diff(d)
                        book = rebuild.book
                        if book.sides is None or book.update_id != d["u"] or r < next_sample:
                            continue
                        next_sample = r + args.sample_s * 1e9
                        bids, asks = book.sides
                        mid = (max(bids) + min(asks)) / 2
                        for n in cover:
                            b = min(bids) if n >= len(bids) else heapq.nlargest(n, bids)[-1]
                            a = max(asks) if n >= len(asks) else heapq.nsmallest(n, asks)[-1]
                            cover[n][0].append((mid - b) / mid * 1e4)
                            cover[n][1].append((a - mid) / mid * 1e4)
                    if used:
                        size[kind] += path.stat().st_size
                        day_size[hour[:8]] += path.stat().st_size
        stats[symbol] = (cover, rebuild, max_silence)

    if not last_r:
        raise SystemExit("no rows in the window")
    span = (last_r - first_r) / 1e9
    print(f"data: {args.data}")
    print(f"window (UTC): {stamp(first_r)} -> {stamp(last_r)} = {span / 3600:.2f} h, symbols {', '.join(symbols)}")

    # A file counts whole, so size per day is only exact for windows of full hours or all data.
    total = sum(size.values())
    print(f"\n{'kind':<12}{'rows':>12}{'MB':>10}{'rows/day':>14}{'MB/day':>10}")
    for kind in KINDS:
        print(
            f"{kind:<12}{rows[kind]:>12}{size[kind] / 1e6:>10.1f}"
            f"{rows[kind] / span * 86400:>14.0f}{size[kind] / span * 86400 / 1e6:>10.0f}"
        )
    print("size per UTC day of receipt, MB: " + ", ".join(f"{d} {s / 1e6:.0f}" for d, s in sorted(day_size.items())))
    free = shutil.disk_usage(args.data).free / 1e9
    per_day = total / span * 86400 / 1e9
    print(
        f"total {total / 1e6:.1f} MB | {per_day:.2f} GB/day | {CAP_GB} GB cap reached in {CAP_GB / per_day:.0f} days"
        f" | free disk {free:.0f} GB (stop below {MIN_FREE_GB})"
    )

    unexplained = sum(not g[7] for g in gaps)
    print(f"\nid gaps (trade t+1, depth pu == last u): {len(gaps)}, unexplained: {unexplained}")
    for symbol, kind, a, b, last, nxt, missing, explained in gaps[:50]:
        what = f"missing {missing} ids" if missing is not None else f"last u {last} != pu {nxt}"
        print(f"  {symbol} {kind} {stamp(a)} -> {stamp(b)} {what} ({'explained' if explained else 'UNEXPLAINED'})")

    count = Counter(e["ev"] for e in events)
    print(
        f"\nstarts {count['start']} | connects {count['connect']} | disconnects {count['disconnect']} | handovers {count['handover_done']}"
        f" | disk stops {count['disk_stop']} | bad messages {count['bad_message']} | snapshots {count['snapshot']}"
        f" | snapshot errors {count['snapshot_error']} | stale {count['snapshot_stale']} | errors {count['error']}"
        f" | torn file tails {sum(torn.values())}"
    )
    for e in [e for e in events if e["ev"] in ("disconnect", "disk_stop", "error")][:50]:
        print(f"  {stamp(e['r'])} {e['ev']} {e.get('reason') or e.get('error') or ''}")
    offsets = [e["exchange_minus_local_ms"] for e in events if e["ev"] == "clock"]
    if offsets:
        print(
            f"clock: exchange minus recorder, ms: median {quantile(offsets, 0.5):.0f},"
            f" min {min(offsets):.0f}, max {max(offsets):.0f} ({len(offsets)} samples)"
        )

    bad_books = 0
    for symbol, (cover, rebuild, silence) in stats.items():
        bad_books += rebuild.bad
        print(
            f"\n{symbol}: snapshot rolled to the same u = rebuilt book (top {LEVELS} levels a side):"
            f" {rebuild.ok} ok, {rebuild.bad} different, {rebuild.unusable} not comparable"
        )
        for r, snap_top, book_top in rebuild.bad_rows[:10]:
            print(f"  {stamp(r)} snapshot {snap_top} rebuilt {book_top}")
        print("  longest silence, s: " + ", ".join(f"{k} {v:.1f}" for k, v in sorted(silence.items())))
        for n, (bid, ask) in cover.items():
            if not bid:
                print("  no rebuilt book")
                break
            name = "all recorded" if n == 10**9 else f"top {n}"
            print(
                f"  {name:<13} bps from mid: bid p50 {quantile(bid, 0.5):.2f} p10 {quantile(bid, 0.1):.2f} |"
                f" ask p50 {quantile(ask, 0.5):.2f} p10 {quantile(ask, 0.1):.2f} ({len(bid)} samples)"
            )

    verdict = unexplained == 0 and bad_books == 0
    print(f"\nCHECK {'PASS' if verdict else 'FAIL'}: unexplained gaps {unexplained}, different books {bad_books}")
    sys.exit(0 if verdict else 1)


if __name__ == "__main__":
    main()
