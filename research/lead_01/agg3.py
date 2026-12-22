"""LEAD-01 step 3 table: out/<cell>/<label>/summary.json -> out/step3.md, out/step3.json.

gross = equity - deposit + fees (open position marked to the last price), bps over the fill notional.
Per window: gross bps of base and of each lead variant; delta = variant - base on the same window (paired).
Also the gross $ delta per window (volume effect included). Mean delta and SE = sd / sqrt(windows); pooled = sum of gross $ / sum of notional over the windows of a set.
Sets: dev = labels without a leading h, hold-out = h*.
"""
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))  # research/: `common`

from common import report  # noqa: E402
from common import runs as run_io  # noqa: E402
from common.metrics import fmt_mean_se as mse  # noqa: E402

HERE = Path(__file__).resolve().parent
OUT = HERE / "out"


def collect(out: Path) -> dict:
    """(cell, label) -> gross, net, notional, fills, gross bps and the lead-pull counter text of every `out/<cell>/<label>/summary.json`."""
    r = {}
    for f in out.glob("*/*/summary.json"):
        cell, label = f.parent.parent.name, f.parent.name
        s = run_io.read_summary(f.parent)
        counters = run_io.read_text_if_exists(f.parent / "counters.txt")
        lead = ""
        if "lead_pulls" in counters:
            i = counters.index("lead_pulls")
            lead = counters[i: counters.index("]", i) + 1].replace('\\"', "").replace('"', "")
        r[(cell, label)] = {"gross": s.gross, "net": s.net, "notional": s.notional, "fills": s.fills, "bps": s.gross_bps, "lead": lead}
    return r


def main(out: Path | None = None) -> None:
    out = out or OUT
    r = collect(out)
    groups = defaultdict(set)
    for cell, label in r:
        venue, pair, variant = cell.split("_")
        groups[(venue, pair, "hold-out" if label.startswith("h") else "dev")].add(label)
    lines = report.md_head(["venue", "pair", "set", "variant", "windows", "fills", "notional $", "gross bps pooled", "gross bps mean (SE)",
                            "delta vs base mean (SE)", "gross $ delta mean (SE)", "windows better", "lead pulls (buy, sell)"], "llll" + "r" * 8 + "l")
    out_rows = []
    for (venue, pair, sset), labels in sorted(groups.items()):
        variants = sorted({c.split("_")[2] for c, _ in r if c.startswith(f"{venue}_{pair}_")}, key=lambda v: (v != "base", v))
        for v in variants:
            cell = f"{venue}_{pair}_{v}"
            ok = [lb for lb in sorted(labels) if (cell, lb) in r and (f"{venue}_{pair}_base", lb) in r]
            if not ok:
                continue
            rows = [r[(cell, lb)] for lb in ok]
            base = [r[(f"{venue}_{pair}_base", lb)] for lb in ok]
            pooled = sum(x["gross"] for x in rows) / sum(x["notional"] for x in rows) * 1e4
            delta = [a["bps"] - b["bps"] for a, b in zip(rows, base)]
            dusd = [a["gross"] - b["gross"] for a, b in zip(rows, base)]
            better = sum(d > 0 for d in delta)
            pulls = "; ".join(x["lead"] for x in rows if x["lead"])[:60]
            lines.append(report.md_row([venue, pair, sset, v, len(ok), sum(x["fills"] for x in rows), f"{sum(x['notional'] for x in rows):,.0f}",
                                        f"{pooled:+.2f}", mse([x["bps"] for x in rows]), "-" if v == "base" else mse(delta),
                                        "-" if v == "base" else mse(dusd), "-" if v == "base" else f"{better}/{len(ok)}", pulls]))
            out_rows.append({"venue": venue, "pair": pair, "set": sset, "variant": v, "windows": ok, "pooled_bps": pooled,
                             "bps": [x["bps"] for x in rows], "delta": delta, "delta_usd": dusd, "fills": [x["fills"] for x in rows],
                             "notional": [x["notional"] for x in rows]})
    print(report.write_lines(out / "step3.md", lines))
    report.write_json(out / "step3.json", out_rows)


if __name__ == "__main__":
    main()
