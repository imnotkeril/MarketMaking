"""Mover rule and event outcomes as pure functions on a fixed-step price grid.

Grid: one row per step (1 s for recorded quotes, 1 min for klines), NaN where there is no usable price. Index `i` is
"everything known at the end of step i". All windows and times are in steps.

Differences from the donor screener, on purpose: a window counts only when every step in it has a price (a short history
is not a full window), and no sample cap can shorten it.
"""
from dataclasses import dataclass

import numpy as np


@dataclass(frozen=True)
class Events:
    index: np.ndarray  # step at which the rule fired
    side: np.ndarray  # +1 up move (buy), -1 down move (sell)
    move: np.ndarray  # the window move that fired it
    dropped_window: int  # crossings whose window touches a gap
    below_volume: int  # crossings refused by the volume floor (or with no full 24h volume yet)


def _count_valid(valid):
    return np.concatenate(([0], np.cumsum(valid, dtype=np.int64)))


def window_move(price, window):
    """(price[i] / price[i - window] - 1, window is complete). Move is NaN where either end has no price."""
    price = np.asarray(price, dtype=float)
    n = price.size
    move = np.full(n, np.nan)
    full = np.zeros(n, dtype=bool)
    if window < 1:
        raise ValueError("window must be >= 1")
    if n > window:
        move[window:] = price[window:] / price[:-window] - 1.0
        count = _count_valid(~np.isnan(price))
        full[window:] = count[window + 1:] - count[:-window - 1] == window + 1
    return move, full


def _cooled(indices, cooldown):
    """Keep the first index, then the next one at least `cooldown` steps later, and so on."""
    kept, last = [], None
    for k, i in enumerate(indices):
        if last is None or i - last >= cooldown:
            kept.append(k)
            last = i
    return np.asarray(kept, dtype=np.int64)


def detect(price, window, threshold, cooldown, *, volume=None, floor=0.0):
    """Events where |move over `window` steps| >= `threshold`. Uses data up to step i only.

    `volume`: 24h quote volume known at each step (NaN = not known); an event needs `volume >= floor`.
    """
    move, full = window_move(price, window)
    with np.errstate(invalid="ignore"):
        big = np.abs(move) >= threshold - 1e-12
    liquid = np.ones(move.size, dtype=bool) if volume is None else np.nan_to_num(np.asarray(volume, float), nan=-1.0) >= floor
    fired = np.flatnonzero(big & full & liquid)
    fired = fired[_cooled(fired, cooldown)]
    broken = np.flatnonzero(big & ~full)
    thin = np.flatnonzero(big & full & ~liquid)
    return Events(fired, np.sign(move[fired]).astype(np.int8), move[fired],
                  len(_cooled(broken, cooldown)), len(_cooled(thin, cooldown)))


@dataclass(frozen=True)
class Outcomes:
    keep: np.ndarray  # bool per event: the path from signal to exit has no gap
    gross: np.ndarray  # signed return in bps at tradable prices, before fees (NaN if dropped)
    dropped_gap: int


def outcomes(events, buy, sell, horizon, *, delay=1):
    """Enter `delay` steps after the signal and exit `horizon` steps after the entry, taking the other side.

    `buy` / `sell`: the price one pays to buy / receives to sell at each step (ask / bid). Long: buy at entry, sell at
    exit. Short: sell at entry, buy back at exit; return as a fraction of the entry price.
    """
    buy, sell = np.asarray(buy, dtype=float), np.asarray(sell, dtype=float)
    n = buy.size
    count = _count_valid(~(np.isnan(buy) | np.isnan(sell)))
    start = events.index
    entry = start + delay
    exit_ = entry + horizon
    inside = exit_ < n
    keep = np.zeros(start.size, dtype=bool)
    keep[inside] = count[exit_[inside] + 1] - count[start[inside]] == exit_[inside] + 1 - start[inside]
    gross = np.full(start.size, np.nan)
    long_, short = keep & (events.side > 0), keep & (events.side < 0)
    gross[long_] = (sell[exit_[long_]] / buy[entry[long_]] - 1.0) * 1e4
    gross[short] = (1.0 - buy[exit_[short]] / sell[entry[short]]) * 1e4
    return Outcomes(keep, gross, int(start.size - keep.sum()))
