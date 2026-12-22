"""ALPHA-01 walk-forward by UTC day and the quote-pull simulation.

Fold for test day D: train on every fill of the days before D whose targets end (t + max horizon) at least PURGE_S
before the first fill of D; the last training window is the inner validation split (ridge lambda, LightGBM rounds),
then the model is refit on all training rows. `split()` asserts the purge; nothing of day D or later is seen.

Pull simulation: a fill whose predicted markout is below the threshold is removed (the quote would have been pulled
LAG_S before it). Gross of the kept fills = sum(notional x markout) / sum(notional); d = kept - all, per window-pair.
This is first order: the pulled quote's later fills, queue position and inventory path are not re-simulated.
"""
import numpy as np
import pandas as pd

from alpha_01 import features as F
from alpha_01.models import MODELS

PURGE_S = 600.0
MAXH = max(F.HORIZONS)
PULL_Q = (0.02, 0.05, 0.10, 0.20, 0.30, 0.50)
PULL_ABS = (0.0, -1.0, -2.0, -4.0)


def day(t):
    return np.floor(np.asarray(t) / 86400.0).astype(int)


def split(df, test_day):
    d = day(df["t"])
    test = df[d == test_day]
    t_first = test["t"].min()
    train = df[(d < test_day) & (df["t"] + MAXH <= t_first - PURGE_S)]
    assert len(test) and len(train), "empty fold"
    assert train["t"].max() + MAXH <= t_first - PURGE_S, "purge violated"
    assert (day(train["t"]) < test_day).all()
    return train, test


def fit(model, train, cols, target):
    last = train["label"].iloc[-1]
    inner_tr, inner_v = train[train["label"] != last], train[train["label"] == last]
    m = MODELS[model]()
    X, y, w = train[cols].to_numpy(), train[target].to_numpy(), train["notional"].to_numpy()
    if len(inner_tr) and len(inner_v):
        m.fit(inner_tr[cols].to_numpy(), inner_tr[target].to_numpy(), inner_tr["notional"].to_numpy(),
              inner_v[cols].to_numpy(), inner_v[target].to_numpy(), inner_v["notional"].to_numpy())
        knob = getattr(m, "lam_", None) or getattr(m, "rounds", None)
        m = MODELS[model](knob) if model == "ridge" else _fixed_gbm(knob)
    return m.fit(X, y, w)


def _fixed_gbm(rounds):
    from alpha_01.models import GBM

    class Fixed(GBM):
        def fit(self, X, y, w, *a):
            import lightgbm as lgb
            self.rounds = rounds
            self.booster = lgb.train(self.PARAMS, lgb.Dataset(X, np.clip(y, -20, 20), weight=w), rounds)
            return self
    return Fixed()


def walk(df, cols, target, model, days=None):
    """OOS predictions for every test day after the first. Returns df rows of the test days with column `pred`."""
    all_days = sorted(set(day(df["t"])))
    days = days or all_days[1:]
    out = []
    for D in days:
        train, test = split(df, D)
        m = fit(model, train, cols, target)
        te = test.copy()
        te["pred"] = m.predict(te[cols].to_numpy())
        te["base"] = np.average(np.clip(train[target].to_numpy(), -20, 20), weights=train["notional"].to_numpy())
        qs = np.quantile(m.predict(train[cols].to_numpy()), PULL_Q)
        for q, v in zip(PULL_Q, qs):
            te[f"pull_q{q}"] = te["pred"] < v
        out.append(te)
    return pd.concat(out, ignore_index=True)


def wr2(y, p, base):
    """OOS R^2 against the training mean `base` (weights = notional handled by caller)."""
    return 1 - np.sum((y - p) ** 2) / np.sum((y - base) ** 2)


def r2_table(oos, target):
    rows = []
    for (lab, pair), g in oos.groupby(["label", "pair"], sort=False):
        y, p = g[target].to_numpy(), g["pred"].to_numpy()
        ok = np.isfinite(y)
        rows.append({"label": lab, "pair": pair, "n": int(ok.sum()),
                     "r2": wr2(np.clip(y[ok], -20, 20), p[ok], g["base"].to_numpy()[ok]),
                     "ic": pd.Series(p[ok]).corr(pd.Series(y[ok]), method="spearman")})
    return pd.DataFrame(rows)


def pull_table(oos, eval_target, rules):
    """Per rule: d gross (kept - all) per window-pair, its mean and SE over window-pairs and over day-pairs, kept
    notional share, and the oracle d at the same pulled notional (perfect foresight of eval_target)."""
    res = []
    for name, mask_fn in rules.items():
        per = []
        for (lab, pair), g in oos.groupby(["label", "pair"], sort=False):
            n, y = g["notional"].to_numpy(), g[eval_target].to_numpy()
            pull = mask_fn(g)
            all_ = np.sum(n * y) / np.sum(n)
            keep = ~pull
            kept = np.sum(n[keep] * y[keep]) / np.sum(n[keep]) if keep.any() else np.nan
            share = np.sum(n[pull]) / np.sum(n)
            # oracle: pull the worst fills (by realised eval_target) up to the same notional share
            o = np.argsort(y)
            cum = np.cumsum(n[o]) / np.sum(n)
            okeep = np.ones(len(y), bool)
            okeep[o[cum <= share]] = False
            orac = np.sum(n[okeep] * y[okeep]) / np.sum(n[okeep]) - all_ if okeep.any() else np.nan
            per.append({"label": lab, "pair": pair, "day": int(day(g["t"].iloc[0])), "d": kept - all_,
                        "pulled": share, "oracle": orac, "all": all_, "kept": kept, "notional": np.sum(n)})
        p = pd.DataFrame(per)
        bd = p.groupby(["day", "pair"])["d"].mean()
        res.append({"rule": name, "wp": len(p), "d_mean": p["d"].mean(), "d_se": p["d"].std(ddof=1) / np.sqrt(len(p)),
                    "d_se_day": bd.std(ddof=1) / np.sqrt(len(bd)), "better": int((p["d"] > 0).sum()),
                    "pulled": p["pulled"].mean(), "oracle": p["oracle"].mean(),
                    "frac_of_oracle": p["d"].mean() / p["oracle"].mean() if p["oracle"].mean() > 0 else np.nan,
                    "pooled_all": np.sum(p["all"] * p["notional"]) / p["notional"].sum(),
                    "pooled_kept": np.sum(p["kept"] * p["notional"] * (1 - p["pulled"])) /
                    np.sum(p["notional"] * (1 - p["pulled"]))})
    return pd.DataFrame(res)


def rules_for(oos):
    r = {f"q{q}": (lambda g, q=q: g[f"pull_q{q}"].to_numpy()) for q in PULL_Q}
    r.update({f"pred<{a}": (lambda g, a=a: g["pred"].to_numpy() < a) for a in PULL_ABS})
    return r
