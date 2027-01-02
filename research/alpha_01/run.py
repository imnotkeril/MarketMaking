"""ALPHA-01 runner.  From `research/`:  PYTHONPATH=. python -m alpha_01.run dev | holdout

dev:     walk-forward by day over the 8 golden windows (OOS = the 4 days after 11-23, 12 window-pairs).
holdout: train once on all dev fills, apply the configuration frozen in FROZEN.json to h14a / h14b. Read once.
Outputs (git-ignored): alpha_01/out/{dev,holdout}_*.csv / .json.
"""
import json
import sys

import numpy as np
import pandas as pd

from alpha_01 import data as D
from alpha_01 import dataset as DS
from alpha_01 import walkforward as W

pd.set_option("display.width", 220)
pd.set_option("display.max_columns", 30)

# Fixed before the first walk-forward run. target -> evaluation targets of the pull simulation.
R2_TARGETS = ["dm_0.1", "dm_1.0", "dm_5.0", "mk_5.0", "mk_30.0"]
PULL = {"mk_5.0": ["mk_5.0", "mk_30.0", "mk_end"], "mk_30.0": ["mk_30.0", "mk_60.0", "mk_end"]}
MODELS = ["ridge", "lgbm"]


def dev():
    df, runs = DS.build(D.DEV)
    cols = DS.xcols(df)
    print(f"dev fills {len(df)}  features {len(cols)}")
    print(runs[["label", "pair", "fills", "notional", "gross_bps", "markout5_bps"]].to_string(index=False))
    r2s, pulls = [], []
    for model in MODELS:
        for tgt in R2_TARGETS:
            oos = W.walk(df, cols, tgt, model)
            r = W.r2_table(oos, tgt)
            r2s.append({"model": model, "target": tgt, "r2_mean": r["r2"].mean(), "r2_se": r["r2"].std(ddof=1) / np.sqrt(len(r)),
                        "ic_mean": r["ic"].mean(), "ic_se": r["ic"].std(ddof=1) / np.sqrt(len(r)), "wp": len(r)})
            print(r2s[-1], flush=True)
            for ev in PULL.get(tgt, []):
                t = W.pull_table(oos, ev, W.rules_for(oos))
                t.insert(0, "eval", ev)
                t.insert(0, "target", tgt)
                t.insert(0, "model", model)
                pulls.append(t)
                print(t.round(3).to_string(index=False), flush=True)
            oos[["label", "pair", "t", "notional", "pred", tgt] + [c for c in ("mk_30.0", "mk_60.0", "mk_end") if c != tgt]
                ].to_pickle(D.OUT / f"dev_oos_{model}_{tgt}.pkl")
    pd.DataFrame(r2s).to_csv(D.OUT / "dev_r2.csv", index=False)
    pd.concat(pulls).to_csv(D.OUT / "dev_pull.csv", index=False)




def holdout():
    """Read once: the frozen configuration (FROZEN.json) trained on all dev fills, applied to h14a / h14b."""
    fz = json.loads((D.HERE / "FROZEN.json").read_text())
    dev_df, _ = DS.build(D.DEV)
    ho, runs = DS.build(D.HOLDOUT)
    cols = DS.xcols(dev_df)
    m = W.fit(fz["model"], dev_df, cols, fz["target"])
    tr = m.predict(dev_df[cols].to_numpy())
    ho["pred"] = m.predict(ho[cols].to_numpy())
    rules = {}
    for name in fz["rules"]:
        thr = np.quantile(tr, float(name[1:]))
        rules[name] = (lambda g, thr=thr: g["pred"].to_numpy() < thr)
    print(runs[["label", "pair", "fills", "notional", "gross_bps"]].to_string(index=False))
    out = []
    for ev in fz["eval"]:
        t = W.pull_table(ho, ev, rules)
        t.insert(0, "eval", ev)
        out.append(t)
    res = pd.concat(out)
    print(res.round(3).to_string(index=False))
    res.to_csv(D.OUT / "holdout_pull.csv", index=False)
    ho.to_pickle(D.OUT / "holdout_oos.pkl")


if __name__ == "__main__" and sys.argv[1] == "holdout":
    holdout()


if __name__ == "__main__" and sys.argv[1] == "dev":
    dev()
