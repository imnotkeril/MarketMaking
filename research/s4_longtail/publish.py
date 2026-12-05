#!/usr/bin/env python3
"""Publishes S4-L01 results (out/longtail.csv, appended by paper_mm.py --csv) to the dashboard as
research_results kind 'longtail' (generic {title, summary, tables} payload).

usage: python publish.py
"""
import sys
from pathlib import Path

import pandas as pd

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "common"))
import mmdb  # noqa: E402

OUT = Path(__file__).parent / "out"


def rnd(v, n=1):
    return None if pd.isna(v) else round(float(v), n)


def main():
    df = pd.read_csv(OUT / "longtail.csv")
    df = df[df.fills > 0]
    rows = [
        [r.symbol, "touch+1" if r.improve else ("touch" if r.h_bps == 0 else f"{r.h_bps:g} bps"), rnd(r.fee_bps, 0),
         rnd(r.median_spread_bps), int(r.fills), rnd(r.notional_usd, 0), rnd(r.edge_bps), rnd(r.markout_5s_bps),
         rnd(r.pnl_nofee_bps), rnd(r.net_bps), rnd(r.pnl_usd, 2)]
        for r in df.sort_values(["symbol", "fee_bps", "improve", "h_bps"]).itertuples()
    ]
    payload = {
        "title": "Long-tail venue MM on Gate.io (S4-L01) vs majors",
        "summary": [
            f"{df.hours.max():.1f} h of recorded Gate.io public WS books + trades (XTEN, MEME, ELIZAOS, BTC vs USDT); offline "
            "replay with the honest queue model, 250 ms latency, $100 quotes, $500-600 inventory cap.",
            "Long-tail spreads are 28-46 bps and we capture 11-23 bps of edge per fill, but the 5 s markout takes 10-29 bps "
            "back: before fees XTEN / ELIZAOS lose (-10..-39 bps), MEME makes +4..+17 (touch +16.6).",
            "At the retail Gate fee (10 bps maker, VIP0) only MEME at the touch stays positive (+6.6 bps, $9.5 in 3.5 h); at "
            "20 bps everything with a real sample loses. Majors (S4-H01 honest): -1.3..-1.8 bps before fees, -15..-16 after - the long tail "
            "trades a bigger spread for bigger adverse selection, it is not free money.",
        ],
        "tables": [{
            "title": "Paper MM per coin, quote distance and maker fee",
            "columns": ["symbol", "quote", "fee bps", "spread bps", "fills", "notional $", "edge bps", "markout 5s bps",
                        "P&L no fee bps", "net bps", "P&L $"],
            "rows": rows,
            "note": "edge = vs mid at fill; P&L = cash + inventory at the last mid; bps of filled notional",
        }],
    }
    mmdb.publish("longtail", payload)
    print(f"published longtail ({len(rows)} rows)")


if __name__ == "__main__":
    main()
