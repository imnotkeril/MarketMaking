#!/usr/bin/env python3
"""Tables for a sweep.sh grid: out/<name>/<prof>_<cfg>/<pair>_<window>_w<warmup>/{attribution,run}.csv.

Per (config, pair, window) the warmups are averaged first, then the windows; only windows that base also has are used.
`net bps` = realised FIFO P&L - fees; `mtm bps` / `mtm $` also mark the open inventory at both window ends (run.csv).
`sd` next to a delta = standard deviation over the warmup replicates of the same delta: a delta below it is path noise.
Windows listed in windows_holdout.txt are never read here (S3R-10).
usage: python grid_agg.py <name> [--base base] [--venues] [--windows d23a,d23b,..]
"""
import csv
import re
import statistics
import sys
from collections import defaultdict
from pathlib import Path

HERE = Path(__file__).parent
COLS = ["fills", "notional_usd", "edge_bps", "adverse_bps", "markout_5s_bps", "net_bps"]


def holdout():
    lines = (HERE / "windows_holdout.txt").read_text().splitlines()
    return {l.split()[0] for l in lines if l.strip() and not l.startswith("#")}


def num(s):
    """A cell without data is "-" (e.g. a venue without a 5 s markout)."""
    return None if s in ("-", "", None) else float(s)


def load(root, only=None):
    """data[cfg][pair][window][warmup][venue|all][col]; halted[cfg] = runs that stopped early."""
    data = defaultdict(lambda: defaultdict(lambda: defaultdict(dict)))
    halted = defaultdict(int)
    skip = holdout()
    for f in root.glob("*/*/attribution.csv"):
        m = re.match(r"(eth|btc)_(.+)_w(\d+)$", f.parent.name)
        if not m or m.group(2) in skip or (only and m.group(2) not in only):
            continue
        cfg = f.parent.parent.name
        rows = {}
        for r in csv.DictReader(f.open()):
            name = r["symbol"].split(" ")[1] if " " in r["symbol"] else "all"
            rows[name] = {c: num(r[c]) for c in COLS if c in r}
        run = f.parent / "run.csv"
        if run.exists():
            r = next(csv.DictReader(run.open()))
            rows.setdefault("all", {}).update(mtm_bps=num(r["mtm_net_bps"]), mtm_usd=num(r["mtm_net_usd"]))
            halted[cfg] += bool(r["halted_at"])
        data[cfg][m.group(1)][m.group(2)][int(m.group(3))] = rows
    return data, halted


def mean(xs):
    xs = [x for x in xs if x is not None]
    return sum(xs) / len(xs) if xs else float("nan")


def per_window(data, cfg, pair, venue, col):
    out = {}
    for w, runs in data[cfg][pair].items():
        vals = [r[venue][col] for r in runs.values() if r.get(venue, {}).get(col) is not None]
        if vals:
            out[w] = mean(vals)
    return out


def delta(data, cfg, base, pair, col, windows, venue="all"):
    """Mean over windows of config - base, and its sd over the warmups both have in every window."""
    def at(c, w, wm):
        return data[c][pair][w].get(wm, {}).get(venue, {}).get(col)
    c, b = per_window(data, cfg, pair, venue, col), per_window(data, base, pair, venue, col)
    ws = [w for w in windows if w in c and w in b]
    per = []
    for wm in sorted({k for w in ws for k in data[cfg][pair][w]}):
        ds = [(at(cfg, w, wm), at(base, w, wm)) for w in ws]
        if ds and all(x is not None and y is not None for x, y in ds):
            per.append(mean(x - y for x, y in ds))
    return mean(c[w] - b[w] for w in ws), statistics.stdev(per) if len(per) > 1 else float("nan")


def main():
    argv = sys.argv[1:]
    def opt(name, default=None):
        return argv[argv.index(name) + 1] if name in argv else default
    base = opt("--base", "base")
    only = set(opt("--windows").split(",")) if "--windows" in argv else None
    data, halted = load(HERE / "out" / argv[0], only)
    profs = sorted({c.split("_", 1)[0] for c in data})
    for p in profs:
        bk = f"{p}_{base}"
        cfgs = sorted((c for c in data if c.startswith(p + "_")), key=lambda c: (c != bk, c))
        windows = sorted({w for c in cfgs for q in data[c].values() for w in q})
        name = {c: c[len(p) + 1:] for c in cfgs}
        print(f"### profile {p}: mean over the windows (n) of the warmup-mean\n")
        stopped = [f"{name[c]} {halted[c]}" for c in cfgs if halted[c]]
        print(f"Halted runs: {', '.join(stopped) if stopped else 'none'}\n")
        print("| config | symbol | n | fills | vs base | notional $ | edge | adverse | markout 5s | net bps | mtm bps | mtm $ | mtm vs base (sd) | windows > base |")
        print("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
        for pair in ("eth", "btc"):
            bm = per_window(data, bk, pair, "all", "mtm_bps")
            bf = per_window(data, bk, pair, "all", "fills")
            for c in cfgs:
                pw = {k: per_window(data, c, pair, "all", k) for k in [*COLS, "mtm_bps", "mtm_usd"]}
                ws = [w for w in pw["mtm_bps"] if w in bm]
                if not ws:
                    continue
                m = {k: mean(v.get(w) for w in ws) for k, v in pw.items()}
                d, sd = delta(data, c, bk, pair, "mtm_bps", ws)
                better = sum(pw["mtm_bps"][w] > bm[w] for w in ws)
                vs = ("-", "-") if c == bk else (f"{d:+.2f} ({sd:.2f})", f"{better}/{len(ws)}")
                print(f"| {name[c]} | {pair.upper()} | {len(ws)} | {m['fills']:.0f} | {100 * m['fills'] / mean(bf[w] for w in ws):.0f} % | "
                      f"{m['notional_usd']:,.0f} | {m['edge_bps']:.2f} | {m['adverse_bps']:.2f} | {m['markout_5s_bps']:.2f} | "
                      f"{m['net_bps']:.2f} | {m['mtm_bps']:.2f} | {m['mtm_usd']:,.0f} | {vs[0]} | {vs[1]} |")
        print(f"\nMtm bps vs base per window, (sd over warmups) ({p}):\n")
        print("| config | symbol | " + " | ".join(windows) + " |")
        print("|---|---|" + "---:|" * len(windows))
        for pair in ("eth", "btc"):
            for c in cfgs:
                if c == bk:
                    continue
                cells = []
                for w in windows:
                    d, sd = delta(data, c, bk, pair, "mtm_bps", [w]) if w in data[c][pair] and w in data[bk][pair] else (None, None)
                    cells.append("-" if d is None else f"{d:+.1f} ({sd:.1f})")
                print(f"| {name[c]} | {pair.upper()} | " + " | ".join(cells) + " |")
        print()
        if "--venues" in argv:
            print(f"Per venue ({p}, mean over windows):\n")
            print("| config | symbol | venue | fills | net bps | vs base (sd) | edge | markout 5s |")
            print("|---|---|---|---:|---:|---:|---:|---:|")
            for pair in ("eth", "btc"):
                for venue in ("binance", "coinbase", "kraken"):
                    for c in cfgs:
                        v = {k: mean(per_window(data, c, pair, venue, k).values()) for k in COLS}
                        if v["fills"] != v["fills"]:
                            continue
                        d, sd = delta(data, c, bk, pair, "net_bps", windows, venue)
                        vs = "-" if c == bk else f"{d:+.2f} ({sd:.2f})"
                        print(f"| {name[c]} | {pair.upper()} | {venue} | {v['fills']:.0f} | {v['net_bps']:.2f} | {vs} | {v['edge_bps']:.2f} | {v['markout_5s_bps']:.2f} |")
            print()


if __name__ == "__main__":
    main()
