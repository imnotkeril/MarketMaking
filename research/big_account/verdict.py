"""BIG-05 verdict table: deposit x fee tier x venue for mm_pro (toxkeep) with own impact, from the BIG-03 runs.

    python research/big_account/verdict.py      # out/verdict.{md,json}

Input: out/capacity (8 golden dev windows) and out/capacity_holdout (2 hold-out windows h14a / h14b, Binance), one cell =
venue x pair x deposit x impact, every fill maker. A fee tier is applied after the fact: net = gross - maker_bps x notional
(fills are maker only, so the tier does not change any fill; fees are linear). Gross is taken with impact `full` where it
exists (Binance) and `on` elsewhere.
Reachability: 30-day volume = notional per day x 30 of the cell, BTC + ETH of the same venue and deposit added (one
account trades both); non-volume conditions (BNB held, residence) are printed as not checked.
Statistics per cell x tier over windows (6 h each): Sharpe of window net $, PSR(SR > 0) and the deflated Sharpe ratio
(Bailey & Lopez de Prado 2014) with N = all cells x tiers tried here, SR0 from the variance of their Sharpes.
"""

import json
import math
import statistics as st
from pathlib import Path

from scipy.stats import kurtosis, norm, skew

OUT = Path(__file__).resolve().parent / "out"
# venue: [(tier, maker bps, 30d volume needed in USD or None, other condition)]
TIERS = {
    "binance": [("retail_bnb", 7.5, None, "fees paid in BNB"), ("vip9", 1.1, 4e9, "5,500 BNB held"),
                ("lp (rate not read)", None, None, "Spot LP: weekly maker share >= 0.05 %")],
    "coinbase": [("retail", 25.0, None, ""), ("retail_intl", 9.0, None, "account outside US/EU")],
    "kraken": [("retail", 40.0, None, ""), ("t3", 22.0, 1e4, "")],
}
DEPOSITS = [10_000, 50_000, 250_000, 1_000_000]


def windows(d: Path) -> list[dict]:
    rows = []
    for w in sorted(p for p in d.iterdir() if p.is_dir() and (p / "done").exists()):
        s = json.loads((w / "summary.json").read_text())
        net = float(s["equity"]) - float(s["deposit"])
        rows.append({"gross": net + float(s["fees"]), "notional": float(s["notional"])})
    return rows


def cell(set_: str, v: str, p: str, dep: int) -> list[dict] | None:
    for imp in ("full", "on"):
        d = OUT / set_ / f"{v}_{p}_{dep}_{imp}"
        if d.exists():
            return windows(d)
    return None


def stats(nets: list[float]) -> tuple[float, float, float]:
    sr = st.mean(nets) / st.stdev(nets) if len(nets) > 1 and st.stdev(nets) > 0 else float("nan")
    g3, g4 = float(skew(nets)), float(kurtosis(nets, fisher=False))
    den = math.sqrt(max(1e-12, 1 - g3 * sr + (g4 - 1) / 4 * sr * sr))
    return sr, g3, g4 if den else float("nan")


def psr(sr: float, sr0: float, n: int, g3: float, g4: float) -> float:
    den = math.sqrt(max(1e-12, 1 - g3 * sr + (g4 - 1) / 4 * sr * sr))
    return float(norm.cdf((sr - sr0) * math.sqrt(n - 1) / den))


def main() -> int:
    rows = []
    for set_ in ("capacity", "capacity_holdout"):
        for v, tiers in TIERS.items():
            for dep in DEPOSITS:
                cells = {p: cell(set_, v, p, dep) for p in ("btc", "eth")}
                if not all(cells.values()):
                    continue
                n_win = {p: len(c) for p, c in cells.items()}
                vol30 = sum(sum(w["notional"] for w in c) / len(c) * 4 * 30 for c in cells.values())
                for tier, fee, need, cond in tiers:
                    for p, c in cells.items():
                        gross_bps = 1e4 * sum(w["gross"] for w in c) / sum(w["notional"] for w in c)
                        if fee is None:
                            rows.append({"set": set_, "venue": v, "pair": p, "deposit": dep, "tier": tier, "fee": None,
                                         "gross_bps": gross_bps, "need_rebate_bps": -gross_bps, "cond": cond, "windows": n_win[p]})
                            continue
                        nets = [w["gross"] - fee / 1e4 * w["notional"] for w in c]
                        notional = sum(w["notional"] for w in c)
                        reach = "yes" if need is None or vol30 >= need else f"no: ${vol30 / 1e6:,.0f}M of ${need / 1e6:,.0f}M"
                        if cond:
                            reach += f"; not checked: {cond}"
                        sr, g3, g4 = stats(nets)
                        rows.append({"set": set_, "venue": v, "pair": p, "deposit": dep, "tier": tier, "fee": fee,
                                     "gross_bps": gross_bps, "net_bps": 1e4 * sum(nets) / notional,
                                     "usd_day": st.mean(nets) * 4, "sr": sr, "g3": g3, "g4": g4, "windows": len(nets),
                                     "vol30": vol30, "reach": reach})
    dev = [r for r in rows if r["set"] == "capacity" and r.get("fee") is not None and math.isfinite(r["sr"])]
    n_trials = len(dev)
    var_sr = st.pvariance([r["sr"] for r in dev])
    gamma = 0.5772156649
    sr0 = math.sqrt(var_sr) * ((1 - gamma) * norm.ppf(1 - 1 / n_trials) + gamma * norm.ppf(1 - 1 / (n_trials * math.e)))
    for r in rows:
        if r.get("fee") is not None and math.isfinite(r["sr"]):
            r["psr"] = psr(r["sr"], 0.0, r["windows"], r["g3"], r["g4"])
            r["dsr"] = psr(r["sr"], sr0, r["windows"], r["g3"], r["g4"])
    md = [f"Trials N = {n_trials} (dev cells x tiers), SR0 = {sr0:.3f} per 6 h window.", "",
          "| set | venue | pair | deposit | tier | maker bps | gross bps | net bps | $/day | SR/6h | PSR | DSR | 30d volume (BTC+ETH) | reachable |",
          "|---|---|---|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---|"]
    for r in rows:
        if r["fee"] is None:
            md.append(f"| {r['set']} | {r['venue']} | {r['pair']} | {r['deposit']:,} | {r['tier']} | - | {r['gross_bps']:+.2f} | "
                      f"net > 0 needs a maker rebate > {r['need_rebate_bps']:.2f} bps | | | | | | {r['cond']} |")
        else:
            md.append(f"| {r['set']} | {r['venue']} | {r['pair']} | {r['deposit']:,} | {r['tier']} | {r['fee']:g} | {r['gross_bps']:+.2f} | "
                      f"{r['net_bps']:+.2f} | {r['usd_day']:+,.0f} | {r['sr']:+.2f} | {r.get('psr', float('nan')):.3f} | "
                      f"{r.get('dsr', float('nan')):.3f} | ${r['vol30'] / 1e6:,.0f}M | {r['reach']} |")
    best = max((r for r in rows if r.get("fee") is not None), key=lambda r: r["net_bps"])
    md += ["", f"Best cell of all: {best['set']} {best['venue']} {best['pair']} ${best['deposit']:,} {best['tier']}: "
           f"net {best['net_bps']:+.2f} bps, DSR {best.get('dsr', float('nan')):.3f}.",
           f"Cells with net > 0: {sum(1 for r in rows if r.get('fee') is not None and r['net_bps'] > 0)} of "
           f"{sum(1 for r in rows if r.get('fee') is not None)}."]
    (OUT / "verdict.md").write_text("\n".join(md) + "\n")
    (OUT / "verdict.json").write_text(json.dumps(rows, indent=1, default=float))
    print("\n".join(md[:3] + md[-3:]))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
