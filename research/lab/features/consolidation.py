"""Consolidation (F4-10, D2 / H02): range width of the last ``window`` bars against NATR.

Per bar t, over bars ``t - window + 1 .. t`` (all closed at t):
- ``range_high`` / ``range_low``: max high / min low; ``width_pct = (range_high - range_low) / close[t] x 100``;
- ``natr_pct``: ATR(n) / close[t] x 100, ATR = simple mean of the true range of the last ``n`` bars (the owner's
  "ATR%"; not Wilder's smoothing, so no seed reaches back to the first bar); TR of the first bar = high - low;
- ``ratio = width_pct / natr_pct``: a range a few bar-ranges wide is a consolidation; H02 also bounds
  ``width_pct <= 1``.
NaN until ``window`` (and ``n``) bars exist. With 5-minute bars 1-3 h is ``window`` 12-36.

Rust: no consolidation / ATR indicator in ``platform/indicators``; nothing to match.
"""
from __future__ import annotations

import numpy as np


def true_range(high, low, close) -> np.ndarray:
    h, lo, c = (np.asarray(x, float) for x in (high, low, close))
    tr = h - lo
    if len(c) > 1:
        prev = c[:-1]
        tr[1:] = np.maximum.reduce([h[1:] - lo[1:], np.abs(h[1:] - prev), np.abs(lo[1:] - prev)])
    return tr


def _rolling(x: np.ndarray, n: int, fn) -> np.ndarray:
    out = np.full(len(x), np.nan)
    for t in range(n - 1, len(x)):
        out[t] = fn(x[t - n + 1:t + 1])
    return out


def natr(high, low, close, n: int = 14) -> np.ndarray:
    c = np.asarray(close, float)
    return _rolling(true_range(high, low, close), n, np.mean) / c * 100


def consolidation(high, low, close, *, window: int, natr_n: int = 14) -> np.ndarray:
    """T x 5: range_high, range_low, width_pct, natr_pct, ratio (see module doc)."""
    h, lo, c = (np.asarray(x, float) for x in (high, low, close))
    rh = _rolling(h, window, np.max)
    rl = _rolling(lo, window, np.min)
    width = (rh - rl) / c * 100
    nt = natr(h, lo, c, natr_n)
    with np.errstate(divide="ignore", invalid="ignore"):
        ratio = np.where(nt > 0, width / nt, np.nan)
    return np.column_stack([rh, rl, width, nt, ratio])


def is_consolidation(high, low, close, *, window: int, max_width_pct: float = 1.0, max_ratio: float | None = None,
                     natr_n: int = 14) -> np.ndarray:
    """Boolean per bar: width <= max_width_pct and (when given) ratio <= max_ratio; False while NaN."""
    f = consolidation(high, low, close, window=window, natr_n=natr_n)
    ok = f[:, 2] <= max_width_pct
    if max_ratio is not None:
        ok &= f[:, 4] <= max_ratio
    return ok & ~np.isnan(f[:, 2])
