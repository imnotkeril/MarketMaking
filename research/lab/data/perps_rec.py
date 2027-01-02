"""Binance USD-M perps deep-book recorder files (F4-14, `mm-record-perps`): reader and book rebuild for F4-18.

Same file layout as LAT-02 (`lab.data.lat02`: hourly `jsonl.zst` chains, `r` receive ns, snapshot lines) with three
differences, all from research/lab/record/README.md:
- the book rule is the USD-M one: update ids are not contiguous; every diff has `pu` (the `u` of the previous diff). After a
  REST snapshot with `lastUpdateId` L the first applied diff needs `pu <= L`, every later one `pu == last u`. A break means
  lost updates: the book is invalid until the next snapshot (`sides is None`);
- exchange times `E` / `T` are milliseconds;
- snapshots hold 1000 levels a side.

Data folder: `PERPS_DATA` if set, else `D:/mm-record-perps/data` (the recorder's default).
"""
import os
from collections import deque
from pathlib import Path

from . import lat02

SYMBOLS = ("SOLUSDT", "XRPUSDT", "DOGEUSDT", "LINKUSDT", "SUIUSDT")
DEFAULT_ROOT = Path("D:/mm-record-perps/data")


def data_dir():
    env = os.environ.get("PERPS_DATA")
    return Path(env) if env else DEFAULT_ROOT


def hours(symbol, kind="depth", root=None):
    return lat02.hours(symbol, kind, root or data_dir())


def records(symbol, kind, hour, root=None, torn=None):
    return lat02.records(symbol, kind, hour, root or data_dir(), torn)


def trades(symbol, hour, root=None, torn=None):
    """Prints of one hour: (trade id, exchange time in MICROseconds, receive ns, price, qty, buyer is maker).

    The exchange time is converted from the recorder's milliseconds so the tape has the same unit as the spot loader."""
    for rec in records(symbol, "trade", hour, root, torn):
        d = rec["d"]
        yield d["t"], int(d["T"]) * 1000, rec["r"], float(d["p"]), float(d["q"]), d["m"]


class PerpsDepthBook:
    """Local USD-M book from a REST snapshot and `depth@100ms` diffs.

    Diffs seen before the snapshot are kept (up to `keep`) and replayed onto it: the recorder writes the hour's snapshot
    after its first diffs. Same interface as `lat02.DepthBook` (`snapshot`, `apply` -> bool, `sides`, `update_id`).
    """

    def __init__(self, keep=3000):
        self.sides = None
        self.update_id = 0
        self.chained = False
        self.recent = deque(maxlen=keep)

    def snapshot(self, snap):
        self.sides = [{float(p): float(q) for p, q in snap["bids"]}, {float(p): float(q) for p, q in snap["asks"]}]
        self.update_id = snap["lastUpdateId"]
        self.chained = False
        for d in list(self.recent):
            self._apply(d)

    def apply(self, d):
        """Applies one diff; True if the book is valid and now at this diff's last id."""
        self.recent.append(d)
        return self._apply(d)

    def _apply(self, d):
        if self.sides is None or d["u"] <= self.update_id:
            return False
        linked = d["pu"] == self.update_id if self.chained else d["pu"] <= self.update_id
        if not linked:
            self.sides = None  # lost updates: wait for the next snapshot
            self.chained = False
            return False
        for side, key in zip(self.sides, ("b", "a")):
            for price, size in d[key]:
                p, q = float(price), float(size)
                if q == 0.0:
                    side.pop(p, None)
                else:
                    side[p] = q
        self.update_id = d["u"]
        self.chained = True
        return True

    def top(self):
        bids, asks = self.sides
        return max(bids), min(asks)


def coverage(symbols=SYMBOLS, root=None):
    """{UTC day 'YYYYMMDD': {symbol: hours with BOTH a depth and a trade file}} of what the recorder has on disk."""
    out = {}
    for s in symbols:
        d, t = set(hours(s, "depth", root)), set(hours(s, "trade", root))
        for h in sorted(d & t):
            out.setdefault(h[:8], {}).setdefault(s, set()).add(h)
    return out
