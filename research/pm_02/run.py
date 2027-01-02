"""PM-02: all numbers of research/pm_02/REPORT.md from the recorded pm_* tables (read-only).

  PYTHONPATH=research python -m pm_02.run [--refresh] [--replay]

Writes research/pm_02/out/tables.md (git-ignored) and prints it. `--refresh` re-reads the database; `--replay` adds the
small quote-distance / size / guard replay (sweep.py runs the full grid). Light: ~1 min on cached data, one process.
"""
import re
import sys

import numpy as np
import pandas as pd

from pm_02 import analysis as A
from pm_02 import policy as P
from pm_02.data import OUT, load

USABLE_MIN = 12 * 60  # a day enters the $/day statistics with >= 12 h of reward samples (scaled to 24 h)
SPLIT = pd.Timestamp("2026-12-15", tz="UTC")  # first / second half for the out-of-sample check of the rules

RULES = [
    P.Rule(),
    P.Rule(cap_usd=100),
    P.Rule(inv_rule="cost", cap_usd=300),
    P.Rule(inv_rule="cost", cap_usd=100),
    P.Rule(inv_rule="shares", cap_k=4),
    P.Rule(inv_rule="shares", cap_k=2),
    P.Rule(inv_rule="shares", cap_k=1),
    P.Rule(stop_usd=25),
    P.Rule(stop_usd=50),
    P.Rule(stop_usd=100),
    P.Rule(trend_c=3, trend_h=6),
    P.Rule(trend_c=5, trend_h=6),
    P.Rule(trend_c=10, trend_h=6),
    P.Rule(trend_c=5, trend_h=2),
    P.Rule(trend_c=5, trend_h=24),
    P.Rule(inv_rule="shares", cap_k=2, trend_c=5, trend_h=6),
    P.Rule(inv_rule="shares", cap_k=2, trend_c=5, trend_h=6, stop_usd=50),
]


def md(df, floatfmt=2):
    df = df.copy()
    head = "| " + " | ".join([df.index.name or ""] + [str(c) for c in df.columns]) + " |"
    lines = [head, "|" + "---|" * (len(df.columns) + 1)]
    for idx, row in df.iterrows():
        cells = []
        for v in row:
            if isinstance(v, (float, np.floating)):
                cells.append("" if not np.isfinite(v) else f"{v:.{floatfmt}f}")
            else:
                cells.append(str(v))
        lines.append("| " + " | ".join([str(idx)] + cells) + " |")
    return "\n".join(lines)


def stats_line(name, x):
    mu, se, n = A.mean_se(x)
    return f"| {name} | {mu:.2f} | {se:.2f} | {n} | {mu - 2 * se:.2f} .. {mu + 2 * se:.2f} |"


def daily_rule(rew, cov):
    dd = P.daily(rew).join(cov[["minutes"]], how="right").fillna(0)
    dd["net"] = dd.rewards + dd.trade
    return dd


def selector_check(d, rw):
    """Each 'selected' event = one stint until the market's next selection / the end of its run: estimate vs realised."""
    e = d["events"]
    sel = e[e.kind == "selected"].copy()
    pat = re.compile(r"pool \$(\d+)/day; est share ([\d.]+) %, \$([\d.]+)/day")
    ext = sel.detail.str.extract(pat).astype(float)
    sel = sel.assign(pool=ext[0], est_share=ext[1] / 100.0, est_day=ext[2]).dropna(subset=["est_day"])
    out = []
    for _, s in sel.iterrows():
        r = rw[(rw.run_id == s.run_id) & (rw.condition_id == s.condition_id) & (rw.ts >= s.ts)]
        if len(r) < 60:
            continue
        out.append({"cond": s.condition_id, "ts": s.ts, "pool": s.pool, "est_share": s.est_share, "est_day": s.est_day,
                    "hours": len(r) / 60.0, "real_share": r.share.mean(), "real_day": r.usd_c.sum() / (len(r) / 1440.0)})
    return pd.DataFrame(out)


def main():
    refresh = "--refresh" in sys.argv
    d = load(refresh=refresh)
    out = []
    w = out.append

    cov = A.coverage(d)
    runs = A.runs(d)
    w("## Coverage\n")
    w(f"runs: {len(runs)} (each restart flattens paper inventory at the mark); "
      f"recorded {cov.minutes.sum() / 60:.1f} h over {len(cov)} calendar days\n")
    w(md(cov[["hours", "markets", "runs"]].rename(index=lambda t: t.strftime("%m-%d")), 1))

    rw = A.rewards(d)
    cap = A.capital(d)
    fills = A.markouts(d)
    dl = A.daily(d, rw, cap)

    w("\n## Rewards by scenario (USD, whole recording)\n")
    tot = rw[["usd_c", "usd_p", "usd_o"]].sum()
    w(f"central {tot.usd_c:.2f}, pessimistic {tot.usd_p:.2f}, optimistic {tot.usd_o:.2f}; "
      f"quoting {rw.quoting.mean() * 100:.1f} % of samples; mean share when quoting {rw[rw.quoting].share.mean() * 100:.1f} %\n")

    pm = A.per_market(d, rw, fills, cap)
    pm["question"] = pm.question.str.slice(0, 44)
    cols = ["question", "hours", "pool", "share", "rew_c", "rew_p", "rew_o", "fills", "trade", "mo_2h", "net_c",
            "net_c_per_day", "capital", "worst_max"]
    t = pm[cols].copy()
    t["share"] = t.share * 100
    t.index = range(1, len(t) + 1)
    t.index.name = "#"
    w("\n## Per market (sorted by central rewards)\n")
    w(md(t.head(25), 1))
    w(f"\n(+{max(len(t) - 25, 0)} smaller markets; all {len(t)} sum: rewards {pm.rew_c.sum():.1f}, trade {pm.trade.sum():.1f})")

    w("\n## Fills and markouts (USD; c/share over the fills with a mid at that horizon)\n")
    cols = ["edge"] + [f"mo_{h}" for h in A.HORIZONS]
    mo = pd.DataFrame({"usd": fills[cols].sum(), "fills": fills[cols].notna().sum(),
                       "c_per_share": [fills[c].sum() / fills.loc[fills[c].notna(), "size"].sum() * 100 for c in cols]})
    mo.index.name = "horizon"
    w(f"fills {len(fills)}, shares {fills['size'].sum():.0f}, notional ${(fills['size'] * fills.price).sum():.0f}, "
      f"through {fills.through.mean() * 100:.0f} %\n")
    w(md(mo, 3))

    ex = A.exposure(cap)
    capt = cap.groupby("ts").capital.sum()
    w("\n## Capital and worst case (sum over markets per minute, USD)\n")
    w(f"capital p50 {capt.median():.0f}, mean {capt.mean():.0f}, max {capt.max():.0f}; "
      f"worst case (all positions resolve against us) p50 {ex.median():.0f}, p95 {ex.quantile(.95):.0f}, max {ex.max():.0f}")

    w("\n## Daily (USD; *_24h scaled to 24 h of recording)\n")
    dt = dl[["minutes", "markets", "rew_c", "rew_p", "rew_o", "trade", "net_c", "capital", "net_c_24h"]].copy()
    dt["net_per_k"] = dt.net_c_24h / dt.capital * 1000
    dt.index = dt.index.strftime("%m-%d")
    w(md(dt, 1))
    use = dl[dl.minutes >= USABLE_MIN]
    w(f"\nusable days (>= {USABLE_MIN // 60} h): {len(use)}; full days (>= 20 h): {int(dl.full.sum())}\n")
    w("| per 24 h | mean | SE | days | mean +- 2 SE |\n|---|---|---|---|---|")
    w(stats_line("rewards central $", use.rew_c_24h))
    w(stats_line("rewards pessimistic $", use.rew_p_24h))
    w(stats_line("rewards optimistic $", use.rew_o_24h))
    w(stats_line("trade P&L $", use.trade_24h))
    w(stats_line("net central $", use.net_c_24h))
    w(stats_line("net pessimistic $", use.net_p_24h))
    w(stats_line("net central $ per $1k capital", use.net_c_24h / use.capital * 1000))

    w("\n## Guards: reward samples by state (forgone = pm_bot's mean $ per quoting minute of that market)\n")
    g = A.guard_minutes(d, rw)
    g["hours"] = g.minutes / 60.0
    w(md(g[["hours", "forgone_usd"]], 1))

    w("\n## Inventory / stop / trend rules (censoring pm_bot's own fills)\n")
    mids = A.book_mid(d)
    rows, per_day = [], {}
    for rule in RULES:
        res, kf, rew = P.evaluate(d, rw, fills, rule, mids)
        dd = daily_rule(rew, cov)
        u = dd[dd.minutes >= USABLE_MIN]
        n24 = (u.net * 1440.0 / u.minutes)
        mu, se, n = A.mean_se(n24)
        first = rew[rew.ts < SPLIT]
        second = rew[rew.ts >= SPLIT]
        h1, h2 = P.daily(first), P.daily(second)
        rows.append({"rule": rule.label(), "fills kept": int(res.kept.sum()), "rewards": res.rewards.sum(),
                     "trade": res.trade.sum(), "net": res.rewards.sum() + res.trade.sum(),
                     "net/24h": mu, "SE": se, "net H1": (h1.rewards + h1.trade).sum(), "net H2": (h2.rewards + h2.trade).sum(),
                     "max worst": rew.groupby("t").worst.sum().max()})
        per_day[rule.label()] = n24
    rt = pd.DataFrame(rows).set_index("rule")
    w(md(rt, 1))
    w(f"\nH1 = before {SPLIT:%m-%d}, H2 = from {SPLIT:%m-%d} (trade P&L of a run crossing the split is split by the mark).")

    sc = selector_check(d, rw)
    if len(sc):
        from scipy.stats import spearmanr
        rho = spearmanr(sc.est_day, sc.real_day).statistic
        w("\n## Selector: estimate at selection vs realised (stints >= 1 h)\n")
        w(f"stints {len(sc)}, Spearman(est $/day, real $/day) = {rho:.2f}; median real/est = "
          f"{(sc.real_day / sc.est_day.where(sc.est_day > 0)).median():.2f}; "
          f"est share {sc.est_share.median() * 100:.1f} % vs real {sc.real_share.median() * 100:.1f} % (medians)")
        q = pd.qcut(sc.est_day, 4, duplicates="drop")
        w(md(sc.groupby(q, observed=True).agg(stints=("real_day", "size"), est_day=("est_day", "mean"),
                                               real_day=("real_day", "mean"), real_share=("real_share", "mean")), 2))

    if "--replay" in sys.argv:
        from pm_02 import sweep
        w("\n## Replay (quote distance / size / guards), relative to the replay's own base\n")
        w(md(sweep.run_grid(d, rw, small=True), 1))

    text = "\n".join(out) + "\n"
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / "tables.md").write_text(text, encoding="utf-8")
    print(text)


if __name__ == "__main__":
    main()
