"""PM-02 analysis of the pm_bot paper run since 2026-12-06 (pm_* tables, see data.py).

Everything here reads what pm_bot logged; the counterfactual replays live in replay.py.
- coverage: minutes with reward samples per UTC day, runs (restarts reset inventory and queue position);
- rewards: per sample, three crowd scenarios (scoring.py): central = pm_bot's crowd-as-one-maker, pessimistic =
  largest crowd the aggregated book can hide, optimistic = smallest; pool $/day recovered per sample;
- fills: markouts against the 10 s book mid at fixed horizons;
- capital: resting quote collateral (bid p x q, ask (1 - p) x q on the unified book) + inventory at the mark;
- daily: net = rewards + change of trade P&L (cash + inventory x mid), per day and per $ of capital, SE across days.
"""
import numpy as np
import pandas as pd

from pm_02 import scoring as S

HORIZONS = {"10s": 10, "1m": 60, "5m": 300, "30m": 1800, "2h": 7200, "1d": 86400}
FULL_DAY_MIN = 20 * 60  # a "full" day has reward samples in >= 20 h


def coverage(d):
    r = d["rewards"]
    day = r.ts.dt.floor("D")
    cov = pd.DataFrame({
        "minutes": r.ts.dt.floor("min").groupby(day).nunique(),
        "markets": r.condition_id.groupby(day).nunique(),
        "runs": r.run_id.groupby(day).nunique(),
    })
    full = pd.date_range(day.min(), day.max(), freq="D", tz="UTC")
    cov = cov.reindex(full).fillna(0).astype(int)
    cov.index.name = "day"
    cov["hours"] = cov.minutes / 60.0
    return cov


def runs(d):
    p = d["pnl"]
    g = p.groupby("run_id").agg(start=("ts", "min"), end=("ts", "max"), markets=("condition_id", "nunique"))
    g["hours"] = (g.end - g.start).dt.total_seconds() / 3600.0
    return g.sort_values("start")


def book_mid(d):
    """Plain mid of every pm_book snapshot (best bid / ask), sorted by ts."""
    b = d["book"]
    bb = np.array([a[0] if len(a) else np.nan for a in b.bid_px])
    ba = np.array([a[0] if len(a) else np.nan for a in b.ask_px])
    out = pd.DataFrame({"ts": b.ts.reset_index(drop=True), "condition_id": b.condition_id.reset_index(drop=True), "mid": (bb + ba) / 2.0})
    return out.dropna().sort_values("ts").reset_index(drop=True)


def _imbalance(d, r):
    """Per reward sample: crowd Q_one / Q_two from the nearest book snapshot (<= 15 s old) -> multipliers that turn the
    logged crowd_q (= crowd_one) into crowd_hi and crowd_lo. The top-10 book can cut the v window on 0.001-tick
    markets, so only the ratio of the two sides is taken from it, the level comes from pm_bot's full-book crowd_q."""
    b = d["book"].sort_values("ts").rename(columns={"ts": "bts"})
    m = d["markets"].set_index("condition_id")
    x = pd.merge_asof(r[["ts", "condition_id", "adj_mid"]].reset_index().sort_values("ts"), b, left_on="ts",
                      right_on="bts", by="condition_id", direction="backward", tolerance=pd.Timedelta("15s"))
    x = x.set_index("index").reindex(r.index)
    ok = x.bts.notna().to_numpy() & (r.adj_mid.to_numpy() > 0)
    hi_mult = np.ones(len(r))
    lo_mult = np.ones(len(r))
    if ok.any():
        xs = x[ok]
        v = xs.condition_id.map(m.max_spread_c).to_numpy()
        mid = xs.adj_mid.to_numpy()
        a = S.side_scores(S.pad(list(xs.bid_px)), S.pad(list(xs.bid_sz)), mid, v, True)
        bq = S.side_scores(S.pad(list(xs.ask_px)), S.pad(list(xs.ask_sz)), mid, v, False)
        one = S.crowd_one(a, bq, mid)
        pos = one > 0
        hm = np.where(pos, S.crowd_hi(a, bq, mid) / np.where(pos, one, 1), 1.0)
        lm = np.where(pos, S.crowd_lo(a, bq, mid) / np.where(pos, one, 1), 1.0)
        hi_mult[ok], lo_mult[ok] = hm, lm
    return hi_mult, lo_mult


def rewards(d):
    """Reward samples with the pool rate and the three scenarios ($ per sample)."""
    r = d["rewards"].sort_values("ts").reset_index(drop=True).copy()
    r["rate"] = np.where(r.share > 0, r.usd * 1440.0 / r.share.where(r.share > 0, 1.0), np.nan)
    r["rate"] = r.groupby("condition_id").rate.transform(lambda s: s.ffill().bfill())
    m = d["markets"].set_index("condition_id")
    r["rate"] = r.rate.fillna(r.condition_id.map(m.rate_per_day))
    hm, lm = _imbalance(d, r)
    r["crowd_hi"] = r.crowd_q * hm
    r["crowd_lo"] = r.crowd_q * lm
    r["usd_c"] = r.usd
    r["usd_p"] = r.rate * S.share(r.our_q, r.crowd_hi) / 1440.0
    r["usd_o"] = r.rate * S.share(r.our_q, r.crowd_lo) / 1440.0
    r["quoting"] = r.our_q > 0
    r["day"] = r.ts.dt.floor("D")
    return r


def markouts(d, mids=None):
    """Fills with markouts ($, sign = our P&L) at each horizon against the book mid at fill time + h.
    edge = (mid at fill - price) for a bid, (price - mid) for an ask; drift_h = the rest of markout_h."""
    f = d["fills"].sort_values("ts").reset_index(drop=True).copy()
    mids = book_mid(d) if mids is None else mids
    sgn = np.where(f.side == "bid", 1.0, -1.0)
    m0 = pd.merge_asof(f[["ts", "condition_id"]], mids, on="ts", by="condition_id", direction="backward",
                       tolerance=pd.Timedelta("30s")).mid.to_numpy()
    f["mid0"] = np.where(np.isfinite(m0), m0, f.mid)
    f["edge"] = sgn * (f.mid0 - f.price) * f["size"]
    for name, sec in HORIZONS.items():
        q = f[["ts", "condition_id"]].copy()
        q["ts"] = q.ts + pd.Timedelta(seconds=sec)
        q = q.reset_index().sort_values("ts")
        # forward: first snapshot at or after t + h, at most 15 min later (else the market was not recorded then)
        mh = pd.merge_asof(q, mids, on="ts", by="condition_id", direction="forward",
                           tolerance=pd.Timedelta("15min")).set_index("index").reindex(f.index).mid.to_numpy()
        f[f"mo_{name}"] = sgn * (mh - f.price) * f["size"]
    return f


def capital(d):
    """Per pm_pnl minute and market: quote collateral + inventory value (USD)."""
    q = d["quotes"].sort_values("ts")
    p = d["pnl"].sort_values("ts").reset_index(drop=True)
    out = p[["ts", "run_id", "condition_id", "mid", "inventory"]].copy()
    coll = np.zeros(len(p))
    for side in ("bid", "ask"):
        qs = q[q.side == side][["ts", "run_id", "condition_id", "price", "size"]]
        x = pd.merge_asof(out[["ts", "run_id", "condition_id"]].reset_index(), qs, on="ts", by=["run_id", "condition_id"],
                          direction="backward").set_index("index").reindex(out.index)
        px, sz = x.price.to_numpy(), x["size"].fillna(0).to_numpy()
        c = sz * (px if side == "bid" else 1.0 - px)
        coll += np.nan_to_num(c)
    mid = out.mid.fillna(0.5).to_numpy()
    inv = out.inventory.to_numpy()
    out["collateral"] = coll
    out["inv_value"] = np.where(inv >= 0, inv * mid, -inv * (1.0 - mid))
    out["capital"] = out.collateral + out.inv_value
    return out


def trade_pnl_daily(d):
    """Change of marked trade P&L per (day, market): trade_pnl is cumulative per run and starts at 0."""
    p = d["pnl"].sort_values("ts").copy()
    p["dp"] = p.groupby(["run_id", "condition_id"]).trade_pnl.diff().fillna(p.trade_pnl)
    p["day"] = p.ts.dt.floor("D")
    return p.groupby(["day", "condition_id"]).dp.sum()


def daily(d, rw=None, cap=None):
    rw = rewards(d) if rw is None else rw
    cap = capital(d) if cap is None else cap
    cov = coverage(d)
    tp = trade_pnl_daily(d).groupby(level=0).sum()
    cap = cap.assign(day=cap.ts.dt.floor("D"))
    capd = cap.groupby(["day", "ts"]).capital.sum().groupby(level=0).mean()
    g = rw.groupby("day").agg(rew_c=("usd_c", "sum"), rew_p=("usd_p", "sum"), rew_o=("usd_o", "sum"))
    g = g.join(cov[["minutes", "markets"]], how="outer").join(tp.rename("trade")).join(capd.rename("capital"))
    g = g.fillna({"rew_c": 0, "rew_p": 0, "rew_o": 0, "trade": 0, "minutes": 0})
    g["net_c"] = g.rew_c + g.trade
    g["net_p"] = g.rew_p + g.trade
    g["net_o"] = g.rew_o + g.trade
    scale = 1440.0 / g.minutes.where(g.minutes > 0)
    for k in ("rew_c", "rew_p", "rew_o", "trade", "net_c", "net_p", "net_o"):
        g[f"{k}_24h"] = g[k] * scale  # per 24 h of recording
    g["full"] = g.minutes >= FULL_DAY_MIN
    return g


def mean_se(x):
    x = np.asarray(x, dtype=float)
    x = x[np.isfinite(x)]
    n = len(x)
    if n == 0:
        return np.nan, np.nan, 0
    return x.mean(), (x.std(ddof=1) / np.sqrt(n) if n > 1 else np.nan), n


def per_market(d, rw, fills, cap):
    m = d["markets"].set_index("condition_id")
    g = rw.groupby("condition_id").agg(samples=("ts", "size"), quoting=("quoting", "mean"), share=("share", "mean"),
                                       rew_c=("usd_c", "sum"), rew_p=("usd_p", "sum"), rew_o=("usd_o", "sum"),
                                       pool=("rate", "mean"))
    g["hours"] = g.samples / 60.0
    tp = trade_pnl_daily(d).groupby(level=1).sum()
    fl = fills.groupby("condition_id").agg(fills=("ts", "size"), shares=("size", "sum"), edge=("edge", "sum"),
                                           mo_5m=("mo_5m", "sum"), mo_2h=("mo_2h", "sum"), mo_1d=("mo_1d", "sum"))
    capm = cap.groupby("condition_id").capital.mean()
    worst = cap.assign(w=cap.inv_value).groupby("condition_id").w.max()
    g = g.join(tp.rename("trade")).join(fl).join(capm.rename("capital")).join(worst.rename("worst_max"))
    g = g.fillna({"trade": 0, "fills": 0, "shares": 0})
    g["net_c"] = g.rew_c + g.trade
    g["net_c_per_day"] = g.net_c / (g.hours / 24.0)
    g["question"] = g.index.map(m.question)
    return g.sort_values("rew_c", ascending=False)


def exposure(cap):
    """Total worst case (every position resolving against us) per minute across markets."""
    t = cap.groupby("ts").inv_value.sum()
    return t


def guard_minutes(d, rw):
    """Reward samples by pull reason: minutes not quoting, and what pm_bot's own quotes earned per minute when
    quoting that market (a crude forgone-reward estimate: mean usd per quoting minute x pulled minutes)."""
    q = d["quotes"]
    pulls = q[q.price.isna() & q.reason.notna()][["ts", "run_id", "condition_id", "reason"]]
    places = q[q.price.notna()][["ts", "run_id", "condition_id"]].assign(reason=None)
    st = pd.concat([pulls, places]).sort_values("ts")
    st = st.drop_duplicates(["ts", "run_id", "condition_id"], keep="first")
    x = pd.merge_asof(rw[["ts", "run_id", "condition_id", "usd_c", "quoting"]].sort_values("ts"), st, on="ts",
                      by=["run_id", "condition_id"], direction="backward")
    x["state"] = np.where(x.quoting, "quoting", x.reason.fillna("not_quoting"))
    per_min = rw[rw.quoting].groupby("condition_id").usd_c.mean()
    x["forgone"] = np.where(x.quoting, 0.0, x.condition_id.map(per_min).fillna(0.0))
    return x.groupby("state").agg(minutes=("ts", "size"), forgone_usd=("forgone", "sum"))
