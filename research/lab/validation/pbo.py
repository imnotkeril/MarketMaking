"""Probability of backtest overfitting via combinatorially symmetric
cross-validation (Bailey, Borwein, Lopez de Prado & Zhu 2015 / 2017).

Input: ``perf`` matrix T x N, one column per configuration (trial), rows are
per-period returns on a common time grid. Rows are cut into S equal blocks;
for every choice of S/2 blocks as in-sample (IS) and the rest out-of-sample
(OOS), the IS-best column is ranked OOS. PBO = share of splits where it lands
at or below the OOS median (logit <= 0).
"""
from __future__ import annotations

import itertools
import math
from dataclasses import dataclass

import numpy as np


@dataclass(frozen=True)
class PboResult:
    pbo: float
    logits: np.ndarray
    n_splits: int
    n_blocks: int
    n_configs: int
    is_best_oos_rank: np.ndarray  # relative OOS rank in (0, 1) per split


def _metric_from_sums(s1: np.ndarray, s2: np.ndarray, cnt: float) -> np.ndarray:
    """Per-period Sharpe from column sums and sums of squares."""
    mean = s1 / cnt
    var = (s2 - cnt * mean**2) / (cnt - 1.0)
    sd = np.sqrt(np.maximum(var, 0.0))
    with np.errstate(divide="ignore", invalid="ignore"):
        out = np.where(sd > 0, mean / sd, 0.0)
    return out


def _avg_rank(v: np.ndarray) -> np.ndarray:
    """Ascending ranks 1..N with ties averaged, row-wise for a 2-D array."""
    order = np.argsort(v, axis=-1, kind="mergesort")
    ranks = np.empty_like(v, dtype=float)
    rows = np.arange(v.shape[0])[:, None]
    ranks[rows, order] = np.arange(1, v.shape[1] + 1)
    # average ties (rare with continuous data): only rows that have one
    sorted_v = np.take_along_axis(v, order, axis=-1)
    tied_rows = np.nonzero(np.any(np.diff(sorted_v, axis=-1) == 0, axis=-1))[0]
    for i in tied_rows:
        vals, inv, counts = np.unique(v[i], return_inverse=True, return_counts=True)
        sums = np.zeros(vals.size)
        np.add.at(sums, inv, ranks[i])
        ranks[i] = (sums / counts)[inv]
    return ranks


def pbo_cscv(perf: np.ndarray, n_blocks: int = 16, max_splits: int | None = None, seed: int = 0) -> PboResult:
    """PBO of selecting the best Sharpe column. ``n_blocks`` even (paper: 16,
    12870 splits). ``max_splits`` samples that many splits at random (for big S)."""
    m = np.asarray(perf, dtype=float)
    if m.ndim != 2 or m.shape[1] < 2:
        raise ValueError("perf must be T x N with N >= 2 configurations")
    if n_blocks < 2 or n_blocks % 2:
        raise ValueError("n_blocks must be even and >= 2")
    t, n = m.shape
    if t < 2 * n_blocks:
        raise ValueError("need at least 2 rows per block")
    if not np.all(np.isfinite(m)):
        raise ValueError("perf has NaN or inf")
    rows = t - t % n_blocks  # drop the oldest remainder rows so blocks are equal
    m = m[t - rows :]
    blk = m.reshape(n_blocks, rows // n_blocks, n)
    b1 = blk.sum(axis=1)  # n_blocks x N
    b2 = (blk**2).sum(axis=1)
    per = rows // n_blocks
    half = n_blocks // 2

    combos = list(itertools.combinations(range(n_blocks), half))
    if max_splits is not None and max_splits < len(combos):
        rng = np.random.default_rng(seed)
        pick = rng.choice(len(combos), size=max_splits, replace=False)
        combos = [combos[i] for i in sorted(pick)]
    sel = np.zeros((len(combos), n_blocks), dtype=bool)
    for i, c in enumerate(combos):
        sel[i, list(c)] = True
    sel_f = sel.astype(float)
    tot1, tot2 = b1.sum(axis=0), b2.sum(axis=0)
    is1 = sel_f @ b1
    is2 = sel_f @ b2
    cnt = float(half * per)
    is_metric = _metric_from_sums(is1, is2, cnt)
    oos_metric = _metric_from_sums(tot1 - is1, tot2 - is2, cnt)
    best = np.argmax(is_metric, axis=1)
    ranks = _avg_rank(oos_metric)
    r_best = ranks[np.arange(len(combos)), best]
    omega = r_best / (n + 1.0)
    logits = np.log(omega / (1.0 - omega))
    return PboResult(
        pbo=float(np.mean(logits <= 0.0)),
        logits=logits,
        n_splits=len(combos),
        n_blocks=n_blocks,
        n_configs=n,
        is_best_oos_rank=omega,
    )


def n_cscv_splits(n_blocks: int) -> int:
    return math.comb(n_blocks, n_blocks // 2)
