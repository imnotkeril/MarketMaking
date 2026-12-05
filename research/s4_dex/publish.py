#!/usr/bin/env python3
"""Publishes S4-D01 results to the dashboard as research_results kind 'dex' (generic {title, summary, tables}):
out/uni_v3_lp.csv + out/uni_v3_monthly.csv + out/uni_v3_meta.json (uni_v3_lp.py) and out/hl_mm.csv
(research/s4_longtail/paper_mm.py --venue hyperliquid --csv ...).

usage: python publish.py
"""
import json
import sys
from pathlib import Path

import pandas as pd

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "common"))
import mmdb  # noqa: E402

OUT = Path(__file__).parent / "out"


def rnd(v, n=1):
    return None if pd.isna(v) else round(float(v), n)


def main():
    lp = pd.read_csv(OUT / "uni_v3_lp.csv")
    mo = pd.read_csv(OUT / "uni_v3_monthly.csv")
    meta = json.loads((OUT / "uni_v3_meta.json").read_text())
    hl = pd.read_csv(OUT / "hl_mm.csv")
    hl = hl[(hl.fee_bps == 1.5) & (hl.fills > 0)]
    lp_rows = [[str(r.width_pct), r.mode, rnd(r.in_range_pct), int(r.recenters), rnd(r.fees_apr), rnd(r.lvr_apr),
                rnd(r.costs_apr), rnd(r.hedged_net_apr), rnd(r.fees_over_lvr, 2), rnd(r.unhedged_vs_hodl_pct)]
               for r in lp.itertuples()]
    mo_rows = [[r.month, rnd(r.days), rnd(r.pool_vol_usd_day / 1e6), rnd(r.sigma_pct), rnd(r.fees_apr), rnd(r.lvr_apr),
                rnd(r.fees_over_lvr, 2)] for r in mo.itertuples()]
    hl_rows = [[r.symbol.split("/")[0], "touch" if r.h_bps == 0 else f"{r.h_bps:g} bps", rnd(r.median_spread_bps, 2),
                int(r.fills), rnd(r.notional_usd, 0), rnd(r.edge_bps, 2), rnd(r.markout_5s_bps, 2),
                rnd(r.pnl_nofee_bps, 2), rnd(r.net_bps, 2), rnd(r.pnl_usd, 2)]
               for r in hl.sort_values(["symbol", "h_bps"]).itertuples()]
    payload = {
        "title": "DEX (S4-D01): Uniswap v3 LP fees vs LVR, Hyperliquid order-book paper MM",
        "summary": [
            f"Uniswap v3 WETH/USDC 0.05 %: {meta['from'][:10]}..{meta['to'][:10]} ({meta['minutes'] // 1440} d), pool volume "
            f"${meta['pool_volume_usd_per_day'] / 1e6:.0f}M/day, sigma {meta['sigma_annual_pct']} %. Full-range LVR "
            f"{lp[lp.width_pct == 'full'].lvr_apr.iloc[0]:.1f} % APR vs sigma^2/8 = {meta['full_range_lvr_theory_apr']} % "
            "(model check). Fees / LVR ~4 at every width - with the pool liquidity held at today's snapshot, which "
            "misses JIT liquidity, so the fee side is an upper bound.",
            "Width is leverage, not edge: a narrow range multiplies fees and LVR alike; static narrow ranges leave the "
            "range within days and become a one-sided ETH bet; recentring pays the pool fee + gas each time.",
            f"Hyperliquid perps ({hl.hours.max():.1f} h, bbo + l2 depth, 250 ms latency, maker 1.5 bps base tier): quoting the "
            "touch loses 1.5-7.7 bps per fill before fees (BTC / ETH -1.5..-1.6, like Binance majors in S4-H01); wider quotes "
            "fill rarely and their P&L is inventory drift.",
        ],
        "tables": [
            {"title": "Uniswap v3 LP by range half-width ($10k, gas $5 per recenter)",
             "columns": ["width %", "mode", "in range %", "recenters", "fees APR %", "LVR APR %", "costs APR %",
                         "hedged net APR %", "fees / LVR", "unhedged vs HODL %"],
             "rows": lp_rows,
             "note": "hedged net = fees - LVR - costs; pool liquidity constant (one eth_call) -> fee share is an upper bound"},
            {"title": "Uniswap v3 full range by month", "columns": ["month", "days", "pool vol $M/day", "sigma %",
                                                                     "fees APR %", "LVR APR %", "fees / LVR"],
             "rows": mo_rows},
            {"title": "Hyperliquid paper MM (maker 1.5 bps)",
             "columns": ["coin", "quote", "spread bps", "fills", "notional $", "edge bps", "markout 5s bps",
                         "P&L no fee bps", "net bps", "P&L $"],
             "rows": hl_rows,
             "note": "zero maker fee (>$500M 14 d volume) = the 'no fee' column; top makers get -0.1..-0.3 bps rebates"},
        ],
    }
    mmdb.publish("dex", payload)
    print(f"published dex ({len(lp_rows)} + {len(mo_rows)} + {len(hl_rows)} rows)")


if __name__ == "__main__":
    main()
