"""MM-Q01 table: pre-fee (gross) bps of each config against the base, same windows.

    python research/quoting_q01/agg.py [SET] [DEPOSIT] [BASE]     # default dev 10000 base; writes out/<SET>/agg.md

Per run: net = equity - deposit (open position marked), gross = net + fees, gross bps = 1e4 gross / notional.
Per config: pooled gross bps (sum gross / sum notional over the runs), and the delta against the base per (pair, window) run:
d = gross bps(config) - gross bps(base); mean d over the runs, SE = sd / sqrt(n) over the runs (n = windows x 2 pairs).
Runs with no fills in one of the two are dropped. markout 5 s = notional-weighted bps from summary.json.
"""
import json
import math
import statistics as st
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
SET = sys.argv[1] if len(sys.argv) > 1 else "dev"
DEP = sys.argv[2] if len(sys.argv) > 2 else "10000"
BASE = sys.argv[3] if len(sys.argv) > 3 else "base"
OUT = HERE / "out" / SET


def runs(cfg: str, pair: str) -> dict[str, dict]:
    d = OUT / f"{cfg}_{pair}_{DEP}"
    res = {}
    for w in sorted(p for p in d.iterdir() if p.is_dir() and (p / "done").exists()) if d.exists() else []:
        s = json.loads((w / "summary.json").read_text())
        notional, fees = float(s["notional"]), float(s["fees"])
        if notional <= 0:
            continue
        net = float(s["equity"]) - float(s["deposit"])
        mk = s["stats"]["markouts"].get("5", {})
        res[w.name] = {"net": net, "fees": fees, "notional": notional, "fills": int(s["fills"]), "gross_bps": 1e4 * (net + fees) / notional,
                       "mk_bps": float(mk.get("bps", "nan")), "counters": (w / "counters.txt").read_text().strip() if (w / "counters.txt").exists() else ""}
    return res


def se(xs: list[float]) -> float:
    return st.stdev(xs) / math.sqrt(len(xs)) if len(xs) > 1 else float("nan")


def main() -> None:
    cfgs = sorted({p.name.rsplit("_", 2)[0] for p in OUT.iterdir() if p.is_dir() and p.name.endswith(f"_{DEP}")})
    base = {pair: runs(BASE, pair) for pair in ("eth", "btc")}
    head = "| config | runs | notional | notional vs base | pooled gross bps | d gross bps (SE) | z | eth d (SE) | btc d (SE) | better | d markout 5s bps |"
    md = [head, "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"]
    for c in [BASE] + [x for x in cfgs if x != BASE]:
        per = {pair: runs(c, pair) for pair in ("eth", "btc")}
        ds, dm, rows = {"eth": [], "btc": []}, [], []
        for pair in ("eth", "btc"):
            for w, r in per[pair].items():
                rows.append(r)
                if w in base[pair]:
                    ds[pair].append(r["gross_bps"] - base[pair][w]["gross_bps"])
                    dm.append(r["mk_bps"] - base[pair][w]["mk_bps"])
        if not rows:
            continue
        allds = ds["eth"] + ds["btc"]
        notional = sum(r["notional"] for r in rows)
        bnot = sum(r["notional"] for pair in base for r in base[pair].values() if True)
        gross = sum(r["net"] + r["fees"] for r in rows)
        d, s = (st.mean(allds), se(allds)) if allds else (float("nan"),) * 2
        fmt = lambda xs: f"{st.mean(xs):+.2f} ({se(xs):.2f})" if len(xs) > 1 else "-"
        better = f"{sum(x > 0 for x in allds)}/{len(allds)}"
        ratio = notional / sum(r["notional"] for pair in base for w, r in base[pair].items() if w in per[pair]) if allds else float("nan")
        md.append(f"| {c} | {len(rows)} | ${notional:,.0f} | {ratio:.2f} | {1e4 * gross / notional:+.2f} | {d:+.3f} ({s:.3f}) | {d / s if s else float('nan'):+.1f} | "
                  f"{fmt(ds['eth'])} | {fmt(ds['btc'])} | {better} | {st.mean(dm) if dm else float('nan'):+.2f} |")
    text = "\n".join(md)
    (OUT / f"agg_{DEP}.md").write_text(text + "\n")
    print(text)


main()
