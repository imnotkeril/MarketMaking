"""MM-X01 table from run.sh outputs: gross / net bps, fills, notional, PSR / DSR per cell, dev and hold-out apart.

    python research/mexc_mm/agg.py     # out/summary.md, out/summary.json

Cell = pair x deposit, over the windows of windows.txt (dev = labels not starting with h, hold-out = h*).
net = equity - deposit (open position marked), gross = net + fees, bps over notional (sum of fill value).
Sharpe: 10-minute blocks of equity change inside [from, to) (windows are 15-40 min, so 6 windows alone are too few);
PSR(SR > 0) and DSR (Bailey and Lopez de Prado 2014) with N = number of cells x sets looked at, SR0 from the variance
of their Sharpes. Blocks of one window are not independent of its neighbours, treat both as indicative only.
"""
import math
import statistics as st
import sys
from datetime import datetime, timedelta
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))  # research/: `common`

from common import report, runs  # noqa: E402
from common.metrics import bps, expected_max_sr, kurtosis, psr, se, skew  # noqa: E402

HERE = Path(__file__).resolve().parent
BLOCK = timedelta(minutes=10)
GAMMA = 0.5772  # MM-X01 used the rounded Euler constant; it stays so its numbers do not move (common.metrics.EULER_GAMMA is 0.5772156649)


def ts(s: str) -> datetime:
    return datetime.fromisoformat(s.replace("Z", "+00:00"))


def windows(path: Path | None = None) -> list[tuple[str, datetime, datetime]]:
    rows = []
    for line in (path or HERE / "windows.txt").read_text().splitlines():
        if line.strip() and not line.startswith("#"):
            label, a, b = line.split()
            rows.append((label, ts(a), ts(b)))
    return rows


def blocks(d: Path, a: datetime, b: datetime) -> list[float]:
    """Equity change per 10-min block inside [a, b); last partial block dropped."""
    eq = [(ts(r["ts"]), float(r["equity"])) for r in runs.read_csv_rows(d / "equity.csv")]
    out, t0 = [], a
    while t0 + BLOCK <= b:
        t1 = t0 + BLOCK
        v0 = [e for t, e in eq if t <= t0]
        v1 = [e for t, e in eq if t <= t1]
        if v0 and v1:
            out.append(v1[-1] - v0[-1])
        t0 = t1
    return out


def cell(out: Path, wins: list[tuple[str, datetime, datetime]], pair: str, dep: int, sel) -> dict | None:
    rows, bl = [], []
    for label, a, b in wins:
        if not sel(label):
            continue
        d = out / f"{pair}_{dep}" / label
        if not (d / "done").exists():
            continue
        s = runs.read_summary(d)
        taker = sum(1 for r in runs.read_csv_rows(d / "fills.csv") if r["role"] != "maker")
        rows.append({"label": label, "mins": (b - a).total_seconds() / 60, "net": s.net, "fees": s.fees, "notional": s.notional,
                     "fills": s.fills, "taker": taker, "mo30": s.markout_bps("30")})
        bl += blocks(d, a, b)
    if not rows:
        return None
    notion = sum(r["notional"] for r in rows)
    net, fees = sum(r["net"] for r in rows), sum(r["fees"] for r in rows)
    wb = [1e4 * r["net"] / r["notional"] for r in rows if r["notional"] > 0]
    sr = st.mean(bl) / st.stdev(bl) if len(bl) > 2 and st.stdev(bl) > 0 else float("nan")
    return {"pair": pair, "deposit": dep, "windows": len(rows), "minutes": sum(r["mins"] for r in rows), "fills": sum(r["fills"] for r in rows),
            "taker": sum(r["taker"] for r in rows), "notional": notion, "net": net, "fees": fees,
            "gross_bps": bps(net + fees, notion), "net_bps": bps(net, notion),
            "net_bps_se": se(wb),
            "win_bps": wb, "usd_h": net / (sum(r["mins"] for r in rows) / 60), "notional_h": notion / (sum(r["mins"] for r in rows) / 60),
            "mo30_bps": st.mean(r["mo30"] for r in rows), "blocks": len(bl), "sr10": sr,
            "g3": float(skew(bl)) if len(bl) > 2 else 0.0, "g4": float(kurtosis(bl)) if len(bl) > 2 else 3.0}


def main(out: Path | None = None, windows_file: Path | None = None) -> int:
    """Summary of the cells under `out` (default: argv[1] or `out/` next to this file) over the windows of `windows_file`."""
    out = out or (Path(sys.argv[1]) if len(sys.argv) > 1 else HERE / "out")
    wins = windows(windows_file)
    sets = {"dev": lambda l: not l.startswith("h"), "hold-out": lambda l: l.startswith("h")}
    cells = []
    for name, sel in sets.items():
        for pair in ("btc", "eth"):
            for dep in (10000, 50000):
                c = cell(out, wins, pair, dep, sel)
                if c:
                    cells.append({"set": name, **c})
    srs = [c["sr10"] for c in cells if not math.isnan(c["sr10"])]
    n = len(srs)
    sr0 = expected_max_sr(st.variance(srs), n, gamma=GAMMA) if n > 2 else 0.0
    md = report.md_head(["set", "pair", "deposit", "windows (min)", "fills (taker)", "notional", "gross bps", "net bps (SE over windows)", "$/h",
                         "notional/h", "markout 30 s bps", "10-min blocks", "SR/10 min", "PSR", f"DSR (N={n})"], "llrlrrrrrrrrrrr")
    for c in cells:
        c["psr"] = psr(c["sr10"], 0.0, c["blocks"], c["g3"], c["g4"]) if c["blocks"] > 2 else float("nan")
        c["dsr"] = psr(c["sr10"], sr0, c["blocks"], c["g3"], c["g4"]) if c["blocks"] > 2 else float("nan")
        md.append(report.md_row([c["set"], c["pair"], f"${c['deposit']:,}", f"{c['windows']} ({c['minutes']:.0f})", f"{c['fills']} ({c['taker']})",
                                 f"${c['notional']:,.0f}", f"{c['gross_bps']:+.2f}", f"{c['net_bps']:+.2f} ({c['net_bps_se']:.2f})",
                                 f"{c['usd_h']:+.1f}", f"${c['notional_h']:,.0f}", f"{c['mo30_bps']:+.2f}", c["blocks"], f"{c['sr10']:+.2f}",
                                 f"{c['psr']:.3f}", f"{c['dsr']:.3f}"]))
    md += ["", f"SR0 (deflation) = {sr0:.3f} per 10-min block.", "", "Per window net bps:", ""]
    for c in cells:
        md.append(f"- {c['set']} {c['pair']} ${c['deposit']:,}: " + ", ".join(f"{x:+.2f}" for x in c["win_bps"]))
    report.write_lines(out / "summary.md", md)
    report.write_json(out / "summary.json", cells)
    print("\n".join(md))
    return 0


if __name__ == "__main__":
    sys.exit(main())
