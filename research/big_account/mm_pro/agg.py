"""BIG-04 table: each config of ab.sh against `mm` on the same runs.

python agg.py [--out DIR] [--base mm] [--horizon 5] [--md FILE]

A run = one window x pair x warmup (replicate). Per run, from summary.json: net = equity - deposit (open position marked),
fees, gross = net + fees, notional, fills; from markouts.csv: notional-weighted markout at the horizon (bps, + = good).
Per config: sums over all runs / number of replicates (so $ are per window set, not doubled by the replicates).
Delta vs base: per window-pair the mean over replicates of (config - base) on the same replicate; the error is the
standard error over window-pairs (sd / sqrt(n)); `rep sd` is the pooled sd between replicates of one window-pair.
Only runs complete for both the config and the base count; missing ones are listed.
"""
import argparse
import csv
import json
import math
import os
import statistics as st
from collections import defaultdict


def run_metrics(d, horizon):
    s = json.load(open(os.path.join(d, "summary.json")))
    deposit, equity, fees = float(s["deposit"]), float(s["equity"]), float(s["fees"])
    net = equity - deposit
    m_num = m_den = 0.0
    path = os.path.join(d, "markouts.csv")
    if os.path.exists(path):
        for r in csv.DictReader(open(path)):
            if float(r["horizon_s"]) == horizon and r["markout_bps"] not in ("", "NaN"):
                w = float(r["price"]) * float(r["qty"])
                m_num += float(r["markout_bps"]) * w
                m_den += w
    counters = {}
    cpath = os.path.join(d, "counters.txt")
    if os.path.exists(cpath):
        line = open(cpath).read().strip()
        if "{" in line:
            counters = json.loads(line[line.index("{"):])
    return {
        "net": net, "fees": fees, "gross": net + fees, "notional": float(s["notional"]), "fills": int(s["fills"]),
        "maker": int(s["maker_fills"]), "refused": sum(v for k, v in s.get("refused", {}).items() if k != "warmup"), "mk_num": m_num, "mk_den": m_den,
        "digest": s.get("digest"), "counters": counters,
    }


def load(out, horizon):
    """config -> {(pair, label): {warm: metrics}}"""
    data = defaultdict(lambda: defaultdict(dict))
    for cfg in sorted(os.listdir(out)):
        cdir = os.path.join(out, cfg)
        if not os.path.isdir(cdir):
            continue
        for run in sorted(os.listdir(cdir)):
            d = os.path.join(cdir, run)
            if not os.path.exists(os.path.join(d, "done")):
                continue
            pair, label, warm = run.split("_")
            data[cfg][(pair, label)][warm] = run_metrics(d, horizon)
    return data


def bps(x, notional):
    return x / notional * 1e4 if notional else float("nan")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default=os.path.join(os.path.dirname(__file__), "out"))
    ap.add_argument("--base", default="mm")
    ap.add_argument("--horizon", type=float, default=5)
    ap.add_argument("--md")
    ap.add_argument("--pair", help="eth or btc only")
    a = ap.parse_args()
    data = load(a.out, a.horizon)
    base = data.get(a.base, {})
    rows, missing = [], []
    head = ("| config | runs | net $ | net bps | gross bps | fees bps | markout bps | notional $ | fills (maker) | refused "
            "| dnet $ (SE) | better | dgross bps (SE) | rep sd $ |")
    rows.append(head)
    rows.append("|---" + "|---:" * 13 + "|")
    for cfg in [a.base] + [c for c in data if c != a.base]:
        tot = defaultdict(float)
        deltas, dgross, rep_var = [], [], []
        n_runs, reps = 0, set()
        for key, warms in sorted(data[cfg].items()):
            if a.pair and key[0] != a.pair:
                continue
            both = [w for w in warms if w in base.get(key, {})]
            missing += [f"{cfg} {key} w{w}" for w in warms if w not in base.get(key, {})]
            if not both:
                continue
            per = []
            for w in both:
                m, b = warms[w], base[key][w]
                for k in ("net", "fees", "gross", "notional", "fills", "maker", "refused", "mk_num", "mk_den"):
                    tot[k] += m[k]
                n_runs += 1
                reps.add(w)
                per.append((m["net"] - b["net"], bps(m["gross"], m["notional"]) - bps(b["gross"], b["notional"])))
            deltas.append(st.mean(p[0] for p in per))
            dgross.append(st.mean(p[1] for p in per if not math.isnan(p[1])) if any(not math.isnan(p[1]) for p in per) else 0.0)
            if len(per) > 1:
                rep_var.append(st.variance([p[0] for p in per]))
        if not n_runs:
            continue
        r = len(reps) or 1
        se = lambda v: st.stdev(v) / math.sqrt(len(v)) if len(v) > 1 else float("nan")
        better = sum(1 for d in deltas if d > 0)
        rep_sd = math.sqrt(st.mean(rep_var)) if rep_var else float("nan")
        mk = tot["mk_num"] / tot["mk_den"] if tot["mk_den"] else float("nan")
        delta = "-" if cfg == a.base else f"{st.mean(deltas) * len(deltas):+.1f} ({se(deltas) * len(deltas):.1f})"
        dg = "-" if cfg == a.base else f"{st.mean(dgross):+.2f} ({se(dgross):.2f})"
        rows.append(
            f"| {cfg} | {n_runs} | {tot['net'] / r:.1f} | {bps(tot['net'], tot['notional']):.2f} | {bps(tot['gross'], tot['notional']):.2f} "
            f"| {bps(tot['fees'], tot['notional']):.2f} | {mk:.2f} | {tot['notional'] / r:,.0f} | {tot['fills'] / r:.0f} ({tot['maker'] / r:.0f}) "
            f"| {tot['refused'] / r:.0f} | {delta} | {'-' if cfg == a.base else f'{better}/{len(deltas)}'} | {dg} | {'-' if cfg == a.base else f'{rep_sd:.1f}'} |"
        )
    text = "\n".join(rows)
    if missing:
        text += "\n\nwithout a base run: " + ", ".join(missing[:20])
    print(text)
    if a.md:
        open(a.md, "w", encoding="utf-8").write(text + "\n")


if __name__ == "__main__":
    main()
