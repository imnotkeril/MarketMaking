#!/usr/bin/env python3
"""S3-B04: pick parameters from the out/tune grid (sweep.sh) with walk-forward folds, a hold-out day and the
deflated Sharpe ratio for the number of trials.

Series: hourly net $ of each config, ETH + BTC summed, per window (fills.csv, [from, to) of the window only, warmup
excluded, several warmups averaged). Default basis `mtm`: change of cash - fees + inventory x mid (last mid at a
fill), so a config cannot look good by holding its losers open; `realised` is the backtest's own net (FIFO P&L -
fees). The inventory carried in from the warmup is marked at the first mid of the window. Objective:
    score = total net $ - LAMBDA * max drawdown $ of the concatenated hourly series.
Folds (expanding): test window j = 3rd..6th window, train = every window before it. Hold-out = the last two
windows (2026-12-07), never used for selection. DSR (Bailey & Lopez de Prado 2014) of the chosen config on the
6 training windows, trials = all configs, SR variance across the trials.
usage: python tune.py [grid-name=tune] [profile=hon] [basis=mtm|realised]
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
LAMBDA = 0.5
HOLDOUT = 2
EULER = 0.5772156649
N = statistics.NormalDist()


def windows():
    out = []
    for line in (BT / "windows.txt").read_text().splitlines():
        if line.strip() and not line.startswith("#"):
            label, a, b = line.split()
            out.append((label, datetime.fromisoformat(a.replace("Z", "+00:00")), datetime.fromisoformat(b.replace("Z", "+00:00"))))
    return out


def hourly(rows, a, b, basis):
    """Six hourly net $ of one run. rows: (ts, signed size, price, fee, realised pnl, mid), any order."""
    h = [0.0] * 6
    pos = 0.0
    mark = None  # last mid; the inventory is re-marked at every fill in the window
    for ts, qty, px, fee, pnl, mid in sorted(rows, key=lambda r: r[0]):
        if ts >= b:
            break
        if ts >= a:
            i = min(int((ts - a).total_seconds() // 3600), 5)
            if basis == "realised":
                h[i] += pnl - fee
            else:
                reval = pos * (mid - mark) if mark is not None else 0.0
                h[i] += reval + qty * (mid - px) - fee
            mark = mid
        pos += qty
    return h


def load(grid, prof, basis="mtm"):
    wins = {w[0]: w for w in windows()}
    # runs[cfg][(window, pair)] = one hourly series per warmup
    runs = defaultdict(lambda: defaultdict(list))
    for f in (BT / "out" / grid).glob(f"{prof}_*/*/fills.csv"):
        cfg = f.parent.parent.name[len(prof) + 1:]
        pair, rest = f.parent.name.split("_", 1)
        label = rest.rsplit("_w", 1)[0]
        if label not in wins:
            continue
        _, a, b = wins[label]
        rows = []
        for r in csv.DictReader(f.open()):
            sign = 1.0 if r["side"] == "Buy" else -1.0
            rows.append((datetime.fromisoformat(r["ts"]), sign * float(r["size"]), float(r["price"]), float(r["fee"]),
                         float(r["pnl"]) if r["pnl"] else 0.0, float(r["mid_at_fill"] or r["price"])))  # no mid: mark at the fill price
        runs[cfg][(label, pair)].append(hourly(rows, a, b, basis))
    series = {}
    for cfg, cells in runs.items():
        if len(cells) != 2 * len(wins):
            continue  # incomplete config
        series[cfg] = {w: [sum(statistics.fmean(run[i] for run in cells[(w, p)]) for p in ("eth", "btc")) for i in range(6)]
                       for w in wins}
    return series


def score(s):
    total = peak = dd = cum = 0.0
    for x in s:
        cum += x
        total += x
        peak = max(peak, cum)
        dd = max(dd, peak - cum)
    return total - LAMBDA * dd, total, dd


def concat(series, cfg, labels):
    return [x for l in labels for x in series[cfg][l]]


def sharpe(xs):
    sd = statistics.pstdev(xs)
    return statistics.fmean(xs) / sd if sd > 0 else 0.0


def dsr(xs, srs):
    t = len(xs)
    sr = sharpe(xs)
    m = statistics.fmean(xs)
    sd = statistics.pstdev(xs)
    skew = sum(((x - m) / sd) ** 3 for x in xs) / t if sd else 0.0
    kurt = sum(((x - m) / sd) ** 4 for x in xs) / t if sd else 3.0
    n = len(srs)
    v = statistics.pvariance(srs)
    sr0 = math.sqrt(v) * ((1 - EULER) * N.inv_cdf(1 - 1 / n) + EULER * N.inv_cdf(1 - 1 / (n * math.e)))
    den = math.sqrt(max(1e-12, 1 - skew * sr + (kurt - 1) / 4 * sr * sr))
    return N.cdf((sr - sr0) * math.sqrt(t - 1) / den), sr, sr0


def main():
    grid = sys.argv[1] if len(sys.argv) > 1 else "tune"
    prof = sys.argv[2] if len(sys.argv) > 2 else "hon"
    basis = sys.argv[3] if len(sys.argv) > 3 else "mtm"
    series = load(grid, prof, basis)
    labels = [w[0] for w in windows()]
    train_all, hold = labels[:-HOLDOUT], labels[-HOLDOUT:]
    cfgs = sorted(series)
    print(f"grid {grid}, profile {prof}, basis {basis}: {len(cfgs)} complete configs, windows {labels}, hold-out {hold}\n")

    print("### Walk-forward (expanding train, one test window)\n")
    print("| test window | train windows | chosen | train score $ | test net $ chosen | test net $ base | chosen - base |")
    print("|---|---:|---|---:|---:|---:|---:|")
    wf = []
    for j in range(2, len(train_all)):
        tr = train_all[:j]
        best = max(cfgs, key=lambda c: score(concat(series, c, tr))[0])
        tc = sum(series[best][train_all[j]])
        tb = sum(series["base"][train_all[j]]) if "base" in series else float("nan")
        wf.append((best, tc, tb))
        print(f"| {train_all[j]} | {j} | {best} | {score(concat(series, best, tr))[0]:,.1f} | {tc:,.1f} | {tb:,.1f} | {tc - tb:+,.1f} |")
    print(f"\nwalk-forward total: chosen {sum(x[1] for x in wf):,.1f} $ vs base {sum(x[2] for x in wf):,.1f} $\n")

    ranked = sorted(cfgs, key=lambda c: score(concat(series, c, train_all))[0], reverse=True)
    best = ranked[0]
    print(f"### Top 10 on the {len(train_all)} training windows (score = net - {LAMBDA} x max DD)\n")
    print("| rank | config | score $ | net $ | max DD $ | hourly Sharpe | hold-out net $ |")
    print("|---:|---|---:|---:|---:|---:|---:|")
    for i, c in enumerate(ranked[:10] + (["base"] if "base" in ranked[10:] else [])):
        s, tot, dd = score(concat(series, c, train_all))
        print(f"| {ranked.index(c) + 1} | {c} | {s:,.1f} | {tot:,.1f} | {dd:,.1f} | {sharpe(concat(series, c, train_all)):.3f} | {sum(concat(series, c, hold)):,.1f} |")

    srs = [sharpe(concat(series, c, train_all)) for c in cfgs]
    p, sr, sr0 = dsr(concat(series, best, train_all), srs)
    hb = sum(concat(series, best, hold))
    hbase = sum(concat(series, "base", hold)) if "base" in series else float("nan")
    print(f"\n### Chosen: {best}\n")
    print(f"- hold-out ({', '.join(hold)}): net {hb:,.1f} $ vs base {hbase:,.1f} $ ({hb - hbase:+,.1f} $)")
    print(f"- hourly Sharpe on training {sr:.3f} (T = {len(concat(series, best, train_all))} h), expected max of {len(cfgs)} trials "
          f"SR0 = {sr0:.3f}, deflated Sharpe ratio = {p:.3f} (probability the true SR > 0 after the selection)")


if __name__ == "__main__":
    main()
