"""MM-Q1: pro_rata (out/v3-mmpro-<size>) vs cancels_behind (out/v2-mmpro-<size>), paired per block.

    python compare_queue.py   -> markdown tables on stdout

Per pair x size x latency: mean over blocks of fills, net bps per fill (5 s markout - fee, notional weighted, as
analyze.py) for both models; delta pro_rata - cancels_behind (paired per block, mean and sd, n); and the 250 -> 10 ms
delta of net bps per fill under each model (paired per block).
"""

from __future__ import annotations

import os
import sys

import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.argv = sys.argv[:1]
_src = open(os.path.join(HERE, "analyze.py"), encoding="utf-8").read().split("\ndef main() -> None:")[0]
A: dict = {"__name__": "analyze", "__file__": os.path.join(HERE, "analyze.py")}
exec(compile(_src, "analyze.py", "exec"), A)
LATS = [250, 50, 10, 5, 2]


def per_run(pair: str, size: str) -> dict:
    """(model, block, lat) -> (fills, net bps per fill)."""
    out = {}
    for blk in A["blocks"]():
        npz = os.path.join(HERE, "work", f"{pair}usdt_{blk}.l1.npz")
        if not os.path.exists(npz):
            continue
        touch = A["Touch"](npz)
        for model, tag in (("cb", f"v2-mmpro-{size}"), ("pr", f"v3-mmpro-{size}")):
            for lat in LATS:
                df = A["run_frame"](pair, blk, lat, tag, touch)
                if df is None or not len(df):
                    continue
                out[(model, blk, lat)] = (len(df), A["wmean"](df, "mo5") - A["wmean"](df, "fee"))
    return out


def stat(xs: list[float]) -> str:
    if not xs:
        return "n/a"
    sd = float(np.std(xs, ddof=1)) if len(xs) > 1 else float("nan")
    return f"{np.mean(xs):+.3f} (sd {sd:.3f}, n {len(xs)})"


def main() -> None:
    for size in ("1k", "5k"):
        print(f"\n### {size}\n")
        print("| pair | latency ms | fills cb | fills pr | net bps/fill cb | net bps/fill pr | pr - cb net bps (paired) |")
        print("|---|---:|---:|---:|---:|---:|---|")
        deltas = {}
        for pair in ("btc", "eth"):
            r = per_run(pair, size)
            blks = sorted({b for (_, b, _) in r})
            for lat in LATS:
                both = [b for b in blks if ("cb", b, lat) in r and ("pr", b, lat) in r]
                if not both:
                    continue
                fc = np.mean([r[("cb", b, lat)][0] for b in both])
                fp = np.mean([r[("pr", b, lat)][0] for b in both])
                nc = np.mean([r[("cb", b, lat)][1] for b in both])
                npr = np.mean([r[("pr", b, lat)][1] for b in both])
                d = [r[("pr", b, lat)][1] - r[("cb", b, lat)][1] for b in both]
                print(f"| {pair.upper()} | {lat} | {fc:.0f} | {fp:.0f} | {nc:.3f} | {npr:.3f} | {stat(d)} |")
            for m in ("cb", "pr"):
                for lat in (50, 10, 5, 2):
                    ok = [b for b in blks if (m, b, 250) in r and (m, b, lat) in r]
                    deltas[(pair, m, lat)] = [r[(m, b, lat)][1] - r[(m, b, 250)][1] for b in ok]
        print(f"\n250 -> L ms, net bps per fill (L minus 250, paired per block), {size}:\n")
        print("| pair | model | 50 | 10 | 5 | 2 |")
        print("|---|---|---|---|---|---|")
        for pair in ("btc", "eth"):
            for m, name in (("cb", "cancels_behind"), ("pr", "pro_rata")):
                print(f"| {pair.upper()} | {name} | " + " | ".join(stat(deltas[(pair, m, lat)]) for lat in (50, 10, 5, 2)) + " |")


if __name__ == "__main__":
    main()
