"""Rolling volatility of OHLC bars: close-to-close, Parkinson and Garman-Klass, annualised.

Per bar t over the window of ``w`` bars ending at t (all closed at t):

- close-to-close: sample standard deviation (n - 1) of the last ``w`` log returns ``ln(C_i / C_{i-1})``; it needs
  ``w + 1`` closes, so the first ``w`` rows are NaN;
- Parkinson: ``sqrt(mean(ln(H/L)^2) / (4 ln 2))``; first ``w - 1`` rows NaN. M. Parkinson, "The Extreme Value
  Method for Estimating the Variance of the Rate of Return", Journal of Business 53(1), 1980, 61-65;
- Garman-Klass: ``sqrt(mean(0.5 ln(H/L)^2 - (2 ln 2 - 1) ln(C/O)^2))``; first ``w - 1`` rows NaN. M. B. Garman and
  M. J. Klass, "On the Estimation of Security Price Volatilities from Historical Data", Journal of Business 53(1),
  1980, 67-78 (the practical form of their estimator). The mean of the per-bar variances is taken before the root.

Annualisation, one for all three: ``x sqrt(365 x 24 h / bar interval)`` (a market that never closes).

Assumptions and limits: the range estimators assume no drift, no jump between bars (an overnight gap is not seen by
them) and continuous trading; a range sampled from a finite number of trades is too narrow, so they read low on thin
bars.

Causality: row t reads rows <= t only. A value is usable from the close of bar t.

Input rules:
- arrays are one-dimensional, of one length, consecutive bars of one interval. A missing bar must be a NaN row
  (``on_grid`` makes them from a ``lab.data.bars.load`` frame); a frame that simply skips it would make a window span
  the hole unnoticed;
- NaN: every window that contains the value is NaN (a missing close also voids the return of the next bar);
- ``high == low`` is valid and contributes zero range; a constant price gives exactly 0;
- ValueError on: infinite or non-positive prices, ``high < low``, open or close outside [low, high], different
  lengths, a window that is too small, an unknown interval. With consistent bars the Garman-Klass term of every bar
  is >= 0, so there is nothing to clip and no root of a negative number.
"""
from __future__ import annotations

import math

import numpy as np
import pandas as pd
from numpy.lib.stride_tricks import sliding_window_view
from numpy.typing import ArrayLike, NDArray

from lab.data.klines import STEP

FloatArray = NDArray[np.float64]

YEAR_SECONDS = 365 * 24 * 3600


def periods_per_year(interval: str | float) -> float:
    """Bars in a 365-day year; ``interval`` is a name of the bar store ("1m", "1h", "1d", ...) or seconds."""
    if isinstance(interval, str):
        if interval not in STEP:
            raise ValueError(f"interval {interval!r} not in {sorted(STEP)}")
        seconds = float(STEP[interval])
    else:
        seconds = float(interval)
    if not (math.isfinite(seconds) and seconds > 0):
        raise ValueError(f"interval must be a positive number of seconds, got {interval!r}")
    return YEAR_SECONDS / seconds


def on_grid(bars: pd.DataFrame, interval: str) -> pd.DataFrame:
    """``bars`` (column ``open_time``, sorted) on the full time grid from its first to its last bar; a missing bar
    becomes a row of NaN. Uses nothing outside that span."""
    if interval not in STEP:
        raise ValueError(f"interval {interval!r} not in {sorted(STEP)}")
    if bars.empty:
        return bars.copy()
    times = pd.DatetimeIndex(bars["open_time"])
    if not (times.is_monotonic_increasing and times.is_unique):
        raise ValueError("open_time must be strictly increasing")
    grid = pd.date_range(times[0], times[-1], freq=pd.Timedelta(seconds=STEP[interval]), unit=times.unit)
    if not times.isin(grid).all():
        raise ValueError(f"open_time is not on a {interval} grid")
    return bars.set_index("open_time").reindex(grid).rename_axis("open_time").reset_index()


def _prices(**series: ArrayLike) -> dict[str, FloatArray]:
    out = {name: np.asarray(values, dtype=np.float64) for name, values in series.items()}
    for name, x in out.items():
        if x.ndim != 1:
            raise ValueError(f"{name} must be one-dimensional")
        if np.isinf(x).any() or (x <= 0).any():
            raise ValueError(f"{name} must hold positive finite prices (NaN marks a missing bar)")
    if len({len(x) for x in out.values()}) > 1:
        raise ValueError("price arrays must have one length: " + ", ".join(f"{n}={len(x)}" for n, x in out.items()))
    return out


def _check_range(high: FloatArray, low: FloatArray, **inside: FloatArray) -> None:
    bad = np.flatnonzero(high < low)
    if bad.size:
        raise ValueError(f"high < low at row {bad[0]}")
    for name, x in inside.items():
        bad = np.flatnonzero((x > high) | (x < low))
        if bad.size:
            raise ValueError(f"{name} outside [low, high] at row {bad[0]}")


def _check_window(window: int, least: int) -> None:
    if isinstance(window, bool) or not isinstance(window, (int, np.integer)) or window < least:
        raise ValueError(f"window must be an integer >= {least}, got {window!r}")


def _rolling_mean(x: FloatArray, window: int) -> FloatArray:
    """Each window summed on its own (no running sum): a flat stretch gives exactly 0 and NaN leaves with its bar."""
    out = np.full(len(x), np.nan)
    if len(x) >= window:
        out[window - 1:] = sliding_window_view(x, window).mean(axis=1)
    return out


def close_to_close(close: ArrayLike, *, window: int, interval: str | float) -> FloatArray:
    """Annualised sample standard deviation of the last ``window`` log returns."""
    _check_window(window, 2)
    scale = math.sqrt(periods_per_year(interval))
    c = _prices(close=close)["close"]
    out = np.full(len(c), np.nan)
    if len(c) > window:
        returns = np.log(c[1:] / c[:-1])
        out[window:] = sliding_window_view(returns, window).std(axis=1, ddof=1) * scale
    return out


def parkinson(high: ArrayLike, low: ArrayLike, *, window: int, interval: str | float) -> FloatArray:
    """Annualised Parkinson (high-low range) volatility."""
    _check_window(window, 1)
    scale = math.sqrt(periods_per_year(interval))
    p = _prices(high=high, low=low)
    _check_range(p["high"], p["low"])
    variance = _rolling_mean(np.log(p["high"] / p["low"]) ** 2, window) / (4 * math.log(2))
    return np.sqrt(variance) * scale


def garman_klass(
    open_: ArrayLike, high: ArrayLike, low: ArrayLike, close: ArrayLike, *, window: int, interval: str | float,
) -> FloatArray:
    """Annualised Garman-Klass (open, high, low, close) volatility."""
    _check_window(window, 1)
    scale = math.sqrt(periods_per_year(interval))
    p = _prices(open=open_, high=high, low=low, close=close)
    _check_range(p["high"], p["low"], open=p["open"], close=p["close"])
    per_bar = 0.5 * np.log(p["high"] / p["low"]) ** 2 - (2 * math.log(2) - 1) * np.log(p["close"] / p["open"]) ** 2
    return np.sqrt(_rolling_mean(per_bar, window)) * scale
