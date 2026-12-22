"""MM-P01 verdict table: mm_pro (toxkeep) on the recorded perps book, venue x symbol x deposit x maker fee tier.

    python research/perps_mm/verdict.py [set]      # reads out/<set> (default main), writes out/<set>/verdict.{md,json}

Same method as research/big_account/verdict.py (BIG-05): every fill is maker, so a tier is applied after the run:
net = gross - maker_bps x notional. Gross = equity - deposit + fees of the replay. Dev = windows a..h, hold-out = H1..H4.
Statistics per cell x tier over the dev windows (6 h each): Sharpe of window net $, PSR(SR > 0), deflated Sharpe ratio
(Bailey & Lopez de Prado 2014) with N = all dev cells x tiers, SR0 from the variance of their Sharpes.
Reachability: 30-day volume of one account trading every recorded symbol of the venue at that deposit (extrapolated).
"""

import math
import statistics as st
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))  # research/: `common`

from common import fees, report, runs  # noqa: E402
from common import metrics as M  # noqa: E402

HERE = Path(__file__).resolve().parent
# venue: [(tier label, maker bps, 30d volume needed in USD or None, note)]. A tier named in config/fees/<venue>.yaml is read from there
# (grouped rates for ETH / BTC); the sweeps are literals. Rebate tiers are what-ifs (their other conditions are not met here).
_SPEC = {
    "binance_usdm": [("retail", None, ""), ("vip3", 5e7, "100 BNB held"), ("vip9", 2.5e10, "5,500 BNB held"),
                     ("sweep -0.5", None, "what-if", -0.5), ("sweep -1.0", None, "what-if", -1.0), ("sweep -2.0", None, "what-if", -2.0)],
    "bybit_linear": [("retail", None, ""), ("pro1", 1e8, "API volume > 20 %"), ("mm1", None, "maker share >= 0.03 % (what-if)"),
                     ("mm3", None, "maker share >= 1 % (what-if)"), ("sweep -1.0", None, "what-if", -1.0), ("sweep -2.0", None, "what-if", -2.0)],
    "okx_swap": [("retail", None, ""), ("vip8", 1e9, ""), ("sweep -2.0", None, "what-if", -2.0)],
}


def _tiers() -> dict[str, list[tuple]]:
    out = {}
    for venue, rows in _SPEC.items():
        out[venue] = []
        for label, need, note, *lit in rows:
            bps = lit[0] if lit else fees.maker_bps(venue, label, symbol="ETHUSDT")
            out[venue].append((label, bps, need, note))
    return out


TIERS = _tiers()
DEPOSITS = [10_000, 50_000, 250_000, 1_000_000]


def windows(d: Path, dev: bool) -> list[dict]:
    rows = []
    for w in runs.done_windows(d):
        if w.name.startswith("H") == dev:
            continue
        s = runs.read_summary(w)
        rows.append({"gross": s.gross, "notional": s.notional, "fills": s.fills})
    return rows


stats = M.sharpe_moments
psr = M.psr


def main(root: Path | None = None) -> int:
    """Verdict table of the set named on the command line (default `main`) under out/, or of the directory `root`."""
    if root is None:
        root = HERE / "out" / (sys.argv[1] if len(sys.argv) > 1 else "main")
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
    sr0 = M.expected_max_sr(var_sr, n_trials)
    for r in rows:
        if math.isfinite(r["sr"]) and math.isfinite(r["g3"]):
            r["psr"] = psr(r["sr"], 0.0, r["windows"], r["g3"], r["g4"])
            r["dsr"] = psr(r["sr"], sr0, r["windows"], r["g3"], r["g4"])
    md = [f"Trials N = {n_trials} (dev cells x tiers), SR0 = {sr0:.3f} per 6 h window.", "",
          *report.md_head(["part", "venue", "sym", "deposit", "impact", "tier", "maker bps", "gross bps", "net bps", "$/day", "fills",
                           "SR/6h", "PSR", "DSR", "reachable"], "lllrllrrrrrrrrl")]
    for r in rows:
        md.append(report.md_row([r["part"], r["venue"], r["sym"], f"{r['deposit']:,}", r["impact"], r["tier"], f"{r['fee']:g}",
                                 f"{r['gross_bps']:+.2f}", f"{r['net_bps']:+.2f}", f"{r['usd_day']:+,.1f}", r["fills"],
                                 f"{r['sr']:+.2f}", f"{r.get('psr', float('nan')):.3f}", f"{r.get('dsr', float('nan')):.3f}", r["reach"]]))
    pos = [r for r in rows if r["net_bps"] > 0]
    real = [r for r in rows if "what-if" not in r["reach"] and not r["reach"].startswith("no")]
    md += ["", f"Cells x tiers with net > 0: {len(pos)} of {len(rows)} (dev {sum(1 for r in pos if r['part'] == 'dev')} of "
           f"{sum(1 for r in rows if r['part'] == 'dev')}, hold-out {sum(1 for r in pos if r['part'] == 'hold')} of "
           f"{sum(1 for r in rows if r['part'] == 'hold')}); among reachable, non-what-if tiers: "
           f"{sum(1 for r in real if r['net_bps'] > 0)} of {len(real)}."]
    # Short table: gross per cell (= the maker rebate that makes net zero, sign flipped) and the best real tiers.
    sm = report.md_head(["venue", "sym", "deposit", "impact", "dev gross bps", "dev fills", "hold-out gross bps", "hold-out fills",
                         "dev net retail", "dev net best real tier"], "llrlrrrrrl")
    keyed = defaultdict(dict)
    for r in rows:
        keyed[(r["venue"], r["sym"], r["deposit"], r["impact"])].setdefault(r["part"], []).append(r)
    for k, parts in sorted(keyed.items()):
        d, h = parts.get("dev"), parts.get("hold")
        real_d = [r for r in (d or []) if "what-if" not in r["reach"] and not r["reach"].startswith("no")]
        best = max(real_d, key=lambda r: r["net_bps"]) if real_d else None
        cells = [k[0], k[1], f"{k[2]:,}", k[3]]
        cells += [f"{d[0]['gross_bps']:+.2f}", d[0]["fills"]] if d else ["-", "-"]
        cells += [f"{h[0]['gross_bps']:+.2f}", h[0]["fills"]] if h else ["-", "-"]
        cells.append(f"{next(r for r in d if r['tier'] == 'retail')['net_bps']:+.2f}" if d else "-")
        cells.append(f"{best['tier']} {best['net_bps']:+.2f}" if best else "-")
        sm.append(report.md_row(cells))
    report.write_lines(root / "summary.md", sm)
    report.write_lines(root / "verdict.md", md)
    report.write_json(root / "verdict.json", rows, default=float)
    print("\n".join(md[:1] + md[-1:]))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
