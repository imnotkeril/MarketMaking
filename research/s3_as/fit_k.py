#!/usr/bin/env python3
"""S3-T01: fit lambda(delta) = A * exp(-k * delta) per (symbol, venue) from out/lambda_<window>.csv (fit_k.sql).

Least squares on ln lambda over delta in [DMIN, DMAX] bps where lambda > 0. Prints k per window (stability)
and the pooled fit (mean lambda over windows, weighted by seconds). delta and k are in bps / 1/bps.
usage: python fit_k.py [subdir of out/, e.g. train = the 6 windows before the 2026-12-07 hold-out]
"""
import csv
import sys
import math
from collections import defaultdict
from pathlib import Path

import numpy as np

OUT = Path(__file__).parent / "out" / (sys.argv[1] if len(sys.argv) > 1 else "")
DMIN, DMAX = 0.5, 6.0


def fit(points):
    pts = [(d, lam) for d, lam in points if DMIN <= d <= DMAX and lam > 1e-5]
    if len(pts) < 4:
        return float("nan"), float("nan"), float("nan")
    x = np.array([p[0] for p in pts])
    y = np.log(np.array([p[1] for p in pts]))
    slope, icpt = np.polyfit(x, y, 1)
    r2 = 1 - ((y - (slope * x + icpt)) ** 2).sum() / ((y - y.mean()) ** 2).sum()
    return -slope, math.exp(icpt), r2


def main():
    # rows[(sym, venue)][window] = [(delta, lambda, secs)]
    rows = defaultdict(lambda: defaultdict(list))
    for f in sorted(OUT.glob("lambda_*.csv")):
        win = f.stem.split("_", 1)[1]
        for r in csv.reader(f.open()):
            rows[(r[0], r[1])][win].append((float(r[2]), float(r[4]), int(r[3])))
    windows = sorted({w for v in rows.values() for w in v})
    print("| symbol | venue | " + " | ".join(f"k {w}" for w in windows) + " | pooled k (1/bps) | A (1/s) | R2 | lambda(1 bps) | lambda(3 bps) |")
    print("|---|---|" + "---:|" * (len(windows) + 5))
    for key in sorted(rows):
        per = {w: fit([(d, lam) for d, lam, _ in pts])[0] for w, pts in rows[key].items()}
        pool = defaultdict(lambda: [0.0, 0])
        for pts in rows[key].values():
            for d, lam, s in pts:
                pool[d][0] += lam * s
                pool[d][1] += s
        pooled = sorted((d, v[0] / v[1]) for d, v in pool.items() if v[1])
        k, a, r2 = fit(pooled)
        lam = dict(pooled)
        print(f"| {key[0]} | {key[1]} | " + " | ".join(f"{per.get(w, float('nan')):.2f}" for w in windows)
              + f" | **{k:.2f}** | {a:.3f} | {r2:.3f} | {lam.get(1.0, float('nan')):.4f} | {lam.get(3.0, float('nan')):.4f} |")


if __name__ == "__main__":
    main()
