"""LEAD-01 step 3: one long window split into hours, for an SE when a set has a single window (bin d07b).

usage: python hours.py <venue> <label> [from to]   e.g. python hours.py bin d07b 2026-12-07T08:00:00Z 2026-12-07T14:00:00Z
Per hour: gross $ = change of (equity + fees) over the hour (equity.csv, open position marked), notional from
fills.csv; delta = variant - base per hour (paired), mean (SE = sd / sqrt(hours)). Hours are not independent
(inventory carries over), so the SE is a rough guide. Prints a markdown table.
"""
import sys
from datetime import datetime, timedelta
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))  # research/: `common`

from common import report, runs  # noqa: E402
from common.metrics import fmt_mean_se as ms  # noqa: E402

OUT = Path(__file__).resolve().parent / "out"


def ts(s):
    return datetime.fromisoformat(s.replace("Z", "+00:00"))


def hourly(run, start, hours):
    edges = [start + timedelta(hours=i) for i in range(hours + 1)]
    g = [None] * (hours + 1)
    rows = [(ts(r["ts"]), float(r["equity"]) + float(r["fees"])) for r in runs.read_csv_rows(run / "equity.csv")]
    for i, e in enumerate(edges):  # last sample at or before the edge
        g[i] = [v for t, v in rows if t <= e][-1]
    notional = [0.0] * hours
    for r in runs.read_csv_rows(run / "fills.csv"):
        k = int((ts(r["ts"]) - start).total_seconds() // 3600)
        if 0 <= k < hours:
            notional[k] += float(r["price"]) * float(r["qty"])
    gross = [g[i + 1] - g[i] for i in range(hours)]
    return gross, notional


def main(argv=None, out=None):
    """`<venue> <label> [from to]` -> markdown table on stdout (run directories under `out`, default out/ next to this file)."""
    args = sys.argv[1:] if argv is None else argv
    out = out or OUT
    venue, label = args[0], args[1]
    start, end = ts(args[2]), ts(args[3])
    hours = int((end - start).total_seconds() // 3600)
    print("\n".join(report.md_head([f"{venue} {label} by hour", "variant", "gross bps by hour mean (SE)", "delta bps vs base mean (SE)",
                                    "hours better", "gross $ delta mean (SE)"], "llrrrr")))
    for pair in ("btc", "eth"):
        b, bn = hourly(out / f"{venue}_{pair}_base" / label, start, hours)
        bb = [x / n * 1e4 for x, n in zip(b, bn)]
        print(f"| {pair} | base | {ms(bb)} | - | - | - |")
        for v in ("lead2", "lead2s"):
            run = out / f"{venue}_{pair}_{v}" / label
            if not run.exists():
                continue
            a, an = hourly(run, start, hours)
            ab = [x / n * 1e4 for x, n in zip(a, an)]
            d = [x - y for x, y in zip(ab, bb)]
            print(f"| {pair} | {v} | {ms(ab)} | {ms(d)} | {sum(x > 0 for x in d)}/{hours} | "
                  f"{ms([x - y for x, y in zip(a, b)])} |")


if __name__ == "__main__":
    main()
