"""BIG-01: how often an `mm`-like Binance order would rest below the recorded book.

    python research/latency/record/queue_share.py --since 2026-12-12T09:07 --until 2026-12-12T10:07

A proxy, not a measurement of real orders: the distances of `mm` quotes from the touch are
taken from the last hour in which `mm` quoted (`quotes_sent`), then compared with how deep
the book was recorded in the window: `md_book` (20 levels, "before") and the recorder.
The queue of an order is unknown when it rests deeper than the deepest recorded level.
Reads the main database in a read-only session.
"""

import argparse
import bisect
import heapq
import json
import sys
from collections import Counter
from pathlib import Path

from check import DATA, Book, parse_time, quantile, read_lines

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "common"))
from mmdb import connect  # noqa: E402

OFFSETS = """
with last as (select max(ts) as t from quotes_sent where venue = 'binance' and symbol = %s),
q as (
    select ts, bid::float8 as bid, ask::float8 as ask from quotes_sent, last
    where venue = 'binance' and symbol = %s and ts > last.t - interval '1 hour'
)
select q.ts, q.bid, q.ask, b.bid_px[1]::float8, b.ask_px[1]::float8 from q
cross join lateral (
    select bid_px, ask_px from md_book b
    where b.venue = 'binance' and b.symbol = %s and b.ts <= q.ts and b.ts > q.ts - interval '2 seconds'
    order by b.ts desc limit 1
) b
"""

# Depth of the deepest recorded level, as a distance from the touch of the same row.
DB_DEPTH = """
select (bid_px[1] - bid_px[array_length(bid_px, 1)])::float8 / bid_px[1]::float8 * 1e4,
       (ask_px[array_length(ask_px, 1)] - ask_px[1])::float8 / ask_px[1]::float8 * 1e4
from md_book where venue = 'binance' and symbol = %s and ts >= to_timestamp(%s) and ts < to_timestamp(%s)
"""


def recorder_depth(symbol, since, until, levels):
    """Once a second: distance from the touch to the Nth level of the rebuilt book, per side."""
    book, torn, next_sample = Book(), Counter(), 0
    depth = {n: ([], []) for n in levels}
    for path in sorted(DATA.glob(f"2*/{symbol}-depth-*.jsonl.zst")):
        for line in read_lines(path, torn):
            row = json.loads(line)
            r = row["r"]
            if "snap" in row:
                book.snapshot(row["snap"])
                continue
            book.apply(row["d"])
            if not since <= r < until or r < next_sample or book.sides is None:
                continue
            next_sample = r + 1e9
            bids, asks = book.sides
            best_bid, best_ask = max(bids), min(asks)
            for n in levels:
                low = heapq.nlargest(n, bids)[-1]
                high = heapq.nsmallest(n, asks)[-1]
                depth[n][0].append((best_bid - low) / best_bid * 1e4)
                depth[n][1].append((high - best_ask) / best_ask * 1e4)
    return depth


def share_below(offsets, depths):
    """P(order distance > recorded depth), over all pairs of quote and book sample."""
    offsets = sorted(offsets)
    return sum(len(offsets) - bisect.bisect_right(offsets, d) for d in depths) / (len(offsets) * len(depths))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--since", required=True)
    ap.add_argument("--until", required=True)
    args = ap.parse_args()
    since, until = parse_time(args.since), parse_time(args.until)

    conn = connect()
    conn.set_session(readonly=True)
    with conn.cursor() as cur:
        for symbol, pair in (("btcusdt", "BTC/USDT"), ("ethusdt", "ETH/USDT")):
            cur.execute(OFFSETS, (pair, pair, pair))
            quotes = cur.fetchall()
            if not quotes:
                print(f"{symbol}: no mm quotes with a book next to them")
                continue
            bid_off = [(bb - bid) / bb * 1e4 for _, bid, _, bb, _ in quotes]
            ask_off = [(ask - ba) / ba * 1e4 for _, _, ask, _, ba in quotes]
            both = bid_off + ask_off
            print(
                f"\n{symbol}: {len(quotes)} mm quotes, {min(q[0] for q in quotes):%Y-%m-%d %H:%M} ->"
                f" {max(q[0] for q in quotes):%H:%M} UTC; distance from touch, bps:"
                f" p10 {quantile(both, 0.1):.2f} p50 {quantile(both, 0.5):.2f} p90 {quantile(both, 0.9):.2f}"
            )
            cur.execute(DB_DEPTH, (pair, since / 1e9, until / 1e9))
            rows = cur.fetchall()
            bid_depth, ask_depth = [r[0] for r in rows], [r[1] for r in rows]
            books = {"md_book (20 levels, before)": (bid_depth, ask_depth)}
            for n, sides in recorder_depth(symbol, since, until, (20, 100, 1000, 5000)).items():
                books[f"recorder, top {n}"] = sides
            for name, (bids, asks) in books.items():
                share = (share_below(bid_off, bids) + share_below(ask_off, asks)) / 2
                print(f"  {name:<28} orders with unknown queue: {share:6.1%}  ({len(bids)} book samples)")
    conn.close()


if __name__ == "__main__":
    main()
