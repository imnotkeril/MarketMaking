"""FUND-01 driver.

  python -m fund_01.run fetch      # public data into out/cache (alts from out/universe_dev.csv via universe.select)
  python -m fund_01.run dev        # grid on dev, choose V1*, test V2, write out/FROZEN.json + dev tables
  python -m fund_01.run holdout    # read FROZEN.json once: hold-out, sensitivities, per-year, OKX recent window
  python -m fund_01.run recorded   # arb_funding / pf_book cross-checks (read-only DB)

Run from `research/` with PYTHONPATH=. ; outputs in research/fund_01/out (git-ignored).
"""
import json
import math
import sys
from itertools import product

import numpy as np
import pandas as pd

from fund_01 import data as D
from fund_01 import sim as S
from fund_01 import stats as T
from fund_01 import universe as U

DEV = (pd.Timestamp("2021-01-01", tz="UTC"), pd.Timestamp("2024-01-01", tz="UTC"))
HOLD = (pd.Timestamp("2024-01-01", tz="UTC"), D.DATA_END + pd.Timedelta(hours=1))
FUND_START = pd.Timestamp("2020-10-01", tz="UTC")
KL_START = pd.Timestamp("2020-12-31", tz="UTC")
OKX_START = D.DATA_END - pd.Timedelta(days=100)
MAJORS = ("BTC", "ETH", "SOL")
VENUES = ("binance", "bybit")
Y = 0.045

# fees per leg, bps (maker, taker) - config/fees/*.yaml + spot fee pages (PREREG)
FEES = {"binance": {"spot": (10.0, 10.0), "perp": (2.0, 5.0)},
        "bybit": {"spot": (10.0, 10.0), "perp": (2.0, 5.5)},
        "okx": {"spot": (8.0, 10.0), "perp": (2.0, 5.0)}}
# recorded median L1 half-spread of the Binance USD-M perp (pf_book, 3 days to 2026-12-22), bps
REC_HALF = {"BTC": 0.0108, "ETH": 0.0324, "SOL": 0.8387, "ADA": 3.786, "AVAX": 0.8319, "DOGE": 1.012,
            "LINK": 0.634, "LTC": 1.168, "SUI": 0.8425, "XRP": 0.6398}
GRID = [(w, e, eo) for w, e in product((3, 7, 14, 30), (0.05, 0.10, 0.20, 0.30)) for eo in (0.0, e / 2)]


def half_spread(coin):
    return max(0.5, math.ceil(REC_HALF[coin] * 10) / 10) if coin in REC_HALF else 2.0


def costs(venue, coin, maker=False):
    f, hs = FEES[venue], half_spread(coin)
    tk_s, tk_p = f["spot"][1] + hs, f["perp"][1] + hs
    if maker:
        return S.Costs(f["spot"][0], f["perp"][0], tk_s, tk_p)
    return S.Costs(tk_s, tk_p, tk_s, tk_p)


def params(coin, **kw):
    return S.Params(maint=0.01 if coin in MAJORS else 0.025, idle_apr=kw.pop("idle_apr", Y), **kw)


def coins():
    path = D.OUT / "universe_dev.csv"
    alts = U.rank(pd.read_csv(path)) if path.exists() else U.select()
    return list(MAJORS) + alts


def load_pair(venue, coin, fund_start=FUND_START, kl_start=KL_START):
    try:
        f = D.funding(venue, coin, fund_start)
        sk = D.candles(venue, "spot", coin, kl_start)
        pk = D.candles(venue, "perp", coin, kl_start)
    except Exception as e:  # noqa: BLE001 - a coin may not be listed on a venue
        print(f"skip {venue} {coin}: {type(e).__name__} {e}", file=sys.stderr)
        return None
    if len(f) < 30 or len(sk) < 24 * 30 or len(pk) < 24 * 30:
        return None
    try:
        b = D.okx_lending(coin, KL_START)
    except Exception:  # noqa: BLE001
        b = None
    return S.build_pair(sk, pk, f, b)


def fetch():
    cs = coins()
    print("coins:", cs)
    for c in cs:
        for v in VENUES:
            p = load_pair(v, c)
            print(v, c, "bars" if p is None else len(p.t), flush=True)
        p = load_pair("okx", c, OKX_START, OKX_START)
        print("okx", c, None if p is None else len(p.t), flush=True)


def pairs(cs, venues=VENUES, **kw):
    out = {}
    for c in cs:
        for v in venues:
            p = load_pair(v, c, **kw)
            if p is not None:
                out[(v, c)] = p
    return out


def run_rule(p, rule, w0, w1, venue, coin, maker=False, **pkw):
    wp = S.window(p, w0, w1)
    if len(wp.t) < 24 * 7:
        return None
    if rule[0] == "V0":
        d = S.desired_always(len(wp.t))
    else:
        _, wdays, e_in, e_out = rule
        d = S.desired_switch(S.signal_apr(wp, wdays), e_in, e_out, reverse=rule[0] == "V2")
    h, cnt = S.simulate(wp, d, costs(venue, coin, maker), params(coin, **pkw))
    return S.daily(h), cnt


def evaluate(ps, rule, w0, w1, maker=False, **pkw):
    """-> (per-pair rows, pooled excess summary, pooled daily frame)."""
    rows, carry, excess, comp = [], {}, {}, []
    y = pkw.get("idle_apr", Y)
    for (v, c), p in ps.items():
        r = run_rule(p, rule, w0, w1, v, c, maker, **pkw)
        if r is None:
            continue
        d, cnt = r
        # calendar days from the pair's first to last day: a missing bar day counts as a day with zero PnL
        d = d.reindex(pd.date_range(d.index.min(), d.index.max(), freq="D", tz="UTC"), fill_value=0.0)
        key = f"{v}:{c}"
        carry[key], excess[key] = d["carry"], d["with_yield"] - y / 365
        sa, se = T.summarise(d["carry"]), T.summarise(excess[key])
        days = len(d)
        rows.append({"pair": key, "days": days, "carry_ann": sa["ann"], "carry_se": sa["se"], "carry_mdd": sa["mdd"],
                     "excess_ann": se["ann"], "excess_se": se["se"], "excess_t": se["t"],
                     "in_pos": (cnt["hours_long"] + cnt["hours_short"]) / (days * 24), "trips": cnt["trips"],
                     "rebal": cnt["rebal"], "liq": cnt["liq"],
                     **{f"{k}_ann": d[k].sum() / days * 365 for k in S.COMPONENTS}})
        comp.append(d)
    pc, pe = T.pooled(carry), T.pooled(excess)
    summ = {"pairs": len(rows), "carry": T.summarise(pc), "excess": T.summarise(pe),
            "pos_share": float(np.mean([r["excess_ann"] > 0 for r in rows])) if rows else float("nan"),
            "trips": int(sum(r["trips"] for r in rows))}
    return pd.DataFrame(rows), summ, pd.DataFrame({"carry": pc, "excess": pe})


def rule_name(rule):
    return rule[0] if rule[0] == "V0" else f"{rule[0]} W{rule[1]} in{rule[2]:.0%} out{rule[3]:.0%}"


def fmt(s):
    return f"{s['ann']*100:+.2f} % (SE {s['se']*100:.2f}, t {s['t']:.1f}, MDD {s['mdd']*100:.1f} %)"


def dev():
    ps = pairs(coins())
    D.OUT.mkdir(exist_ok=True)
    grid = []
    for w, e, eo in GRID:
        _, s, _ = evaluate(ps, ("V1", w, e, eo), *DEV)
        grid.append({"W": w, "E_in": e, "E_out": eo, "excess": s["excess"]["ann"], "excess_t": s["excess"]["t"],
                     "carry": s["carry"]["ann"], "trips": s["trips"]})
        print(grid[-1], flush=True)
    g = pd.DataFrame(grid)
    g.to_csv(D.OUT / "dev_grid.csv", index=False, float_format="%.5g")
    best = g["excess"].max()
    pick = g[g["excess"] >= best - 0.001].sort_values(["trips", "excess"], ascending=[True, False]).iloc[0]
    v1 = ("V1", int(pick["W"]), float(pick["E_in"]), float(pick["E_out"]))
    rows = {}
    for rule in (("V0",), v1, ("V2",) + v1[1:]):
        df, s, _ = evaluate(ps, rule, *DEV)
        df.to_csv(D.OUT / f"dev_{rule[0]}.csv", index=False, float_format="%.5g")
        rows[rule[0]] = s
        print(rule_name(rule), "carry", fmt(s["carry"]), "excess", fmt(s["excess"]), "pos", s["pos_share"])
    keep_v2 = rows["V2"]["excess"]["ann"] > rows["V1"]["excess"]["ann"]
    frozen = {"frozen_at": pd.Timestamp.now(tz="UTC").isoformat(), "coins": coins(), "venues": list(VENUES),
              "V1": list(v1), "keep_V2": bool(keep_v2), "y": Y, "m": 1 / 3, "theta": 0.15,
              "dev_excess": {k: v["excess"]["ann"] for k, v in rows.items()}}
    (D.OUT / "FROZEN.json").write_text(json.dumps(frozen, indent=1))
    print(json.dumps(frozen, indent=1))


def holdout():
    fz = json.loads((D.OUT / "FROZEN.json").read_text())
    ps = pairs(fz["coins"])
    v1 = tuple(fz["V1"])
    rules = [("V0",), v1] + ([("V2",) + v1[1:]] if fz["keep_V2"] else [])
    main = []
    for rule in rules:
        df, s, pdf = evaluate(ps, rule, *HOLD)
        df.to_csv(D.OUT / f"hold_{rule[0]}.csv", index=False, float_format="%.5g")
        pdf.to_csv(D.OUT / f"hold_{rule[0]}_pooled_daily.csv", float_format="%.6g")
        main.append({"rule": rule_name(rule), "carry": fmt(s["carry"]), "excess": fmt(s["excess"]),
                     "pos_share": s["pos_share"], "pairs": s["pairs"], "trips": s["trips"]})
        print(main[-1], flush=True)
    pd.DataFrame(main).to_csv(D.OUT / "hold_summary.csv", index=False)
    best = rules[-1]
    sens = []
    for name, kw in [("base", {}), ("maker", {"maker": True}), ("m=1/2", {"m": 0.5}), ("m=1/5", {"m": 0.2}),
                     ("borrow x2", {"borrow_mult": 2.0}), ("y=4%", {"idle_apr": 0.04}), ("y=5%", {"idle_apr": 0.05})]:
        for rule in (("V0",), best):
            _, s, _ = evaluate(ps, rule, *HOLD, **kw)
            sens.append({"case": name, "rule": rule_name(rule), "carry_ann": s["carry"]["ann"],
                         "excess_ann": s["excess"]["ann"], "excess_t": s["excess"]["t"], "mdd": s["carry"]["mdd"]})
    pd.DataFrame(sens).to_csv(D.OUT / "hold_sens.csv", index=False, float_format="%.5g")
    print(pd.DataFrame(sens).to_string(float_format=lambda x: f"{x:.4f}"))
    years(ps, rules)
    recent(fz, rules)


def years(ps, rules):
    rows = []
    for rule in rules:
        for w0, w1 in (DEV, HOLD):
            _, _, pdf = evaluate(ps, rule, w0, w1)
            for yr, g in pdf.groupby(pdf.index.year):
                rows.append({"rule": rule_name(rule), "year": yr, "days": len(g), "carry_ann": g["carry"].mean() * 365,
                             "excess_ann": g["excess"].mean() * 365})
    # descriptive: settled funding APR per coin/venue/year
    for (v, c), p in ps.items():
        ts = pd.to_datetime(p.fund_ts, utc=True)
        s = pd.Series(p.fund_rate, index=ts)
        s = s[(s.index >= DEV[0]) & (s.index < HOLD[1])]
        for yr, g in s.groupby(s.index.year):
            span = 366 if yr % 4 == 0 else 365
            rows.append({"rule": f"funding {v}:{c}", "year": yr, "days": span, "carry_ann": g.sum() / span * 365,
                         "excess_ann": float((g < 0).mean())})
    df = pd.DataFrame(rows)
    df.to_csv(D.OUT / "years.csv", index=False, float_format="%.5g")
    print(df[~df["rule"].str.startswith("funding")].to_string(float_format=lambda x: f"{x:.4f}"))


def recent(fz, rules):
    ok = pairs(fz["coins"], venues=("okx",), fund_start=OKX_START, kl_start=OKX_START)
    if not ok:
        return
    w0 = max(pd.to_datetime(p.fund_ts[0], utc=True) for p in ok.values()) + pd.Timedelta(days=30)
    w0 = w0.ceil("D")
    base = pairs(fz["coins"])
    rows = []
    for rule in rules:
        for name, ps in (("okx", ok), ("binance+bybit", base)):
            df, s, _ = evaluate(ps, rule, w0, HOLD[1])
            df.to_csv(D.OUT / f"recent_{name}_{rule[0]}.csv", index=False, float_format="%.5g")
            rows.append({"rule": rule_name(rule), "venues": name, "from": w0.date(), "carry": fmt(s["carry"]),
                         "excess": fmt(s["excess"]), "pos_share": s["pos_share"], "pairs": s["pairs"]})
    pd.DataFrame(rows).to_csv(D.OUT / "recent.csv", index=False)
    print(pd.DataFrame(rows).to_string())


def recorded():
    from lab.data.db import connect
    conn = connect()
    q = """select venue, coin, time_bucket('1 hour', ts) h, last(predicted_rate, ts) pr, avg(basis_bps) basis,
           stddev(basis_bps) basis_sd from arb_funding group by 1, 2, 3 order by 1, 2, 3"""
    rec = pd.read_sql(q, conn)
    rec["h"] = pd.to_datetime(rec["h"], utc=True)
    rows = []
    for (v, c), g in rec.groupby(["venue", "coin"]):
        f = D.funding(v, c, FUND_START if v != "okx" else OKX_START)
        f = f[f["ts"] >= g["h"].min() + pd.Timedelta(hours=1)]
        # predicted rate in the hour before a settlement vs the settled print
        prev = g.set_index("h")["pr"]
        m = f.assign(pred=f["ts"].map(lambda t: prev.get(t - pd.Timedelta(hours=1), np.nan))).dropna()
        b = g.set_index("h")["basis"]
        b8 = b.resample("8h").last().diff().dropna()
        rows.append({"venue": v, "coin": c, "hours": len(g), "settled_apr_pct": f["rate"].mean() * 3 * 365 * 100,
                     "pred_vs_settled_corr": m["pred"].corr(m["rate"]) if len(m) > 5 else np.nan,
                     "pred_minus_settled_bps": (m["pred"] - m["rate"]).abs().mean() * 1e4 if len(m) else np.nan,
                     "basis_mean_bps": b.mean(), "basis_sd_bps": b.std(), "basis_8h_change_sd_bps": b8.std(),
                     "intrahour_basis_sd_bps": g["basis_sd"].mean()})
    df = pd.DataFrame(rows)
    df.to_csv(D.OUT / "recorded.csv", index=False, float_format="%.4g")
    print(df.to_string(float_format=lambda x: f"{x:.3f}"))


if __name__ == "__main__":
    {"fetch": fetch, "dev": dev, "holdout": holdout, "recorded": recorded}[sys.argv[1]]()
