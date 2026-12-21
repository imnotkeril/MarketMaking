"""Checks the recorded data: id gaps, reconnects, size, depth coverage, disk projection.

    python research/latency/record/check.py [--since 2026-12-12T09:00] [--until ...]

Times are UTC, by receive time. The depth book is rebuilt from snapshot + diffs and
compared with `bookTicker` wherever both carry the same update id.
"""

import argparse
import heapq
import json
import shutil
from collections import Counter, deque
from datetime import datetime, timezone
from pathlib import Path

import zstandard

DATA = Path(__file__).resolve().parent / "data"
HOLE_S = 60  # a silence longer than this is a hole (down time), not recorded time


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
    def __init__(self):
        self.sides = None  # [bids, asks] as {price: size} once a snapshot is applied
        self.update_id = 0
        self.recent = deque(maxlen=3000)  # diffs that arrived before their snapshot

    def snapshot(self, snap):
        self.sides = [
            {float(p): float(q) for p, q in snap["bids"]},
            {float(p): float(q) for p, q in snap["asks"]},
        ]
        self.update_id = snap["lastUpdateId"]
        for d in list(self.recent):
            self.apply(d, remember=False)

    def apply(self, d, remember=True):
        if remember:
            self.recent.append(d)
        if self.sides is None or d["u"] <= self.update_id:
            return
        if d["U"] > self.update_id + 1:
            self.sides = None  # missed updates: wait for the next snapshot
            return
        for side, key in zip(self.sides, ("b", "a")):
            for price, size in d[key]:
                if float(size) == 0.0:
                    side.pop(float(price), None)
                else:
                    side[float(price)] = float(size)
        self.update_id = d["u"]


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
    torn, rows, size = Counter(), Counter(), Counter()
    first_r, last_r = 2**63, 0
    gaps, stats = [], {}
    holes = Counter()  # seconds without depth rows (silence over HOLE_S), per symbol
    symbols = sorted({p.name.split("-")[0] for p in files})

    for symbol in symbols:
        last_id, last_recv = {}, {}
        book = Book()
        cover = {n: [[], []] for n in (100, 1000, 10**9)}
        next_sample, matched, mismatched = 0, 0, 0
        max_silence = Counter()
        hours = sorted({hour_of(p)[:11] for p in files if p.name.startswith(symbol + "-")})
        for hour in hours:
            tops = {}
            for kind in ("bookTicker", "trade", "depth"):
                paths = sorted(args.data.glob(f"{hour[:8]}/{symbol}-{kind}-{hour}-*.jsonl.zst"))
                for path in paths:
                    used = False
                    for line in read_lines(path, torn):
                        row = json.loads(line)
                        r = row["r"]
                        if r >= until:
                            continue
                        if "snap" in row:
                            book.snapshot(row["snap"])
                            continue
                        d = row["d"]
                        if r < since:
                            # The book is rebuilt from before the window, nothing is counted.
                            if kind == "depth":
                                book.apply(d)
                            continue
                        used = True
                        rows[kind] += 1
                        first_r, last_r = min(first_r, r), max(last_r, r)
                        if kind in last_recv:
                            silence = (r - last_recv[kind]) / 1e9
                            max_silence[kind] = max(max_silence[kind], silence)
                            if kind == "depth" and silence > HOLE_S:
                                holes[symbol] += silence
                        last_recv[kind] = r
                        new_id = d["t"] if kind == "trade" else d["u"]
                        first = d["U"] if kind == "depth" else new_id
                        prev = last_id.get(kind)
                        if prev is not None and kind != "bookTicker" and first != prev[0] + 1:
                            explained = any(prev[1] - 10e9 <= c <= r + 10e9 for c in causes)
                            gaps.append((symbol, kind, prev[1], r, first - prev[0] - 1, explained))
                        last_id[kind] = (new_id, r)
                        if kind == "bookTicker":
                            tops[d["u"]] = (float(d["b"]), float(d["a"]))
                            continue
                        if kind != "depth":
                            continue
                        book.apply(d)
                        if book.sides is None or book.update_id != d["u"]:
                            continue
                        bids, asks = book.sides
                        top = tops.get(d["u"])
                        if top:
                            if (max(bids), min(asks)) == top:
                                matched += 1
                            else:
                                mismatched += 1
                        if r >= next_sample:
                            next_sample = r + args.sample_s * 1e9
                            mid = (max(bids) + min(asks)) / 2
                            for n in cover:
                                b = min(bids) if n >= len(bids) else heapq.nlargest(n, bids)[-1]
                                a = max(asks) if n >= len(asks) else heapq.nsmallest(n, asks)[-1]
                                cover[n][0].append((mid - b) / mid * 1e4)
                                cover[n][1].append((a - mid) / mid * 1e4)
                    if used:
                        size[kind] += path.stat().st_size
        stats[symbol] = (cover, matched, mismatched, max_silence)

    if not last_r:
        raise SystemExit("no rows in the window")
    span = (last_r - first_r) / 1e9
    # Rates are per second of RECORDED time: holes (Docker down, disk stop) would dilute them.
    recorded = max(span - max(holes.values(), default=0), 1)
    print(f"window (UTC): {stamp(first_r)} -> {stamp(last_r)} = {span / 3600:.2f} h, recorded {recorded / 3600:.2f} h")

    # A file counts whole, so size per day is only exact for windows of full hours or all data.
    total = sum(size.values())
    print(f"\n{'kind':<12}{'rows':>12}{'MB':>10}{'rows/day':>14}{'MB/day':>10}")
    for kind in ("bookTicker", "trade", "depth"):
        print(
            f"{kind:<12}{rows[kind]:>12}{size[kind] / 1e6:>10.1f}"
            f"{rows[kind] / recorded * 86400:>14.0f}{size[kind] / recorded * 86400 / 1e6:>10.0f}"
        )
    free = shutil.disk_usage(args.data).free / 1e9
    month = total / recorded * 86400 * 30 / 1e9
    print(f"total {total / 1e6:.1f} MB | projected 30 days {month:.1f} GB | free disk {free:.0f} GB | fits: {'yes' if month < free - 25 else 'NO'}")

    print(f"\nupdate-id gaps (trade, depth): {len(gaps)}, unexplained: {sum(not g[5] for g in gaps)}")
    for symbol, kind, a, b, missing, explained in gaps[:50]:
        print(f"  {symbol} {kind} {stamp(a)} -> {stamp(b)} missing {missing} ids ({'explained' if explained else 'UNEXPLAINED'})")

    count = Counter(e["ev"] for e in events)
    print(
        f"\nstarts {count['start']} | connects {count['connect']} | disconnects {count['disconnect']} | handovers {count['handover_done']}"
        f" | disk stops {count['disk_stop']} | bad messages {count['bad_message']} | snapshot errors {count['snapshot_error']}"
        f" | errors {count['error']} | torn file tails {sum(torn.values())}"
    )
    for e in [e for e in events if e["ev"] in ("disconnect", "disk_stop", "error")][:50]:
        print(f"  {stamp(e['r'])} {e['ev']} {e.get('reason') or e.get('error') or ''}")
    offsets = [e["exchange_minus_local_ms"] for e in events if e["ev"] == "clock"]
    if offsets:
        print(
            f"clock: exchange minus recorder, ms: median {quantile(offsets, 0.5):.0f},"
            f" min {min(offsets):.0f}, max {max(offsets):.0f} ({len(offsets)} samples)"
        )

    for symbol, (cover, matched, mismatched, silence) in stats.items():
        print(f"\n{symbol}: rebuilt top of book = bookTicker at the same update id: {matched} ok, {mismatched} different")
        print("  longest silence, s: " + ", ".join(f"{k} {v:.1f}" for k, v in sorted(silence.items())))
        for n, (bid, ask) in cover.items():
            if not bid:
                print("  no rebuilt book")
                break
            name = "all recorded" if n == 10**9 else f"top {n}"
            both = [min(b, a) for b, a in zip(bid, ask)]
            print(
                f"  {name:<13} bps from mid: bid p50 {quantile(bid, 0.5):.2f} p10 {quantile(bid, 0.1):.2f} |"
                f" ask p50 {quantile(ask, 0.5):.2f} p10 {quantile(ask, 0.1):.2f} |"
                f" both sides >= 15 bps in {sum(x >= 15 for x in both) / len(both):.1%} of {len(both)} samples"
            )


if __name__ == "__main__":
    main()
