"""PM-02 data: every pm_* table the paper rewards maker (`pm_bot`) wrote since 2026-12-06.

Read-only session (lab.data.db), cached as pickles under pm_02/out/cache (git-ignored); `--refresh` re-reads.
Times are UTC pandas Timestamps; prices are YES-token probabilities, sizes shares, money USD.
"""
import sys
from pathlib import Path

import numpy as np
import pandas as pd

HERE = Path(__file__).resolve().parent
OUT = HERE / "out"
CACHE = OUT / "cache"

SQL = {
    "markets": "select condition_id, question, slug, tick::float8 tick, min_order_size::float8 min_order_size, "
               "rate_per_day::float8 rate_per_day, min_size::float8 min_size, max_spread_c::float8 max_spread_c, "
               "end_date, updated_at from pm_markets",
    "rewards": "select ts, run_id, condition_id, adj_mid, our_q, crowd_q, share, usd from pm_rewards order by ts",
    "fills": "select ts, run_id, condition_id, side, price::float8 price, size::float8 size, through, mid::float8 mid "
             "from pm_fills order by ts",
    "pnl": "select ts, run_id, condition_id, mid, inventory, cash, trade_pnl, rewards_usd, worst_loss from pm_pnl order by ts",
    "events": "select ts, run_id, condition_id, kind, detail from pm_risk_events order by ts",
    "prints": "select ts, recv_ts, condition_id, price::float8 price, size::float8 size, taker, from_no from pm_prints order by ts",
    "quotes": "select ts, run_id, condition_id, side, price::float8 price, size::float8 size, reason from pm_quotes order by ts",
    "book": "select ts, condition_id, bid_px::float8[] bid_px, bid_sz::float8[] bid_sz, ask_px::float8[] ask_px, "
            "ask_sz::float8[] ask_sz from pm_book order by ts",
}


def _load(name, refresh=False):
    path = CACHE / f"{name}.pkl"
    if path.exists() and not refresh:
        return pd.read_pickle(path)
    from lab.data.db import connect, frame
    conn = connect()
    try:
        df = frame(conn, SQL[name])
    finally:
        conn.close()
    for c in ("ts", "recv_ts", "end_date", "updated_at"):
        if c in df:
            df[c] = pd.to_datetime(df[c], utc=True)
    if name == "book":
        for c in ("bid_px", "bid_sz", "ask_px", "ask_sz"):
            df[c] = [np.asarray(v, dtype=float) for v in df[c]]
    CACHE.mkdir(parents=True, exist_ok=True)
    df.to_pickle(path)
    return df


def load(names=tuple(SQL), refresh=False):
    return {n: _load(n, refresh) for n in names}


if __name__ == "__main__":
    d = load(refresh="--refresh" in sys.argv)
    for k, v in d.items():
        span = f"{v['ts'].min()} -> {v['ts'].max()}" if "ts" in v else ""
        print(f"{k:8s} {len(v):>8d} {span}")
