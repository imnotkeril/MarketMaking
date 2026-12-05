#!/usr/bin/env python3
"""Publishes S4-A01 results (out/cross_exchange.csv + out/funding_carry.csv) to the dashboard
as research_results kind 'arbitrage' (generic {title, summary, tables} payload).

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


def main():
    cx = pd.read_csv(OUT / "cross_exchange.csv")
    fc = pd.read_csv(OUT / "funding_carry.csv")
    cross_rows = [
        [r.symbol.split("/")[0], f"{r.buy} -> {r.sell}", r.fees, rnd(r.fee_bps, 1), rnd(r.raw_gt0_pct), rnd(r.net_gt0_pct, 3),
         rnd(r.episodes_per_h, 1), rnd(r.net_p50_when_pos), rnd(r.exec_after_latency_pct, 3), rnd(r.usd_per_h_upper)]
        for r in cx.itertuples()
    ]
    carry_rows = [
        [r.coin, r.venue, rnd(r.funding_apr_pct), rnd(r.neg_share_pct, 1), rnd(r.always_net_apr_taker),
         rnd(r.always_net_apr_maker), rnd(r.switch_net_apr_maker), int(r.switches), rnd(r.basis_now_bps)]
        for r in fc.itertuples()
    ]
    payload = {
        "title": "Arbitrage (S4-A01): cross-exchange spot gaps and spot-perp funding carry",
        "summary": [
            "Cross-exchange: 52 h of recorded L1 books 2026-11-23..28, 250 ms grid, both legs taker, 150 ms latency check, L1 size; upper bound (no transfer / inventory cost).",
            "At retail taker fees (57.5-130 bps round trip) no pair is ever profitable after latency; with zero fees Binance<->Kraken shows $30-70/h upper bound - the edge belongs to fee-free / VIP takers.",
            "Funding carry (long spot + short perp, 90 d, Binance / Bybit / OKX): BTC 4.7-5.4 % funding APR -> ~3 % net on capital; ETH ~2 %, SOL / DOGE 1-3 %; trailing-mean switching is worse. Below T-bills.",
        ],
        "tables": [
            {
                "title": "Cross-exchange spot gaps (buy on A, sell on B)",
                "columns": ["sym", "route", "fees", "fee bps", "raw gap>0 %", "net>0 %", "episodes/h", "net p50 bps",
                            "exec after lat %", "$/h upper"],
                "rows": cross_rows,
                "note": "net = raw cross gap - both taker fees; exec = still positive 150 ms later",
            },
            {
                "title": "Spot-perp funding carry, last 90 days",
                "columns": ["coin", "venue", "funding APR %", "neg prints %", "net APR taker", "net APR maker",
                            "switching APR", "switches", "basis now bps"],
                "rows": carry_rows,
                "note": "net APR on capital = notional + perp margin at 3x; costs 25 (taker) / 19 (maker) bps per round trip",
            },
        ],
    }
    mmdb.publish("arbitrage", payload)
    print(f"published arbitrage ({len(cross_rows)} + {len(carry_rows)} rows)")


if __name__ == "__main__":
    main()
