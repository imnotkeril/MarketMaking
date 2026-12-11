#!/usr/bin/env python3
"""S3-B03 tables from out/wavea/<prof>_<cfg>/<pair>_<window>_w<warmup>/attribution.csv.

Per (config, symbol, window) the warmups are averaged first (path noise, REPORT.md), then the windows.
The `e01live` window (the live E01 A/B, 2026-11-27 07:40-13:40Z) is kept out of the window means, it
overlaps d27; it only feeds the live-vs-backtest table. Venue rows are fills-weighted over every run.
usage: python wave_a_agg.py
"""
import csv
import re
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).parent / "out" / "wavea"
COLS = ["fills", "edge_bps", "adverse_bps", "markout_5s_bps", "net_bps"]
CFGS = ["base", "e01", "e02", "e03", "all"]
PROFS = [("opt", "optimistic (S2 paper, what the live A/B ran on)"), ("hon", "honest (S4-H01: real fees, queue, latency)")]
LIVE_WINDOW = "e01live"
# Live A/B of S3-E01 (docs/STATE.md, 2026-11-27 07:40-13:40Z): variant E vs the A/A copy C, same config otherwise.
LIVE_E01 = {"eth": {"net": (-0.946, -0.944), "mk5": (-1.128, -1.159), "fills": (3690, 3595)},
            "btc": {"net": (-0.910, -0.927), "mk5": (-1.310, -1.131), "fills": (2251, 2327)}}


def load():
    data = defaultdict(lambda: defaultdict(lambda: defaultdict(dict)))
    for f in ROOT.glob("*/*/attribution.csv"):
        cfg = f.parent.parent.name
        m = re.match(r"(eth|btc)_(.+)_w(\d+)$", f.parent.name)
        if not m:
            continue
        rows = {}
        for r in csv.DictReader(f.open()):
            name = r["symbol"].split(" ")[1] if " " in r["symbol"] else "all"
            rows[name] = {c: float(r[c]) for c in COLS}
        data[cfg][m.group(1)][m.group(2)][int(m.group(3))] = rows
    return data


def mean(xs):
    xs = list(xs)
    return sum(xs) / len(xs) if xs else float("nan")


def per_window(data, cfg, pair, venue, col, live=False):
    out = {}
    for w, runs in data[cfg][pair].items():
        if (w == LIVE_WINDOW) != live:
            continue
        vals = [r[venue][col] for r in runs.values() if venue in r]
        if vals:
            out[w] = mean(vals)
    return out


def weighted(data, cfg, pair, venue, col):
    num = den = 0.0
    n = 0
    for w, runs in data[cfg][pair].items():
        if w == LIVE_WINDOW:
            continue
        for r in runs.values():
            n += 1
            if venue in r:
                num += r[venue][col] * r[venue]["fills"]
                den += r[venue]["fills"]
    return (num / den if den else float("nan")), (den / n if n else 0.0)


def main():
    data = load()
    windows = sorted({w for c in data.values() for p in c.values() for w in p if w != LIVE_WINDOW})
    for p, title in PROFS:
        print(f"### {title}: total, mean over {len(windows)} windows of the warmup-mean\n")
        print("| config | symbol | fills | fills vs base | edge | adverse | markout 5s | net bps | net vs base | windows net > base |")
        print("|---|---|---:|---:|---:|---:|---:|---:|---:|---|")
        for pair in ("eth", "btc"):
            b = f"{p}_base"
            bnet, bfills = per_window(data, b, pair, "all", "net_bps"), per_window(data, b, pair, "all", "fills")
            for c in CFGS:
                k = f"{p}_{c}"
                net, fills = per_window(data, k, pair, "all", "net_bps"), per_window(data, k, pair, "all", "fills")
                ws = [w for w in net if w in bnet]
                if not ws:
                    continue
                d = [net[w] - bnet[w] for w in ws]
                cols = {x: mean(per_window(data, k, pair, "all", x).values()) for x in ("edge_bps", "adverse_bps", "markout_5s_bps")}
                fr = mean(fills[w] for w in ws) / mean(bfills[w] for w in ws)
                print(f"| {c} | {pair.upper()} | {mean(fills[w] for w in ws):.0f} | {fr*100:.0f} % | {cols['edge_bps']:.3f} | "
                      f"{cols['adverse_bps']:.3f} | {cols['markout_5s_bps']:.3f} | {mean(net[w] for w in ws):.3f} | "
                      f"{mean(d):+.3f} | {sum(1 for v in d if v > 0)}/{len(ws)} |")
        print()

    print("### Net vs base per window (mean of warmups, bps)\n")
    print("| profile | config | symbol | " + " | ".join(windows) + " |")
    print("|---|---|---|" + "---:|" * len(windows))
    for p, _ in PROFS:
        for pair in ("eth", "btc"):
            bnet = per_window(data, f"{p}_base", pair, "all", "net_bps")
            for c in CFGS[1:]:
                net = per_window(data, f"{p}_{c}", pair, "all", "net_bps")
                print(f"| {p} | {c} | {pair.upper()} | " + " | ".join(
                    f"{net[w]-bnet[w]:+.2f}" if w in net and w in bnet else "-" for w in windows) + " |")
    print()

    print("### Per venue (fills-weighted over all runs; fills = mean per run)\n")
    print("| profile | config | symbol | venue | fills/run | net bps | net vs base | adverse | markout 5s |")
    print("|---|---|---|---|---:|---:|---:|---:|---:|")
    for p, _ in PROFS:
        for pair in ("eth", "btc"):
            for venue in ("binance", "coinbase", "kraken"):
                bn, _ = weighted(data, f"{p}_base", pair, venue, "net_bps")
                for c in CFGS:
                    k = f"{p}_{c}"
                    n, fl = weighted(data, k, pair, venue, "net_bps")
                    if fl == 0:
                        continue
                    adv, _ = weighted(data, k, pair, venue, "adverse_bps")
                    mk, _ = weighted(data, k, pair, venue, "markout_5s_bps")
                    print(f"| {p} | {c} | {pair.upper()} | {venue} | {fl:.0f} | {n:.3f} | {n-bn:+.3f} | {adv:.3f} | {mk:.3f} |")
    print()

    print(f"### Live vs backtest: E01 on the live A/B window ({LIVE_WINDOW}, 2026-11-27 07:40-13:40Z)\n")
    print("| symbol | metric | live E | live C (A/A) | live delta | backtest opt e01 | backtest opt base | backtest delta | live - backtest delta |")
    print("|---|---|---:|---:|---:|---:|---:|---:|---:|")
    for pair in ("eth", "btc"):
        for key, col in (("net", "net_bps"), ("mk5", "markout_5s_bps"), ("fills", "fills")):
            le, lc = LIVE_E01[pair][key]
            be = mean(per_window(data, "opt_e01", pair, "all", col, live=True).values())
            bb = mean(per_window(data, "opt_base", pair, "all", col, live=True).values())
            fmt = (lambda v: f"{v:.0f}") if key == "fills" else (lambda v: f"{v:.3f}")
            dfmt = (lambda v: f"{v:+.0f}") if key == "fills" else (lambda v: f"{v:+.3f}")
            print(f"| {pair.upper()} | {key} | {fmt(le)} | {fmt(lc)} | {dfmt(le-lc)} | {fmt(be)} | {fmt(bb)} | {dfmt(be-bb)} | {dfmt((le-lc)-(be-bb))} |")
    runs = {c: sum(len(r) for p in data[c].values() for r in p.values()) for c in sorted(data)}
    print(f"\nruns per config: {runs}")


if __name__ == "__main__":
    main()
