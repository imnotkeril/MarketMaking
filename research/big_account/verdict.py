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

import math
import statistics as st
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))  # research/: `common`

from common import fees, report, runs  # noqa: E402
from common import metrics as M  # noqa: E402

OUT = Path(__file__).resolve().parent / "out"
# venue (name of the cell dirs) -> (fee file of config/fees, [(tier label, tier id in that file or None = rate not read,
# 30d volume needed in USD or None, other condition)])
_SPEC = {
    "binance": ("binance_spot", [("retail_bnb", "retail_bnb", None, "fees paid in BNB"), ("vip9", "vip9", 4e9, "5,500 BNB held"),
                                 ("lp (rate not read)", None, None, "Spot LP: weekly maker share >= 0.05 %")]),
    "coinbase": ("coinbase_spot", [("retail", "retail", None, ""), ("retail_intl", "retail_intl", None, "account outside US/EU")]),
    "kraken": ("kraken_spot", [("retail", "retail", None, ""), ("t3", "t3", 1e4, "")]),
}
# venue: [(tier, maker bps or None, 30d volume needed in USD or None, other condition)], the bps read from config/fees
TIERS = {v: [(label, None if tid is None else fees.maker_bps(f, tid), need, cond) for label, tid, need, cond in rows]
         for v, (f, rows) in _SPEC.items()}
DEPOSITS = [10_000, 50_000, 250_000, 1_000_000]


def windows(d: Path) -> list[dict]:
    rows = []
    for w in runs.done_windows(d):
        s = runs.read_summary(w)
        rows.append({"gross": s.gross, "notional": s.notional})
    return rows


def cell(set_: str, v: str, p: str, dep: int, out: Path | None = None) -> list[dict] | None:
    for imp in ("full", "on"):
        d = (out or OUT) / set_ / f"{v}_{p}_{dep}_{imp}"
        if d.exists():
            return windows(d)
    return None


stats = M.sharpe_moments
psr = M.psr


def main(out: Path | None = None) -> int:
    """Verdict table from `out` (default `big_account/out`): reads capacity/ and capacity_holdout/, writes verdict.{md,json}."""
    out = out or OUT
    rows = []
    for set_ in ("capacity", "capacity_holdout"):
        for v, tiers in TIERS.items():
            for dep in DEPOSITS:
                cells = {p: cell(set_, v, p, dep, out) for p in ("btc", "eth")}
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
    sr0 = M.expected_max_sr(var_sr, n_trials)
    for r in rows:
        if r.get("fee") is not None and math.isfinite(r["sr"]):
            r["psr"] = psr(r["sr"], 0.0, r["windows"], r["g3"], r["g4"])
            r["dsr"] = psr(r["sr"], sr0, r["windows"], r["g3"], r["g4"])
    md = [f"Trials N = {n_trials} (dev cells x tiers), SR0 = {sr0:.3f} per 6 h window.", "",
          *report.md_head(["set", "venue", "pair", "deposit", "tier", "maker bps", "gross bps", "net bps", "$/day", "SR/6h", "PSR", "DSR",
                           "30d volume (BTC+ETH)", "reachable"], "lllrlrrrrrrrrl")]
    for r in rows:
        if r["fee"] is None:
            md.append(report.md_row([r["set"], r["venue"], r["pair"], f"{r['deposit']:,}", r["tier"], "-", f"{r['gross_bps']:+.2f}",
                                     f"net > 0 needs a maker rebate > {r['need_rebate_bps']:.2f} bps", None, None, None, None, None, r["cond"]]))
        else:
            md.append(report.md_row([r["set"], r["venue"], r["pair"], f"{r['deposit']:,}", r["tier"], f"{r['fee']:g}", f"{r['gross_bps']:+.2f}",
                                     f"{r['net_bps']:+.2f}", f"{r['usd_day']:+,.0f}", f"{r['sr']:+.2f}", f"{r.get('psr', float('nan')):.3f}",
                                     f"{r.get('dsr', float('nan')):.3f}", f"${r['vol30'] / 1e6:,.0f}M", r["reach"]]))
    best = max((r for r in rows if r.get("fee") is not None), key=lambda r: r["net_bps"])
    md += ["", f"Best cell of all: {best['set']} {best['venue']} {best['pair']} ${best['deposit']:,} {best['tier']}: "
           f"net {best['net_bps']:+.2f} bps, DSR {best.get('dsr', float('nan')):.3f}.",
           f"Cells with net > 0: {sum(1 for r in rows if r.get('fee') is not None and r['net_bps'] > 0)} of "
           f"{sum(1 for r in rows if r.get('fee') is not None)}."]
    report.write_lines(out / "verdict.md", md)
    report.write_json(out / "verdict.json", rows, default=float)
    print("\n".join(md[:3] + md[-3:]))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
