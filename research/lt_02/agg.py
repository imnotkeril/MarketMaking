"""LT-02 table from run.sh outputs (one summary.json per pair x set).

    python research/lt_02/agg.py [dir]      # default research/lt_02/out; also out/dry_run

net = equity - deposit (open position marked at the end), gross = net + fees, bps over fill notional.
spread / inventory = the replay's own split of the P&L. Markouts as the replay reports them (bps per fill, + = good).
"""
from __future__ import annotations

import json
import sys
from decimal import Decimal
from pathlib import Path

HERE = Path(__file__).resolve().parent


def row(label: str, s: dict) -> str:
    st = s["stats"]
    notional, pnl, fees = Decimal(s["notional"]), Decimal(st["pnl"]), Decimal(st["fees"])
    hours = Decimal(st["hours"]) or Decimal(1)
    bps = (lambda v: f"{v / notional * 10000:+.2f}") if notional > 0 else (lambda v: "")
    mk = st.get("markouts", {})
    m = {h: (f"{float(mk[h]['bps']):+.2f}" if h in mk else "") for h in ("5", "30")}
    return (f"| {label} | {s['from'][:16]} | {float(hours):.1f} | {s['fills']} | {float(notional):,.0f} | {bps(pnl + fees)} | {bps(pnl)} | "
            f"{bps(Decimal(st['spread']))} | {bps(Decimal(st['inventory']))} | {float(pnl / hours):+.2f} | "
            f"{m['5']} | {m['30']} |")


def main() -> None:
    base = Path(sys.argv[1]) if len(sys.argv) > 1 else HERE / "out"
    lines = ["| pair / set | from | hours | fills | notional $ | gross bps | net bps | spread bps | inventory bps | $/h | markout 5 s | markout 30 s |",
             "|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"]
    found = sorted(base.glob("**/summary.json"))
    for f in found:
        label = str(f.parent.relative_to(base)).replace("\\", "/")
        lines.append(row(label, json.loads(f.read_text())))
    if not found:
        lines.append("| (no runs) |||||||||||| ")
    text = "\n".join(lines) + "\n"
    (base / "summary.md").write_text(text)
    print(text)


if __name__ == "__main__":
    main()
