"""Correlation between evaluated hypotheses (AL-02). Information only: never a verdict input, nothing is stored.

Input is what `lab eval` already stores: `metrics["oos_equity"]` (cumulative out-of-sample net bps per hour, or per day when
`metrics["sharpe_period"]` is "day"). Rules:

- only periods both series have are used: a flat period is a zero and counts, a missing one does not;
- two hourly series are compared hour by hour, a daily one with an hourly one on daily sums (the hourly side sums the hours it
  has on that day);
- fewer than `MIN_DAYS` common days (distinct UTC days) gives no number;
- the interval is a moving-block bootstrap of the pairs; blocks run over the common periods, so one may span a gap.
"""
from __future__ import annotations

import hashlib
import math
from dataclasses import dataclass

import numpy as np
import pandas as pd

from .bootstrap import block_bootstrap_means, politis_white_block_length

MIN_DAYS = 30
FLAG_ABS_R = 0.3
N_BOOT = 2000
ALPHA = 0.05
_FLAT_STD = 1e-6  # bps: below this a series is flat (stored equity is rounded to 6 decimals)
_MAX_LOST = 0.05  # share of resamples without variation above which the interval is not trusted


@dataclass(frozen=True)
class Series:
    values: pd.Series  # per-period net bps, UTC index
    daily: bool


@dataclass(frozen=True)
class Corr:
    days: int  # common UTC days
    n: int  # common periods
    daily: bool  # compared on daily values
    r: float | None = None  # None: fewer than MIN_DAYS days, or one side does not vary
    lo: float | None = None
    hi: float | None = None

    @property
    def flagged(self):
        return self.r is not None and abs(self.r) > FLAG_ABS_R


def series_of(metrics):
    """The stored out-of-sample series of one result, or None (scan, not evaluated, no out-of-sample period)."""
    eq = [(e["ts"], e["net_bps"]) for e in (metrics or {}).get("oos_equity") or [] if e.get("net_bps") is not None]
    if not eq:
        return None
    cum = pd.Series([v for _, v in eq], index=pd.to_datetime([t for t, _ in eq], utc=True), dtype=float).sort_index()
    per = cum.diff()
    per.iloc[0] = cum.iloc[0]
    return Series(per, metrics.get("sharpe_period") == "day")


def _interval(x, y, seed):
    """Percentile interval of Pearson r; x and y are standardised. The same seed and block give the same blocks to every call."""
    block = math.ceil(max(politis_white_block_length(v) for v in (x, y, x * y)))
    mx, my, mxx, myy, mxy = (block_bootstrap_means(v, block, N_BOOT, seed) for v in (x, y, x * x, y * y, x * y))
    var = (mxx - mx * mx) * (myy - my * my)
    ok = var > 1e-12
    if np.mean(~ok) > _MAX_LOST:
        return None, None
    r = np.clip((mxy[ok] - mx[ok] * my[ok]) / np.sqrt(var[ok]), -1.0, 1.0)
    return float(np.percentile(r, 100 * ALPHA / 2)), float(np.percentile(r, 100 * (1 - ALPHA / 2)))


def correlate(a: Series, b: Series, seed=0) -> Corr:
    daily = a.daily or b.daily
    va, vb = a.values, b.values
    if daily:
        va, vb = (s.groupby(s.index.floor("D")).sum() for s in (va, vb))
    idx = va.index.intersection(vb.index)
    x, y = va.reindex(idx).to_numpy(), vb.reindex(idx).to_numpy()
    out = {"days": int(idx.floor("D").nunique()), "n": int(len(idx)), "daily": daily}
    if out["days"] < MIN_DAYS or min(x.std(), y.std()) < _FLAT_STD:
        return Corr(**out)
    x, y = (x - x.mean()) / x.std(), (y - y.mean()) / y.std()
    lo, hi = _interval(x, y, seed)
    return Corr(**out, r=float(np.clip(np.mean(x * y), -1.0, 1.0)), lo=lo, hi=hi)


def pairs(results):
    """`results`: {"H01@v1": metrics}. {(key, key): Corr} of every pair that has a series, keys sorted."""
    have = {k: s for k, m in results.items() if (s := series_of(m)) is not None}
    keys = sorted(have)
    return {(a, b): correlate(have[a], have[b], int(hashlib.sha256(f"{a}|{b}".encode()).hexdigest()[:8], 16))
            for i, a in enumerate(keys) for b in keys[i + 1:]}


def largest(results):
    """{key: (partner, Corr)} of every key that has a series and a partner: the largest |r|; without any number the partner
    with the most common days, so the board can say how far it is from one."""
    best = {}
    for (a, b), c in pairs(results).items():
        rank = (c.r is not None, abs(c.r) if c.r is not None else c.days)
        for me, other in ((a, b), (b, a)):
            if me not in best or rank > best[me][0]:
                best[me] = (rank, other, c)
    return {k: (other, c) for k, (_, other, c) in best.items()}


def cell(key, found, metrics=None):
    """Board text for one hypothesis from `largest(...)`."""
    if key not in found:
        if metrics and metrics.get("kind") != "scan" and series_of(metrics) is None:  # a scan has no returns at all
            return "not enough data (no out-of-sample series)"
        return "-"  # not evaluated, a scan, or nothing to compare with
    other, c = found[key]
    if c.r is None:
        why = f"{c.days} of {MIN_DAYS} common days" if c.days < MIN_DAYS else f"no variation, {c.days} days"
        return f"not enough data ({why})"
    same = " (same hypothesis)" if other.split("@")[0] == key.split("@")[0] else ""
    ci = "" if c.lo is None else f" [{c.lo:.2f}, {c.hi:.2f}]"
    flag = ", not independent" if c.flagged else ""
    return f"{c.r:.2f}{ci} {other}{same}, {c.days} d{flag}"
