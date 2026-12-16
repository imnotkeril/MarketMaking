"""False breakout / stab ("закол", F4-10, D4 / H04): a bar stabs beyond a level on above-average volume with its
volume cluster beyond the level, and closes back inside.

For a complete footprint bar i and a level known at the bar's *open* (``levels_at(bar.open_ms)``, e.g.
``levels.TimedLevels.at_ms``: the level existed before the stab), resistance R:
- stab: ``bar.high >= R x (1 + stab_min_bps / 1e4)``;
- close back inside: ``bar.close < R``;
- volume: ``bar.volume >= volume_x x`` the average of the previous ``volume_bars`` slots (``footprint.avg_prev_volume``);
- cluster beyond: the POC cell's middle ``poc + step / 2`` is above R.
Support mirrored. Side = against the stab: -1 (short) above a resistance, +1 (long) below a support. When several
levels qualify on one side, the outermost one (highest resistance / lowest support) is reported; one event per side
per bar.

Rust: no level or false-breakout indicator; POC follows ``footprint.rs`` (see ``footprint``).
"""
from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass

import numpy as np

from ._common import Prints
from .footprint import Bar, avg_prev_volume, footprint_bars, per_row
from .levels import Level


@dataclass(frozen=True)
class FalseBreakout:
    bar: int
    side: int
    level: float
    touches: int
    extreme: float
    stab_bps: float
    poc: float
    volume_ratio: float
    known_ms: int


def false_breakouts(bars: list[Bar], levels_at: Callable[[int], list[Level]], *, stab_min_bps: float = 5.0,
                    volume_bars: int = 12, volume_x: float = 1.5) -> list[FalseBreakout]:
    out: list[FalseBreakout] = []
    for i, bar in enumerate(bars):
        avg = avg_prev_volume(bars, i, volume_bars)
        if not (avg == avg) or avg <= 0:
            continue
        ratio = bar.volume / avg
        if ratio < volume_x:
            continue
        poc_mid = bar.poc + bar.step / 2
        lv = levels_at(bar.open_ms)
        res = [x for x in lv if x.resistance and bar.high >= x.price * (1 + stab_min_bps / 1e4)
               and bar.close < x.price and poc_mid > x.price]
        sup = [x for x in lv if not x.resistance and bar.low <= x.price * (1 - stab_min_bps / 1e4)
               and bar.close > x.price and poc_mid < x.price]
        if res:
            r = max(res, key=lambda x: x.price)
            out.append(FalseBreakout(i, -1, r.price, r.touches, bar.high, (bar.high / r.price - 1) * 1e4, bar.poc,
                                     ratio, bar.end_ms))
        if sup:
            s = min(sup, key=lambda x: x.price)
            out.append(FalseBreakout(i, 1, s.price, s.touches, bar.low, (1 - bar.low / s.price) * 1e4, bar.poc,
                                     ratio, bar.end_ms))
    return out


def false_breakout_series(p: Prints, levels_at: Callable[[int], list[Level]], *, bar_ms: int = 300_000,
                          bucket_bps: float = 2.0, **kw) -> np.ndarray:
    """Per print row: summed side of the latest complete bar's false breakouts (0 none)."""
    bars = footprint_bars(p, bar_ms=bar_ms, bucket_bps=bucket_bps)
    side: dict[int, float] = {}
    for e in false_breakouts(bars, levels_at, **kw):
        side[e.bar] = side.get(e.bar, 0.0) + e.side
    return per_row(bars, [side.get(i, 0.0) for i in range(len(bars))], len(p))
