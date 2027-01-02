"""LEAD-01 step 1 tables: out/leadlag*.json -> out/leadlag.md (mean over hours, SE = sd / sqrt(hours))."""
from __future__ import annotations

import json
from collections import defaultdict
from pathlib import Path

import numpy as np

OUT = Path(__file__).resolve().parent / "out"
LAGS = [-200, -100, -50, -20, 0, 20, 50, 100, 200, 500]


def ms(v):
    v = np.array([x for x in v if x is not None and np.isfinite(x)], dtype=float)
    if len(v) == 0:
        return "-"
    se = v.std(ddof=1) / np.sqrt(len(v)) if len(v) > 1 else np.nan
    return f"{v.mean():.2f} ({se:.2f})" if abs(v.mean()) < 10 else f"{v.mean():.0f} ({se:.0f})"


def main():
    rows = []
    for f in sorted(OUT.glob("leadlag*.json")):
        rows += json.loads(f.read_text())
    g = defaultdict(list)
    for r in rows:
        g[(r["group"], r["leader"], r["follower"], r["sym"], r["clock"])].append(r)
    from leadlag import HY_LAGS  # noqa: PLC0415

    idx = {lag: HY_LAGS.index(lag) for lag in LAGS if lag in HY_LAGS}
    out = ["## HY correlation by lag (leader clock shifted by +lag ms; mean over hours, SE)", "",
           "| leader -> follower | sym | clock | hours | " + " | ".join(f"{k}" for k in idx) + " | peak lag (median) |",
           "|---|---|---|---:|" + "---:|" * len(idx) + "---:|"]
    for k, v in g.items():
        hy = np.array([r["hy"] for r in v], dtype=float)
        cells = [f"{np.nanmean(hy[:, i]):.3f}" for i in idx.values()]
        out.append(f"| {k[1]} -> {k[2]} | {k[3]} | {k[4]} | {len(v)} | " + " | ".join(cells)
                   + f" | {np.median([r['hy_peak'] for r in v]):.0f} |")
    out += ["", "## 10 ms return cross-correlation", "",
            "| leader -> follower | sym | clock | ccf(0) | ccf(+50) | ccf(+100) | ccf(+200) | ccf(-50) | peak lag ms | LLR (sum rho^2 lag>0 / lag<0) |",
            "|---|---|---|---:|---:|---:|---:|---:|---:|---:|"]
    for k, v in g.items():
        s = lambda lag: ms([r["ccf_sel"][str(lag)] for r in v])  # noqa: E731
        out.append(f"| {k[1]} -> {k[2]} | {k[3]} | {k[4]} | {s(0)} | {s(50)} | {s(100)} | {s(200)} | {s(-50)} | "
                   f"{ms([r['ccf_peak'] for r in v])} | {ms([r['ccf_llr'] for r in v])} |")
    for kb in ("1.0", "2.0", "3.0"):
        out += ["", f"## Copy test, leader move >= {kb} bps in 100 ms (follower counts at >= {float(kb) / 2:g} bps)", "",
                "| leader -> follower | sym | clock | events/h | pre | copied 50 | 100 | 250 | 500 | 2000 | placebo 250 | "
                "delay p50 ms | open after 100 | open after 250 | rest move after 100 bps | after 250 bps |",
                "|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"]
        for k, v in g.items():
            c = [r["copy"][kb] for r in v if r["copy"][kb].get("events")]
            f = lambda key: ms([x.get(key) for x in c])  # noqa: E731
            out.append(f"| {k[1]} -> {k[2]} | {k[3]} | {k[4]} | {f('per_hour')} | {f('pre')} | {f('copied_50')} | "
                       f"{f('copied_100')} | {f('copied_250')} | {f('copied_500')} | {f('copied_2000')} | "
                       f"{f('placebo_copied_250')} | {f('delay_p50')} | {f('open_after_100')} | {f('open_after_250')} | "
                       f"{f('rest_move_100')} | {f('rest_move_250')} |")
    (OUT / "leadlag.md").write_text("\n".join(out) + "\n")
    print("\n".join(out))


if __name__ == "__main__":
    main()
