"""Level map from klines (F4-10): swing highs / lows grouped into levels with a touch count, and round numbers.

Definitions (H02 / H04 rules):
- swing high at bar i: ``high[i]`` strictly above the highs of the ``left`` bars before and the ``right`` bars after
  it; swing low mirrored. It is *known* only at the close of bar ``i + right`` (confirmation lag).
- level: confirmed swings of one kind whose swing bar lies in the last ``lookback`` bars, grouped by price so that a
  group's spread ``(max - min) / min`` is at most ``tol_pct`` %. Resistance price = the highest swing high of the
  group, support price = the lowest swing low. ``touches`` = number of swings in the group.
- unbroken: no bar *close* in (first swing bar, t] beyond ``price x (1 +/- break_tol_pct %)`` (H02 uses the touch
  tolerance, H04 uses 0).
- round numbers: multiples of ``round_step(price) = 10 ** (floor(log10 price) - 1)`` (BTC 90 000 -> 1000, SOL 150 ->
  10, DOGE 0.3 -> 0.01) unless a step is given.

Causality: ``LevelMap.at(t)`` reads bars ``0..t`` only (a swing needs ``i + right <= t``); ``level_features`` row t
equals ``at(t)``.

Rust: there is no level indicator in ``platform/indicators``; nothing to match.
"""
from __future__ import annotations

from dataclasses import dataclass

import numpy as np


@dataclass(frozen=True)
class Level:
    price: float
    resistance: bool
    touches: int
    first_bar: int
    last_bar: int
    swing_bars: tuple[int, ...]


def swings(high, low, *, left: int = 2, right: int = 2) -> tuple[np.ndarray, np.ndarray]:
    """``(is_swing_high, is_swing_low)`` indexed by the swing bar (known at bar ``i + right``)."""
    h, lo = np.asarray(high, float), np.asarray(low, float)
    n = len(h)
    sh = np.zeros(n, bool)
    sl = np.zeros(n, bool)
    for i in range(left, n - right):
        nb = np.r_[h[i - left:i], h[i + 1:i + 1 + right]]
        sh[i] = bool((h[i] > nb).all())
        nb = np.r_[lo[i - left:i], lo[i + 1:i + 1 + right]]
        sl[i] = bool((lo[i] < nb).all())
    return sh, sl


def _group(idx: list[int], prices: np.ndarray, tol_pct: float) -> list[list[int]]:
    """Group swing bars by price (ascending sweep); a group's spread stays <= tol_pct % of its minimum."""
    order = sorted(idx, key=lambda i: (prices[i], i))
    groups: list[list[int]] = []
    for i in order:
        if groups and prices[i] <= prices[groups[-1][0]] * (1 + tol_pct / 100):
            groups[-1].append(i)
        else:
            groups.append([i])
    return groups


class LevelMap:
    """Levels known after the close of each bar of one kline series."""

    def __init__(self, high, low, close, *, left: int = 2, right: int = 2, tol_pct: float = 0.15, lookback: int = 48,
                 break_tol_pct: float | None = None, min_touches: int = 1) -> None:
        self.high, self.low, self.close = (np.asarray(x, float) for x in (high, low, close))
        self.left, self.right, self.tol_pct, self.lookback = left, right, tol_pct, lookback
        self.break_tol_pct = tol_pct if break_tol_pct is None else break_tol_pct
        self.min_touches = min_touches
        self.sh, self.sl = swings(self.high, self.low, left=left, right=right)

    def __len__(self) -> int:
        return len(self.close)

    def at(self, t: int) -> list[Level]:
        """Unbroken levels with >= min_touches known at the close of bar ``t`` (bars 0..t only)."""
        if t < 0:
            return []
        lo_bar = max(0, t - self.lookback + 1)
        last_swing = t - self.right
        out: list[Level] = []
        for resistance, flags, px in ((True, self.sh, self.high), (False, self.sl, self.low)):
            idx = [i for i in range(lo_bar, last_swing + 1) if flags[i]]
            for g in _group(idx, px, self.tol_pct):
                if len(g) < self.min_touches:
                    continue
                price = max(px[i] for i in g) if resistance else min(px[i] for i in g)
                first = min(g)
                closes = self.close[first + 1:t + 1]
                if resistance:
                    broken = bool((closes > price * (1 + self.break_tol_pct / 100)).any())
                else:
                    broken = bool((closes < price * (1 - self.break_tol_pct / 100)).any())
                if not broken:
                    out.append(Level(float(price), resistance, len(g), first, max(g), tuple(sorted(g))))
        return out


def nearest(levels: list[Level], price: float) -> tuple[Level | None, Level | None]:
    """(nearest resistance at or above ``price``, nearest support at or below it)."""
    res = [lv for lv in levels if lv.resistance and lv.price >= price]
    sup = [lv for lv in levels if not lv.resistance and lv.price <= price]
    r = min(res, key=lambda lv: lv.price) if res else None
    s = max(sup, key=lambda lv: lv.price) if sup else None
    return r, s


def level_features(high, low, close, **kw) -> np.ndarray:
    """Per bar t (T x 4): nearest resistance price and touches above ``close[t]``, nearest support price and touches
    below it, from ``LevelMap.at(t)``; NaN when there is none."""
    m = LevelMap(high, low, close, **kw)
    out = np.full((len(m), 4), np.nan)
    for t in range(len(m)):
        r, s = nearest(m.at(t), float(m.close[t]))
        if r is not None:
            out[t, 0], out[t, 1] = r.price, r.touches
        if s is not None:
            out[t, 2], out[t, 3] = s.price, s.touches
    return out


def round_step(price: float) -> float:
    """Round-number step for a price: one decade below its magnitude."""
    if price <= 0:
        raise ValueError("price must be positive")
    return float(10.0 ** (np.floor(np.log10(price)) - 1))


def round_distance_bps(price, step: float | None = None) -> np.ndarray:
    """Distance (bps, >= 0) from each price to the nearest multiple of ``step`` (``round_step(price)`` per price when
    None). Uses only the price itself, so it is causal."""
    p = np.atleast_1d(np.asarray(price, float))
    st = np.array([round_step(x) for x in p]) if step is None else np.full(p.shape, float(step))
    nearest_round = np.round(p / st) * st
    return np.abs(p - nearest_round) / p * 1e4


class TimedLevels:
    """A ``LevelMap`` over klines with open times (ms) and a fixed interval: ``at_ms(t)`` = the levels known once every
    kline closing at or before ``t`` is closed. Klines from ``lab.data.klines`` give ``open_time`` per row."""

    def __init__(self, open_ms, interval_ms: int, high, low, close, **kw) -> None:
        self.close_ms = np.asarray(open_ms, dtype=np.int64) + int(interval_ms)
        self.map = LevelMap(high, low, close, **kw)

    def at_ms(self, t_ms: int) -> list[Level]:
        k = int(np.searchsorted(self.close_ms, t_ms, side="right")) - 1
        return self.map.at(k)
