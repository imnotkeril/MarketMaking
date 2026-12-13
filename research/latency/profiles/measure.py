"""Latency probe for the paper latency profiles (LAT-04).

Public endpoints only: no keys, no orders. One process per venue so that a busy feed cannot delay another one.

    python measure.py [--minutes 10] [--out measured.json]

Reported separately:
  one_way     feed message age: local receive time (NTP corrected) minus the exchange's own timestamp
  round_trip  request -> response on an open connection (monotonic clock, no clock correction needed)
Needs `websockets`, `aiohttp`. Windows or Linux.
"""

import argparse
import asyncio
import bisect
import ctypes
import http.client as http_client
import json
import multiprocessing
import socket
import statistics
import struct
import sys
import time
from datetime import datetime, timezone

import aiohttp
import websockets

NTP_HOST = "time.cloudflare.com"
SKIP_S = 15.0  # subscribe snapshots and warm-up
RTT_N = 600  # spread over the whole run
REST_N = 150
REST_MIN_GAP_S = 1.1  # Kraken public limit is about 1 request per second

if sys.platform == "win32":
    class _FileTime(ctypes.Structure):
        _fields_ = [("low", ctypes.c_uint32), ("high", ctypes.c_uint32)]

    _precise = ctypes.windll.kernel32.GetSystemTimePreciseAsFileTime

    def now() -> float:
        """Unix seconds; time.time() only has 15.6 ms steps on Windows before Python 3.13."""
        ft = _FileTime()
        _precise(ctypes.byref(ft))
        return ((ft.high << 32) | ft.low) / 1e7 - 11_644_473_600
else:
    now = time.time


def ntp_offset() -> tuple[float, float]:
    """(local time in s, server - local in ms), best of 5 SNTP exchanges."""
    best = None
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        s.settimeout(2)
        for _ in range(5):
            try:
                t0 = now()
                s.sendto(b"\x23" + 47 * b"\0", (NTP_HOST, 123))
                data = s.recv(48)
                t3 = now()
            except OSError:
                continue
            t1, t2 = (
                sec - 2_208_988_800 + frac / 2**32
                for sec, frac in (struct.unpack("!II", data[i : i + 8]) for i in (32, 40))
            )
            sample = ((t3 - t0) - (t2 - t1), ((t1 - t0) + (t2 - t3)) / 2)
            best = sample if best is None or sample < best else best
    if best is None:
        raise RuntimeError("no NTP answer")
    return now(), best[1] * 1000


def offset_at(t: float, offsets: list[tuple[float, float]]) -> float:
    """Linear between NTP samples: the PC clock drifts by about 1 ms a minute, as much as a Binance leg in 5 minutes."""
    i = bisect.bisect(offsets, (t,))
    if i in (0, len(offsets)):
        return offsets[min(i, len(offsets) - 1)][1]
    (t0, o0), (t1, o1) = offsets[i - 1], offsets[i]
    return o0 + (o1 - o0) * (t - t0) / (t1 - t0)


def iso(text: str) -> float:
    head, _, frac = text.rstrip("Z").partition(".")
    base = datetime.strptime(head, "%Y-%m-%dT%H:%M:%S").replace(tzinfo=timezone.utc).timestamp()
    return base + (float("0." + frac) if frac else 0.0)


def stats(samples: list[float]) -> dict:
    if not samples:
        return {"n": 0}
    s = sorted(samples)
    pick = lambda q: round(s[min(len(s) - 1, int(q * len(s)))], 2)
    return {"n": len(s), "min": round(s[0], 2), "p50": pick(0.5), "p90": pick(0.9), "p99": pick(0.99),
            "max": round(s[-1], 2), "stdev": round(statistics.pstdev(s), 2)}


class Ages:
    """(local receive time, receive - exchange time in ms); the clock offset at that time is added at the end."""

    def __init__(self, start: float):
        self.start, self.data = start, {}

    def add(self, key: str, received: float, exchange_s: float) -> None:
        if time.monotonic() - self.start >= SKIP_S:
            self.data.setdefault(key, []).append((received, (received - exchange_s) * 1000))


async def feed(url: str, subs: list[dict], handle, seconds: float) -> int:
    """Reads the feed for `seconds`; returns the number of reconnects."""
    end, reconnects = time.monotonic() + seconds, 0
    while time.monotonic() < end:
        try:
            async with websockets.connect(url, max_size=None, compression=None) as ws:
                for sub in subs:
                    await ws.send(json.dumps(sub))
                while (left := end - time.monotonic()) > 0:
                    raw = await asyncio.wait_for(ws.recv(), min(left, 30))
                    received = now()
                    handle(json.loads(raw), received)
        except asyncio.TimeoutError:
            pass
        except (OSError, websockets.WebSocketException):
            reconnects += 1
            await asyncio.sleep(1)
    return reconnects


async def ws_rtt(seconds: float, url: str, make, is_reply) -> list[float]:
    """Round trip of an application ping (`make` set) or a WebSocket protocol ping (`make` None)."""
    out = []
    async with websockets.connect(url, compression=None) as ws:
        for i in range(RTT_N):
            t0 = time.perf_counter()
            if make is None:
                await (await ws.ping())
            else:
                await ws.send(json.dumps(make(i)))
                while not is_reply(json.loads(await asyncio.wait_for(ws.recv(), 10)), i):
                    pass
            out.append((time.perf_counter() - t0) * 1000)
            await asyncio.sleep(seconds / RTT_N)
    return out


async def rest_rtt(seconds: float, url: str) -> tuple[list[float], dict]:
    out, headers = [], {}
    # the threaded resolver: aiodns cannot reach the DNS servers on Windows
    connector = aiohttp.TCPConnector(resolver=aiohttp.ThreadedResolver())
    async with aiohttp.ClientSession(connector=connector, headers={"User-Agent": "latency-probe"}) as http:
        for i in range(REST_N + 1):
            t0 = time.perf_counter()
            async with http.get(url) as resp:
                await resp.read()
                resp.raise_for_status()
                headers = {k: resp.headers[k] for k in ("cf-cache-status", "x-cache") if k in resp.headers}
            if i:  # the first request pays DNS and TLS
                out.append((time.perf_counter() - t0) * 1000)
            await asyncio.sleep(max(REST_MIN_GAP_S, seconds / REST_N))
    return out, headers


async def loop_lag(seconds: float) -> list[float]:
    """Oversleep of a 100 ms timer: how much this process itself delays a receive."""
    out, end = [], time.monotonic() + seconds
    while time.monotonic() < end:
        t0 = time.perf_counter()
        await asyncio.sleep(0.1)
        out.append(max(0.0, (time.perf_counter() - t0 - 0.1) * 1000))
    return out


def binance(ages: Ages, seconds: float):
    def handle(m, t):
        d = m.get("data", {})
        if "E" in d:
            ages.add("trade" if d.get("e") == "trade" else "depth_100ms", t, d["E"] / 1000)

    streams = "/".join(f"{s}@{k}" for s in ("btcusdt", "ethusdt") for k in ("trade", "depth@100ms"))
    return (
        f"wss://stream.binance.com:9443/stream?streams={streams}", [], handle,
        {"ws_api_ping": ws_rtt(seconds, "wss://ws-api.binance.com:443/ws-api/v3",
                               lambda i: {"id": i, "method": "ping"}, lambda m, i: m.get("id") == i)},
        {"rest_time": rest_rtt(seconds, "https://api.binance.com/api/v3/time")},
    )


def coinbase(ages: Ages, seconds: float):
    def handle(m, t):
        if m.get("channel") == "l2_data":
            for e in m["events"]:
                if e["type"] == "update" and e["updates"]:
                    ages.add("level2", t, iso(e["updates"][-1]["event_time"]))
        elif m.get("channel") == "market_trades":
            for e in m["events"]:
                if e["type"] == "update":
                    for trade in e["trades"]:
                        ages.add("trade", t, iso(trade["time"]))

    subs = [{"type": "subscribe", "channel": c, "product_ids": ["BTC-USD", "ETH-USD"]}
            for c in ("level2", "market_trades", "heartbeats")]
    url = "wss://advanced-trade-ws.coinbase.com"
    return (
        url, subs, handle,
        {"ws_protocol_ping_edge": ws_rtt(seconds, url, None, None)},
        {"rest_time": rest_rtt(seconds, "https://api.coinbase.com/api/v3/brokerage/time")},
    )


def kraken(ages: Ages, seconds: float):
    def handle(m, t):
        if m.get("type") != "update":
            return
        for d in m.get("data", []):
            if "timestamp" in d:
                ages.add("trade" if m["channel"] == "trade" else "book", t, iso(d["timestamp"]))

    symbols = ["BTC/USD", "ETH/USD", "BTC/USDC", "ETH/USDC"]
    subs = [{"method": "subscribe", "params": {"channel": "book", "symbol": symbols, "depth": 25}},
            {"method": "subscribe", "params": {"channel": "trade", "symbol": symbols, "snapshot": False}}]
    url = "wss://ws.kraken.com/v2"
    return (
        url, subs, handle,
        {"ws_ping": ws_rtt(seconds, url, lambda i: {"method": "ping", "req_id": i + 1},
                           lambda m, i: m.get("method") == "pong" and m.get("req_id") == i + 1)},
        {"rest_time": rest_rtt(seconds, "https://api.kraken.com/0/public/Time")},
    )


async def probe(venue: str, seconds: float) -> dict:
    ages = Ages(time.monotonic())
    make = {"binance": binance, "coinbase": coinbase, "kraken": kraken}[venue]
    url, subs, handle, ws_probes, rest_probes = make(ages, seconds)
    names = [*ws_probes, *rest_probes]
    results = await asyncio.gather(feed(url, subs, handle, seconds), loop_lag(seconds),
                                   *ws_probes.values(), *rest_probes.values())
    round_trip, headers = {}, {}
    for name, res in zip(names, results[2:]):
        if isinstance(res, tuple):
            res, headers[name] = res
        round_trip[name] = stats(res)
    return {"raw_ages": ages.data, "round_trip": round_trip, "rest_headers": headers,
            "reconnects": results[0], "loop_lag_ms": stats(results[1])}


def run_venue(args: tuple[str, float]) -> tuple[str, dict]:
    venue, seconds = args
    return venue, asyncio.run(probe(venue, seconds))


def binance_offset() -> float:
    """serverTime - local in ms (midpoint of the fastest of 20 requests): a second opinion on NTP."""
    best = None
    http = http_client.HTTPSConnection("api.binance.com", timeout=10)
    http.connect()  # one open connection: a TLS handshake inside a sample would skew its midpoint
    for _ in range(20):
        t0 = now()
        http.request("GET", "/api/v3/time")
        server = json.load(http.getresponse())["serverTime"] + 0.5  # whole ms, rounded down
        t1 = now()
        sample = (t1 - t0, server - (t0 + t1) * 500)
        best = sample if best is None or sample < best else best
    http.close()
    return best[1]


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--minutes", type=float, default=10)
    ap.add_argument("--out", default="measured.json")
    opt = ap.parse_args()
    seconds = opt.minutes * 60

    started = datetime.now(timezone.utc).isoformat(timespec="seconds")
    offsets = [ntp_offset()]
    binance_before = binance_offset()
    with multiprocessing.Pool(3) as pool:
        job = pool.map_async(run_venue, [(v, seconds) for v in ("binance", "coinbase", "kraken")])
        while not job.ready():
            job.wait(20)
            offsets.append(ntp_offset())
        venues = dict(job.get())
    binance_after = binance_offset()

    for v in venues.values():
        v["one_way"] = {k: stats([age + offset_at(t, offsets) for t, age in rows]) for k, rows in v.pop("raw_ages").items()}
    ms = [o for _, o in offsets]
    report = {
        "started_utc": started,
        "minutes": opt.minutes,
        "clock": {
            "ntp_server": NTP_HOST,
            "ntp_offset_ms": {"n": len(ms), "first": round(ms[0], 2), "last": round(ms[-1], 2),
                              "min": round(min(ms), 2), "max": round(max(ms), 2)},
            "binance_server_minus_local_ms": [round(binance_before, 1), round(binance_after, 1)],
        },
        "venues": venues,
    }
    with open(opt.out, "w", encoding="utf-8", newline="\n") as f:
        json.dump(report, f, indent=1)
        f.write("\n")
    print(json.dumps(report, indent=1))


if __name__ == "__main__":
    main()
