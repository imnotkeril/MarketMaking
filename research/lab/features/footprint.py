"""Footprint time bars from prints (F4-10), the input of absorption and false breakout.

Same as Rust ``platform/indicators/footprint.rs`` (``BarSpec::Time``): bars aligned to the epoch (``ts // bar_ms``),
per price bucket the sell-aggressor volume (``bid``) and buy-aggressor volume (``ask``), ``delta = ask - bid``, POC =
the bucket with the most volume, the lowest price on a tie (Rust ``value_area``). Buckets are ``floor(px / step) x
step``.

Differences from Rust:
- ``bucket_bps``: the step may be given in bps of the bar's open price (H03 / H04 use 2 bps) instead of a fixed price
  step, so BTC and alts get comparable cells; Rust has a fixed step only.
- A bar is *complete* only once a print at or after its end arrives (``known_row``) or ``end_ms`` is passed; Rust
  publishes the forming bar too. Features read complete bars only (no look-ahead into a forming bar).
- Each cell also keeps the row of its first and last print (for "price held" in absorption). Tick and range bars,
  diagonal imbalances, stacked runs and the value area are not ported (no F4 hypothesis uses them).
"""
from __future__ import annotations

from dataclasses import dataclass, field
from decimal import Decimal

import numpy as np

from ._common import Prints, bucket


@dataclass
class Cell:
    bid: float = 0.0
    ask: float = 0.0
    first_row: int = -1
    last_row: int = -1

    @property
    def volume(self) -> float:
        return self.bid + self.ask

    @property
    def delta(self) -> float:
        return self.ask - self.bid

    @property
    def imbalance(self) -> float:
        """(ask - bid) / volume in [-1, 1]; 0 for an empty cell."""
        v = self.volume
        return self.delta / v if v > 0 else 0.0


@dataclass
class Bar:
    open_ms: int
    end_ms: int
    step: float
    open: float
    high: float
    low: float
    close: float
    first_row: int
    last_row: int
    cells: dict[float, Cell] = field(default_factory=dict)
    known_row: int | None = None  # first print row at or after end_ms (None: complete only by end_ms)

    @property
    def volume(self) -> float:
        return sum(c.volume for c in self.cells.values())

    @property
    def delta(self) -> float:
        return sum(c.delta for c in self.cells.values())

    def bucket(self, price: float) -> float:
        return bucket(price, self.step)

    @property
    def poc(self) -> float:
        best = max(round(c.volume, 9) for c in self.cells.values())  # a tie is a tie in exact arithmetic
        return min(p for p, c in self.cells.items() if round(c.volume, 9) == best)


def footprint_bars(p: Prints, *, bar_ms: int, step: float | None = None, bucket_bps: float | None = None,
                   end_ms: int | None = None) -> list[Bar]:
    """Complete footprint bars of ``p``. Give exactly one of ``step`` (price) or ``bucket_bps`` (of the bar open).
    The last bar is kept only when a later print closes it or ``end_ms >= its end``."""
    if (step is None) == (bucket_bps is None):
        raise ValueError("give exactly one of step or bucket_bps")
    bars: list[Bar] = []
    cur: Bar | None = None
    for i in range(len(p)):
        t, px, q, b = int(p.ts[i]), float(p.px[i]), float(p.qty[i]), bool(p.buy[i])
        o = (t // bar_ms) * bar_ms
        if cur is not None and o != cur.open_ms:
            cur.known_row = i
            bars.append(cur)
            cur = None
        if cur is None:
            st = step if step is not None else float(Decimal(repr(px)) * Decimal(repr(float(bucket_bps))) / 10000)  # exact, as Rust
            cur = Bar(o, o + bar_ms, st, px, px, px, px, i, i)
        cur.high, cur.low, cur.close, cur.last_row = max(cur.high, px), min(cur.low, px), px, i
        c = cur.cells.setdefault(cur.bucket(px), Cell())
        if b:
            c.ask += q
        else:
            c.bid += q
        if c.first_row < 0:
            c.first_row = i
        c.last_row = i
    if cur is not None and end_ms is not None and end_ms >= cur.end_ms:
        bars.append(cur)
    return bars


def avg_prev_volume(bars: list[Bar], i: int, n: int) -> float:
    """Average volume of the ``n`` bar slots before bar ``i`` (a slot without prints counts 0); NaN when the bar list
    does not reach back ``n`` slots."""
    bar_ms = bars[i].end_ms - bars[i].open_ms
    start = bars[i].open_ms - n * bar_ms
    if not bars or bars[0].open_ms > start:
        return float("nan")
    vol = 0.0
    for j in range(i - 1, -1, -1):
        if bars[j].open_ms < start:
            break
        vol += bars[j].volume
    return vol / n


def known_ms(bar: Bar) -> int:
    """Earliest time a decision on ``bar`` can be taken: its end (a print at or after it closes it)."""
    return bar.end_ms


def per_row(bars: list[Bar], values: list[float], n_rows: int) -> np.ndarray:
    """Spread one value per complete bar onto print rows: row r holds the value of the latest bar whose
    ``known_row <= r`` (NaN before). Bars complete only by ``end_ms`` do not appear (no print closed them)."""
    out = np.full(n_rows, np.nan)
    for bar, v in zip(bars, values):
        if bar.known_row is not None:
            out[bar.known_row:] = v
    return out
