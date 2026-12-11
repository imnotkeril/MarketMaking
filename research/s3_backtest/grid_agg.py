#!/usr/bin/env python3
"""Tables for a sweep.sh grid: out/<name>/<prof>_<cfg>/<pair>_<window>_w<warmup>/attribution.csv.

Per (config, pair, window) the warmups are averaged first, then the windows. `net_usd` = net bps x notional.
usage: python grid_agg.py <name> [--base base] [--venues]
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
        m = re.match(r"(eth|btc)_(.+)_w(\d+)$", f.parent.name)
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
        vals = [r[venue][col] for r in runs.values() if venue in r and col in r[venue]]
        if vals:
            out[w] = mean(vals)
    return out


def main():
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    base = sys.argv[sys.argv.index("--base") + 1] if "--base" in sys.argv else "base"
    root = Path(__file__).parent / "out" / args[0]
    data = load(root)
    profs = sorted({c.split("_", 1)[0] for c in data})
    windows = sorted({w for c in data.values() for p in c.values() for w in p})
    for p in profs:
        cfgs = sorted((c for c in data if c.startswith(p + "_")), key=lambda c: (c != f"{p}_{base}", c))
        bk = f"{p}_{base}"
        print(f"### profile {p}: mean over {len(windows)} windows of the warmup-mean\n")
        print("| config | symbol | fills | fills vs base | notional $ | edge | adverse | markout 5s | net bps | net $ / 6 h | net vs base | windows > base |")
        print("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|")
        for pair in ("eth", "btc"):
            bnet = per_window(data, bk, pair, "all", "net_bps")
            bfills = per_window(data, bk, pair, "all", "fills")
            for c in cfgs:
                net = per_window(data, c, pair, "all", "net_bps")
                ws = [w for w in net if w in bnet] if bnet else list(net)
                if not ws:
                    continue
                pw = {k: per_window(data, c, pair, "all", k) for k in COLS}
                usd = mean(pw["net_bps"][w] * pw["notional_usd"][w] / 1e4 for w in ws if w in pw["notional_usd"])
                d = [net[w] - bnet[w] for w in ws if w in bnet]
                fr = mean(pw["fills"][w] for w in ws) / mean(bfills[w] for w in ws) if bfills else float("nan")
                print(f"| {c[len(p)+1:]} | {pair.upper()} | {mean(pw['fills'][w] for w in ws):.0f} | {fr*100:.0f} % | "
                      f"{mean(pw['notional_usd'][w] for w in ws):,.0f} | {mean(pw['edge_bps'][w] for w in ws):.3f} | "
                      f"{mean(pw['adverse_bps'][w] for w in ws):.3f} | {mean(pw['markout_5s_bps'][w] for w in ws):.3f} | "
                      f"{mean(net[w] for w in ws):.3f} | {usd:,.1f} | {mean(d):+.3f} | {sum(1 for v in d if v > 0)}/{len(d)} |")
        print()
        print(f"Net vs base per window ({p}):\n")
        print("| config | symbol | " + " | ".join(windows) + " |")
        print("|---|---|" + "---:|" * len(windows))
        for pair in ("eth", "btc"):
            bnet = per_window(data, bk, pair, "all", "net_bps")
            for c in cfgs:
                if c == bk:
                    continue
                net = per_window(data, c, pair, "all", "net_bps")
                print(f"| {c[len(p)+1:]} | {pair.upper()} | " + " | ".join(
                    f"{net[w]-bnet[w]:+.2f}" if w in net and w in bnet else "-" for w in windows) + " |")
        print()
        if "--venues" in sys.argv:
            print(f"Per venue ({p}, mean over windows):\n")
            print("| config | symbol | venue | fills | net bps | markout 5s |")
            print("|---|---|---|---:|---:|---:|")
            for pair in ("eth", "btc"):
                for venue in ("binance", "coinbase", "kraken"):
                    for c in cfgs:
                        f = per_window(data, c, pair, venue, "fills")
                        if not f:
                            continue
                        n = per_window(data, c, pair, venue, "net_bps")
                        mk = per_window(data, c, pair, venue, "markout_5s_bps")
                        print(f"| {c[len(p)+1:]} | {pair.upper()} | {venue} | {mean(f.values()):.0f} | {mean(n.values()):.3f} | {mean(mk.values()):.3f} |")
            print()


if __name__ == "__main__":
    main()
