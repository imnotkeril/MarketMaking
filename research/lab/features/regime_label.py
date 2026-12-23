"""Market regime at a time: a volatility label (calm / normal / wild) and a trend label (up / down / flat) from closed
hourly bars of one market. For splitting results, not for trading: no setup reads it.

With r_i = ln(C_i / C_{i-1}) of hourly closes and rv(w) = sqrt(mean of the last w r_i^2) (realised volatility per hour,
no mean subtracted):

- volatility: rv(24) of the last closed bar against the terciles of the same number at the 2160 bars (90 days) that end
  24 bars earlier, so no return of the current day is in its own reference. Below the lower tercile ``calm``, above the
  upper ``wild``, else ``normal`` (equality is ``normal``).
- trend: z = ln(C_t / C_{t-168}) / (rv(168) sqrt(168)), the 7-day return over the size a driftless walk of that
  volatility would have. z > 1 ``up``, z < -1 ``down``, else ``flat``; a price that never moved is ``flat``.

The numbers were fixed before any result was seen by regime. Changing them after a look at results is a new study.

Causality: the label of time T uses only bars with open_time + 1 h <= T, the last of them being the bar that closed at
the full hour at or before T. ``unknown`` = any bar of the look-back is missing (92 days for volatility, 7 days and one
bar for trend); a gap is never bridged and an old label is never carried on.
"""
from __future__ import annotations

import numpy as np
import pandas as pd
from numpy.lib.stride_tricks import sliding_window_view
from numpy.typing import NDArray

from lab.features.volatility import on_grid

INTERVAL = "1h"
HOUR = pd.Timedelta(hours=1)
VOL_BARS = 24
REFERENCE_BARS = 90 * 24
TREND_BARS = 7 * 24
TREND_Z = 1.0
LOOKBACK_BARS = VOL_BARS + REFERENCE_BARS + VOL_BARS  # closes needed for a volatility label (the longer of the two)
UNKNOWN = "unknown"
LABELS = {"volatility": ("calm", "normal", "wild", UNKNOWN), "trend": ("up", "down", "flat", UNKNOWN)}
PARAMS = {
    "volatility_bars": VOL_BARS, "volatility_reference_bars": REFERENCE_BARS, "volatility_cuts": "terciles",
    "trend_bars": TREND_BARS, "trend_threshold": TREND_Z,
}


def _last(x: NDArray[np.float64], w: int) -> NDArray[np.float64]:
    """Root mean square of the last ``w`` values per row, NaN if one is missing. Summed per window, not updated from row
    to row: a value does not depend on where the frame starts."""
    out = np.full(len(x), np.nan)
    if len(x) >= w:
        out[w - 1 :] = np.sqrt((sliding_window_view(x, w) ** 2).mean(axis=1))
    return out


def label_bars(bars: pd.DataFrame) -> pd.DataFrame:
    """``bars``: columns ``open_time`` (UTC, sorted) and ``close``, 1h bars, closed ones only (``lab.data.bars.load``).
    Returns ``volatility`` and ``trend`` indexed by ``known_from`` = close time of the last bar used; the label holds for
    the hour that starts there. A missing bar is a row of its own (label ``unknown``)."""
    if bars.empty:
        none = pd.DatetimeIndex([], dtype="datetime64[ns, UTC]", name="known_from")
        return pd.DataFrame({k: pd.Series(dtype=object) for k in LABELS}).set_index(none)
    grid = on_grid(bars[["open_time", "close"]], INTERVAL)
    close = grid["close"].to_numpy(dtype=np.float64)
    if np.isinf(close).any() or (close <= 0).any():
        raise ValueError("close must hold positive finite prices")
    log = np.log(close)
    r = np.diff(log, prepend=np.nan)

    rv = _last(r, VOL_BARS)
    past = pd.Series(rv).shift(VOL_BARS).rolling(REFERENCE_BARS)  # NaN unless every value is there
    low, high = (past.quantile(q).to_numpy() for q in (1 / 3, 2 / 3))
    vol = np.select([np.isnan(rv) | np.isnan(low), rv < low, rv > high], [UNKNOWN, "calm", "wild"], "normal")

    move = np.full(len(log), np.nan)
    move[TREND_BARS:] = log[TREND_BARS:] - log[:-TREND_BARS]
    size = _last(r, TREND_BARS) * np.sqrt(TREND_BARS)
    limit = TREND_Z * size
    trend = np.select([np.isnan(move) | np.isnan(size), move > limit, move < -limit], [UNKNOWN, "up", "down"], "flat")

    known = pd.DatetimeIndex(grid["open_time"]).as_unit("ns") + HOUR
    return pd.DataFrame({"volatility": vol, "trend": trend}, index=known.rename("known_from"))


def labels_at(table: pd.DataFrame, times: pd.DatetimeIndex) -> pd.DataFrame:
    """The labels of ``label_bars`` at each time (UTC), in the order of ``times``; ``unknown`` where the bar that closed
    at the full hour at or before that time is not in the table."""
    hour = pd.DatetimeIndex(times).as_unit("ns").floor("h")
    return table.reindex(hour).fillna(UNKNOWN).set_axis(pd.DatetimeIndex(times), axis=0)
