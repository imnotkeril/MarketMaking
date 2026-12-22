"""ALPHA-01 dataset: one row per mm_pro fill with causal features, targets, and the run's own gross figures."""
from pathlib import Path

import numpy as np
import pandas as pd

from alpha_01 import data as D
from alpha_01 import features as F


def window(label, lag=F.LAG_S):
    fills, metas = {}, {}
    for p in D.PAIRS:
        fills[p], metas[p] = D.load_fills(label, p)
    t0 = min(m["from"] for m in metas.values()) - D.PAD_S
    t1 = max(m["to"] for m in metas.values()) + D.PAD_S
    P = F.prepare(D.market(label, t0, t1))
    parts, runs = [], []
    for p in D.PAIRS:
        f = fills[p]
        X = F.features(f, P, p, lag=lag)
        Y = F.targets(f, P, p, t_end=metas[p]["to"])
        parts.append(pd.concat([f.reset_index(drop=True), X.add_prefix("x_"), Y], axis=1))
        m = metas[p]
        runs.append({"label": label, "pair": p, **m, "gross_bps": m["gross_usd"] / m["notional"] * 1e4})
    return pd.concat(parts, ignore_index=True), runs


def build(labels, lag=F.LAG_S, cache=True):
    path = D.OUT / f"dataset_{'_'.join(labels)}_{int(lag * 1000)}ms.parquet.pkl"
    if cache and path.exists():
        return pd.read_pickle(path)
    frames, runs = [], []
    for L in labels:
        df, r = window(L, lag)
        frames.append(df)
        runs += r
    out = (pd.concat(frames, ignore_index=True), pd.DataFrame(runs))
    D.OUT.mkdir(parents=True, exist_ok=True)
    pd.to_pickle(out, path)
    return out


def xcols(df):
    return [c for c in df.columns if c.startswith("x_")]
