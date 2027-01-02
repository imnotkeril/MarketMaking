"""Statistics of pairs for the scan (INT-P03, SPEC-INTEGRATION M3). Pure functions: no database, no clock.

Everything is on **log** closes. A pair "A/B" is the line `log A = alpha + beta * log B` over the bars both legs traded
(the order of the pairs plugin), and is tested in that direction only: one pair, one test. The spread is the residual of
that line. Half-life, sigma and the edge follow `crates/bot_core/src/platform/strategies/pairs.rs`.
"""
from __future__ import annotations

import itertools
import math
import warnings

import numpy as np
import pandas as pd
from statsmodels.tsa.stattools import coint

from lab.validation.multiple import bh_fdr

BPS = 10_000.0
HURST_MAX_LAG = 100


def closes(bars: pd.DataFrame) -> pd.Series:
    """Close by open time of the bars that traded. A bar without volume is no bar: after a contract stops trading the venue
    keeps serving flat ones, so this also cuts a coin at its last traded bar."""
    traded = bars[(bars["volume"] > 0) & (bars["close"] > 0)]
    return pd.Series(traded["close"].to_numpy(float), index=pd.DatetimeIndex(traded["open_time"])).sort_index()


def fit_line(x: np.ndarray, y: np.ndarray) -> tuple[float, float]:
    """(alpha, beta) of the least-squares line y = alpha + beta * x."""
    dx = x - x.mean()
    sxx = float(dx @ dx)
    if not sxx > 0:
        raise ValueError("the second leg is constant")
    beta = float(dx @ (y - y.mean())) / sxx
    return float(y.mean() - beta * x.mean()), beta


def half_life(spread: np.ndarray, times: np.ndarray, step: int) -> float | None:
    """Half-life in bars of `s[t] = c + phi * s[t - 1] + noise`; None when the series does not revert. `times` and `step` are
    integers in one unit; a step over a hole is not one step of the process and is left out."""
    keep = np.diff(times) == step
    x, y = spread[:-1][keep], spread[1:][keep]
    if len(x) < 3 or np.ptp(x) == 0:
        return None
    phi = fit_line(x, y)[1]
    return -math.log(2) / math.log(phi) if 0 < phi < 1 else None


def hurst(spread: np.ndarray) -> float | None:
    """Slope of log std(s[t + lag] - s[t]) on log lag: 0.5 a random walk, below it mean reverting. Information only."""
    top = min(HURST_MAX_LAG, len(spread) // 4)
    if top < 8:
        return None
    lags = np.unique(np.geomspace(2, top, 20).astype(int))
    stds = np.array([np.std(spread[lag:] - spread[:-lag]) for lag in lags])
    if not (stds > 0).all():
        return None
    return fit_line(np.log(lags), np.log(stds))[1]


def funding_per_hour(funding: pd.DataFrame | None, start: pd.Timestamp, end: pd.Timestamp) -> float:
    """Mean settled funding rate per hour in (start, end]; whatever the settlement interval of the contract."""
    hours = (end - start).total_seconds() / 3600
    if funding is None or funding.empty or hours <= 0:
        raise ValueError("no settled funding in the window")
    t = funding["funding_time"]
    inside = funding.loc[(t > start) & (t <= end), "rate"]
    if inside.empty:
        raise ValueError("no settled funding in the window")
    return float(inside.sum()) / hours


def net_edge_bps(sigma: float, beta: float, half_life_h: float, rate_a: float, rate_b: float, *, entry_z: float,
                 exit_z: float, order_cost_bps: float) -> float:
    """Expected net edge of one round trip entered at `entry_z` and closed at `exit_z`, bps of the mean leg (the plugin's
    filter): move of the spread - 4 orders of (taker + slippage) - funding over one half-life.

    A scan has no direction, so funding is charged for the side that pays; the side that receives counts 0, as in the plugin.
    Rates are per hour."""
    mean_leg = (1 + abs(beta)) / 2
    edge = (entry_z - exit_z) * sigma * BPS / mean_leg
    funding = abs(rate_a - beta * rate_b) * half_life_h * BPS / mean_leg
    return edge - 4 * order_cost_bps - funding


def pair_stats(a: pd.Series, b: pd.Series, funding_a: pd.DataFrame | None, funding_b: pd.DataFrame | None, *,
               bar_seconds: int, max_lag: int, min_bars: int, entry_z: float, exit_z: float, order_cost_bps: float) -> dict:
    """Metrics of one pair from the closes (`closes`) and settled funding of its legs. Raises ValueError when the pair
    cannot be computed. `net_edge_bps` is None when the spread does not revert (there is no holding time to charge)."""
    both = pd.concat([a, b], axis=1, join="inner").dropna()
    n = len(both)
    if n < min_bars:
        raise ValueError(f"{n} common bars, at least {min_bars} needed")
    y, x = np.log(both.iloc[:, 0].to_numpy()), np.log(both.iloc[:, 1].to_numpy())
    alpha, beta = fit_line(x, y)
    spread = y - alpha - beta * x
    sigma = float(math.sqrt(spread @ spread / (n - 2)))
    if not sigma > 0:
        raise ValueError("the spread is zero: the legs are one series")
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        p = float(coint(y, x, trend="c", maxlag=max_lag, autolag="aic")[1])
    if not 0 <= p <= 1:
        raise ValueError(f"cointegration test gave p = {p}")
    times = both.index.as_unit("s").asi8
    hl = half_life(spread, times, bar_seconds)
    edge = None
    if hl is not None:
        # A bar is known at its close: the window runs from the first open to the last close.
        start, end = both.index[0], both.index[-1] + pd.Timedelta(seconds=bar_seconds)
        edge = net_edge_bps(sigma, beta, hl * bar_seconds / 3600, funding_per_hour(funding_a, start, end),
                            funding_per_hour(funding_b, start, end), entry_z=entry_z, exit_z=exit_z,
                            order_cost_bps=order_cost_bps)
    return {"p": p, "beta": beta, "half_life_bars": hl, "hurst": hurst(spread), "net_edge_bps": edge, "n_bars": n,
            "alpha": alpha, "sigma": sigma, "last_bar": both.index[-1].isoformat()}


def scan_interval(symbols: list[str], series: dict[str, pd.Series], funding: dict[str, pd.DataFrame], **kw) -> list[tuple[str, dict]]:
    """Every unordered pair of `symbols`, in the order of `lab.run.param_sets`, with `q` over **all** n (n - 1) / 2 of them.
    A pair that cannot be computed is `{"error": ...}` and enters the correction with p = 1: it was still tried."""
    rows = []
    for a, b in itertools.combinations(symbols, 2):
        try:
            m = pair_stats(series[a], series[b], funding.get(a), funding.get(b), **kw)
        except (ValueError, np.linalg.LinAlgError) as e:
            m = {"error": str(e)}
        rows.append((f"{a}/{b}", m))
    add_q(rows, "q")
    return rows


def add_q(rows: list[tuple[str, dict]], key: str) -> None:
    """Benjamini-Hochberg q over every row, written into the computed ones."""
    _, q = bh_fdr(np.array([m.get("p", 1.0) for _, m in rows]))
    for (_, m), v in zip(rows, q):
        if "error" not in m:
            m[key] = float(v)
