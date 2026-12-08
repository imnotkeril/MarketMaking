#!/usr/bin/env python3
"""S4-D01 (b) Hyperliquid public market-data recorder (public WS only: no keys, no wallet, no orders).

Subscribes to `bbo`, `l2Book` (20 levels per side) and `trades` for the given perp coins on
wss://api.hyperliquid.xyz/ws and writes them, like the Gate.io recorder, to md_book (a snapshot per
coin at most every 250 ms, only when it changed) and md_trades, venue 'hyperliquid', symbol 'COIN/USD'.
The public `l2Book` stream pushes only every ~12 s (checked 2026-12-05) while `bbo` is per block
(~0.1 s), so a book row = the latest bbo as level 1 + the levels of the latest l2Book strictly behind it.
Sends {"method": "ping"} every 30 s (the server drops idle connections after 60 s).

usage: python hl_recorder.py BTC ETH HYPE NEAR WIF [--hours 8]
"""
import argparse
import asyncio
import json
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

import websockets

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "s4_longtail"))
import gate_recorder  # noqa: E402  (reuses the DB writer: Recorder.flush)

URL = "wss://api.hyperliquid.xyz/ws"
SNAP_MS = 250
VENUE = "hyperliquid"


class HlRecorder(gate_recorder.Recorder):
    def __init__(self, pairs):
        super().__init__(pairs)
        self.depth = {}

    def on_book(self, d):
        self.depth[d["coin"]] = (d["levels"][0][:20], d["levels"][1][:20])

    def on_bbo(self, d):
        coin, (bb, ba) = d["coin"], d["bbo"]
        if not bb or not ba:
            return
        db, da = self.depth.get(coin, ([], []))
        bids = [bb] + [x for x in db if float(x["px"]) < float(bb["px"])][:19]
        asks = [ba] + [x for x in da if float(x["px"]) > float(ba["px"])][:19]
        key = (tuple((b["px"], b["sz"]) for b in bids), tuple((a["px"], a["sz"]) for a in asks))
        if self.last_book.get(coin) == key:
            return
        ms = time.monotonic() * 1000
        if ms - self.last_snap.get(coin, 0) < SNAP_MS:
            return
        self.last_snap[coin], self.last_book[coin] = ms, key
        ts = datetime.fromtimestamp(d["time"] / 1000, timezone.utc)
        self.books.append((ts, datetime.now(timezone.utc), f"{coin}/USD", VENUE, [b["px"] for b in bids],
                           [b["sz"] for b in bids], [a["px"] for a in asks], [a["sz"] for a in asks]))

    def on_trade(self, t):
        ts = datetime.fromtimestamp(t["time"] / 1000, timezone.utc)
        # side = aggressor: "B" buy (hit the ask), "A" sell
        self.trades.append((ts, datetime.now(timezone.utc), f"{t['coin']}/USD", VENUE, t["px"], t["sz"],
                            "BUY" if t["side"] == "B" else "SELL", str(t["tid"])))

    async def run_once(self):
        async with websockets.connect(URL, ping_interval=None, max_size=2**22) as ws:
            for c in self.pairs:
                await ws.send(json.dumps({"method": "subscribe", "subscription": {"type": "l2Book", "coin": c}}))
                await ws.send(json.dumps({"method": "subscribe", "subscription": {"type": "bbo", "coin": c}}))
                await ws.send(json.dumps({"method": "subscribe", "subscription": {"type": "trades", "coin": c}}))
            last_ping = last_flush = time.monotonic()
            while True:
                try:
                    raw = await asyncio.wait_for(ws.recv(), timeout=5)
                except asyncio.TimeoutError:
                    raw = None
                if raw:
                    m = json.loads(raw)
                    ch = m.get("channel")
                    if ch == "l2Book":
                        self.on_book(m["data"])
                    elif ch == "bbo":
                        self.on_bbo(m["data"])
                    elif ch == "trades":
                        for t in m["data"]:
                            self.on_trade(t)
                    elif ch == "error":
                        print("hl error:", m.get("data"), file=sys.stderr)
                now = time.monotonic()
                if now - last_ping > 30:
                    await ws.send(json.dumps({"method": "ping"}))
                    last_ping = now
                if now - last_flush > gate_recorder.FLUSH_S:
                    self.flush()
                    last_flush = now


async def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("coins", nargs="+")
    ap.add_argument("--hours", type=float, default=8)
    a = ap.parse_args()
    rec = HlRecorder(a.coins)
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
