"""LEAD-01 step 3: one long window split into hours, for an SE when a set has a single window (bin d07b).

usage: python hours.py <venue> <label> [from to]   e.g. python hours.py bin d07b 2026-12-07T08:00:00Z 2026-12-07T14:00:00Z
Per hour: gross $ = change of (equity + fees) over the hour (equity.csv, open position marked), notional from
fills.csv; delta = variant - base per hour (paired), mean (SE = sd / sqrt(hours)). Hours are not independent
(inventory carries over), so the SE is a rough guide. Prints a markdown table.
"""
import csv
import math
import statistics as st
import sys
from datetime import datetime, timedelta
from pathlib import Path

OUT = Path(__file__).resolve().parent / "out"


def ts(s):
    return datetime.fromisoformat(s.replace("Z", "+00:00"))


def hourly(run, start, hours):
    edges = [start + timedelta(hours=i) for i in range(hours + 1)]
    g = [None] * (hours + 1)
    with open(run / "equity.csv") as f:
        rows = [(ts(r["ts"]), float(r["equity"]) + float(r["fees"])) for r in csv.DictReader(f)]
    for i, e in enumerate(edges):  # last sample at or before the edge
        g[i] = [v for t, v in rows if t <= e][-1]
    notional = [0.0] * hours
    with open(run / "fills.csv") as f:
        for r in csv.DictReader(f):
            k = int((ts(r["ts"]) - start).total_seconds() // 3600)
            if 0 <= k < hours:
                notional[k] += float(r["price"]) * float(r["qty"])
    gross = [g[i + 1] - g[i] for i in range(hours)]
    return gross, notional


def ms(v):
    se = st.stdev(v) / math.sqrt(len(v))
    return f"{st.mean(v):+.2f} ({se:.2f})"


def main():
    venue, label = sys.argv[1], sys.argv[2]
    start, end = ts(sys.argv[3]), ts(sys.argv[4])
    hours = int((end - start).total_seconds() // 3600)
    print(f"| {venue} {label} by hour | variant | gross bps by hour mean (SE) | delta bps vs base mean (SE) | "
          "hours better | gross $ delta mean (SE) |")
    print("|---|---|---:|---:|---:|---:|")
    for pair in ("btc", "eth"):
        b, bn = hourly(OUT / f"{venue}_{pair}_base" / label, start, hours)
        bb = [x / n * 1e4 for x, n in zip(b, bn)]
        print(f"| {pair} | base | {ms(bb)} | - | - | - |")
        for v in ("lead2", "lead2s"):
            run = OUT / f"{venue}_{pair}_{v}" / label
            if not run.exists():
                continue
            a, an = hourly(run, start, hours)
            ab = [x / n * 1e4 for x, n in zip(a, an)]
            d = [x - y for x, y in zip(ab, bb)]
            print(f"| {pair} | {v} | {ms(ab)} | {ms(d)} | {sum(x > 0 for x in d)}/{hours} | "
                  f"{ms([x - y for x, y in zip(a, b)])} |")


if __name__ == "__main__":
    main()
