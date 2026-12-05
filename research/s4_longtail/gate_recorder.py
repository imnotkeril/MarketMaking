#!/usr/bin/env python3
"""S4-L01 Gate.io public market-data recorder (no keys, public WS only).

Subscribes to `spot.order_book` (top 20, 100 ms snapshots) and `spot.trades` for the given pairs and
writes them to the same tables as the bot's recorder: md_book (a snapshot per pair at most every
250 ms, only when it changed) and md_trades, venue 'gate', symbol 'BASE/QUOTE'. Reconnects with
backoff. Read-only towards the exchange: it only subscribes.

usage: python gate_recorder.py XTEN_USDT MEME_USDT ELIZAOS_USDT BTC_USDT [--hours 12]
"""
import argparse
import asyncio
import json
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

import websockets
from psycopg2.extras import execute_values

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "common"))
import mmdb  # noqa: E402

URL = "wss://api.gateio.ws/ws/v4/"
SNAP_MS = 250
FLUSH_S = 1.0


def sym(pair):
    return pair.replace("_", "/")


class Recorder:
    def __init__(self, pairs):
        self.pairs = pairs
        self.books, self.trades = [], []
        self.last_snap = {}
        self.last_book = {}
        self.stats = {"books": 0, "trades": 0, "reconnects": 0}
        self.conn = mmdb.connect()

    def on_book(self, r):
        pair, now = r["s"], datetime.now(timezone.utc)
        key = (tuple(map(tuple, r["bids"][:20])), tuple(map(tuple, r["asks"][:20])))
        if self.last_book.get(pair) == key:
            return
        ms = time.monotonic() * 1000
        if ms - self.last_snap.get(pair, 0) < SNAP_MS:
            return
        self.last_snap[pair], self.last_book[pair] = ms, key
        bids, asks = r["bids"][:20], r["asks"][:20]
        self.books.append((now, now, sym(pair), "gate", [b[0] for b in bids], [b[1] for b in bids],
                           [a[0] for a in asks], [a[1] for a in asks]))

    def on_trade(self, r):
        ts = datetime.fromtimestamp(float(r["create_time_ms"]) / 1000, timezone.utc)
        self.trades.append((ts, datetime.now(timezone.utc), sym(r["currency_pair"]), "gate", r["price"], r["amount"],
                            "BUY" if r["side"] == "buy" else "SELL", str(r["id"])))

    def flush(self):
        if not self.books and not self.trades:
            return
        with self.conn, self.conn.cursor() as cur:
            if self.books:
                execute_values(cur, "INSERT INTO md_book (ts, recv_ts, symbol, venue, bid_px, bid_sz, ask_px, ask_sz) VALUES %s",
                               self.books, template="(%s, %s, %s, %s, %s::numeric[], %s::numeric[], %s::numeric[], %s::numeric[])")
            if self.trades:
                execute_values(cur, "INSERT INTO md_trades (ts, recv_ts, symbol, venue, price, size, side, trade_id) VALUES %s",
                               self.trades, template="(%s, %s, %s, %s, %s::numeric, %s::numeric, %s, %s)")
        self.stats["books"] += len(self.books)
        self.stats["trades"] += len(self.trades)
        self.books, self.trades = [], []

    async def run_once(self):
        async with websockets.connect(URL, ping_interval=None, max_size=2**22) as ws:
            t = int(time.time())
            for p in self.pairs:
                await ws.send(json.dumps({"time": t, "channel": "spot.order_book", "event": "subscribe", "payload": [p, "20", "100ms"]}))
            await ws.send(json.dumps({"time": t, "channel": "spot.trades", "event": "subscribe", "payload": self.pairs}))
            last_ping = last_flush = time.monotonic()
            while True:
                try:
                    raw = await asyncio.wait_for(ws.recv(), timeout=5)
                except asyncio.TimeoutError:
                    raw = None
                if raw:
                    m = json.loads(raw)
                    if m.get("event") == "update":
                        if m["channel"] == "spot.order_book":
                            self.on_book(m["result"])
                        elif m["channel"] == "spot.trades":
                            self.on_trade(m["result"])
                    elif m.get("error"):
                        print("gate error:", m["error"], file=sys.stderr)
                now = time.monotonic()
                if now - last_ping > 10:
                    await ws.send(json.dumps({"time": int(time.time()), "channel": "spot.ping"}))
                    last_ping = now
                if now - last_flush > FLUSH_S:
                    self.flush()
                    last_flush = now


async def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("pairs", nargs="+")
    ap.add_argument("--hours", type=float, default=12)
    a = ap.parse_args()
    rec = Recorder(a.pairs)
    end = time.monotonic() + a.hours * 3600
    backoff, last_report = 1, time.monotonic()
    while time.monotonic() < end:
        try:
            await asyncio.wait_for(rec.run_once(), timeout=max(1, end - time.monotonic()))
        except asyncio.TimeoutError:
            break
        except Exception as e:  # noqa: BLE001 - reconnect on any feed error
            rec.stats["reconnects"] += 1
            print(f"{datetime.now(timezone.utc):%H:%M:%S} reconnect after {type(e).__name__}: {e}", file=sys.stderr)
            rec.flush()
            await asyncio.sleep(backoff)
            backoff = min(backoff * 2, 60)
            continue
        if time.monotonic() - last_report > 600:
            print(rec.stats, file=sys.stderr)
            last_report = time.monotonic()
    rec.flush()
    print("done", rec.stats, file=sys.stderr)


if __name__ == "__main__":
    asyncio.run(main())
