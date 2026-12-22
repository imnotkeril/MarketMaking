"""LEAD-01 step 3 table: out/<cell>/<label>/summary.json -> out/step3.md, out/step3.json.

gross = equity - deposit + fees (open position marked to the last price), bps over the fill notional.
Per window: gross bps of base and of each lead variant; delta = variant - base on the same window (paired).
Also the gross $ delta per window (volume effect included). Mean delta and SE = sd / sqrt(windows); pooled = sum of gross $ / sum of notional over the windows of a set.
Sets: dev = labels without a leading h, hold-out = h*.
"""
import json
import math
import statistics as st
from collections import defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE / "out"


def runs():
    r = {}
    for f in OUT.glob("*/*/summary.json"):
        cell, label = f.parent.parent.name, f.parent.name
        s = json.loads(f.read_text())
        eq, dep, fees, notional = (float(s[k]) for k in ("equity", "deposit", "fees", "notional"))
        counters = (f.parent / "counters.txt").read_text().strip() if (f.parent / "counters.txt").exists() else ""
        lead = ""
        if "lead_pulls" in counters:
            i = counters.index("lead_pulls")
            lead = counters[i: counters.index("]", i) + 1].replace('\\"', "").replace('"', "")
        r[(cell, label)] = {"gross": eq - dep + fees, "net": eq - dep, "notional": notional, "fills": s["fills"],
                            "bps": (eq - dep + fees) / notional * 1e4 if notional else float("nan"), "lead": lead}
    return r


def mse(v):
    v = [x for x in v if math.isfinite(x)]
    if not v:
        return "-"
    se = st.stdev(v) / math.sqrt(len(v)) if len(v) > 1 else float("nan")
    return f"{st.mean(v):+.2f} ({se:.2f})"


def main():
    r = runs()
    groups = defaultdict(set)
    for cell, label in r:
        venue, pair, variant = cell.split("_")
        groups[(venue, pair, "hold-out" if label.startswith("h") else "dev")].add(label)
    lines = ["| venue | pair | set | variant | windows | fills | notional $ | gross bps pooled | gross bps mean (SE) | "
             "delta vs base mean (SE) | gross $ delta mean (SE) | windows better | lead pulls (buy, sell) |",
             "|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---|"]
    out = []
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
            lines.append(f"| {venue} | {pair} | {sset} | {v} | {len(ok)} | {sum(x['fills'] for x in rows)} | "
                         f"{sum(x['notional'] for x in rows):,.0f} | {pooled:+.2f} | {mse([x['bps'] for x in rows])} | "
                         f"{'-' if v == 'base' else mse(delta)} | {'-' if v == 'base' else mse(dusd)} | "
                         f"{'-' if v == 'base' else f'{better}/{len(ok)}'} | {pulls} |")
            out.append({"venue": venue, "pair": pair, "set": sset, "variant": v, "windows": ok, "pooled_bps": pooled,
                        "bps": [x["bps"] for x in rows], "delta": delta, "delta_usd": dusd, "fills": [x["fills"] for x in rows],
                        "notional": [x["notional"] for x in rows]})
    (OUT / "step3.md").write_text("\n".join(lines) + "\n")
    (OUT / "step3.json").write_text(json.dumps(out, indent=1))
    print("\n".join(lines))


if __name__ == "__main__":
    main()
