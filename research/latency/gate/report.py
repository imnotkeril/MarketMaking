"""LAT-05 / LAT-05b: out/<tag>/results.json -> tables of REPORT.md (printed; REPORT.md quotes them)."""

from __future__ import annotations

import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
MARK = 0.3
LATS = ["250", "50", "10", "5", "2"]
NAMES = {
    "vol": ["calm (vol tercile 1)", "mid (2)", "volatile (3)"],
    "spread": ["1 tick", "> 1 tick"],
    "dist": ["at the touch (0 ticks)", "1-2 ticks behind", ">= 3 ticks behind"],
    "size": ["small (tercile 1)", "mid (2)", "large (3)"],
}


def f(x, n=2):
    return "n/a" if x is None or x != x else f"{x:+.{n}f}"


def d(cell) -> str:
    if not cell or not cell.get("n"):
        return "untested"
    return f"{f(cell['mean'])} (sd {f(cell.get('sd'))[1:]}, n {cell['n']})"


def main() -> None:
    tag = sys.argv[1] if len(sys.argv) > 1 else "main"
    r = json.load(open(os.path.join(HERE, "out", tag, "results.json")))
    P = r["pairs"]
    print("### Levels (mean over blocks, notional-weighted per fill; sd over blocks)\n")
    print("| pair | latency ms | fills / block | net bps / fill | 5 s markout bps | edge at fill bps |")
    print("|---|---:|---:|---:|---:|---:|")
    for p, v in P.items():
        for L in LATS:
            x = v["levels"][L]
            print(f"| {p.upper()} | {L} | {x['fills']['mean']:.0f} (sd {x['fills']['sd']:.0f}) | {f(x['net']['mean'])} (sd {x['net']['sd']:.2f}) "
                  f"| {f(x['mo5']['mean'])} (sd {x['mo5']['sd']:.2f}) | {f(x['edge']['mean'])} (sd {x['edge']['sd']:.2f}) |")
    if "touch" in next(iter(P.values()))["levels"]["250"]:
        print("\n### At the touch and USD (mean over blocks; sd over blocks)\n")
        cr = "cr" in next(iter(P.values()))["levels"]["250"]
        print("| pair | latency ms | notional / block USD | share of fill notional quoted at the touch |"
              + (" share via cancel-replace | net bps / fill |" if cr else "") + " net USD / block |")
        print("|---|---:|---:|---:|" + ("---:|---:|" if cr else "") + "---:|")
        for p, v in P.items():
            for L in LATS:
                x = v["levels"][L]
                extra = f" {100 * x['cr']['mean']:.1f} % (sd {100 * x['cr']['sd']:.1f}) | {f(x['net']['mean'])} (sd {x['net']['sd']:.2f}) |" if cr else ""
                print(f"| {p.upper()} | {L} | {x['notional']['mean']:,.0f} | {100 * x['touch']['mean']:.1f} % (sd {100 * x['touch']['sd']:.1f}) |"
                      + extra + f" {x['usd']['mean']:+,.1f} (sd {x['usd']['sd']:,.1f}) |")
    print("\n### Gain from 250 ms, paired per block: mean (replicate sd over blocks, n blocks)\n")
    usd = "usd" in next(iter(P.values()))["deltas"]["10"]
    print("| pair | to ms | net bps / fill | 5 s markout bps | edge bps | fills / block |" + (" net USD / block |" if usd else ""))
    print("|---|---:|---:|---:|---:|---:|" + ("---:|" if usd else ""))
    for p, v in P.items():
        for L in LATS[1:]:
            x = v["deltas"][L]
            print(f"| {p.upper()} | {L} | {d(x['net'])} | {d(x['mo5'])} | {d(x['edge'])} | {d(x['fills'])} |"
                  + (f" {d(x['usd'])} |" if "usd" in x else ""))
    print("\n### Fee tier (shift only: the quoting does not read fees) - net bps / fill\n")
    print("| pair | tier | " + " | ".join(f"{L} ms" for L in LATS) + " |")
    print("|---|---|" + "---:|" * len(LATS))
    for p, v in P.items():
        for t, row in v["fee_tiers"].items():
            print(f"| {p.upper()} | {t} | " + " | ".join(f(row[L]) for L in LATS) + " |")
    for name, labels in NAMES.items():
        print(f"\n### Split by {name}: gain in net bps / fill from 250 ms, mean (sd, n blocks)\n")
        print("| pair | bin | edges | fills @250 | net @250 | -> 50 | -> 10 | -> 5 | -> 2 |")
        print("|---|---|---|---:|---:|---:|---:|---:|---:|")
        for p, v in P.items():
            sp = v["splits"].get(name, {})
            if "bins" not in sp:
                print(f"| {p.upper()} | untested | | | | | | | |")
                continue
            edges = ", ".join(f"{e:.3g}" for e in sp["edges"])
            for k, cell in sp["bins"].items():
                lab = labels[int(k)] if int(k) < len(labels) else k
                print(f"| {p.upper()} | {lab} | {edges} | {cell['fills_250']} | {f(cell['net_250'])} | "
                      + " | ".join(d(cell.get(L)) for L in LATS[1:]) + " |")
    print("\n### Verdict input\n")
    ok = []
    for p, v in P.items():
        x = v["deltas"]["10"]["net"]
        se = x.get("se")
        t = x["mean"] / se if se else float("nan")
        ok.append(x["mean"] > MARK)
        print(f"- {p.upper()}: 250 -> 10 ms net gain {f(x['mean'])} bps, sd {x['sd']:.2f}, n {x['n']}, t {t:.1f}; mark {MARK}: {'above' if x['mean'] > MARK else 'below'}")
    print(f"- both pairs above the mark: {'YES' if ok and all(ok) else 'NO'}")


if __name__ == "__main__":
    main()
