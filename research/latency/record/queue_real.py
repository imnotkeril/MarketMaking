"""BIG-01 (open part): share of REAL `mm` Binance paper orders with an unknown queue position.

    python research/latency/record/queue_real.py --window 2026-12-15T10:00,2026-12-15T11:00 [--window ...]

For every `mm` order on binance_spot (table `tm_orders`, accounts `st:mm-*`) in a window, the price is
compared with the recorder's rebuilt book (snapshot + diffs) at the order's creation time. The queue of
an order is unknown when its price lies beyond the deepest level the source keeps: 20 levels
(what `md_book` keeps), 100, 1000 and 5000 (the snapshot depth). Orders inside the touch (price
better than the best level) are counted separately. Reads the main database in a read-only session.
"""

import argparse
from datetime import datetime, timezone
import bisect
import heapq
import json
from collections import Counter, defaultdict
from pathlib import Path

from check import DATA, Book, parse_time, read_lines
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "common"))
from mmdb import connect  # noqa: E402

LEVELS = (20, 100, 1000, 5000)
# {orders}: tm_orders, or the view over it and the archive where OPS-03 was applied (scripts/ops/history).
ORDERS = "select case when to_regclass('tm_orders_all') is null then 'tm_orders' else 'tm_orders_all' end"
SQL = """
select created_at, account, request->>'side', (request->'kind'->>'price')::float8
from {orders}
where account like 'st:mm-%%' and instrument like 'binance_spot:%%' and instrument like %s
  and created_at >= to_timestamp(%s) and created_at < to_timestamp(%s)
  and request->'kind'->>'type' = 'limit'
"""


def samples(symbol, since, until, data):
    """Per second: {n: (bid price of level n, ask price of level n)} of the rebuilt book, plus best bid / ask."""
    book, torn, nxt = Book(), Counter(), 0
    ts, rows = [], []
    # Every hourly depth file starts with its own snapshot: read only the hours of the window.
    lo = datetime.fromtimestamp(since / 1e9, timezone.utc).strftime("%Y%m%d-%H")
    hi = datetime.fromtimestamp(until / 1e9, timezone.utc).strftime("%Y%m%d-%H")
    hours = [p for p in sorted(data.glob(f"2*/{symbol}-depth-*.jsonl.zst")) if lo <= p.name.split("-", 2)[2][:11] <= hi]
    for path in hours:
        for line in read_lines(path, torn):
            row = json.loads(line)
            r = row["r"]
            if "snap" in row:
                book.snapshot(row["snap"])
                continue
            book.apply(row["d"])
            if r < since or r >= until or r < nxt or book.sides is None:
                continue
            nxt = r + 1e9
            bids, asks = book.sides
            lv = {}
            for n in LEVELS:
                lv[n] = (
                    heapq.nlargest(n, bids)[-1] if len(bids) >= n else None,
                    heapq.nsmallest(n, asks)[-1] if len(asks) >= n else None,
                )
            ts.append(r)
            rows.append((max(bids), min(asks), lv))
    return ts, rows


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--window", action="append", required=True, help="since,until (UTC)")
    ap.add_argument("--data", type=Path, default=DATA)
    args = ap.parse_args()
    conn = connect()
    conn.set_session(readonly=True)
    with conn.cursor() as cur:
        cur.execute(ORDERS)
        query = SQL.format(orders=cur.fetchone()[0])
    out = defaultdict(Counter)
    for w in args.window:
        a, b = (parse_time(x) for x in w.split(","))
        for symbol in ("BTCUSDT", "ETHUSDT"):
            ts, rows = samples(symbol.lower(), a, b, args.data)
            if not ts:
                print(f"{w} {symbol}: no recorded book")
                continue
            with conn.cursor() as cur:
                cur.execute(query, (f"%:{symbol}:%", a / 1e9, b / 1e9))
                orders = cur.fetchall()
            for created, acct, side, price in orders:
                t = created.timestamp() * 1e9
                i = bisect.bisect_right(ts, t) - 1
                if i < 0 or t - ts[i] > 5e9:
                    out[symbol]["no_book"] += 1
                    continue
                bid, ask, lv = rows[i]
                c = out[symbol]
                c["n"] += 1
                buy = side == "BUY"
                if (buy and price > bid) or (not buy and price < ask):
                    c["inside_touch"] += 1
                for n in LEVELS:
                    edge = lv[n][0 if buy else 1]
                    deeper = edge is not None and (price < edge if buy else price > edge)
                    if deeper:
                        c[f"unknown_{n}"] += 1
                if (buy and price >= bid) or (not buy and price <= ask):
                    c["at_or_inside"] += 1
    for symbol, c in out.items():
        n = c["n"]
        print(f"\n{symbol}: {n} mm orders (no book within 5 s: {c['no_book']}); inside the touch {c['inside_touch']}")
        for lvl in LEVELS:
            print(f"  beyond top {lvl:>4} levels (queue unknown): {c[f'unknown_{lvl}'] / n:6.1%}  ({c[f'unknown_{lvl}']})")
    conn.close()


if __name__ == "__main__":
    main()
