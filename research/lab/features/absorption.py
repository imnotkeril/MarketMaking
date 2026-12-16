"""Absorption (F4-10, D7 / H03): large aggressive volume in one footprint cell at the end of a wick, price held,
the passive side refilled.

Per complete bar (``footprint.footprint_bars``), a cell is an absorption when:
- size: ``cell.volume >= cluster_share x bar.volume`` and, when ``k_avg`` is given, ``>= k_avg x`` the bar's average
  non-empty cell volume (the task's "k x average");
- one-sided: ``|imbalance| >= imbalance_min`` with ``imbalance = (ask - bid) / volume``; sell aggressors (bid side)
  at a lower wick, buy aggressors at an upper wick;
- location: the cell holds the bar's low (high) or is the cell next to it, and the body is outside it: its top ``cell + step`` at or below
  ``min(open, close)`` (its bottom above ``max(open, close)``);
- held: after the cell's last print no print of the bar is beyond the cell's outer edge;
- active bar: ``bar.volume >= activity_x x`` the average volume of the previous ``activity_bars`` slots;
- refilled (only with ``book_size``): the passive size at the cell price at the bar end is ``>= refill_share x`` the
  size just before the cell's first print. ``book_size(t_ms, price, bid)`` must be as-of (data <= t_ms). Without a
  book the field is None (1 s top-20 books cannot see a refill, H03 rule 4).
Side = against the aggressors: +1 (long) for sellers absorbed at a low, -1 (short) for buyers absorbed at a high.
At most one absorption per bar: the qualifying cell with the most volume.

Rust: no absorption indicator; the closest is ``iceberg.rs`` (traded >= mult x shown at one price and the level still
stands), which needs order-book events per price. Here the refill is the optional book check above; "traded more than
shown" is not required.
"""
from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass

import numpy as np

from ._common import Prints
from .footprint import Bar, avg_prev_volume, footprint_bars, per_row


@dataclass(frozen=True)
class Absorption:
    bar: int
    side: int
    cell: float
    volume: float
    imbalance: float
    bar_volume: float
    refilled: bool | None
    known_ms: int


def _held(p: Prints, bar: Bar, cell_px: float, low_wick: bool) -> bool:
    c = bar.cells[cell_px]
    rows = slice(c.last_row + 1, bar.last_row + 1)
    if low_wick:
        return bool((p.px[rows] >= cell_px).all())
    return bool((p.px[rows] < cell_px + bar.step).all())


def absorptions(p: Prints, bars: list[Bar], *, cluster_share: float = 0.10, k_avg: float | None = None,
                imbalance_min: float = 0.6, activity_bars: int = 12, activity_x: float = 1.0,
                book_size: Callable[[int, float, bool], float] | None = None,
                refill_share: float = 0.5) -> list[Absorption]:
    out: list[Absorption] = []
    for i, bar in enumerate(bars):
        bv = bar.volume
        avg = avg_prev_volume(bars, i, activity_bars)
        if not (avg == avg) or bv < activity_x * avg or bv <= 0:
            continue
        lo_b, hi_b = bar.bucket(bar.low), bar.bucket(bar.high)
        body_lo, body_hi = min(bar.open, bar.close), max(bar.open, bar.close)
        avg_cell = bv / len(bar.cells)
        best: Absorption | None = None
        for px, c in bar.cells.items():
            if c.volume < cluster_share * bv or (k_avg is not None and c.volume < k_avg * avg_cell):
                continue
            if abs(c.imbalance) < imbalance_min:
                continue
            near_low = abs(px - lo_b) < bar.step * 1.5 and px + bar.step <= body_lo * (1 + 1e-12)
            near_high = abs(px - hi_b) < bar.step * 1.5 and px > body_hi
            if near_low and c.imbalance < 0:
                low_wick = True
            elif near_high and c.imbalance > 0:
                low_wick = False
            else:
                continue
            if not _held(p, bar, px, low_wick):
                continue
            refilled = None
            if book_size is not None:
                before = book_size(int(p.ts[c.first_row]) - 1, px, low_wick)
                after = book_size(bar.end_ms, px, low_wick)
                refilled = before > 0 and after >= refill_share * before
            a = Absorption(i, 1 if low_wick else -1, px, c.volume, c.imbalance, bv, refilled, bar.end_ms)
            if best is None or a.volume > best.volume:
                best = a
        if best is not None:
            out.append(best)
    return out


def absorption_series(p: Prints, *, bar_ms: int = 300_000, bucket_bps: float = 2.0, **kw) -> np.ndarray:
    """Per print row: side of the latest complete bar's absorption (0 none), known from the print that closed it."""
    bars = footprint_bars(p, bar_ms=bar_ms, bucket_bps=bucket_bps)
    side = {a.bar: float(a.side) for a in absorptions(p, bars, **kw)}
    return per_row(bars, [side.get(i, 0.0) for i in range(len(bars))], len(p))
