#!/usr/bin/env python3
"""S4-S01 signal analytics: predictive power of microstructure signals for forward mid returns.

Reads the recorded md_book (4 Hz top-20 snapshots) and md_trades (every print) of the main DB,
puts each (symbol, venue) on a 250 ms grid (last book of the bucket, trades summed by arrival
time), builds the signals from data known at the end of the bucket and measures how well each
predicts the venue's own mid return over the next 0.5 / 1 / 5 / 30 s:

* IC (Pearson) and rank IC (Spearman), hit rate (sign agreement when both are non-zero);
* R^2: in-sample = IC^2; out-of-sample = 1 - SSE / sum(y^2) of the in-sample OLS fit applied to
  the hold-out (benchmark: a zero forecast);
* split: chronological, first 70 % of the grid in-sample, last 30 % out-of-sample;
* "combined" = OLS on all signals of that venue.

Signals (bps or unitless, trailing windows):
  imb_l1, imb_l5    book imbalance (bid - ask) / (bid + ask), level 1 and levels 1-5
  micro_bps         microprice - mid (L1 size-weighted), bps of mid
  ofi_1s, ofi_5s    Cont-Kukanov-Stoikov L1 order-flow imbalance over 1 / 5 s, / mean L1 depth
  cvd_1s/5s/30s     signed trade volume / total volume (cum delta, normalised)
  large_5s          signed volume of prints >= the 99th size percentile over 5 s, / that size
  lead_gap_bps      (Binance mid - venue mid) minus its 30 s EWMA (non-Binance venues)
  lead_ret_1s       Binance mid return over the last 1 s, bps (non-Binance venues)

Overlapping 250 ms samples: the effective number of independent observations is about
n * 0.25 / horizon_s; the report flags |IC| below 2 / sqrt(n_eff) as noise.

usage: python signal_ic.py [--from 2026-11-23T00:00:00Z] [--to 2026-11-28T00:00:00Z] [--no-publish]
outputs: research/s4_signals/out/ic.csv, ic_summary.md; dashboard row research_results 'signal_ic'
"""
import argparse
import warnings
import math
import sys
from pathlib import Path

import numpy as np
import pandas as pd

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "common"))
import mmdb  # noqa: E402

warnings.filterwarnings("ignore", message="pandas only supports SQLAlchemy")
BUCKET_MS = 250
HORIZONS_S = [0.5, 1, 5, 30]
STALE_S = 2.0
SPLIT = 0.7
OUT = Path(__file__).parent / "out"

BOOK_SQL = """
WITH b AS (
  SELECT ts, bid_px[1] AS bp, ask_px[1] AS ap, bid_sz[1] AS bs, ask_sz[1] AS az,
         (SELECT coalesce(sum(x), 0) FROM unnest(bid_sz[1:5]) x) AS bs5,
         (SELECT coalesce(sum(x), 0) FROM unnest(ask_sz[1:5]) x) AS az5
  FROM md_book
  WHERE symbol = %(sym)s AND venue = %(venue)s AND ts >= %(t0)s AND ts < %(t1)s
    AND array_length(bid_px, 1) > 0 AND array_length(ask_px, 1) > 0
)
SELECT time_bucket('250 milliseconds', ts) AS b, max(ts) AS last_ts,
       last(bp, ts)::float8 AS bp, last(ap, ts)::float8 AS ap, last(bs, ts)::float8 AS bs,
       last(az, ts)::float8 AS az, last(bs5, ts)::float8 AS bs5, last(az5, ts)::float8 AS az5
FROM b GROUP BY 1 ORDER BY 1
"""

TRADE_SQL = """
SELECT time_bucket('250 milliseconds', recv_ts) AS b,
       sum(CASE WHEN side = 'BUY' THEN size ELSE -size END)::float8 AS signed,
       sum(size)::float8 AS vol,
       sum(CASE WHEN size >= %(thr)s THEN (CASE WHEN side = 'BUY' THEN size ELSE -size END) ELSE 0 END)::float8 AS large
FROM md_trades
WHERE symbol = %(sym)s AND venue = %(venue)s AND recv_ts >= %(t0)s AND recv_ts < %(t1)s
GROUP BY 1 ORDER BY 1
"""

P99_SQL = """
SELECT percentile_cont(0.99) WITHIN GROUP (ORDER BY size)::float8 FROM md_trades
WHERE symbol = %(sym)s AND venue = %(venue)s AND ts >= %(t0)s::timestamptz AND ts < %(t0)s::timestamptz + interval '12 hours'
"""


def load_venue(conn, sym, venue, t0, t1):
    q = {"sym": sym, "venue": venue, "t0": t0, "t1": t1}
    book = pd.read_sql(BOOK_SQL, conn, params=q, parse_dates=["b", "last_ts"]).set_index("b")
    with conn.cursor() as cur:
        cur.execute(P99_SQL, q)
        thr = cur.fetchone()[0] or 0.0
    trades = pd.read_sql(TRADE_SQL, conn, params={**q, "thr": thr}, parse_dates=["b"]).set_index("b")
    return book, trades, thr


def build_grid(book, trades):
    """250 ms grid from the first to the last book; books forward-filled with their age."""
    idx = pd.date_range(book.index[0], book.index[-1], freq=f"{BUCKET_MS}ms")
    g = book.reindex(idx)
    g["age_s"] = (idx.to_series() - g["last_ts"].ffill()).dt.total_seconds().values + BUCKET_MS / 1000
    g = g.ffill()
    t = trades.reindex(idx).fillna(0.0)
    return g.join(t)


def roll_sum(s, n):
    return s.rolling(n, min_periods=1).sum()


def features(g, lead_mid=None):
    f = pd.DataFrame(index=g.index)
    mid = (g.bp + g.ap) / 2
    f["mid"] = mid
    f["fresh"] = g.age_s <= STALE_S
    f["imb_l1"] = (g.bs - g.az) / (g.bs + g.az)
    f["imb_l5"] = (g.bs5 - g.az5) / (g.bs5 + g.az5)
    micro = (g.bp * g.az + g.ap * g.bs) / (g.bs + g.az)
    f["micro_bps"] = (micro - mid) / mid * 1e4
    # L1 OFI between consecutive snapshots (a repeated, forward-filled book adds 0).
    bp0, ap0, bs0, az0 = g.bp.shift(), g.ap.shift(), g.bs.shift(), g.az.shift()
    e = (g.bp >= bp0) * g.bs - (g.bp <= bp0) * bs0 - (g.ap <= ap0) * g.az + (g.ap >= ap0) * az0
    e = e.fillna(0.0)
    depth = ((g.bs + g.az) / 2).rolling(1200, min_periods=20).mean()  # 5 min
    for name, n in (("ofi_1s", 4), ("ofi_5s", 20)):
        f[name] = roll_sum(e, n) / depth
    for name, n in (("cvd_1s", 4), ("cvd_5s", 20), ("cvd_30s", 120)):
        v = roll_sum(g.vol, n)
        f[name] = (roll_sum(g.signed, n) / v).where(v > 0, 0.0)
    f["large_5s"] = roll_sum(g.large, 20)
    if lead_mid is not None:
        lm = lead_mid.reindex(g.index)
        gap = (lm - mid) / mid * 1e4
        f["lead_gap_bps"] = gap - gap.ewm(halflife=120, min_periods=20).mean()  # 30 s half-life
        f["lead_ret_1s"] = (lm / lm.shift(4) - 1) * 1e4
    for h in HORIZONS_S:
        k = int(h * 1000 / BUCKET_MS)
        fut = mid.shift(-k)
        ok = f["fresh"] & f["fresh"].shift(-k, fill_value=False)
        f[f"fwd_{h}"] = ((fut / mid - 1) * 1e4).where(ok)
    return f


SIGNALS = ["imb_l1", "imb_l5", "micro_bps", "ofi_1s", "ofi_5s", "cvd_1s", "cvd_5s", "cvd_30s", "large_5s",
           "lead_gap_bps", "lead_ret_1s"]


def stats(x_is, y_is, x_os, y_os):
    """IC, rank IC, hit rate (OOS) + in-sample and out-of-sample R^2 of a univariate OLS."""
    out = {}
    if len(x_is) < 100 or len(x_os) < 100 or np.std(x_is) == 0:
        return None
    b, a = np.polyfit(x_is, y_is, 1)
    pred = a + b * x_os
    out["ic_is"] = float(np.corrcoef(x_is, y_is)[0, 1])
    out["ic_oos"] = float(np.corrcoef(x_os, y_os)[0, 1]) if np.std(x_os) > 0 else float("nan")
    out["rank_ic_oos"] = float(pd.Series(x_os).rank().corr(pd.Series(y_os).rank()))
    nz = (np.sign(x_os) != 0) & (np.sign(y_os) != 0)
    out["hit_oos"] = float((np.sign(x_os[nz]) == np.sign(y_os[nz])).mean()) if nz.any() else float("nan")
    out["r2_is"] = out["ic_is"] ** 2
    out["r2_oos"] = float(1 - np.sum((y_os - pred) ** 2) / np.sum(y_os**2))
    out["beta"] = float(b)
    # Mean return captured by trading the sign of the OOS forecast, and the typical move size:
    # what a taker would earn per unit before spread and fees.
    out["capture_bps"] = float(np.mean(np.sign(pred) * y_os))
    out["abs_move_bps"] = float(np.mean(np.abs(y_os)))
    return out


def combined(F, cols, ycol, cut):
    d = F[cols + [ycol]].dropna()
    is_, os_ = d[d.index < cut], d[d.index >= cut]
    if len(is_) < 1000 or len(os_) < 1000:
        return None
    X = np.column_stack([np.ones(len(is_)), is_[cols].to_numpy()])
    coef, *_ = np.linalg.lstsq(X, is_[ycol].to_numpy(), rcond=None)
    Xo = np.column_stack([np.ones(len(os_)), os_[cols].to_numpy()])
    y = os_[ycol].to_numpy()
    pred = Xo @ coef
    yi = is_[ycol].to_numpy()
    r2_is = 1 - np.sum((yi - X @ coef) ** 2) / np.sum((yi - yi.mean()) ** 2)
    nz = (np.sign(pred) != 0) & (np.sign(y) != 0)
    return {
        "ic_is": float(math.sqrt(max(r2_is, 0))),
        "ic_oos": float(np.corrcoef(pred, y)[0, 1]),
        "rank_ic_oos": float(pd.Series(pred).rank().corr(pd.Series(y).rank())),
        "hit_oos": float((np.sign(pred[nz]) == np.sign(y[nz])).mean()),
        "r2_is": float(r2_is),
        "r2_oos": float(1 - np.sum((y - pred) ** 2) / np.sum(y**2)),
        "beta": float("nan"),
        "capture_bps": float(np.mean(np.sign(pred) * y)),
        "abs_move_bps": float(np.mean(np.abs(y))),
        "n_is": len(is_),
        "n_oos": len(os_),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--from", dest="t0", default="2026-11-23T00:00:00Z")
    ap.add_argument("--to", dest="t1", default="2026-11-28T00:00:00Z")
    ap.add_argument("--symbols", default="ETH/USDT,BTC/USDT")
    ap.add_argument("--venues", default="binance,coinbase,kraken")
    ap.add_argument("--no-publish", action="store_true")
    a = ap.parse_args()
    OUT.mkdir(exist_ok=True)
    conn = mmdb.connect()
    rows = []
    for sym in a.symbols.split(","):
        venues = a.venues.split(",")
        loaded = {v: load_venue(conn, sym, v, a.t0, a.t1) for v in venues}
        grids = {v: build_grid(b, t) for v, (b, t, _) in loaded.items() if len(b) > 1000}
        lead_mid = None
        if "binance" in grids:
            gb = grids["binance"]
            lead_mid = ((gb.bp + gb.ap) / 2).where(gb.age_s <= STALE_S)
        for v, g in grids.items():
            F = features(g, None if v == "binance" else lead_mid)
            cut = F.index[0] + (F.index[-1] - F.index[0]) * SPLIT
            cols = [c for c in SIGNALS if c in F]
            for h in HORIZONS_S:
                y = f"fwd_{h}"
                for c in cols:
                    d = F[[c, y]].replace([np.inf, -np.inf], np.nan).dropna()
                    is_, os_ = d[d.index < cut], d[d.index >= cut]
                    s = stats(is_[c].to_numpy(), is_[y].to_numpy(), os_[c].to_numpy(), os_[y].to_numpy())
                    if s:
                        rows.append({"symbol": sym, "venue": v, "signal": c, "horizon_s": h, "n_is": len(is_),
                                     "n_oos": len(os_), **s})
                Fc = F.replace([np.inf, -np.inf], np.nan)
                s = combined(Fc, cols, y, cut)
                if s:
                    rows.append({"symbol": sym, "venue": v, "signal": "combined", "horizon_s": h, **s})
            print(f"{sym} {v}: grid {len(F)} rows, p99 print {loaded[v][2]:.4g}, split at {cut}", file=sys.stderr)
    conn.close()
    df = pd.DataFrame(rows)
    df["n_eff_oos"] = (df.n_oos * BUCKET_MS / 1000 / df.horizon_s).round()
    df["noise_band"] = 2 / np.sqrt(df.n_eff_oos)
    df["significant"] = df.ic_oos.abs() > df.noise_band
    df.to_csv(OUT / "ic.csv", index=False, float_format="%.5g")
    write_summary(df, a)
    if not a.no_publish:
        payload = {
            "from": a.t0, "to": a.t1, "split": SPLIT, "bucket_ms": BUCKET_MS, "horizons_s": HORIZONS_S,
            "rows": [{k: (None if isinstance(v, float) and not math.isfinite(v) else v) for k, v in r.items()}
                     for r in df.to_dict("records")],
        }
        mmdb.publish("signal_ic", payload)
        print("published research_results.signal_ic", file=sys.stderr)


def write_summary(df, a):
    lines = [f"# Signal IC ({a.t0} .. {a.t1}, 250 ms grid, OOS = last 30 %)\n"]
    for sym in df.symbol.unique():
        for v in df.venue.unique():
            d = df[(df.symbol == sym) & (df.venue == v)]
            if d.empty:
                continue
            lines.append(f"\n## {sym} {v}\n")
            piv = d.pivot_table(index="signal", columns="horizon_s", values="ic_oos")
            r2 = d.pivot_table(index="signal", columns="horizon_s", values="r2_oos")
            hit = d.pivot_table(index="signal", columns="horizon_s", values="hit_oos")
            cap = d.pivot_table(index="signal", columns="horizon_s", values="capture_bps")
            hs = list(piv.columns)
            lines.append("| signal | " + " | ".join(f"IC {h}s" for h in hs) + " | " + " | ".join(f"R2oos {h}s" for h in hs)
                         + " | " + " | ".join(f"hit {h}s" for h in hs) + " | " + " | ".join(f"cap {h}s" for h in hs) + " |")
            lines.append("|---|" + "---:|" * (4 * len(hs)))
            for sig in piv.index:
                lines.append(f"| {sig} | " + " | ".join(f"{piv.loc[sig, h]:+.3f}" for h in hs) + " | "
                             + " | ".join(f"{r2.loc[sig, h]*100:+.2f}%" for h in hs) + " | "
                             + " | ".join(f"{hit.loc[sig, h]*100:.1f}%" for h in hs) + " | "
                             + " | ".join(f"{cap.loc[sig, h]:+.2f}" for h in hs) + " |")
    (OUT / "ic_summary.md").write_text("\n".join(lines) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
