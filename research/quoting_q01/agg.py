"""MM-Q01 table: pre-fee (gross) bps of each config against the base, same windows.

    python research/quoting_q01/agg.py [SET] [DEPOSIT] [BASE]     # default dev 10000 base; writes out/<SET>/agg.md

Per run: net = equity - deposit (open position marked), gross = net + fees, gross bps = 1e4 gross / notional.
Per config: pooled gross bps (sum gross / sum notional over the runs), and the delta against the base per (pair, window) run:
d = gross bps(config) - gross bps(base); mean d over the runs, SE = sd / sqrt(n) over the runs (n = windows x 2 pairs).
Runs with no fills in one of the two are dropped. markout 5 s = notional-weighted bps from summary.json.
"""
import statistics as st
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))  # research/: `common`

from common import report, runs  # noqa: E402
from common.metrics import NAN, se  # noqa: E402

HERE = Path(__file__).resolve().parent


def cell_runs(out: Path, dep: str, cfg: str, pair: str) -> dict[str, dict]:
    """Per window of `<cfg>_<pair>_<dep>` under `out`: net, fees, notional, fills, gross bps, markout 5 s bps, counters text."""
    res = {}
    for w in runs.done_windows(out / f"{cfg}_{pair}_{dep}"):
        s = runs.read_summary(w)
        if s.notional <= 0:
            continue
        res[w.name] = {"net": s.net, "fees": s.fees, "notional": s.notional, "fills": s.fills, "gross_bps": s.gross_bps,
                       "mk_bps": s.markout_bps("5"), "counters": runs.read_text_if_exists(w / "counters.txt")}
    return res


def main(argv: list[str] | None = None, root: Path | None = None) -> str:
    """Table of `[SET] [DEPOSIT] [BASE]` (defaults dev, 10000, base) from `<root>/out/<SET>`; returns the markdown."""
    args = sys.argv[1:] if argv is None else argv
    set_, dep, base_cfg = (list(args) + ["dev", "10000", "base"][len(args):])[:3]
    out = (root or HERE) / "out" / set_
    cfgs = sorted({p.name.rsplit("_", 2)[0] for p in out.iterdir() if p.is_dir() and p.name.endswith(f"_{dep}")})
    base = {pair: cell_runs(out, dep, base_cfg, pair) for pair in ("eth", "btc")}
    md = report.md_head(["config", "runs", "notional", "notional vs base", "pooled gross bps", "d gross bps (SE)", "z", "eth d (SE)",
                         "btc d (SE)", "better", "d markout 5s bps"], "l" + "r" * 10)
    for c in [base_cfg] + [x for x in cfgs if x != base_cfg]:
        per = {pair: cell_runs(out, dep, c, pair) for pair in ("eth", "btc")}
        ds, dm, rows = {"eth": [], "btc": []}, [], []
        for pair in ("eth", "btc"):
            for w, r in per[pair].items():
                rows.append(r)
                if w in base[pair]:
                    ds[pair].append(r["gross_bps"] - base[pair][w]["gross_bps"])
                    dm.append(r["mk_bps"] - base[pair][w]["mk_bps"])
        if not rows:
            continue
        allds = ds["eth"] + ds["btc"]
        notional = sum(r["notional"] for r in rows)
        gross = sum(r["net"] + r["fees"] for r in rows)
        d, s = (st.mean(allds), se(allds)) if allds else (NAN,) * 2
        fmt = lambda xs: f"{st.mean(xs):+.2f} ({se(xs):.2f})" if len(xs) > 1 else "-"  # noqa: E731
        better = f"{sum(x > 0 for x in allds)}/{len(allds)}"
        ratio = notional / sum(r["notional"] for pair in base for w, r in base[pair].items() if w in per[pair]) if allds else NAN
        md.append(report.md_row([c, len(rows), f"${notional:,.0f}", f"{ratio:.2f}", f"{1e4 * gross / notional:+.2f}", f"{d:+.3f} ({s:.3f})",
                                 f"{d / s if s else NAN:+.1f}", fmt(ds["eth"]), fmt(ds["btc"]), better,
                                 f"{st.mean(dm) if dm else NAN:+.2f}"]))
    text = report.write_lines(out / f"agg_{dep}.md", md)
    print(text)
    return text


if __name__ == "__main__":
    main()
