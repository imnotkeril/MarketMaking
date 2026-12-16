"""Tape acceleration (F4-10, D1 / D2 / H02): how fast prints arrive now against a longer base.

Per print i (prints sorted by time; output at i uses prints 0..i only, so two prints with one timestamp see each
other only in row order):
- ``vol_w``: volume of prints with ts in ``(ts_i - window_ms, ts_i]`` among rows <= i;
- ``accel_vol``: ``vol_w`` / the base's average volume per window, base = prints with ts in
  ``(ts_i - base_ms, ts_i - window_ms]`` (the window itself is left out). NaN until the prints cover ``base_ms``;
  inf when the base was silent;
- ``accel_trades``: the same with print counts (the owner's "tape speeds up");
- ``buy_share``: buy-aggressor share of ``vol_w`` (H02: > 0.5 in the breakout direction).

Rust: no tape-speed indicator in ``platform/indicators``; nothing to match.
"""
from __future__ import annotations

import numpy as np

from ._common import Prints


def tape_acceleration(p: Prints, *, window_ms: int = 60_000, base_ms: int = 1_800_000) -> np.ndarray:
    """T x 4: vol_w, accel_vol, accel_trades, buy_share (see module doc)."""
    if base_ms <= window_ms:
        raise ValueError("base_ms must exceed window_ms")
    n = len(p)
    out = np.full((n, 4), np.nan)
    if n == 0:
        return out
    ts = p.ts.astype(np.int64)
    cv = np.concatenate([[0.0], np.cumsum(p.qty)])
    cb = np.concatenate([[0.0], np.cumsum(np.where(p.buy, p.qty, 0.0))])
    rows = np.arange(n)
    # First row inside each window; prints are sorted, so rows after i (ts >= ts_i) never land before ts_i.
    w0 = np.minimum(np.searchsorted(ts, ts - window_ms, side="right"), rows)
    b0 = np.minimum(np.searchsorted(ts, ts - base_ms, side="right"), rows)
    vol_w = cv[rows + 1] - cv[w0]
    buy_w = cb[rows + 1] - cb[w0]
    n_w = rows + 1 - w0
    vol_b = cv[w0] - cv[b0]
    n_b = w0 - b0
    per = (base_ms - window_ms) / window_ms
    covered = ts - ts[0] >= base_ms
    with np.errstate(divide="ignore", invalid="ignore"):
        out[:, 0] = vol_w
        out[:, 1] = np.where(covered, vol_w / (vol_b / per), np.nan)
        out[:, 2] = np.where(covered, n_w / (n_b / per), np.nan)
        out[:, 3] = np.where(vol_w > 0, buy_w / vol_w, np.nan)
    return out
