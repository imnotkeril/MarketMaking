#!/usr/bin/env python3
"""S4-L01 paper market maker for one recorded (symbol, venue) book: honest fills, offline replay.

Same fill rules as the Rust paper venue's queue model (crates/shared_core/src/venues/paper.rs):
an order arrives `latency_ms` after the decision (data age + order one-way), is rejected if it
would cross (post-only), joins the back of the displayed size at its price; a print at our price
eats the queue first, a print through our price fills us up to the print's size (in a thin
book a 1-lot print through us must not fill a $100 order); a shrinking level moves us up.
Cancels take effect after the latency too (the order can fill meanwhile). Maker fee on every fill.

Strategy (every `cycle_ms`, on the latest book seen):
  fair  = mid - skew * inventory / max_inventory * half          (inventory skew)
  half  = max(h_bps, 0) of mid; h_bps = 0 means "join the touch"
  bid   = min(floor_tick(fair * (1 - half)), best_bid)  ; with h = 0: best_bid (+1 tick if --improve and spread > 2 ticks)
  ask   = max(ceil_tick (fair * (1 + half)), best_ask)
  size  = quote_usd / mid on the venue lot; a side is not quoted past +-max_inventory_usd.
A resting order is replaced when its desired price moved by >= 1 tick.

Reported per run: fills, notional, edge at fill (bps vs mid), 5 s markout, fees, net P&L
(cash + inventory at the last mid) in $ and bps of notional, max |inventory|.

usage: python paper_mm.py --symbol XTEN/USDT --venue gate --from .. --to .. [--h-bps 0,10,25] [--fee-bps 10]
"""
import argparse
import heapq
import math
import sys
import warnings
from bisect import bisect_right
from pathlib import Path

import numpy as np
import pandas as pd

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "common"))
import mmdb  # noqa: E402

warnings.filterwarnings("ignore", message="pandas only supports SQLAlchemy")


def load(conn, sym, venue, t0, t1):
    q = {"sym": sym, "venue": venue, "t0": t0, "t1": t1}
    # books and trades on the same (local receive) clock: Hyperliquid book rows carry the exchange time in `ts`,
    # and the host clock is ~2.8 s off the exchanges (2026-12-05), which would put prints seconds ahead of the book
    books = pd.read_sql(
        "SELECT recv_ts AS ts, bid_px::float8[] AS bp, bid_sz::float8[] AS bs, ask_px::float8[] AS ap, ask_sz::float8[] AS az "
        "FROM md_book WHERE symbol=%(sym)s AND venue=%(venue)s AND recv_ts>=%(t0)s AND recv_ts<%(t1)s "
        "AND array_length(bid_px,1)>0 AND array_length(ask_px,1)>0 ORDER BY recv_ts", conn, params=q)
    trades = pd.read_sql(
        "SELECT recv_ts AS ts, price::float8 AS px, size::float8 AS sz, side FROM md_trades "
        "WHERE symbol=%(sym)s AND venue=%(venue)s AND recv_ts>=%(t0)s AND recv_ts<%(t1)s ORDER BY recv_ts", conn, params=q)
    return books, trades


def tick_of(books):
    px = np.unique(np.concatenate([np.concatenate(books.bp.values[:500]), np.concatenate(books.ap.values[:500])]))
    d = np.diff(px)
    d = d[d > 0]
    return float(np.round(d.min(), 12)) if len(d) else 1e-8


class Order:
    __slots__ = ("side", "px", "size", "queue", "live_at", "dead_at", "rested")

    def __init__(self, side, px, size, live_at):
        self.side, self.px, self.size, self.queue, self.live_at, self.dead_at, self.rested = side, px, size, 0.0, live_at, math.inf, False


def level(book, side, px):
    bp, bs, ap, az = book
    lv, sz = (bp, bs) if side == "B" else (ap, az)
    deeper = px < lv[-1] if side == "B" else px > lv[-1]
    if deeper:
        return 0.0
    for p, s in zip(lv, sz):
        if abs(p - px) < 1e-12:
            return s
    return 0.0


def run(books, trades, tick, h_bps, a):
    """Event loop over books + trades; returns a dict of results."""
    bt = books.ts.dt.as_unit("ms").astype("int64").to_numpy()  # pandas 3 reads timestamps as us
    tt = trades.ts.dt.as_unit("ms").astype("int64").to_numpy()
    mids = np.array([(b[0] + a_[0]) / 2 for b, a_ in zip(books.bp.values, books.ap.values)])
    events = []  # (t_ms, kind, idx)
    for i, t in enumerate(bt):
        heapq.heappush(events, (int(t), 0, i))
    for i, t in enumerate(tt):
        heapq.heappush(events, (int(t), 1, i))
    t_end = int(max(bt[-1], tt[-1] if len(tt) else 0))
    for t in range(int(bt[0]) + a.cycle_ms, t_end, a.cycle_ms):
        heapq.heappush(events, (t, 2, -1))
    cash = inv = fees = notional = edge_sum = 0.0
    fills, max_inv = [], 0.0
    orders = {"B": None, "A": None}
    book = None
    lat = a.latency_ms

    def mid_at(t):
        j = bisect_right(bt, t) - 1
        return mids[j] if j >= 0 else math.nan

    def fill(o, qty, t):
        nonlocal cash, inv, fees, notional, edge_sum, max_inv
        sgn = 1 if o.side == "B" else -1
        m = mid_at(t)
        cash -= sgn * qty * o.px
        inv += sgn * qty
        fee = qty * o.px * a.fee_bps / 1e4
        fees += fee
        cash -= fee
        notional += qty * o.px
        edge_sum += sgn * (m - o.px) / m * 1e4 * qty * o.px
        max_inv = max(max_inv, abs(inv * m))
        fills.append((t, sgn, qty * o.px, m))
        o.size -= qty

    while events:
        t, kind, i = heapq.heappop(events)
        for side in ("B", "A"):
            o = orders[side]
            if o and t >= o.dead_at:
                orders[side] = None
            elif o and not o.rested and t >= o.live_at and book is not None:
                # arrival: post-only check, then join the back of the queue
                cross = o.px >= book[2][0] if side == "B" else o.px <= book[0][0]
                if cross:
                    orders[side] = None
                else:
                    o.rested, o.queue = True, level(book, side, o.px)
        if kind == 0:
            b = books.iloc[i]
            book = (b.bp, b.bs, b.ap, b.az)
            for side in ("B", "A"):
                o = orders[side]
                if o and o.rested:
                    o.queue = min(o.queue, level(book, side, o.px))
        elif kind == 1:
            px, sz, aggr = trades.px.values[i], trades.sz.values[i], trades.side.values[i]
            side = "B" if aggr == "SELL" else "A"
            o = orders[side]
            if o and o.rested and o.size > 0:
                through = px < o.px if side == "B" else px > o.px
                at = abs(px - o.px) < tick / 2
                if through:  # the print would have hit us first: at most its own size
                    fill(o, min(o.size, sz), t)
                elif at:
                    eat = min(o.queue, sz)
                    o.queue -= eat
                    q = min(sz - eat, o.size)
                    if q > 0:
                        fill(o, q, t)
                if o.size <= 1e-15:
                    orders[side] = None
        elif kind == 2 and book is not None:
            bb, ba = book[0][0], book[2][0]
            m = (bb + ba) / 2
            half = h_bps / 1e4
            fair = m - a.skew * (inv * m / a.max_inv_usd) * max(half, (ba - bb) / 2 / m)
            for side in ("B", "A"):
                if h_bps <= 0:
                    px = bb if side == "B" else ba
                    if a.improve and ba - bb > 2 * tick:
                        px = px + tick if side == "B" else px - tick
                else:
                    px = math.floor(fair * (1 - half) / tick) * tick if side == "B" else math.ceil(fair * (1 + half) / tick) * tick
                    px = min(px, bb) if side == "B" else max(px, ba)
                px = round(px, 12)
                capped = (side == "B" and inv * m >= a.max_inv_usd) or (side == "A" and -inv * m >= a.max_inv_usd)
                o = orders[side]
                if capped:
                    if o and o.dead_at == math.inf:
                        o.dead_at = t + lat
                    continue
                if o and o.dead_at == math.inf and abs(o.px - px) < tick / 2:
                    continue
                if o and o.dead_at == math.inf:
                    o.dead_at = t + lat
                    orders[side] = o if t + lat > t else None
                new = Order(side, px, a.quote_usd / m, t + lat)
                # the old order keeps its slot until it dies; the new one waits in its place
                if orders[side] is None or orders[side].dead_at <= t + lat:
                    orders[side] = new
    last_mid = mids[-1]
    pnl = cash + inv * last_mid
    mk = []
    for (t, sgn, usd, m) in fills:
        m5 = mid_at(t + 5000)
        if not math.isnan(m5):
            mk.append((sgn * (m5 - m) / m * 1e4, usd))
    mk5 = sum(x * w for x, w in mk) / sum(w for _, w in mk) if mk else math.nan
    hours = (bt[-1] - bt[0]) / 3.6e6
    return {
        "h_bps": h_bps, "hours": round(hours, 2), "fills": len(fills), "notional_usd": round(notional),
        "fills_per_h": round(len(fills) / hours, 1),
        "edge_bps": edge_sum / notional if notional else math.nan, "markout_5s_bps": mk5,
        "fee_bps": a.fee_bps, "fees_usd": round(fees, 2), "pnl_usd": round(pnl, 2),
        "net_bps": pnl / notional * 1e4 if notional else math.nan, "pnl_nofee_bps": (pnl + fees) / notional * 1e4 if notional else math.nan,
        "max_inv_usd": round(max_inv), "end_inv_usd": round(inv * last_mid),
        "median_spread_bps": float(np.median([(a_[0] - b[0]) / ((a_[0] + b[0]) / 2) * 1e4 for b, a_ in zip(books.bp.values[::20], books.ap.values[::20])])),
        "tick_bps": tick / last_mid * 1e4,
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--symbol", required=True)
    ap.add_argument("--venue", default="gate")
    ap.add_argument("--from", dest="t0", required=True)
    ap.add_argument("--to", dest="t1", required=True)
    ap.add_argument("--h-bps", default="0,10,25,50")
    ap.add_argument("--fee-bps", type=float, default=10.0)
    ap.add_argument("--latency-ms", type=int, default=250, help="effective: data age + order one-way")
    ap.add_argument("--cycle-ms", type=int, default=500)
    ap.add_argument("--quote-usd", type=float, default=100.0)
    ap.add_argument("--max-inv-usd", type=float, default=500.0)
    ap.add_argument("--skew", type=float, default=1.0)
    ap.add_argument("--improve", action="store_true", help="with h=0, improve the touch by one tick when the spread allows")
    ap.add_argument("--csv", default="")
    a = ap.parse_args()
    conn = mmdb.connect()
    books, trades = load(conn, a.symbol, a.venue, a.t0, a.t1)
    conn.close()
    if len(books) < 100:
        sys.exit(f"not enough data: {len(books)} books")
    tick = tick_of(books)
    rows = []
    for h in [float(x) for x in a.h_bps.split(",")]:
        r = run(books, trades, tick, h, a)
        rows.append({"symbol": a.symbol, "venue": a.venue, "improve": a.improve, "trades": len(trades), **r})
    df = pd.DataFrame(rows)
    print(df.to_string(index=False, float_format=lambda x: f"{x:.3g}"))
    if a.csv:
        df.to_csv(a.csv, mode="a", index=False, header=not Path(a.csv).exists(), float_format="%.5g")


if __name__ == "__main__":
    main()
