#!/usr/bin/env python3
"""Aggregates a backtest grid (out/<cfg>/<pair>_<window>_w<warmup>/attribution.csv) into markdown.

Per (config, symbol, window) the warmups are averaged first (path noise ~ +-0.2 bps per run), then
the windows. Venue rows are fills-weighted over every run. USD P&L = net_bps * notional / 1e4 per
6 h window (mean over windows).
usage: python agg.py [--root out] [--base optimistic] [cfgs...]
"""
import csv
import re
import sys
from collections import defaultdict
from pathlib import Path

COLS = ["fills", "notional_usd", "edge_bps", "adverse_bps", "markout_5s_bps", "net_bps"]


def load(root):
    data = defaultdict(lambda: defaultdict(lambda: defaultdict(dict)))
    for f in root.glob("*/*/attribution.csv"):
        m = re.match(r"(\w+?)_(.+)_w(\d+)$", f.parent.name)
        if not m:
            continue
        rows = {}
        for r in csv.DictReader(f.open()):
            name = r["symbol"].split(" ")[1] if " " in r["symbol"] else "all"
            rows[name] = {c: float(r[c]) for c in COLS if c in r}
        data[f.parent.parent.name][m.group(1)][m.group(2)][int(m.group(3))] = rows
    return data


def mean(xs):
    xs = list(xs)
    return sum(xs) / len(xs) if xs else float("nan")


def per_window(data, cfg, pair, venue, col):
    out = {}
    for w, runs in data[cfg][pair].items():
        vals = [r[venue][col] for r in runs.values() if venue in r]
        if vals:
            out[w] = mean(vals)
    return out


def weighted(data, cfg, pair, venue, col):
    num = den = 0.0
    for runs in data[cfg][pair].values():
        for r in runs.values():
            if venue in r and r[venue]["fills"] > 0:
                num += r[venue][col] * r[venue]["fills"]
                den += r[venue]["fills"]
    return num / den if den else float("nan")


def main():
    argv = sys.argv[1:]
    opt = {argv[i][2:]: argv[i + 1] for i in range(len(argv) - 1) if argv[i].startswith("--")}
    flags = {v for k, v in opt.items()} | {"--" + k for k in opt}
    cfgs = [a for a in argv if a not in flags]
    root = Path(opt.get("root", Path(__file__).parent / "out"))
    base = opt.get("base", "optimistic")
    data = load(root)
    cfgs = cfgs or sorted(data, key=lambda c: (c != base, c))
    pairs = sorted({p for c in data.values() for p in c}, key=lambda p: (p != "eth", p))
    venues = sorted({v for c in data.values() for p in c.values() for w in p.values() for r in w.values() for v in r} - {"all"})

    print(f"### Total (all venues), mean over windows of the warmup-mean (base = {base})\n")
    print("| config | symbol | fills | fills vs base | notional $ | edge | adverse | markout 5s | net bps | net $ / 6 h | windows |")
    print("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
    for pair in pairs:
        bf = per_window(data, base, pair, "all", "fills")
        for c in cfgs:
            if pair not in data.get(c, {}):
                continue
            col = {k: per_window(data, c, pair, "all", k) for k in COLS}
            ws = list(col["net_bps"])
            usd = mean(col["net_bps"][w] * col["notional_usd"][w] / 1e4 for w in ws)
            fr = mean(col["fills"][w] for w in ws) / mean(bf[w] for w in ws if w in bf) if bf else float("nan")
            print(
                f"| {c} | {pair.upper()} | {mean(col['fills'].values()):.0f} | {fr*100:.0f} % | "
                f"{mean(col['notional_usd'].values()):,.0f} | {mean(col['edge_bps'].values()):.3f} | "
                f"{mean(col['adverse_bps'].values()):.3f} | {mean(col['markout_5s_bps'].values()):.3f} | "
                f"{mean(col['net_bps'].values()):.3f} | {usd:+,.1f} | {len(ws)} |"
            )

    windows = sorted({w for c in data.values() for p in c.values() for w in p})
    print("\n### Net bps per window (mean of warmups)\n")
    print("| config | symbol | " + " | ".join(windows) + " |")
    print("|---|---|" + "---:|" * len(windows))
    for pair in pairs:
        for c in cfgs:
            if pair in data.get(c, {}):
                net = per_window(data, c, pair, "all", "net_bps")
                print(f"| {c} | {pair.upper()} | " + " | ".join(f"{net.get(w, float('nan')):.3f}" for w in windows) + " |")

    print("\n### Per venue (fills-weighted over all runs; fills = mean per run)\n")
    print("| config | symbol | venue | fills/run | edge | adverse | markout 5s | net bps |")
    print("|---|---|---|---:|---:|---:|---:|---:|")
    for pair in pairs:
        for venue in venues:
            for c in cfgs:
                if pair not in data.get(c, {}):
                    continue
                fl = [r[venue]["fills"] for runs in data[c][pair].values() for r in runs.values() if venue in r]
                if not fl:
                    continue
                w = lambda k: weighted(data, c, pair, venue, k)  # noqa: E731
                print(
                    f"| {c} | {pair.upper()} | {venue} | {mean(fl):.0f} | {w('edge_bps'):.3f} | {w('adverse_bps'):.3f} | "
                    f"{w('markout_5s_bps'):.3f} | {w('net_bps'):.3f} |"
                )
    runs = {c: sum(len(r) for p in data[c].values() for r in p.values()) for c in cfgs if c in data}
    print(f"\nruns per config: {runs}")


if __name__ == "__main__":
    main()
