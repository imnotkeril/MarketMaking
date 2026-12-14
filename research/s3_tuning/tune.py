#!/usr/bin/env python3
"""S3-B04: pick parameters from a sweep.sh grid with walk-forward folds, the deflated Sharpe ratio for the number of
trials and a hold-out that is read for the chosen config only. Rewritten in S3-F4 (docs/review/s3-review.md S3R-08..11).

Series: hourly net $ of each config, ETH + BTC summed, per window, marked to market. A fill counts at its `arrival` (the
instant its `mid_at_fill` was taken). The inventory is marked at the window's first mid (run.csv), at every fill and at the
window's last mid, so the sum of a run equals its `mtm_net_usd`; the largest difference is printed as a check.

Ranking is at equal notional: net bps = total net $ / total notional, over both pairs and all training windows. A dollar
objective rewards quoting less when every config loses (S3R-11), so dollars are shown but do not choose. Configs that
trade less than MIN_NOTIONAL of base are listed, not ranked.

Evidence is the PAIRED hourly series d = net_c / avg notional_c - net_base / avg notional_base (bps of the config's own
hourly notional): same hours, so the market cancels. Sharpe and DSR (Bailey & Lopez de Prado 2014) are those of d, trials =
the size of the grid, dropped configs included. `sd` next to a delta is the standard deviation of that delta over the
warmup replicates (path noise).

All windows of windows.txt are training (2026-12-07 was seen by waves A and AS). The hold-out is ./windows_holdout.txt in
out/<grid>_holdout: printed for the chosen config and base only.
usage: python tune.py [grid=tune] [profile=hon] [configs=configs.txt]
"""
import csv
import math
import statistics
import sys
from collections import defaultdict
from datetime import datetime
from pathlib import Path

HERE = Path(__file__).parent
BT = HERE.parent / "s3_backtest"
PAIRS = ("eth", "btc")
MIN_NOTIONAL = 0.1
FIRST_FOLD = 2  # train windows of the first walk-forward fold
EULER = 0.5772156649
N = statistics.NormalDist()


def ts(s):
    return datetime.fromisoformat(s.replace("Z", "+00:00"))


def windows(name):
    out = {}
    for line in (BT / name).read_text().splitlines():
        if line.strip() and not line.startswith("#"):
            label, a, b = line.split()
            out[label] = (ts(a), ts(b))
    return out


def grid_names(path):
    """Config names of the grid file: the number of trials, whatever happened to their runs."""
    return [l.split("|", 1)[0] for l in Path(path).read_text().splitlines() if l.strip() and not l.startswith("#")]


def hourly(rows, a, b, mid_start, mid_end):
    """Hourly net $ and notional $ of one run. rows: (arrival, signed size, price, fee, mid), any order."""
    n = max(1, math.ceil((b - a).total_seconds() / 3600))
    net, notional = [0.0] * n, [0.0] * n
    pos, mark = 0.0, None
    for at, qty, px, fee, mid in sorted(rows, key=lambda r: r[0]):
        if at >= b:
            break
        if at >= a:
            if mark is None:
                mark = mid_start
            i = min(int((at - a).total_seconds() // 3600), n - 1)
            net[i] += pos * (mid - mark) + qty * (mid - px) - fee
            notional[i] += abs(qty) * px
            mark = mid
        pos += qty
    net[-1] += pos * (mid_end - (mark if mark is not None else mid_start))
    return net, notional


def load_run(d, a, b):
    """(net, notional, halted, |net - run.csv|) of one run directory."""
    run = next(csv.DictReader((d / "run.csv").open()))
    ms, me = float(run["mid_start"]), float(run["mid_end"])
    rows = []
    for r in csv.DictReader((d / "fills.csv").open()):
        sign = 1.0 if r["side"] == "Buy" else -1.0
        rows.append((ts(r["arrival"]), sign * float(r["size"]), float(r["price"]), float(r["fee"]), float(r["mid_at_fill"] or r["price"])))
    net, notional = hourly(rows, a, b, ms, me)
    return net, notional, bool(run["halted_at"]), abs(sum(net) - float(run["mtm_net_usd"]))


class Grid:
    """cells[cfg][label][warmup] = (hourly net, hourly notional) of ETH + BTC."""

    def __init__(self, root, prof, wins, names):
        self.wins, self.names = wins, names
        raw = defaultdict(dict)
        self.halted, self.worst = defaultdict(int), 0.0
        for f in root.glob(f"{prof}_*/*/run.csv"):
            cfg = f.parent.parent.name[len(prof) + 1:]
            pair, rest = f.parent.name.split("_", 1)
            label, wm = rest.rsplit("_w", 1)
            if label not in wins or cfg not in names:
                continue
            net, notional, halted, diff = load_run(f.parent, *wins[label])
            raw[cfg][(label, pair, int(wm))] = (net, notional)
            self.halted[cfg] += halted
            self.worst = max(self.worst, diff)
        self.warmups = sorted({k[2] for runs in raw.values() for k in runs})
        want = {(w, p, wm) for w in wins for p in PAIRS for wm in self.warmups}
        self.dropped = {c: len(want) - len(set(raw.get(c, {})) & want) for c in names if not want or set(raw.get(c, {})) != want}
        self.cells = {}
        for c in names:
            if c in self.dropped:
                continue
            self.cells[c] = {w: {wm: tuple([sum(x) for x in zip(*(raw[c][(w, p, wm)][k] for p in PAIRS))] for k in (0, 1))
                                 for wm in self.warmups} for w in wins}

    def series(self, cfg, labels, wm=None):
        """Concatenated hourly net and notional; the mean over the warmups unless one is given."""
        wms = [wm] if wm is not None else self.warmups
        out = ([], [])
        for l in labels:
            for k in (0, 1):
                out[k].extend(statistics.fmean(xs) for xs in zip(*(self.cells[cfg][l][w][k] for w in wms)))
        return out

    def bps(self, cfg, labels, wm=None):
        net, notional = self.series(cfg, labels, wm)
        return 1e4 * sum(net) / sum(notional) if sum(notional) else float("nan")

    def delta(self, cfg, labels):
        """config - base in bps and its sd over the warmup replicates."""
        per = [self.bps(cfg, labels, wm) - self.bps("base", labels, wm) for wm in self.warmups]
        return self.bps(cfg, labels) - self.bps("base", labels), statistics.stdev(per) if len(per) > 1 else float("nan")

    def paired(self, cfg, labels):
        (nc, qc), (nb, qb) = self.series(cfg, labels), self.series("base", labels)
        ac, ab = statistics.fmean(qc), statistics.fmean(qb)
        return [1e4 * (c / ac - b / ab) for c, b in zip(nc, nb)]


def max_dd(xs):
    peak = cum = dd = 0.0
    for x in xs:
        cum += x
        peak = max(peak, cum)
        dd = max(dd, peak - cum)
    return dd


def sharpe(xs):
    sd = statistics.pstdev(xs)
    return statistics.fmean(xs) / sd if sd > 0 else 0.0


def dsr(xs, srs, trials):
    """Probability that the true Sharpe of xs is > 0 after picking the best of `trials`."""
    t, sr, m, sd = len(xs), sharpe(xs), statistics.fmean(xs), statistics.pstdev(xs)
    skew = sum(((x - m) / sd) ** 3 for x in xs) / t if sd else 0.0
    kurt = sum(((x - m) / sd) ** 4 for x in xs) / t if sd else 3.0
    n = max(2, trials)
    sr0 = statistics.pstdev(srs) * ((1 - EULER) * N.inv_cdf(1 - 1 / n) + EULER * N.inv_cdf(1 - 1 / (n * math.e)))
    den = math.sqrt(max(1e-12, 1 - skew * sr + (kurt - 1) / 4 * sr * sr))
    return N.cdf((sr - sr0) * math.sqrt(t - 1) / den), sr, sr0


def main():
    grid = sys.argv[1] if len(sys.argv) > 1 else "tune"
    prof = sys.argv[2] if len(sys.argv) > 2 else "hon"
    names = grid_names(sys.argv[3] if len(sys.argv) > 3 else HERE / "configs.txt")
    g = Grid(BT / "out" / grid, prof, windows("windows.txt"), names)
    labels = sorted(g.wins, key=lambda w: g.wins[w][0])
    print(f"grid {grid}, profile {prof}: {len(g.cells)} of {len(names)} configs complete, windows {' '.join(labels)}, warmups {g.warmups}\n")
    if g.dropped:
        print("**Dropped (missing runs; still counted as trials):** " + ", ".join(f"{c} (-{n})" for c, n in g.dropped.items()) + "\n")
    halted = {c: n for c, n in g.halted.items() if n}
    print(f"Halted runs: {', '.join(f'{c} {n}' for c, n in halted.items()) if halted else 'none'}. "
          f"Largest |hourly sum - run.csv mtm|: {g.worst:.2f} $.\n")
    if "base" not in g.cells:
        sys.exit("base is incomplete: nothing can be compared")

    base_notional = sum(g.series("base", labels)[1])
    small = [c for c in g.cells if sum(g.series(c, labels)[1]) < MIN_NOTIONAL * base_notional]
    cfgs = [c for c in g.cells if c not in small]
    if small:
        print(f"Not ranked (notional < {MIN_NOTIONAL:.0%} of base): " + ", ".join(small) + "\n")

    print("### Walk-forward (expanding train, one test window, chosen by net bps)\n")
    print("| test window | train windows | chosen | train net bps | test net bps chosen | test net bps base | delta (sd) |")
    print("|---|---:|---|---:|---:|---:|---:|")
    deltas = []
    for j in range(FIRST_FOLD, len(labels)):
        best = max(cfgs, key=lambda c: g.bps(c, labels[:j]))
        d, sd = g.delta(best, [labels[j]])
        deltas.append(d)
        print(f"| {labels[j]} | {j} | {best} | {g.bps(best, labels[:j]):.2f} | {g.bps(best, [labels[j]]):.2f} | "
              f"{g.bps('base', [labels[j]]):.2f} | {d:+.2f} ({sd:.2f}) |")
    print(f"\nwalk-forward: mean delta {statistics.fmean(deltas):+.2f} bps, better than base in {sum(d > 0 for d in deltas)} of {len(deltas)} test windows\n")

    ranked = sorted(cfgs, key=lambda c: g.bps(c, labels), reverse=True)
    best = ranked[0]
    print(f"### Top 10 on the {len(labels)} training windows, by net bps\n")
    print("| rank | config | net bps | vs base (sd) | windows > base | net $ | max DD $ | notional $ | paired Sharpe/h |")
    print("|---:|---|---:|---:|---:|---:|---:|---:|---:|")
    for c in ranked[:10] + (["base"] if "base" in ranked[10:] else []):
        net, notional = g.series(c, labels)
        d, sd = g.delta(c, labels)
        wins = sum(g.delta(c, [w])[0] > 0 for w in labels)
        vs = "-" if c == "base" else f"{d:+.2f} ({sd:.2f})"
        print(f"| {ranked.index(c) + 1} | {c} | {g.bps(c, labels):.2f} | {vs} | {wins}/{len(labels)} | {sum(net):,.0f} | {max_dd(net):,.0f} | "
              f"{sum(notional):,.0f} | {sharpe(g.paired(c, labels)):.3f} |")

    print(f"\n### Chosen: {best}\n")
    if best == "base":
        print("- base ranks first: nothing to adopt")
        return
    srs = [sharpe(g.paired(c, labels)) for c in g.cells if c != "base"]
    xs = g.paired(best, labels)
    p, sr, sr0 = dsr(xs, srs, len(names) - 1)
    print(f"- paired hourly Sharpe vs base {sr:.3f} (T = {len(xs)} h); expected best of {len(names) - 1} trials {sr0:.3f}; "
          f"deflated Sharpe ratio {p:.3f} (probability that the gain over base is real after the selection)")
    if g.bps(best, labels) < 0:
        print(f"- it still LOSES {-g.bps(best, labels):.2f} bps per $ traded: less bad than base, not an edge")

    root = BT / "out" / f"{grid}_holdout"
    hwins = windows(HERE / "windows_holdout.txt")  # an absolute path replaces BT
    h = Grid(root, prof, hwins, ["base", best])
    if len(h.cells) < 2:
        print(f"- hold-out: not run yet (missing runs: {h.dropped})")
        return
    print(f"\nHold-out ({' '.join(hwins)}), chosen config and base only:\n\n| window | chosen net bps | base net bps | delta (sd) |\n|---|---:|---:|---:|")
    for ls in [[w] for w in hwins] + [list(hwins)]:
        d, sd = h.delta(best, ls)
        print(f"| {ls[0] if len(ls) == 1 else 'all'} | {h.bps(best, ls):.2f} | {h.bps('base', ls):.2f} | {d:+.2f} ({sd:.2f}) |")


if __name__ == "__main__":
    main()
