"""BIG-03 capacity table and curve from impact/capacity.sh runs.

    python research/big_account/impact/capacity_agg.py   # out/capacity/capacity.{md,json}, out/capacity/curve.png

Per cell (venue, pair, deposit, impact) over the 8 golden windows (6 h each): net = equity - deposit (open position
marked), fees, gross = net + fees, notional. net bps = sum net / sum notional; $/day = mean window net x 4.
Band: SE over windows (sd / sqrt(n)) of the window net bps and of the window $/day; 95 % = 1.96 SE.
Break-even maker fee = gross bps (every fill is maker): the fee, in bps, at which net = 0; negative = a rebate is needed.
Size where net = 0: linear interpolation of net bps between sizes; "none" when net < 0 at every size.
"""

import json
import math
import statistics as st
import sys
from pathlib import Path

OUT = Path(__file__).resolve().parents[1] / "out" / (sys.argv[1] if len(sys.argv) > 1 else "capacity")
QUOTE_PCT = 0.05


def cell(d: Path) -> dict | None:
    rows = []
    for w in sorted(p for p in d.iterdir() if p.is_dir()):
        if not (w / "done").exists():
            continue
        s = json.loads((w / "summary.json").read_text())
        net = float(s["equity"]) - float(s["deposit"])
        fees = float(s["fees"])
        rows.append({"net": net, "fees": fees, "notional": float(s["notional"]), "fills": int(s["fills"])})
    if not rows:
        return None
    n = len(rows)
    notional = sum(r["notional"] for r in rows)
    net = sum(r["net"] for r in rows)
    fees = sum(r["fees"] for r in rows)
    wb = [1e4 * r["net"] / r["notional"] for r in rows if r["notional"] > 0]
    day = [r["net"] * 4 for r in rows]
    se = lambda xs: st.stdev(xs) / math.sqrt(len(xs)) if len(xs) > 1 else float("nan")
    return {
        "windows": n, "fills": sum(r["fills"] for r in rows), "notional": notional, "net": net, "fees": fees,
        "net_bps": 1e4 * net / notional if notional else float("nan"), "net_bps_se": se(wb),
        "gross_bps": 1e4 * (net + fees) / notional if notional else float("nan"),
        "fees_bps": 1e4 * fees / notional if notional else float("nan"),
        "usd_day": st.mean(day), "usd_day_se": se(day), "notional_day": notional / n * 4,
    }


def zero(points: list[tuple[float, float]]) -> str:
    for (x0, y0), (x1, y1) in zip(points, points[1:]):
        if y0 >= 0 > y1 or y0 < 0 <= y1:
            return f"${x0 + (x1 - x0) * (0 - y0) / (y1 - y0):,.0f}"
    return "none (> 0 at every size)" if points and points[0][1] >= 0 else "none (< 0 at every size)"


def main() -> int:
    cells = {}
    for d in sorted(OUT.iterdir()):
        if d.is_dir() and (c := cell(d)):
            v, p, dep, imp = d.name.split("_")
            cells[(v, p, int(dep), imp)] = c
    md = ["| venue | pair | deposit | quote $ | impact | windows | fills | notional/day | gross bps | fees bps | net bps (SE) | $/day (SE) | break-even maker fee bps |",
          "|---|---|---:|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|"]
    zeros = []
    for (v, p, dep, imp), c in sorted(cells.items()):
        md.append(f"| {v} | {p} | {dep:,} | {dep * QUOTE_PCT:,.0f} | {imp} | {c['windows']} | {c['fills']} | ${c['notional_day']:,.0f} | "
                  f"{c['gross_bps']:+.2f} | {c['fees_bps']:.2f} | {c['net_bps']:+.2f} ({c['net_bps_se']:.2f}) | "
                  f"{c['usd_day']:+,.0f} ({c['usd_day_se']:,.0f}) | {c['gross_bps']:+.2f} |")
    for v in sorted({k[0] for k in cells}):
        for p in ("btc", "eth"):
            for imp in ("off", "on", "full"):
                pts = [(dep * QUOTE_PCT, c["net_bps"]) for (vv, pp, dep, ii), c in sorted(cells.items()) if (vv, pp, ii) == (v, p, imp)]
                gp = [(dep * QUOTE_PCT, c["gross_bps"]) for (vv, pp, dep, ii), c in sorted(cells.items()) if (vv, pp, ii) == (v, p, imp)]
                if pts:
                    zeros.append(f"| {v} | {p} | {imp} | {zero(pts)} | {zero(gp)} |")
    md += ["", "| venue | pair | impact | quote size where net = 0 (retail fee) | quote size where gross = 0 (fee 0) |", "|---|---|---|---|---|", *zeros]
    (OUT / "capacity.md").write_text("\n".join(md) + "\n")
    (OUT / "capacity.json").write_text(json.dumps({"|".join(map(str, k)): v for k, v in cells.items()}, indent=1))
    print("\n".join(md))
    try:
        import matplotlib
        matplotlib.use("Agg")
        import matplotlib.pyplot as plt
        fig, axes = plt.subplots(1, 2, figsize=(12, 4.5))
        for ax, metric, se_key, title in ((axes[0], "net_bps", "net_bps_se", "net bps (retail fee), 95 % band"),
                                          (axes[1], "gross_bps", "net_bps_se", "gross bps = break-even maker fee")):
            for v in sorted({k[0] for k in cells}):
                for p in ("btc", "eth"):
                    for imp, ls in (("off", ":"), ("on", "-"), ("full", "--")):
                        ks = sorted(k for k in cells if k[:2] == (v, p) and k[3] == imp)
                        if not ks:
                            continue
                        x = [k[2] * QUOTE_PCT for k in ks]
                        y = [cells[k][metric] for k in ks]
                        e = [1.96 * cells[k][se_key] for k in ks]
                        line, = ax.plot(x, y, ls, marker="o", label=f"{v} {p} impact {imp}")
                        ax.fill_between(x, [a - b for a, b in zip(y, e)], [a + b for a, b in zip(y, e)], alpha=0.12, color=line.get_color())
            ax.axhline(0, color="k", lw=0.8)
            ax.set_xscale("log")
            ax.set_xlabel("quote size, USD")
            ax.set_title(title)
        axes[1].legend(fontsize=6, ncol=2)
        fig.tight_layout()
        fig.savefig(OUT / "curve.png", dpi=110)
    except ImportError:
        print("matplotlib missing: no curve.png")
    return 0


if __name__ == "__main__":
    sys.exit(main())
