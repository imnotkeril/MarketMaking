"""DCA-01 daily signals for P, N1 and N2 (PREREG "Strategies"), one column per price series, row t uses bars <= t only.

Rules ported from the owner's `Trading Systems/DCA` (docs/requirements.md FR-006/007, src/domain/signals.py) and
`Research/Notebooks/ml/dca_strategy_backtest.ipynb` (N1) and its copy (N2). Falls and speeds are in per cent as there.
"""
from dataclasses import dataclass

import numpy as np
import pandas as pd

SIGMA_REF = 0.16  # annual volatility of the index the source percentages were written for (assumption, PREREG)
MIN_RANK = 60
# split of the monthly money: now, dip reserve, MA / Z reserve, cash never spent
SPLIT_P = (0.70, 0.15, 0.10, 0.05)
SPLITS_N = np.array([[0.55, 0.30, 0.15, 0.0], [0.60, 0.20, 0.20, 0.0], [0.80, 0.10, 0.10, 0.0]])  # calm, volatile, crisis


def _roll(x, n, how):
    return getattr(pd.DataFrame(x).rolling(n), how)().to_numpy()


def past_rank(x, min_n=MIN_RANK):
    """Share (0-100) of the column's values up to and including row t that are <= the value at t."""
    out = np.full(x.shape, np.nan)
    n = np.cumsum(~np.isnan(x), axis=0)
    for t in range(len(x)):
        le = (x[: t + 1] <= x[t]).sum(axis=0)  # NaN compares False
        ok = (n[t] >= min_n) & ~np.isnan(x[t])
        out[t, ok] = 100.0 * le[ok] / n[t, ok]
    return out


def vol_unit(close):
    """m of PREREG: annual volatility of the last 365 days (at least 90 returns) over SIGMA_REF, at least 1."""
    r = pd.DataFrame(np.log(close)).diff()
    return np.maximum(r.rolling(365, min_periods=90).std().to_numpy() * np.sqrt(365) / SIGMA_REF, 1.0)


def scaled(x, m):
    """A price move x (fraction) in units of volatility; m None = as written."""
    return x if m is None else np.expm1(np.log1p(x) / m)


def table(x, steps, default=0.0):
    """steps: [(condition array, value)], first match wins."""
    return np.select([c for c, _ in steps], [v for _, v in steps], default)


@dataclass
class Indicators:
    close: np.ndarray
    m: np.ndarray | None
    dd: np.ndarray       # % from the all-time high (scaled if m)
    z: np.ndarray        # NaN before 200 bars
    above_ma: np.ndarray  # % above the 200-day mean (scaled if m)
    rsi: np.ndarray
    vol_rank: np.ndarray
    speed: np.ndarray    # mean daily change of the last 10 days, %
    reversal: np.ndarray
    stress: np.ndarray   # market-wide multiplier 1 .. 3


def indicators(close, coins_per_market, in_vol_units=False):
    """`close` [T, N]; columns come in groups of `coins_per_market` that form one market (one path)."""
    m = vol_unit(close) if in_vol_units else None
    df = pd.DataFrame(close)
    ma, sd = _roll(close, 200, "mean"), _roll(close, 200, "std")
    with np.errstate(divide="ignore", invalid="ignore"):
        dd = 100 * scaled(close / df.cummax().to_numpy() - 1, m)
        z = np.where(sd > 0, (close - ma) / sd, np.nan)
        above = 100 * scaled(close / ma - 1, m)
        delta = df.diff()
        rsi = 100 - 100 / (1 + _roll(delta.clip(lower=0), 14, "mean") / _roll(-delta.clip(upper=0), 14, "mean"))
        change = df.pct_change(fill_method=None)
        rank = past_rank(_roll(change, 30, "std"))
        speed = 100 * scaled(_roll(change, 10, "mean"), m)
        low3 = _roll(close, 3, "min")
        rev = (scaled(low3 / pd.DataFrame(low3).shift(3).to_numpy() - 1, m) > 0.001) | (scaled(change.to_numpy(), m) > 0.02)
    dead = np.isnan(close)
    for a in (dd, z, above, rsi, rank, speed):
        a[dead] = np.nan
    return Indicators(close, m, dd, z, above, rsi, rank, speed, rev & ~dead, _stress(dd, coins_per_market))


def _stress(dd, k):
    g = dd.reshape(len(dd), -1, k)
    n = (~np.isnan(g)).sum(axis=2)
    with np.errstate(invalid="ignore", divide="ignore"):
        avg = np.nansum(g, axis=2) / n
        ratio = (g < -10).sum(axis=2) / n
    s = table(avg, [((avg < -30) & (ratio > 0.8), 3.0), ((avg < -20) & (ratio > 0.7), 2.5),
                    ((avg < -15) & (ratio > 0.6), 2.0), ((avg < -10) & (ratio > 0.5), 1.5)], 1.0)
    return np.repeat(s, k, axis=1)


def regime(i: Indicators):
    """0 calm, 1 volatile, 2 crisis, from the coin's own rank and fall; a missing rank counts as 50."""
    rank = np.where(np.isnan(i.vol_rank), 50.0, i.vol_rank)
    return table(rank, [((rank >= 80) & (i.dd <= -20), 2), ((rank >= 60) | (i.dd <= -15), 1)], 0).astype(np.int8)


def speed_mult(speed, dd):
    return table(speed, [((speed < -3) & (dd < -20), 2.5), ((speed < -2) & (dd < -15), 1.75),
                         ((speed < -1) & (dd < -10), 1.25), (speed < -0.5, 1.0)], 0.5)


@dataclass
class SmartBuys:
    """What the engine needs of N1 / N2 on each day; cooldown and reserves are the account's own."""
    go: np.ndarray      # buy, if the cooldown allows
    base: np.ndarray    # size before the multipliers (capped by the reserve first, as in the source)
    mult: np.ndarray
    dd: np.ndarray      # the fall the cooldown compares
    strong: np.ndarray  # overrides the cooldown
    regime: np.ndarray
    cooldown: int
    deeper: float
    force_after: int | None = None
    force_base: np.ndarray | None = None


def n1_score(i: Indicators):
    s = (table(i.dd, [(i.dd <= -40, 40), (i.dd <= -30, 30), (i.dd <= -20, 20), (i.dd <= -10, 10)])
         + table(i.rsi, [(i.rsi < 20, 20), (i.rsi < 30, 15), (i.rsi < 40, 10)])
         + table(i.z, [(i.z <= -2.5, 20), (i.z <= -2.0, 15), (i.z <= -1.5, 10)])
         + table(i.vol_rank, [(i.vol_rank >= 95, 20), (i.vol_rank >= 85, 15), (i.vol_rank >= 75, 10)]))
    # the source fills Z with 0 before 200 bars, the other inputs make the score 0 when missing
    return np.where(np.isnan(i.dd) | np.isnan(i.rsi) | np.isnan(i.vol_rank), 0.0, s)


def n1(i: Indicators) -> SmartBuys:
    s, v = n1_score(i), speed_mult(i.speed, i.dd)
    go = (i.dd <= -5) & (v >= 0.75) & ((s >= 80) | ((s >= 40) & i.reversal))
    base = 300 * table(s, [(s >= 80, 3.0), (s >= 60, 2.0), (s >= 40, 1.0), (s >= 20, 0.5)])
    return SmartBuys(go, base, v * i.stress, i.dd, np.zeros_like(go), regime(i), 30, 10.0)


def n2_parts(i: Indicators):
    """(fall used, score before the lift, recovery signal)."""
    c, df = i.close, pd.DataFrame(i.close)
    high = np.fmax(_roll(c, 90, "max"), _roll(c, 180, "max"))
    low20, ma50 = _roll(c, 20, "min"), _roll(c, 50, "mean")
    ema = {n: df.ewm(span=n, adjust=False).mean() for n in (12, 26)}
    macd = ema[12] - ema[26]
    hist = (macd - macd.ewm(span=9, adjust=False).mean()).to_numpy()
    with np.errstate(invalid="ignore", divide="ignore"):
        rel = 100 * scaled(c / high - 1, i.m)
        sup = 100 * scaled(c / low20 - 1, i.m)
        near_ma50 = scaled(c / ma50 - 1, i.m) > -0.02
    dd = np.where(np.isnan(rel), i.dd, rel)
    rsi = np.where(np.isnan(i.rsi), 50.0, i.rsi)
    rank = np.where(np.isnan(i.vol_rank), 50.0, i.vol_rank)
    s = (table(dd, [(dd <= -20, 30), (dd <= -15, 25), (dd <= -10, 20), (dd <= -7, 15), (dd <= -5, 10), (dd <= -3, 5)])
         + table(rsi, [(rsi < 20, 20), (rsi < 30, 15), (rsi < 40, 10), (rsi < 45, 5)])
         + table(i.z, [(i.z <= -2.0, 15), (i.z <= -1.5, 12), (i.z <= -1.0, 8), (i.z <= -0.7, 5)])
         + table(sup, [(sup < 5, 15), (sup < 10, 10)])
         + table(hist, [((hist > 0) & (rsi < 50), 10), (hist > 0, 5)])
         + table(rank, [(rank >= 90, 10), (rank >= 75, 7), (rank >= 60, 4)]))
    recovery = (i.rsi > 30) & (i.rsi < 60) & ((hist > 0) | near_ma50)
    return dd, np.minimum(s, 100.0), recovery


def n2(i: Indicators) -> SmartBuys:
    dd, raw, rec = n2_parts(i)
    alive = ~np.isnan(dd)
    s = np.where(rec & (raw >= 15), np.maximum(raw, 25.0), raw)
    size = 400 * table(s, [(s >= 80, 3.5), (s >= 60, 2.5), (s >= 40, 1.5), (s >= 25, 1.0), (s >= 10, 0.5)])
    mult = np.where(rec, 1.0, speed_mult(i.speed, dd)) * i.stress
    go = alive & (dd <= -3) & (raw >= 10) & ((s >= 25) | i.reversal)
    forced = np.where(alive, np.where(size > 0, size, 200.0), 0.0)
    return SmartBuys(go, size, mult, dd, s >= 70, regime(i), 7, 5.0, 90, forced)
