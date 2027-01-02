"""PM-02 replay grid: quote distance, size and guards on the recorded books / prints / reward samples (replay.py).

  PYTHONPATH=research python -m pm_02.sweep            # full grid (~15 s per variant, one process; ~5 min)
  PYTHONPATH=research python -m pm_02.run --replay     # the small grid inside the report tables

Rewards in the replay match pm_bot's logged rewards (base: within 1 %); fills do not match one by one (10 s book
snapshots, ~1.6x pm_bot's filled shares) and the replay's trade P&L is path noise, so read fill volume and
markouts RELATIVE to the replay's own base, never as absolute P&L.
"""
from dataclasses import replace

import numpy as np
import pandas as pd

from pm_02 import analysis as A
from pm_02 import replay as R
from pm_02.data import CACHE, OUT, load

SMALL = dict(offset_c=[0.5, 2.0], size_mult=[2.0, 3.0], guards=[False])
FULL = dict(offset_c=[0.0, 0.5, 1.5, 2.0, 2.5, 3.0], size_mult=[1.5, 2.0, 3.0, 5.0], guards=[False],
            mid_min=[0.15], mid_max=[0.85])


def segments(d, rw, refresh=False):
    path = CACHE / "segs.pkl"
    if path.exists() and not refresh:
        return pd.read_pickle(path)
    segs = R.prepare(d, rw)
    CACHE.mkdir(parents=True, exist_ok=True)
    pd.to_pickle(segs, path)
    return segs


def fill_markouts(fl, mids, horizons=("5m", "2h")):
    """Markout $ of replay fills (t in ms) at the given horizons against the book mid."""
    if fl.empty:
        return {h: 0.0 for h in horizons}, 0.0
    f = fl.copy()
    f["ts"] = pd.to_datetime(f.t, unit="ms", utc=True).astype(mids.ts.dtype)
    f = f.sort_values("ts").reset_index(drop=True)
    sgn = np.where(f.side == "bid", 1.0, -1.0)
    out = {}
    for h in horizons:
        q = f[["ts", "condition_id"]].copy()
        q["ts"] = q.ts + pd.Timedelta(seconds=A.HORIZONS[h])
        q = q.reset_index().sort_values("ts")
        mh = pd.merge_asof(q, mids, on="ts", by="condition_id", direction="forward",
                           tolerance=pd.Timedelta("15min")).set_index("index").reindex(f.index).mid.to_numpy()
        out[h] = float(np.nansum(sgn * (mh - f.price) * f["size"]))
    return out, float(f["size"].sum())


def run_grid(d, rw, small=True):
    segs = segments(d, rw)
    mids = A.book_mid(d)
    rows = []
    for p in R.grid(R.Params(), **(SMALL if small else FULL)):
        res, fl = R.run(segs, p)
        mo, shares = fill_markouts(fl, mids)
        rows.append({"variant": p.label(), "rewards": res.rewards.sum(), "quoting %": res.quoting.sum() / res.samples.sum() * 100,
                     "fills": len(fl), "shares": shares, "mo_5m c/sh": mo["5m"] / max(shares, 1) * 100,
                     "mo_2h c/sh": mo["2h"] / max(shares, 1) * 100, "mo_2h $": mo["2h"], "trade (noisy)": res.trade.sum()})
    t = pd.DataFrame(rows).set_index("variant")
    t["rewards vs base"] = t.rewards / t.rewards.iloc[0]
    t["shares vs base"] = t.shares / max(t.shares.iloc[0], 1)
    return t


if __name__ == "__main__":
    d = load()
    t = run_grid(d, A.rewards(d), small=False)
    OUT.mkdir(parents=True, exist_ok=True)
    t.to_csv(OUT / "sweep_full.csv")
    print(t.round(2).to_string())
