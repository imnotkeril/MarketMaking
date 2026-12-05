#!/usr/bin/env python3
"""S4-P01 Polymarket paper market maker with liquidity-rewards accounting (offline replay of the
public WS events written by recorder.py; no wallet, no orders).

Book: the YES token's book (Polymarket shows one unified book: a NO bid at q is a YES ask at 1 - q;
every price_change carries both mirrored legs), so a YES bid scores on the Q_one side and a YES ask on
the Q_two side of the rewards formula. Trades: each fill is published once, on the token it executed
in (checked on the recorded data: no transaction_hash appears on both tokens), so NO trades are mapped
onto the YES book: a NO trade at q with taker side S = a YES trade at 1 - q with the opposite side.

Quoting: bid = mid - d, ask = mid + d (rounded away from mid to the tick, never crossing the touch),
size = `size_x` x rewards_min_size shares; re-quoted when the target price changes (a re-quote loses
the queue place); placement / cancel latency `lat_ms`. A side stops quoting when |inventory| exceeds
`inv_limit` x size.

Fills (same rules as the S4-H01 honest paper): an order joins the back of the displayed size at its
price; trades at that price eat the queue ahead first; the queue ahead also shrinks when the level's
displayed size drops below it (cancels ahead); a trade through the price fills the order. Maker fee
is 0 on Polymarket (docs.polymarket.com/trading/fees, checked 2026-12-06).

Rewards (docs.polymarket.com liquidity-rewards, checked 2026-12-06): once a minute at a random offset,
S(v, s) = ((v - s) / v)^2 for an order within v cents of the size-adjusted mid; Q_one = sum S x size of
bids, Q_two of asks; Q_min = max(min(Q1, Q2), max(Q1, Q2) / 3) if mid in [0.10, 0.90], else min(Q1, Q2).
Our share per sample = our Q_min / (our Q_min + crowd Q_min); the crowd is the whole displayed book
treated as one maker, which over-states it (sum of per-maker minima <= minimum of sums), so our share
and reward are a lower bound. Reward per day = pool x mean share over samples.

P&L: cash + inventory marked to the last mid; markouts of fills at 60 s / 600 s.

usage: python paper_mm.py [--grid] [--no-publish]
"""
import argparse
import gzip
import json
import math
import random
import sys
from collections import defaultdict
from pathlib import Path

import numpy as np
import pandas as pd

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "common"))

HERE = Path(__file__).parent
DATA, OUT = HERE / "data", HERE / "out"


def _lines(fh):
    """Lines of a gzip file that may still be open in the recorder (no trailer yet)."""
    try:
        for line in fh:
            if line.endswith("\n"):
                yield line
    except (EOFError, OSError):
        return


def load_events(assets):
    """Yields (rx_ms, event) for our assets, ordered by receive time."""
    evs = []
    for f in sorted(DATA.glob("events-*.jsonl.gz")):
        with gzip.open(f, "rt", encoding="utf-8") as fh:
            for line in _lines(fh):
                e = json.loads(line)
                et = e.get("event_type")
                if et == "book" and e.get("asset_id") in assets:
                    evs.append(e)
                elif et == "price_change":
                    if any(pc.get("asset_id") in assets for pc in e.get("price_changes", [])):
                        evs.append(e)
                elif et == "last_trade_price" and e.get("asset_id") in assets:
                    evs.append(e)
                elif et == "tick_size_change" and e.get("asset_id") in assets:
                    evs.append(e)
    evs.sort(key=lambda e: e["_rx"])
    return evs


class Book:
    def __init__(self):
        self.bids, self.asks = {}, {}

    def snapshot(self, e):
        self.bids = {float(x["price"]): float(x["size"]) for x in e.get("bids", []) if float(x["size"]) > 0}
        self.asks = {float(x["price"]): float(x["size"]) for x in e.get("asks", []) if float(x["size"]) > 0}

    def change(self, side, px, sz):
        book = self.bids if side == "BUY" else self.asks
        if sz <= 0:
            book.pop(px, None)
        else:
            book[px] = sz

    def best(self):
        return (max(self.bids) if self.bids else None), (min(self.asks) if self.asks else None)

    def adj_mid(self, min_size):
        """Mid of the best levels whose size reaches the rewards min size (the 'size-cutoff-adjusted' mid)."""
        bb = max((p for p, s in self.bids.items() if s >= min_size), default=None)
        ba = min((p for p, s in self.asks.items() if s >= min_size), default=None)
        if bb is None or ba is None:
            b, a = self.best()
            return None if b is None or a is None else (b + a) / 2
        return (bb + ba) / 2


def score(levels, mid, v_c, side):
    """sum S x size over price levels within v cents of mid."""
    q = 0.0
    for p, s in levels:
        dist = (mid - p if side == "bid" else p - mid) * 100
        if 0 <= dist < v_c:
            q += ((v_c - dist) / v_c) ** 2 * s
    return q


def qmin(q1, q2, mid):
    if 0.10 <= mid <= 0.90:
        return max(min(q1, q2), max(q1, q2) / 3.0)
    return min(q1, q2)


class Order:
    __slots__ = ("side", "px", "size", "ahead", "live_at")

    def __init__(self, side, px, size, ahead, live_at):
        self.side, self.px, self.size, self.ahead, self.live_at = side, px, size, ahead, live_at


def simulate(market, evs, d_c, size_x, inv_limit_x, lat_ms, seed=7):
    rnd = random.Random(seed)
    yes = market["tokens"][0]
    tick = market.get("tick_size", 0.01)
    v_c, min_sz = market["max_spread_c"], market["min_size"]
    size = max(min_sz, market.get("min_order_size", 5)) * size_x
    inv_limit = inv_limit_x * size
    book = Book()
    orders = {"bid": None, "ask": None}
    inv = cash = 0.0
    fills = []  # (t, side, px, qty)
    mids = []  # (t, mid)
    shares, our_q_hist = [], []
    next_sample = None
    for e in evs:
        t = e["_rx"]
        et = e["event_type"]
        if et == "book":
            if e.get("asset_id") == yes:
                book.snapshot(e)
        elif et == "tick_size_change" and e.get("asset_id") == yes:
            tick = float(e.get("new_tick_size") or tick)
        elif et == "price_change":
            for pc in e.get("price_changes", []):
                if pc.get("asset_id") == yes:
                    book.change(pc["side"], float(pc["price"]), float(pc["size"]))
        elif et == "last_trade_price":
            px, qty = float(e["price"]), float(e["size"])
            taker = e.get("side")
            if e.get("asset_id") != yes:  # NO trade -> mirrored YES trade
                px, taker = round(1 - px, 6), ("SELL" if taker == "BUY" else "BUY")
            o = orders["bid"] if taker == "SELL" else orders["ask"]
            if o and t >= o.live_at:
                through = px < o.px if o.side == "bid" else px > o.px
                at = abs(px - o.px) < 1e-9
                if through or at:
                    if through:
                        q = o.size
                    else:
                        eat = min(qty, o.ahead)
                        o.ahead -= eat
                        q = min(o.size, qty - eat)
                    if q > 0:
                        sgn = 1 if o.side == "bid" else -1
                        inv += sgn * q
                        cash -= sgn * q * o.px
                        fills.append((t, o.side, o.px, q))
                        o.size -= q
                        if o.size <= 1e-9:
                            orders[o.side] = None
        b, a = book.best()
        if b is None or a is None or a <= b:
            continue
        mid = (b + a) / 2
        mids.append((t, mid))
        # cancels ahead: the queue ahead cannot exceed what is displayed at our price
        for o in orders.values():
            if o:
                lvl = (book.bids if o.side == "bid" else book.asks).get(o.px, 0.0)
                o.ahead = min(o.ahead, lvl)
        # target quotes
        for side in ("bid", "ask"):
            sgn = 1 if side == "bid" else -1
            if sgn * inv >= inv_limit:
                orders[side] = None
                continue
            raw = mid - sgn * d_c / 100
            px = math.floor(raw / tick + 1e-9) * tick if side == "bid" else math.ceil(raw / tick - 1e-9) * tick
            px = min(px, a - tick) if side == "bid" else max(px, b + tick)
            px = round(px, 6)
            if not 0 < px < 1:
                orders[side] = None
                continue
            o = orders[side]
            if o is None or abs(o.px - px) > 1e-9:
                lvl = (book.bids if side == "bid" else book.asks).get(px, 0.0)
                orders[side] = Order(side, px, size, lvl, t + lat_ms)
        # rewards sample once a minute at a random offset
        if next_sample is None:
            next_sample = (t // 60000 + 1) * 60000 + rnd.randint(0, 59999)
        while t >= next_sample:
            am = book.adj_mid(min_sz)
            if am is not None:
                live = {s: o for s, o in orders.items() if o and o.live_at <= next_sample}
                our1 = score([(live["bid"].px, live["bid"].size)], am, v_c, "bid") if "bid" in live else 0.0
                our2 = score([(live["ask"].px, live["ask"].size)], am, v_c, "ask") if "ask" in live else 0.0
                # crowd = displayed book minus our own (if we were displayed we would be part of it)
                c1 = score(book.bids.items(), am, v_c, "bid")
                c2 = score(book.asks.items(), am, v_c, "ask")
                ours, crowd = qmin(our1, our2, am), qmin(c1, c2, am)
                shares.append(ours / (ours + crowd) if ours + crowd > 0 else 0.0)
                our_q_hist.append(ours)
            next_sample = (next_sample // 60000 + 1) * 60000 + rnd.randint(0, 59999)
    if not mids:
        return None
    last_mid = mids[-1][1]
    hours = (mids[-1][0] - mids[0][0]) / 3.6e6
    mt = pd.Series([m for _, m in mids], index=pd.to_datetime([t for t, _ in mids], unit="ms"))
    mt = mt[~mt.index.duplicated(keep="last")]
    mk = {60: [], 600: []}
    for t, side, px, q in fills:
        sgn = 1 if side == "bid" else -1
        for h in mk:
            i = mt.index.searchsorted(pd.to_datetime(t + h * 1000, unit="ms"))
            if i < len(mt):
                mk[h].append(sgn * (mt.iloc[i] - px) * q)
    pnl = cash + inv * last_mid
    reward = market["rate_per_day"] * (float(np.mean(shares)) if shares else 0.0) * hours / 24
    notional = sum(px * q for _, _, px, q in fills)
    return {
        "hours": hours, "d_c": d_c, "size": size, "fills": len(fills), "filled_shares": sum(q for *_, q in fills),
        "notional": notional, "inv_end": inv, "trade_pnl": pnl, "markout60": sum(mk[60]), "markout600": sum(mk[600]),
        "mean_share": float(np.mean(shares)) if shares else 0.0, "samples": len(shares),
        "scored_pct": float(np.mean([q > 0 for q in our_q_hist]) * 100) if our_q_hist else 0.0,
        "reward": reward, "net": pnl + reward,
        "capital": size * 1.0,  # buying YES costs p x size, selling YES needs (1 - p) x size of NO: ~size $ per pair
        "mid_start": mids[0][1], "mid_end": last_mid,
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--d", default="", help="quote offsets in cents (default: tick, 1, 2, v/2, 0.8v)")
    ap.add_argument("--size-x", default="1,3")
    ap.add_argument("--inv-limit-x", type=float, default=4)
    ap.add_argument("--lat-ms", type=int, default=500)
    ap.add_argument("--no-publish", action="store_true")
    a = ap.parse_args()
    OUT.mkdir(exist_ok=True)
    markets = json.loads((DATA / "markets.json").read_text(encoding="utf-8"))
    rows = []
    for m in markets:
        evs = load_events(set(m["tokens"]))
        if len(evs) < 50:
            print(f"skip {m['slug']}: {len(evs)} events", file=sys.stderr)
            continue
        v = m["max_spread_c"]
        tick_c = m.get("tick_size", 0.01) * 100
        ds = [float(x) for x in a.d.split(",")] if a.d else sorted({tick_c, 1.0, 2.0, round(v / 2, 2), round(v * 0.8, 2)})
        ds = [d for d in ds if d < v]
        for d in ds:
            for sx in (float(x) for x in a.size_x.split(",")):
                r = simulate(m, evs, d, sx, a.inv_limit_x, a.lat_ms)
                if r:
                    rows.append({"market": m["slug"], "pool_day": m["rate_per_day"], "v_c": v,
                                 "min_size": m["min_size"], "tick_c": tick_c, "size_x": sx, **r})
        print(f"{m['slug'][:50]}: {len(evs)} events", file=sys.stderr)
    df = pd.DataFrame(rows)
    if df.empty:
        print("no market with enough events yet", file=sys.stderr)
        return
    df.to_csv(OUT / "paper_mm.csv", index=False, float_format="%.5g")
    pd.set_option("display.width", 250)
    cols = ["market", "pool_day", "v_c", "d_c", "size", "hours", "fills", "notional", "inv_end", "trade_pnl",
            "markout60", "markout600", "mean_share", "scored_pct", "reward", "net"]
    df["market"] = df.market.str.slice(0, 40)
    print(df[cols].to_string(index=False, float_format=lambda x: f"{x:.4g}"))
    if not a.no_publish:
        import publish  # noqa: PLC0415
        publish.main()


if __name__ == "__main__":
    main()
