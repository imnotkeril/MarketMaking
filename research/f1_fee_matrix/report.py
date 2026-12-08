#!/usr/bin/env python3
"""F1-08 aggregation: venue x liquidity class x fee tier from replay.py output + screener samples (spot, T3).
Prints the markdown tables of REPORT.md, writes out/matrix.csv and (--publish) the dashboard research card
(research_results kind 'fee_matrix')."""
import sys
from pathlib import Path

import numpy as np
import pandas as pd
import yaml

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "common"))
import mmdb  # noqa: E402

HERE = Path(__file__).parent
FEES = HERE.parents[1] / "config" / "fees"
SUMS = ["fills", "fill_usd", "edge_sum", "w5", "mk5_sum", "rs5_sum", "w30", "mk30_sum", "rs30_sum"]
# matrix column -> tier id per venue (config/fees/*.yaml)
COLUMNS = {
    "binance_usdm": {"retail": "retail", "VIP-a": "vip3", "VIP-b": "vip9", "MM": None},
    "bybit_linear": {"retail": "retail", "VIP-a": "pro1", "VIP-b": "pro6", "MM": "mm3"},
    "okx_swap": {"retail": "retail", "VIP-a": None, "VIP-b": "vip8", "MM": None},
}


def maker_fee(venue, tier, symbol=""):
    y = yaml.safe_load((FEES / f"{venue}.yaml").read_text(encoding="utf-8"))
    rate = next(t for t in y["tiers"] if t["id"] == tier)["maker_bps"]
    if isinstance(rate, dict):
        group = next((g for g, s in y.get("groups", {}).items() if symbol in s), "default")
        rate = rate.get(group, rate.get("default"))
    return float(rate)


def agg(df):
    s = df[SUMS].sum()
    d = {"fills": int(s.fills), "fill_usd": s.fill_usd, "edge": s.edge_sum / s.fill_usd,
         "mk5": s.mk5_sum / s.w5, "mk30": s.mk30_sum / s.w30, "pre5": s.rs5_sum / s.w5, "pre30": s.rs30_sum / s.w30}
    return d


def se_of(hourly):
    """Standard error of the 5 s pre-fee capture from hourly blocks."""
    h = hourly.groupby("hour")[["rs5_sum", "w5"]].sum()
    r = h.rs5_sum.sum() / h.w5.sum()
    n = len(h)
    return float(np.sqrt(n / (n - 1) * ((h.rs5_sum - r * h.w5) ** 2).sum()) / h.w5.sum())


def cell(inst, venue, col):
    """Net 5 s bps, net 30 s bps, $/day for one (instrument set, tier column)."""
    tier = COLUMNS[venue][col]
    if tier is None:
        return None
    fee = inst.symbol.map(lambda s: maker_fee(venue, tier, s))
    n5 = (inst.rs5_sum.sum() - (fee * inst.w5).sum()) / inst.w5.sum()
    n30 = (inst.rs30_sum.sum() - (fee * inst.w30).sum()) / inst.w30.sum()
    # $/day: every instrument quoted around the clock, scaled from its own recorded hours
    usd = lambda n: n / 1e4  # noqa: E731
    per_inst = (inst.rs5_sum / inst.w5 - fee) * inst.fill_usd / inst.hours * 24
    return {"net5": n5, "net30": n30, "usd_day": float(usd(per_inst).sum())}


def md(header, rows):
    out = ["| " + " | ".join(header) + " |", "|" + "---|" * len(header)]
    return "\n".join(out + ["| " + " | ".join(str(x) for x in r) + " |" for r in rows])


def main():
    inst = pd.read_csv(HERE / "out" / "instruments.csv")
    hourly = pd.read_csv(HERE / "out" / "hourly.csv")
    base = inst[inst.run == "base"]
    flow, matrix = [], []
    for (venue, cls), g in base.groupby(["venue", "cls"]):
        a = agg(g)
        h = hourly[(hourly.run == "base") & (hourly.venue == venue) & (hourly.cls == cls)]
        flow.append([venue, cls, len(g), f"{(g.spread_bps).median():.2f}", f"{a['fills'] / g.hours.mean() / len(g):.0f}",
                     f"{a['edge']:+.2f}", f"{a['mk5']:+.2f}", f"{a['mk30']:+.2f}",
                     f"{a['pre5']:+.2f} ± {se_of(h):.2f}", f"{a['pre30']:+.2f}"])
        for col in COLUMNS[venue]:
            c = cell(g, venue, col)
            if c:
                tier = COLUMNS[venue][col]
                lat = cell(inst[(inst.run == "lat250") & (inst.venue == venue) & (inst.cls == cls)], venue, col)
                big = cell(inst[(inst.run == "q1000") & (inst.venue == venue) & (inst.cls == cls)], venue, col)
                matrix.append({"venue": venue, "cls": cls, "col": col, "tier": tier,
                               "fee": maker_fee(venue, tier, g.symbol.iloc[0]), **c, "lat_net5": lat["net5"],
                               "q1000_net5": big["net5"], "q1000_usd_day": big["usd_day"]})
    m = pd.DataFrame(matrix)
    m.to_csv(HERE / "out" / "matrix.csv", index=False)
    flow_head = ["venue", "class", "n", "spread bps", "fills/h/inst", "edge", "markout 5s", "markout 30s",
                 "pre-fee 5s ± se", "pre-fee 30s"]
    m_head = ["venue", "class", "column", "tier", "maker bps", "net 5s", "net 30s", "$/day q=$100", "net 5s +250ms",
              "net 5s q=$1000", "$/day q=$1000"]
    m_rows = [[r.venue, r.cls, r.col, r.tier, f"{r.fee:g}", f"{r.net5:+.2f}", f"{r.net30:+.2f}", f"{r.usd_day:+.1f}",
               f"{r.lat_net5:+.2f}", f"{r.q1000_net5:+.2f}", f"{r.q1000_usd_day:+.0f}"] for r in m.itertuples()]
    sym_rows = []
    for r in base.sort_values(["venue", "symbol"]).itertuples():
        sym_rows.append([r.venue, r.symbol, r.cls, f"{r.spread_bps:.2f}", f"{r.fills / r.hours:.0f}",
                         f"{r.edge_sum / r.fill_usd:+.2f}", f"{r.rs5_sum / r.w5:+.2f}", f"{r.rs30_sum / r.w30:+.2f}"])
    sym_head = ["venue", "symbol", "class", "spread bps", "fills/h", "edge", "pre-fee 5s", "pre-fee 30s"]
    for title, head, rows in (("flow", flow_head, flow), ("matrix", m_head, m_rows), ("symbols", sym_head, sym_rows)):
        print(f"\n## {title}\n{md(head, rows)}")
    if "--publish" in sys.argv:
        mmdb.publish("fee_matrix", {
            "title": "MM fee-tier matrix (F1-08): where does passive touch quoting pay?",
            "summary": (HERE / "summary.txt").read_text(encoding="utf-8").strip().splitlines(),
            "tables": [
                {"title": "Net bps per fill by venue, liquidity class and fee tier", "columns": m_head, "rows": m_rows,
                 "note": "net = edge vs mid + markout - maker fee (negative fee = rebate); $/day = all instruments of the row"},
                {"title": "Flow before fees (bps per fill)", "columns": flow_head, "rows": flow},
                {"title": "Per instrument, before fees", "columns": sym_head, "rows": sym_rows},
            ],
        })
        print("published fee_matrix")


if __name__ == "__main__":
    main()
