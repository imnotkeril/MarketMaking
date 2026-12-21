"""MM-P01 verdict table: mm_pro (toxkeep) on the recorded perps book, venue x symbol x deposit x maker fee tier.

    python research/perps_mm/verdict.py [set]      # reads out/<set> (default main), writes out/<set>/verdict.{md,json}

Same method as research/big_account/verdict.py (BIG-05): every fill is maker, so a tier is applied after the run:
net = gross - maker_bps x notional. Gross = equity - deposit + fees of the replay. Dev = windows a..h, hold-out = H1..H4.
Statistics per cell x tier over the dev windows (6 h each): Sharpe of window net $, PSR(SR > 0), deflated Sharpe ratio
(Bailey & Lopez de Prado 2014) with N = all dev cells x tiers, SR0 from the variance of their Sharpes.
Reachability: 30-day volume of one account trading every recorded symbol of the venue at that deposit (extrapolated).
"""

import json
import math
import statistics as st
import sys
from collections import defaultdict
from pathlib import Path

from scipy.stats import kurtosis, norm, skew

HERE = Path(__file__).resolve().parent
# venue: [(tier, maker bps, 30d volume needed in USD or None, note)]. Rebate tiers are what-ifs (their other conditions are not met here).
TIERS = {
    "binance_usdm": [("retail", 2.0, None, ""), ("vip3", 1.2, 5e7, "100 BNB held"), ("vip9", 0.0, 2.5e10, "5,500 BNB held"),
                     ("sweep -0.5", -0.5, None, "what-if"), ("sweep -1.0", -1.0, None, "what-if"), ("sweep -2.0", -2.0, None, "what-if")],
    "bybit_linear": [("retail", 2.0, None, ""), ("pro1", 0.0, 1e8, "API volume > 20 %"), ("mm1", -0.2, None, "maker share >= 0.03 % (what-if)"),
                     ("mm3", -0.5, None, "maker share >= 1 % (what-if)"), ("sweep -1.0", -1.0, None, "what-if"), ("sweep -2.0", -2.0, None, "what-if")],
    "okx_swap": [("retail", 2.0, None, ""), ("vip8", -1.0, 1e9, ""), ("sweep -2.0", -2.0, None, "what-if")],
}
DEPOSITS = [10_000, 50_000, 250_000, 1_000_000]


def windows(d: Path, dev: bool) -> list[dict]:
    rows = []
    for w in sorted(p for p in d.iterdir() if p.is_dir() and (p / "done").exists()):
        if w.name.startswith("H") == dev:
            continue
        s = json.loads((w / "summary.json").read_text())
        net = float(s["equity"]) - float(s["deposit"])
        rows.append({"gross": net + float(s["fees"]), "notional": float(s["notional"]), "fills": int(s["fills"])})
    return rows


def stats(nets: list[float]) -> tuple[float, float, float]:
    sd = st.stdev(nets) if len(nets) > 1 else 0.0
    sr = st.mean(nets) / sd if sd > 0 else float("nan")
    if not math.isfinite(sr):
        return sr, float("nan"), float("nan")
    return sr, float(skew(nets)), float(kurtosis(nets, fisher=False))


def psr(sr: float, sr0: float, n: int, g3: float, g4: float) -> float:
    den = math.sqrt(max(1e-12, 1 - g3 * sr + (g4 - 1) / 4 * sr * sr))
    return float(norm.cdf((sr - sr0) * math.sqrt(n - 1) / den))


def main() -> int:
    set_ = sys.argv[1] if len(sys.argv) > 1 else "main"
    root = HERE / "out" / set_
    cells = {}  # (venue, sym, dep, impact) -> {"dev": [...], "hold": [...]}
    for d in sorted(p for p in root.iterdir() if p.is_dir()):
        parts = d.name.split("_")
        imp, dep, sym = parts[-1], int(parts[-2]), parts[-3]
        v = "_".join(parts[:-3])
        dev, hold = windows(d, True), windows(d, False)
        if dev or hold:
            cells[(v, sym, dep, imp)] = {"dev": dev, "hold": hold}
    # 30d volume per (venue, deposit, impact): all symbols of the venue
    vol30 = defaultdict(float)
    for (v, sym, dep, imp), c in cells.items():
        ws = c["dev"] or c["hold"]
        vol30[(v, dep, imp)] += sum(w["notional"] for w in ws) / len(ws) * 4 * 30
    rows = []
    for (v, sym, dep, imp), c in sorted(cells.items()):
        for part in ("dev", "hold"):
            ws = c[part]
            if not ws:
                continue
            notional = sum(w["notional"] for w in ws)
            if notional <= 0:
                continue
            gross_bps = 1e4 * sum(w["gross"] for w in ws) / notional
            for tier, fee, need, cond in TIERS.get(v, []):
                nets = [w["gross"] - fee / 1e4 * w["notional"] for w in ws]
                sr, g3, g4 = stats(nets)
                reach = "yes" if need is None else (f"yes (${vol30[(v, dep, imp)] / 1e6:,.0f}M)" if vol30[(v, dep, imp)] >= need
                                                    else f"no: ${vol30[(v, dep, imp)] / 1e6:,.0f}M of ${need / 1e6:,.0f}M")
                rows.append({"part": part, "venue": v, "sym": sym, "deposit": dep, "impact": imp, "tier": tier, "fee": fee,
                             "gross_bps": gross_bps, "net_bps": 1e4 * sum(nets) / notional, "usd_day": st.mean(nets) * 4,
                             "fills": sum(w["fills"] for w in ws), "notional": notional, "sr": sr, "g3": g3, "g4": g4,
                             "windows": len(nets), "reach": reach + (f"; {cond}" if cond else ""), "vol30": vol30[(v, dep, imp)]})
    dev = [r for r in rows if r["part"] == "dev" and math.isfinite(r["sr"])]
    n_trials = max(2, len(dev))
    var_sr = st.pvariance([r["sr"] for r in dev]) if len(dev) > 1 else 0.0
    gamma = 0.5772156649
    sr0 = math.sqrt(var_sr) * ((1 - gamma) * norm.ppf(1 - 1 / n_trials) + gamma * norm.ppf(1 - 1 / (n_trials * math.e)))
    for r in rows:
        if math.isfinite(r["sr"]) and math.isfinite(r["g3"]):
            r["psr"] = psr(r["sr"], 0.0, r["windows"], r["g3"], r["g4"])
            r["dsr"] = psr(r["sr"], sr0, r["windows"], r["g3"], r["g4"])
    md = [f"Trials N = {n_trials} (dev cells x tiers), SR0 = {sr0:.3f} per 6 h window.", "",
          "| part | venue | sym | deposit | impact | tier | maker bps | gross bps | net bps | $/day | fills | SR/6h | PSR | DSR | reachable |",
          "|---|---|---|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---|"]
    for r in rows:
        md.append(f"| {r['part']} | {r['venue']} | {r['sym']} | {r['deposit']:,} | {r['impact']} | {r['tier']} | {r['fee']:g} | "
                  f"{r['gross_bps']:+.2f} | {r['net_bps']:+.2f} | {r['usd_day']:+,.1f} | {r['fills']} | {r['sr']:+.2f} | "
                  f"{r.get('psr', float('nan')):.3f} | {r.get('dsr', float('nan')):.3f} | {r['reach']} |")
    pos = [r for r in rows if r["net_bps"] > 0]
    real = [r for r in rows if "what-if" not in r["reach"] and not r["reach"].startswith("no")]
    md += ["", f"Cells x tiers with net > 0: {len(pos)} of {len(rows)} (dev {sum(1 for r in pos if r['part'] == 'dev')} of "
           f"{sum(1 for r in rows if r['part'] == 'dev')}, hold-out {sum(1 for r in pos if r['part'] == 'hold')} of "
           f"{sum(1 for r in rows if r['part'] == 'hold')}); among reachable, non-what-if tiers: "
           f"{sum(1 for r in real if r['net_bps'] > 0)} of {len(real)}."]
    # Short table: gross per cell (= the maker rebate that makes net zero, sign flipped) and the best real tiers.
    sm = ["| venue | sym | deposit | impact | dev gross bps | dev fills | hold-out gross bps | hold-out fills | dev net retail | dev net best real tier |",
          "|---|---|---:|---|---:|---:|---:|---:|---:|---|"]
    keyed = defaultdict(dict)
    for r in rows:
        keyed[(r["venue"], r["sym"], r["deposit"], r["impact"])].setdefault(r["part"], []).append(r)
    for k, parts in sorted(keyed.items()):
        d, h = parts.get("dev"), parts.get("hold")
        real_d = [r for r in (d or []) if "what-if" not in r["reach"] and not r["reach"].startswith("no")]
        best = max(real_d, key=lambda r: r["net_bps"]) if real_d else None
        sm.append(f"| {k[0]} | {k[1]} | {k[2]:,} | {k[3]} | " + (f"{d[0]['gross_bps']:+.2f} | {d[0]['fills']} | " if d else "- | - | ")
                  + (f"{h[0]['gross_bps']:+.2f} | {h[0]['fills']} | " if h else "- | - | ")
                  + (f"{next(r for r in d if r['tier'] == 'retail')['net_bps']:+.2f} | " if d else "- | ")
                  + (f"{best['tier']} {best['net_bps']:+.2f}" if best else "-") + " |")
    (root / "summary.md").write_text("\n".join(sm) + "\n")
    (root / "verdict.md").write_text("\n".join(md) + "\n")
    (root / "verdict.json").write_text(json.dumps(rows, indent=1, default=float))
    print("\n".join(md[:1] + md[-1:]))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
