#!/usr/bin/env python3
"""Aggregates out/e02e03/<cfg>/<pair>_<window>_w<warmup>/attribution.csv into markdown tables.

Per (config, symbol, window) the warmups are averaged first (path noise, see REPORT.md); the
tables then show the mean over windows. Venue rows are fills-weighted over every run.
usage: python e02_e03_agg.py [--base base] [cfgs...]
"""
import csv
import re
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).parent / "out" / "e02e03"
COLS = ["fills", "edge_bps", "adverse_bps", "markout_5s_bps", "net_bps"]


def load():
    # data[cfg][pair][window][warmup][row_name] = {col: float}
    data = defaultdict(lambda: defaultdict(lambda: defaultdict(dict)))
    for f in ROOT.glob("*/*/attribution.csv"):
        cfg = f.parent.parent.name
        m = re.match(r"(eth|btc)_(.+)_w(\d+)$", f.parent.name)
        if not m:
            continue
        pair, window, warm = m.group(1), m.group(2), int(m.group(3))
        rows = {}
        for r in csv.DictReader(f.open()):
            name = r["symbol"].split(" ")[1] if " " in r["symbol"] else "all"
            rows[name] = {c: float(r[c]) for c in COLS}
        data[cfg][pair][window][warm] = rows
    return data


def mean(xs):
    xs = list(xs)
    return sum(xs) / len(xs) if xs else float("nan")


def per_window(data, cfg, pair, venue, col):
    """{window: mean over warmups of col}"""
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
            if venue in r:
                num += r[venue][col] * r[venue]["fills"]
                den += r[venue]["fills"]
    return num / den if den else float("nan")


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    data = load()
    cfgs = args or sorted(data, key=lambda c: (c != "base", c))
    if "base" not in cfgs:
        cfgs = ["base"] + cfgs
    windows = sorted({w for c in data.values() for p in c.values() for w in p})
    nruns = {c: sum(len(r) for p in data[c].values() for r in p.values()) for c in cfgs if c in data}

    print("### Total (all venues), mean over windows of the warmup-mean\n")
    print("| config | symbol | fills | fills vs base | edge | adverse | markout 5s | net bps | net vs base | windows with net > base |")
    print("|---|---|---:|---:|---:|---:|---:|---:|---:|---|")
    for pair in ("eth", "btc"):
        base_net = per_window(data, "base", pair, "all", "net_bps")
        base_fills = per_window(data, "base", pair, "all", "fills")
        for c in cfgs:
            if c not in data:
                continue
            net = per_window(data, c, pair, "all", "net_bps")
            fills = per_window(data, c, pair, "all", "fills")
            ws = [w for w in net if w in base_net]
            if not ws:
                continue
            d = {w: net[w] - base_net[w] for w in ws}
            better = sum(1 for v in d.values() if v > 0)
            cols = {k: mean(per_window(data, c, pair, "all", k).values()) for k in ("edge_bps", "adverse_bps", "markout_5s_bps")}
            fr = mean(fills[w] for w in ws) / mean(base_fills[w] for w in ws)
            print(
                f"| {c} | {pair.upper()} | {mean(fills[w] for w in ws):.0f} | {fr*100:.0f} % | {cols['edge_bps']:.3f} | "
                f"{cols['adverse_bps']:.3f} | {cols['markout_5s_bps']:.3f} | {mean(net[w] for w in ws):.3f} | "
                f"{mean(d.values()):+.3f} | {better}/{len(ws)} |"
            )

    print("\n### Net bps per window (mean of warmups)\n")
    print("| config | symbol | " + " | ".join(windows) + " |")
    print("|---|---|" + "---:|" * len(windows))
    for pair in ("eth", "btc"):
        for c in cfgs:
            if c not in data:
                continue
            net = per_window(data, c, pair, "all", "net_bps")
            print(f"| {c} | {pair.upper()} | " + " | ".join(f"{net.get(w, float('nan')):.3f}" for w in windows) + " |")

    print("\n### Coinbase and Kraken (fills-weighted over all runs; fills = mean per run)\n")
    print("| config | symbol | venue | fills/run | fills vs base | edge | markout 5s | net bps | net vs base |")
    print("|---|---|---|---:|---:|---:|---:|---:|---:|")
    for pair in ("eth", "btc"):
        for venue in ("coinbase", "kraken"):
            bf = mean(r[venue]["fills"] for runs in data["base"][pair].values() for r in runs.values() if venue in r)
            bn = weighted(data, "base", pair, venue, "net_bps")
            for c in cfgs:
                if c not in data:
                    continue
                fl = [r[venue]["fills"] for runs in data[c][pair].values() for r in runs.values() if venue in r]
                if not fl:
                    continue
                n = weighted(data, c, pair, venue, "net_bps")
                print(
                    f"| {c} | {pair.upper()} | {venue} | {mean(fl):.0f} | {mean(fl)/bf*100:.0f} % | "
                    f"{weighted(data, c, pair, venue, 'edge_bps'):.3f} | {weighted(data, c, pair, venue, 'markout_5s_bps'):.3f} | "
                    f"{n:.3f} | {n-bn:+.3f} |"
                )
    print(f"\nruns per config: {nruns}")


if __name__ == "__main__":
    main()
