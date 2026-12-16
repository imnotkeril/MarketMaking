"""Binance USD-M perps deep-book recorder (F4-14). Public market data only, no keys, no orders.

Records `trade` and `depth@100ms` (diffs plus hourly REST snapshots of 1000 levels) with the
local receive time into hourly zstd files. Copy of the LAT-02 spot recorder
(research/latency/record) with the USD-M diff rule: each depth event carries `pu`, the `u` of
the previous event, so the chain is `pu == last u` (spot uses `U == last u + 1`).
See README.md for the file format.
"""

import asyncio
import json
import os
import shutil
import signal
import time
import urllib.error
import urllib.request
from collections import Counter
from pathlib import Path

import zstandard
from websockets.asyncio.client import connect
from websockets.exceptions import ConnectionClosed

DATA = Path(os.environ.get("DATA_DIR", "/data"))
SYMBOLS = os.environ.get("SYMBOLS", "solusdt,xrpusdt,dogeusdt,linkusdt,suiusdt").lower().split(",")
STREAMS = [f"{s}@{k}" for s in SYMBOLS for k in ("trade", "depth@100ms")]
# Since 2026-04 USD-M routes high-frequency streams (depth, trade) through /public.
WS_URL = "wss://fstream.binance.com/public/stream?streams=" + "/".join(STREAMS)
REST = "https://fapi.binance.com/fapi/v1"
SNAPSHOT_LEVELS = 1000  # the USD-M maximum, request weight 20

FLUSH_S = 5  # one zstd frame per file every FLUSH_S: the most a hard kill can lose
# Every hourly depth file gets its own snapshot; a shorter period is only for smoke tests.
SNAPSHOT_NS = int(float(os.environ.get("SNAPSHOT_S", 3600)) * 1e9)
ROTATE_S = float(os.environ.get("ROTATE_S", 23 * 3600))  # Binance drops a socket at 24 h
OVERLAP_S = 3
STALL_S = 30
MIN_FREE_GB = float(os.environ.get("MIN_FREE_GB", 25))
MAX_DATA_GB = float(os.environ.get("MAX_DATA_GB", 60))

RUN_ID = int(time.time())


def meta(event, **fields):
    """Events (connects, gaps, clock, disk) go to a plain text file, written at once."""
    now = time.time_ns()
    line = json.dumps({"r": now, "run": RUN_ID, "ev": event, **fields}, separators=(",", ":"))
    day = time.strftime("%Y%m%d", time.gmtime(now // 1_000_000_000))
    with open(DATA / f"meta-{day}.jsonl", "a", encoding="utf-8") as f:
        f.write(line + "\n")
    if event not in ("clock", "stats"):
        print(line, flush=True)


class Writer:
    def __init__(self):
        self.buffers = {}
        self.compressor = zstandard.ZstdCompressor(level=6, write_checksum=True)

    def add(self, symbol, kind, recv_ns, line):
        hour = time.strftime("%Y%m%d-%H", time.gmtime(recv_ns // 1_000_000_000))
        self.buffers.setdefault((symbol, kind, hour), []).append(line)

    def flush(self):
        for (symbol, kind, hour), lines in self.buffers.items():
            day = DATA / hour[:8]
            day.mkdir(exist_ok=True)
            # The run id keeps a restarted process from appending after a torn frame.
            path = day / f"{symbol}-{kind}-{hour}-{RUN_ID}.jsonl.zst"
            with open(path, "ab") as f:
                f.write(self.compressor.compress(("\n".join(lines) + "\n").encode()))
        self.buffers.clear()


def http_get(url):
    with urllib.request.urlopen(url, timeout=10) as resp:
        return resp.read().decode()


class Recorder:
    def __init__(self):
        self.writer = Writer()
        self.last = {}  # (symbol, kind) -> last id written
        self.counts = Counter()
        self.snapshot_hour = {}  # symbol -> hour that already has (or is fetching) a snapshot
        self.tasks = set()
        self.stop = asyncio.Event()
        self.disk_ok = True
        self.shutdown_notice = False

    # -- messages ---------------------------------------------------------

    def handle(self, recv_ns, mono_ns, raw):
        msg = json.loads(raw)
        data = msg.get("data", msg)
        if data.get("e") == "serverShutdown":
            meta("server_shutdown")
            self.shutdown_notice = True
            return
        stream = msg.get("stream")
        if stream is None:
            meta("unknown_message", raw=raw[:300])
            return
        symbol, channel = stream.split("@", 1)
        kind = "depth" if channel.startswith("depth") else channel
        key = (symbol, kind)
        last = self.last.get(key)
        new_id = data["t"] if kind == "trade" else data["u"]
        if last is not None and new_id <= last:
            self.counts["duplicate"] += 1  # seen on both sockets during a handover
            return
        if kind == "depth":
            # USD-M ids are not contiguous per symbol: the chain is pu == last u.
            first_id = data["pu"]
            if last is not None and first_id != last:
                meta("gap", symbol=symbol, kind=kind, last=last, pu=first_id, next=data["U"])
                self.snapshot_hour.pop(symbol, None)
        else:
            first_id = new_id
            if last is not None and first_id > last + 1:
                meta("gap", symbol=symbol, kind=kind, last=last, next=first_id, missing=first_id - last - 1)
        self.last[key] = new_id
        self.counts[f"{symbol}.{kind}"] += 1
        payload = raw[raw.index('"data":') + 7 : -1]
        self.writer.add(symbol, kind, recv_ns, f'{{"r":{recv_ns},"m":{mono_ns},"d":{payload}}}')
        if kind == "depth":
            hour = recv_ns // SNAPSHOT_NS
            if self.snapshot_hour.get(symbol) != hour:
                # Every hourly depth file carries its own snapshot, taken after its first diff.
                self.snapshot_hour[symbol] = hour
                self.spawn(self.snapshot(symbol, first_id))

    async def snapshot(self, symbol, first_pu):
        delay = 2
        while not self.stop.is_set():
            try:
                body = await asyncio.to_thread(
                    http_get, f"{REST}/depth?symbol={symbol.upper()}&limit={SNAPSHOT_LEVELS}"
                )
                recv_ns, mono_ns = time.time_ns(), time.monotonic_ns()
                update_id = json.loads(body)["lastUpdateId"]
                # Not older than the chain it starts: the file then rebuilds on its own.
                if update_id >= first_pu:
                    self.writer.add(symbol, "depth", recv_ns, f'{{"r":{recv_ns},"m":{mono_ns},"snap":{body}}}')
                    meta("snapshot", symbol=symbol, last_update_id=update_id)
                    return
                meta("snapshot_stale", symbol=symbol, last_update_id=update_id, first_pu=first_pu)
            except urllib.error.HTTPError as e:
                meta("snapshot_error", symbol=symbol, error=str(e))
                if e.code in (418, 429):
                    delay = max(delay, int(e.headers.get("Retry-After", 120)))
            except (OSError, ValueError, KeyError) as e:
                meta("snapshot_error", symbol=symbol, error=repr(e))
            await asyncio.sleep(delay)
            delay = min(delay * 2, 300)

    def feed(self, item):
        try:
            self.handle(*item)
        except (ValueError, KeyError, TypeError) as e:
            self.counts["bad_message"] += 1
            meta("bad_message", error=repr(e), raw=item[2][:300])

    # -- connection -------------------------------------------------------

    async def open_socket(self):
        ws = await connect(WS_URL, max_size=2**24, max_queue=4096, open_timeout=15, close_timeout=2)
        meta("connect", url=WS_URL)
        return ws

    @staticmethod
    async def receive(ws):
        raw = await asyncio.wait_for(ws.recv(), STALL_S)
        return time.time_ns(), time.monotonic_ns(), raw

    async def handover(self, old):
        """Planned reconnect with no gap: run both sockets, then drop the old one."""
        new = await self.open_socket()
        buffered = []

        async def pump():
            while True:
                buffered.append(await self.receive(new))

        pumping = asyncio.create_task(pump())
        try:
            end = time.monotonic() + OVERLAP_S
            while time.monotonic() < end:
                self.feed(await self.receive(old))
        except (ConnectionClosed, TimeoutError):
            meta("handover_old_lost")
        pumping.cancel()
        try:
            await pumping
        except asyncio.CancelledError:
            pass
        except (ConnectionClosed, TimeoutError, OSError) as e:
            meta("handover_new_lost", error=repr(e))
        # In the background: the close handshake takes up to 2 s, and messages of the
        # new socket left unread for that long would get a late receive time.
        self.spawn(old.close())
        for item in buffered:
            self.feed(item)
        meta("handover_done", buffered=len(buffered))
        return new

    async def session(self):
        ws = await self.open_socket()
        opened = time.monotonic()
        self.shutdown_notice = False
        try:
            while not self.stop.is_set() and self.disk_ok:
                self.feed(await self.receive(ws))
                if self.shutdown_notice or time.monotonic() - opened > ROTATE_S:
                    meta("handover", reason="server_shutdown" if self.shutdown_notice else "rotate")
                    ws = await self.handover(ws)
                    opened = time.monotonic()
                    self.shutdown_notice = False
        finally:
            await ws.close()

    async def stream_forever(self):
        delay = 1
        while not self.stop.is_set():
            if not self.disk_ok:
                await asyncio.sleep(5)
                continue
            started = time.monotonic()
            try:
                await self.session()
                meta("disconnect", reason="stopped by recorder")
            except (ConnectionClosed, TimeoutError, OSError) as e:
                lived = time.monotonic() - started
                delay = 1 if lived > 60 else min(delay * 2, 60)
                meta("disconnect", reason=repr(e), lived_s=round(lived), retry_s=delay)
                await asyncio.sleep(delay)
            except Exception as e:
                meta("error", where="session", error=repr(e))
                delay = min(delay * 2, 60)
                await asyncio.sleep(delay)

    # -- housekeeping -----------------------------------------------------

    async def flush_loop(self):
        while True:
            await asyncio.sleep(FLUSH_S)
            self.writer.flush()

    def check_disk(self):
        free = shutil.disk_usage(DATA).free / 1e9
        used = sum(p.stat().st_size for p in DATA.rglob("*.zst")) / 1e9
        if self.disk_ok and (free < MIN_FREE_GB or used > MAX_DATA_GB):
            self.disk_ok = False
            meta("disk_stop", free_gb=round(free, 1), data_gb=round(used, 2))
        elif not self.disk_ok and free > MIN_FREE_GB + 5 and used <= MAX_DATA_GB:
            self.disk_ok = True
            self.last.clear()
            self.snapshot_hour.clear()
            meta("disk_resume", free_gb=round(free, 1), data_gb=round(used, 2))
        return free, used

    async def clock_offset(self):
        """Exchange time minus container time, from the fastest of three REST round trips."""
        samples = []
        for _ in range(3):
            t0 = time.time_ns()
            body = await asyncio.to_thread(http_get, f"{REST}/time")
            t1 = time.time_ns()
            samples.append(((t1 - t0) / 1e6, json.loads(body)["serverTime"] - (t0 + t1) / 2e6))
        rtt, offset = min(samples)
        meta("clock", exchange_minus_local_ms=round(offset, 1), rtt_ms=round(rtt, 1))

    async def minute_loop(self):
        while True:
            try:
                free, used = self.check_disk()
                meta("stats", free_gb=round(free, 1), data_gb=round(used, 3), counts=dict(self.counts))
                self.counts.clear()
                await self.clock_offset()
            except (OSError, ValueError, KeyError) as e:
                meta("error", where="minute", error=repr(e))
            await asyncio.sleep(60)

    def spawn(self, coro):
        task = asyncio.create_task(coro)
        self.tasks.add(task)
        task.add_done_callback(self.tasks.discard)
        return task

    async def run(self):
        loop = asyncio.get_running_loop()
        for sig in (signal.SIGINT, signal.SIGTERM):
            loop.add_signal_handler(sig, self.stop.set)
        meta("start", symbols=SYMBOLS, min_free_gb=MIN_FREE_GB, max_data_gb=MAX_DATA_GB, snapshot_s=SNAPSHOT_NS / 1e9)
        self.check_disk()
        workers = [self.spawn(c) for c in (self.stream_forever(), self.flush_loop(), self.minute_loop())]
        stopping = asyncio.create_task(self.stop.wait())
        done, _ = await asyncio.wait([stopping, *workers], return_when=asyncio.FIRST_COMPLETED)
        for task in list(self.tasks):
            task.cancel()
        self.writer.flush()
        meta("stop")
        for task in done - {stopping}:
            task.result()  # a dead worker is a crash: exit non-zero so Docker restarts us


if __name__ == "__main__":
    DATA.mkdir(parents=True, exist_ok=True)
    asyncio.run(Recorder().run())
