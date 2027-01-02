"""Day-block bootstrap of the mean over events, and the pre-registered verdict (PREREG.md)."""
from dataclasses import dataclass

import numpy as np

from lab.validation.multiple import bh_fdr

N_BOOT = 10000
MIN_EVENTS = 30
MIN_DAYS = 4
ALPHA = 0.05


@dataclass(frozen=True)
class Summary:
    n: int
    days: int
    mean: float  # NaN when n = 0
    hit: float
    lo: float  # 95 % interval of the mean, NaN with fewer than 2 days
    hi: float
    p: float  # one-sided, H0: mean <= 0; 1.0 with fewer than 2 days

    @property
    def enough(self):
        return self.n >= MIN_EVENTS and self.days >= MIN_DAYS


def summarize(net, day, *, n_boot=N_BOOT, seed=14):
    """`net`: bps per event; `day`: UTC day number of each event. Whole days are resampled with replacement, so events
    of one day (all coins) stay together."""
    net, day = np.asarray(net, dtype=float), np.asarray(day)
    n = net.size
    if n == 0:
        return Summary(0, 0, np.nan, np.nan, np.nan, np.nan, 1.0)
    mean = float(net.mean())
    hit = float((net > 0).mean())
    _, inv = np.unique(day, return_inverse=True)
    days = int(inv.max()) + 1
    if days < 2:
        return Summary(n, days, mean, hit, np.nan, np.nan, 1.0)
    total, count = np.bincount(inv, weights=net), np.bincount(inv)
    pick = np.random.default_rng(seed).integers(0, days, size=(n_boot, days))
    means = total[pick].sum(axis=1) / count[pick].sum(axis=1)
    lo, hi = np.percentile(means, [100 * ALPHA / 2, 100 * (1 - ALPHA / 2)])
    p = (1 + np.count_nonzero(means - mean >= mean)) / (1 + n_boot)
    return Summary(n, days, mean, hit, float(lo), float(hi), float(p))


def q_values(summaries):
    """BH q over every trial given; a trial without enough events counts with p = 1."""
    return bh_fdr(np.array([s.p if s.enough else 1.0 for s in summaries]), ALPHA)[1]


def verdict(keys, train, test, pooled, kline):
    """`keys`: trials of the recorded-quote sample. `train`, `test`, `pooled`: dict key -> Summary; `kline`: dict with
    the trials the kline sample has (the same key). Returns ("yes" | "no" | "not enough evidence", passing keys)."""
    q = dict(zip(keys, q_values([test[k] for k in keys])))
    passed = [k for k in keys
              if train[k].enough and test[k].enough and train[k].mean > 0 and test[k].mean > 0 and q[k] <= ALPHA
              and not (k in kline and kline[k].enough and kline[k].mean <= 0)]
    if passed:
        return "yes", passed
    judged = [s for s in list(pooled.values()) + list(kline.values()) if s.enough]
    if not judged or any(s.mean > 0 and s.p <= ALPHA for s in judged):
        return "not enough evidence", []
    return "no", []
