#!/usr/bin/env python3
"""S4-A01 (a) cross-exchange spot arbitrage on recorded books (paper, read-only).

For every ordered venue pair (buy on A, sell on B) and symbol, on a 250 ms grid of the recorded
md_book (last snapshot per bucket, stale > 2 s dropped):

  raw gap   = (bid_B - ask_A) / mid * 1e4                          (bps, crossing the two books)
  net gap   = raw gap - taker_A - taker_B                           (both legs are IOC takers)
  executable= the gap is still >= the fees `latency_ms` later (same side prices at t + latency),
              size = min(ask size A, bid size B) at L1 (walking deeper is not modelled)

An opportunity episode = consecutive buckets with net gap > 0. Reports: share of time, episodes per
hour, median / p90 net gap, USD per episode at L1 size, and the same after the latency check.
Inventory / transfer costs are ignored (a real arb pre-funds both venues and rebalances); that
makes the numbers an upper bound.

usage: python cross_exchange.py [--from ..] [--to ..] [--latency-ms 150] [--no-publish]
"""
import argparse
import itertools
import sys
import warnings
from pathlib import Path

import numpy as np
import pandas as pd

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "common"))
import mmdb  # noqa: E402

warnings.filterwarnings("ignore", message="pandas only supports SQLAlchemy")
OUT = Path(__file__).parent / "out"
# Lowest retail taker, bps (config/config.yaml paper.fees; Gate.io from its fee page).
TAKER = {"binance": 7.5, "coinbase": 50.0, "kraken": 80.0, "gate": 10.0}

SQL = """
SELECT time_bucket('250 milliseconds', ts) AS b, max(ts) AS last_ts,
       last(bid_px[1], ts)::float8 AS bp, last(ask_px[1], ts)::float8 AS ap,
       last(bid_sz[1], ts)::float8 AS bs, last(ask_sz[1], ts)::float8 AS az
FROM md_book WHERE symbol = %(sym)s AND venue = %(venue)s AND ts >= %(t0)s AND ts < %(t1)s
  AND array_length(bid_px, 1) > 0 AND array_length(ask_px, 1) > 0
GROUP BY 1 ORDER BY 1
"""


def grid(conn, sym, venue, t0, t1):
    d = pd.read_sql(SQL, conn, params={"sym": sym, "venue": venue, "t0": t0, "t1": t1}, parse_dates=["b", "last_ts"])
    if d.empty:
        return None
    d = d.set_index("b")
    idx = pd.date_range(d.index[0], d.index[-1], freq="250ms")
    g = d.reindex(idx)
    age = (idx.to_series() - g.last_ts.ffill()).dt.total_seconds()
    g = g.ffill()
    return g[age.values <= 2.0]


def episodes(mask):
    """Number of runs of True."""
    m = mask.to_numpy().astype(np.int8)
    return int(((m[1:] == 1) & (m[:-1] == 0)).sum() + (m[:1] == 1).sum())


def analyse(ga, gb, fa, fb, lat_buckets):
    j = ga.join(gb, lsuffix="_a", rsuffix="_b", how="inner")
    if len(j) < 1000:
        return None
    mid = (j.bp_a + j.ap_a + j.bp_b + j.ap_b) / 4
    raw = (j.bp_b - j.ap_a) / mid * 1e4
    net = raw - fa - fb
    later = (j.bp_b.shift(-lat_buckets) - j.ap_a.shift(-lat_buckets)) / mid * 1e4 - fa - fb
    execu = (net > 0) & (later > 0)
    size = np.minimum(j.az_a, j.bs_b) * j.ap_a
    hours = len(j) * 0.25 / 3600
    pos = net[net > 0]
    return {
        "hours": round(hours, 1),
        "raw_gap_p50": float(raw.median()),
        "raw_gap_p99": float(raw.quantile(0.99)),
        "raw_gt0_pct": float((raw > 0).mean() * 100),
        "net_gt0_pct": float((net > 0).mean() * 100),
        "episodes_per_h": episodes(net > 0) / hours,
        "net_p50_when_pos": float(pos.median()) if len(pos) else None,
        "net_p90_when_pos": float(pos.quantile(0.9)) if len(pos) else None,
        "l1_usd_p50_when_pos": float(size[net > 0].median()) if len(pos) else None,
        "exec_after_latency_pct": float(execu.mean() * 100),
        "exec_episodes_per_h": episodes(execu) / hours,
        "usd_per_h_upper": float((net.clip(lower=0) / 1e4 * size)[execu].groupby((~execu).cumsum()[execu]).first().sum() / hours),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--from", dest="t0", default="2026-11-23T00:00:00Z")
    ap.add_argument("--to", dest="t1", default="2026-11-28T00:00:00Z")
    ap.add_argument("--symbols", default="BTC/USDT,ETH/USDT")
    ap.add_argument("--venues", default="binance,coinbase,kraken")
    ap.add_argument("--latency-ms", type=int, default=150)
    ap.add_argument("--no-publish", action="store_true")
    a = ap.parse_args()
    OUT.mkdir(exist_ok=True)
    conn = mmdb.connect()
    lat = max(1, round(a.latency_ms / 250))
    rows = []
    for sym in a.symbols.split(","):
        g = {v: grid(conn, sym, v, a.t0, a.t1) for v in a.venues.split(",")}
        for va, vb in itertools.permutations([v for v in g if g[v] is not None], 2):
            for fee_case, fa, fb in (("retail taker", TAKER[va], TAKER[vb]), ("zero fee", 0.0, 0.0)):
                r = analyse(g[va], g[vb], fa, fb, lat)
                if r:
                    rows.append({"symbol": sym, "buy": va, "sell": vb, "fees": fee_case, "fee_bps": fa + fb, **r})
        print(sym, "done", file=sys.stderr)
    conn.close()
    df = pd.DataFrame(rows)
    df.to_csv(OUT / "cross_exchange.csv", index=False, float_format="%.4g")
    print(df.to_string(index=False, float_format=lambda x: f"{x:.3g}"))
    if not a.no_publish:
        cols = ["symbol", "buy", "sell", "fees", "fee_bps", "raw_gap_p50", "raw_gt0_pct", "net_gt0_pct", "episodes_per_h",
                "net_p50_when_pos", "exec_after_latency_pct", "usd_per_h_upper"]
        clean = df[cols].astype(object).where(df[cols].notna(), None)
        mmdb.publish("arbitrage_cross", {"from": a.t0, "to": a.t1, "latency_ms": a.latency_ms,
                                         "columns": cols, "rows": clean.values.tolist()})


if __name__ == "__main__":
    main()
