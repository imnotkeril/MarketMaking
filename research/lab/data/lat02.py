"""LAT-02 spot recorder files (BTCUSDT, ETHUSDT on Binance spot): reader and depth rebuild (F4-01).

Format (research/latency/record/README.md): `YYYYMMDD/<symbol>-<bookTicker|trade|depth>-<YYYYMMDD-HH>-<run>.jsonl.zst`,
UTC hour of receipt, a chain of zstd frames (a torn tail after a kill is skipped). Line `{"r": receive ns, "m": monotonic
ns, "d": payload}`; a REST snapshot line has `"snap"` instead of `"d"`. Every hourly depth file carries its own snapshot,
taken after its first diff, so an hour rebuilds on its own: apply the snapshot, then every diff with `u > lastUpdateId`,
including the diffs written before it. Exchange times `E` / `T` are microseconds; `bookTicker` has only the update id.

Data folder: `LAT02_DATA` if set, else `research/latency/record/data` of the main checkout (the recorder writes there).
"""
import json
import os
from collections import deque
from pathlib import Path

import zstandard

from .db import REPO, main_checkout

KINDS = ("bookTicker", "trade", "depth")


def data_dir():
    env = os.environ.get("LAT02_DATA")
    if env:
        return Path(env)
    for root in (REPO, main_checkout()):
        p = root / "research" / "latency" / "record" / "data"
        if p.exists():
            return p
    return REPO / "research" / "latency" / "record" / "data"


def files(symbol, kind, hour, root=None):
    """Files of one symbol, kind and UTC hour (`YYYYMMDD-HH`), in run order."""
    root = root or data_dir()
    return sorted((root / hour[:8]).glob(f"{symbol.lower()}-{kind}-{hour}-*.jsonl.zst"))


def hours(symbol, kind="depth", root=None):
    root = root or data_dir()
    return sorted({p.name.split("-", 2)[2][:11] for p in root.glob(f"2*/{symbol.lower()}-{kind}-*.jsonl.zst")})


def read_lines(path, torn=None):
    """Lines of every complete zstd frame of a file; a torn tail is skipped (and counted in `torn`, a list)."""
    raw = path.read_bytes()
    dctx = zstandard.ZstdDecompressor()
    while raw:
        frame = dctx.decompressobj()
        try:
            out = frame.decompress(raw)
        except zstandard.ZstdError:
            out, frame = None, None
        if frame is None or not frame.eof:
            if torn is not None:
                torn.append(path.name)
            return
        yield from out.decode().splitlines()
        raw = frame.unused_data


def records(symbol, kind, hour, root=None, torn=None):
    """Parsed lines of one hour, in file order: dicts with `r` (receive ns) and `d` (payload) or `snap`."""
    for path in files(symbol, kind, hour, root):
        for line in read_lines(path, torn):
            yield json.loads(line)


class DepthBook:
    """Local order book from a REST snapshot and `depth@100ms` diffs (Binance's local-book rule).

    Diffs seen before the snapshot are kept (up to `keep`) and replayed onto it. A diff whose first id skips past the
    book's last id breaks the book until the next snapshot (`sides is None`).
    """

    def __init__(self, keep=3000):
        self.sides = None  # [bids, asks] as {price: size}
        self.update_id = 0
        self.recent = deque(maxlen=keep)

    def snapshot(self, snap):
        self.sides = [{float(p): float(q) for p, q in snap["bids"]}, {float(p): float(q) for p, q in snap["asks"]}]
        self.update_id = snap["lastUpdateId"]
        for d in list(self.recent):
            self._apply(d)

    def apply(self, d):
        """Applies one diff; True if the book is valid and now at this diff's last id."""
        self.recent.append(d)
        return self._apply(d)

    def _apply(self, d):
        if self.sides is None or d["u"] <= self.update_id:
            return False
        if d["U"] > self.update_id + 1:
            self.sides = None
            return False
        for side, key in zip(self.sides, ("b", "a")):
            for price, size in d[key]:
                p, q = float(price), float(size)
                if q == 0.0:
                    side.pop(p, None)
                else:
                    side[p] = q
        self.update_id = d["u"]
        return True

    def top(self):
        bids, asks = self.sides
        return max(bids), min(asks)

    def levels(self, n):
        """Best `n` levels per side: ([(px, size)] bids descending, [(px, size)] asks ascending)."""
        bids, asks = self.sides
        b = sorted(bids.items(), reverse=True)[:n]
        a = sorted(asks.items())[:n]
        return b, a


def rebuilt_tops(symbol, hour, root=None, torn=None):
    """(update id, receive ns, best bid, best ask) after every diff of the hour once the book is valid."""
    book = DepthBook()
    for rec in records(symbol, "depth", hour, root, torn):
        if "snap" in rec:
            book.snapshot(rec["snap"])
            continue
        d = rec["d"]
        if book.apply(d):
            b, a = book.top()
            yield d["u"], rec["r"], b, a


def book_tickers(symbol, hour, root=None, torn=None):
    """{update id: (best bid, best ask)} of the hour's `bookTicker` messages."""
    out = {}
    for rec in records(symbol, "bookTicker", hour, root, torn):
        d = rec["d"]
        out[d["u"]] = (float(d["b"]), float(d["a"]))
    return out


def compare_hour(symbol, hour, root=None):
    """Rebuilt top of book vs `bookTicker` at the same update id: (matched, mismatched, rebuilt diffs, torn files)."""
    torn = []
    tickers = book_tickers(symbol, hour, root, torn)
    matched = mismatched = n = 0
    for u, _, b, a in rebuilt_tops(symbol, hour, root, torn):
        n += 1
        top = tickers.get(u)
        if top is not None:
            if top == (b, a):
                matched += 1
            else:
                mismatched += 1
    return matched, mismatched, n, torn


def trades(symbol, hour, root=None, torn=None):
    """Prints of one hour: (trade id, exchange time us, receive ns, price, qty, buyer is maker)."""
    for rec in records(symbol, "trade", hour, root, torn):
        d = rec["d"]
        yield d["t"], d["T"], rec["r"], float(d["p"]), float(d["q"]), d["m"]


def meta(root=None):
    """Recorder events (start / stop, connect / disconnect, gap, snapshot, clock, stats) of every meta file."""
    root = root or data_dir()
    out = []
    for path in sorted(root.glob("meta-*.jsonl")):
        for line in path.read_text(encoding="utf-8").splitlines():
            try:
                out.append(json.loads(line))
            except ValueError:
                pass
    return out
