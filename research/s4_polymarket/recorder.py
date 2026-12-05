#!/usr/bin/env python3
"""S4-P01 Polymarket public market-data recorder (no wallet, no keys, no orders).

select: lists CLOB markets with an active liquidity-rewards pool (GET clob /rewards/markets/multi, public),
        keeps two-outcome markets with mid in [0.15, 0.85], writes data/markets.json (top N by daily pool,
        plus a few low-pool ones for contrast).
record: subscribes to the public WS market channel for both tokens of the selected markets and writes
        every event, with a local receive timestamp, to data/events-<utc hour>.jsonl.gz. Sends "PING"
        every 10 s, reconnects with backoff.

usage: python recorder.py select [--n 10]
       python recorder.py record [--hours 6]
"""
import argparse
import asyncio
import gzip
import json
import sys
import time
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

import websockets

DATA = Path(__file__).parent / "data"
UA = {"User-Agent": "mm-research/1.0"}
WS_URL = "wss://ws-subscriptions-clob.polymarket.com/ws/market"
CLOB = "https://clob.polymarket.com"


def get(url):
    with urllib.request.urlopen(urllib.request.Request(url, headers=UA), timeout=30) as r:
        return json.loads(r.read())


def rewarded_markets():
    out, cursor = [], ""
    for _ in range(200):
        d = get(f"{CLOB}/rewards/markets/multi?page_size=500" + (f"&next_cursor={cursor}" if cursor else ""))
        out += d.get("data", [])
        cursor = d.get("next_cursor") or ""
        if not cursor or cursor == "LTE=" or not d.get("data"):
            break
    return out


def select(n):
    rows = []
    for m in rewarded_markets():
        rate = sum(float(c.get("rate_per_day") or 0) for c in m.get("rewards_config") or [])
        toks = m.get("tokens") or []
        if rate <= 0 or len(toks) != 2:
            continue
        p = float(toks[0].get("price") or 0)
        if not 0.15 <= p <= 0.85:
            continue
        rows.append({"question": m["question"], "slug": m.get("market_slug"), "condition_id": m["condition_id"],
                     "tokens": [t["token_id"] for t in toks], "outcomes": [t["outcome"] for t in toks],
                     "price": p, "rate_per_day": rate, "min_size": float(m.get("rewards_min_size") or 0),
                     "max_spread_c": float(m.get("rewards_max_spread") or 0),
                     "volume_24hr": float(m.get("volume_24hr") or 0), "competitiveness": m.get("market_competitiveness")})
    rows.sort(key=lambda r: -r["rate_per_day"])
    print(f"{len(rows)} rewarded two-outcome markets with mid in [0.15, 0.85]", file=sys.stderr)
    pick = rows[: n - 3] + rows[len(rows) // 2: len(rows) // 2 + 3]
    for r in pick:
        try:
            b = get(f"{CLOB}/book?token_id={r['tokens'][0]}")
            r["tick_size"] = float(b.get("tick_size") or 0.01)
            r["min_order_size"] = float(b.get("min_order_size") or 5)
        except Exception as e:  # noqa: BLE001
            print("book", r["slug"], e, file=sys.stderr)
    DATA.mkdir(exist_ok=True)
    (DATA / "markets.json").write_text(json.dumps(pick, indent=1), encoding="utf-8")
    for r in pick:
        print(f"{r['rate_per_day']:>8.1f}/d  min {r['min_size']:>5.0f}  v {r['max_spread_c']:>4.1f}c  p {r['price']:.3f}  "
              f"vol24 {r['volume_24hr']:>10.0f}  {r['question'][:70]}")


class Writer:
    def __init__(self):
        self.hour, self.f, self.n, self.flushed = None, None, 0, time.time()

    def write(self, obj):
        h = datetime.now(timezone.utc).strftime("%Y%m%dT%H")
        if h != self.hour:
            if self.f:
                self.f.close()
            self.hour, self.f = h, gzip.open(DATA / f"events-{h}.jsonl.gz", "at", encoding="utf-8")
        self.f.write(json.dumps(obj, separators=(",", ":")) + "\n")
        self.n += 1
        if time.time() - self.flushed > 30:  # keep the file readable if the process is killed
            self.f.flush()
            self.flushed = time.time()

    def close(self):
        if self.f:
            self.f.close()


async def record(hours):
    markets = json.loads((DATA / "markets.json").read_text(encoding="utf-8"))
    assets = [t for m in markets for t in m["tokens"]]
    end = time.time() + hours * 3600
    w, backoff, last_log = Writer(), 1, 0
    while time.time() < end:
        try:
            async with websockets.connect(WS_URL, ping_interval=None, max_size=2**24) as ws:
                await ws.send(json.dumps({"assets_ids": assets, "type": "market"}))
                backoff, last_ping = 1, time.time()
                while time.time() < end:
                    try:
                        msg = await asyncio.wait_for(ws.recv(), timeout=5)
                    except asyncio.TimeoutError:
                        msg = None
                    if time.time() - last_ping >= 10:
                        await ws.send("PING")
                        last_ping = time.time()
                    if not msg or msg == "PONG":
                        continue
                    rx = int(time.time() * 1000)
                    data = json.loads(msg)
                    for ev in data if isinstance(data, list) else [data]:
                        ev["_rx"] = rx
                        w.write(ev)
                    if time.time() - last_log > 300:
                        print(datetime.now(timezone.utc).isoformat(timespec="seconds"), "events", w.n, flush=True)
                        last_log = time.time()
        except Exception as e:  # noqa: BLE001 - reconnect on any network error
            print("ws error", type(e).__name__, e, flush=True)
            await asyncio.sleep(backoff)
            backoff = min(backoff * 2, 60)
    w.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("cmd", choices=["select", "record"])
    ap.add_argument("--n", type=int, default=10)
    ap.add_argument("--hours", type=float, default=6)
    a = ap.parse_args()
    if a.cmd == "select":
        select(a.n)
    else:
        DATA.mkdir(exist_ok=True)
        asyncio.run(record(a.hours))


if __name__ == "__main__":
    main()
