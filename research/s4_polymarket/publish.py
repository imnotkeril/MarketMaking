#!/usr/bin/env python3
"""Publishes S4-P01 results (out/paper_mm.csv from paper_mm.py) to the dashboard as research_results
kind 'polymarket' (generic {title, summary, tables} payload). Called by paper_mm.py unless --no-publish.

usage: python publish.py
"""
import sys
from pathlib import Path

import pandas as pd

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "common"))
import mmdb  # noqa: E402

OUT = Path(__file__).parent / "out"


def rnd(v, n=2):
    return None if pd.isna(v) else round(float(v), n)


def label(slug):
    return slug if len(slug) <= 44 else slug[:30] + ".." + slug[-12:]


def main():
    df = pd.read_csv(OUT / "paper_mm.csv")
    df["reward_day"] = df.reward / df.hours * 24
    df["apr_pct"] = df.reward_day * 365 / df.capital * 100
    best = df.loc[df.groupby("market").net.idxmax()].sort_values("pool_day", ascending=False)
    best_rows = [
        [label(r.market), rnd(r.pool_day, 0), rnd(r.v_c, 1), rnd(r.d_c, 2), rnd(r.size, 0), int(r.fills),
         rnd(r.trade_pnl), rnd(r.markout600), rnd(r.mean_share * 100, 2), rnd(r.reward_day), rnd(r.apr_pct, 0)]
        for r in best.itertuples()
    ]
    grid = df.groupby("d_c").agg(runs=("net", "size"), fills=("fills", "sum"), trade_pnl=("trade_pnl", "sum"),
                                 reward=("reward", "sum"), share=("mean_share", "mean")).reset_index()
    grid_rows = [[rnd(r.d_c, 2), int(r.runs), int(r.fills), rnd(r.trade_pnl), rnd(r.reward), rnd(r.share * 100, 2)]
                 for r in grid.itertuples()]
    hours = rnd(df.hours.max(), 1)
    payload = {
        "title": "Polymarket paper MM with liquidity rewards (S4-P01)",
        "summary": [
            f"{hours} h of public CLOB WS events on 10 rewarded markets (7 pools $500-1000/day, 3 pools $3/day); "
            "offline replay, honest queue fills, 500 ms latency, rewards per docs.polymarket.com (S = ((v-s)/v)^2, "
            "Q_min with c = 3, 1 sample/min).",
            "Fills are rare: 0-52 trades per market in 3 h; most quotes never trade. Trade P&L and markouts are cents to "
            "tens of dollars - adverse selection was not visible in this quiet window (no news jumps).",
            "Rewards dominate: a 600-share two-sided quote 1 c from mid takes ~1-2 % of a $500-1000/day pool = $4-18/day "
            "on ~$600 capital (a lower bound: the crowd is scored as one maker). The risk is a resolution / news jump on "
            "the inventory, which 3 h cannot measure.",
        ],
        "tables": [
            {"title": "Best setting per market (max reward + trade P&L)",
             "columns": ["market", "pool $/day", "v c", "d c", "size", "fills", "trade P&L $", "markout 10m $",
                         "share %", "reward $/day", "reward APR %"],
             "rows": best_rows,
             "note": "capital ~ size x $1 (YES bid + NO bid); APR = reward only, annualised from a few hours"},
            {"title": "By quote offset (all markets and sizes)",
             "columns": ["d c", "runs", "fills", "trade P&L $", "reward $", "mean share %"],
             "rows": grid_rows},
        ],
    }
    mmdb.publish("polymarket", payload)
    print(f"published polymarket ({len(best_rows)} + {len(grid_rows)} rows)")


if __name__ == "__main__":
    main()
