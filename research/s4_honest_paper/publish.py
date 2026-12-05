#!/usr/bin/env python3
"""Publishes the honest-vs-optimistic backtest totals to the dashboard (research_results 'honest_paper').
usage: python publish.py [--root out]"""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "common"))
import agg  # noqa: E402
import mmdb  # noqa: E402

ORDER = ["optimistic", "opt_fees", "opt_queue", "opt_latency", "honest_nofee", "honest_lat20", "honest", "honest_lat300"]


def main():
    root = Path(sys.argv[sys.argv.index("--root") + 1]) if "--root" in sys.argv else Path(__file__).parent / "out"
    data = agg.load(root)
    rows = []
    for pair in ("eth", "btc"):
        for c in [c for c in ORDER if c in data]:
            col = {k: agg.per_window(data, c, pair, "all", k) for k in agg.COLS}
            ws = list(col["net_bps"])
            if not ws:
                continue
            m = lambda k: round(agg.mean(col[k].values()), 3)  # noqa: E731
            usd = agg.mean(col["net_bps"][w] * col["notional_usd"][w] / 1e4 for w in ws)
            rows.append([c, pair.upper(), round(m("fills")), round(m("notional_usd")), m("edge_bps"), m("adverse_bps"),
                         m("markout_5s_bps"), m("net_bps"), round(usd, 1)])
    payload = {
        "title": "Backtest, 5 x 6 h windows x 3 warmups (S4-H01)",
        "summary": [
            "optimistic = S2 paper: first in queue, maker 0 / 0.40 / 1.60 bps, 5-20 ms",
            "honest = queue position + maker 7.5 / 25 / 40 bps + 160 / 100 / 120 ms effective latency",
            "opt_* = optimistic with one honest part switched on; honest_* = latency / fee sensitivity",
        ],
        "tables": [{
            "title": "Total per config (mean over windows; $ per 6 h window)",
            "columns": ["config", "symbol", "fills", "notional $", "edge bps", "adverse bps", "markout 5s", "net bps", "net $"],
            "rows": rows,
        }],
    }
    mmdb.publish("honest_paper", payload)
    print(f"published honest_paper ({len(rows)} rows)")


if __name__ == "__main__":
    main()
