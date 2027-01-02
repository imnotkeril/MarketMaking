"""SIM-01 part 2: live paper (strategy-host mm-eth / mm-btc) against `replay` of the same hours (live.sh).

    python research/sim_01/live_cmp.py      # reads out/live/, writes out/live/live_cmp.md

Per window and pair: orders, fills and notional per hour per venue (live orders from tm_orders, replay orders from
summary.json, all venues), and for Binance fills: edge = side x (mid at fill - price), markout at 1 s / 5 s =
side x (mid at fill + h - price), bps, notional weighted, against the same recorded Binance mid on both sides
(agg.mid_at). Live fills are the instance's fills in [from, to); replay fills are those after its warmup.
"""

import json
from pathlib import Path

import numpy as np
import pandas as pd

from agg import epoch, load_md, mid_at, wavg

HERE = Path(__file__).resolve().parent
LIVE = HERE / "out" / "live"
WINDOWS = {"w1": ("2026-12-21T04:10:00Z", "2026-12-21T06:30:00Z"), "w2": ("2026-12-22T03:00:00Z", "2026-12-22T04:55:00Z")}


def stats(f: pd.DataFrame, t: np.ndarray, m: np.ndarray, hours: float) -> dict:
    f = f.copy()
    f["t"] = epoch(f["ts"])
    f["venue"] = f["instrument"].str.split(":").str[0]
    f["notional"] = f["qty"].astype(float) * f["price"].astype(float)
    out = {"fills_h": len(f) / hours, "usd_h": f["notional"].sum() / hours}
    for v, g in f.groupby("venue"):
        out[f"{v}_fills_h"] = len(g) / hours
        out[f"{v}_usd_h"] = g["notional"].sum() / hours
        out[f"{v}_avg_usd"] = g["notional"].mean()
    b = f[f["venue"] == "binance_spot"]
    sgn = np.where(b["side"].str.lower() == "buy", 1.0, -1.0)
    px = b["price"].astype(float).to_numpy()
    for h in (0, 1, 5):
        mm = mid_at(b["t"].to_numpy() + h, t, m)
        out[f"bn_mo{h}"] = wavg(pd.Series(sgn * (mm - px) / px * 1e4, index=b.index), b["notional"])
    out["bn_buy_share"] = float(b.loc[b["side"].str.lower() == "buy", "notional"].sum() / max(b["notional"].sum(), 1e-9))
    return out


def main() -> int:
    rows = []
    for w, (a, z) in WINDOWS.items():
        t0, t1 = pd.Timestamp(a).timestamp(), pd.Timestamp(z).timestamp()
        hours = (t1 - t0) / 3600
        for p in ("eth", "btc"):
            _, t, m = load_md(f"live{w}", p)
            if len(t) == 0:  # BTC books are not recorded after 2026-12-16 09:34Z: nothing to replay against
                print(f"{w} {p}: no recorded book, skipped")
                continue
            live = pd.read_csv(LIVE / f"{w}_{p}.fills.csv")
            lo = pd.read_csv(LIVE / f"{w}_{p}.orders.csv")
            rd = LIVE / f"{w}_{p}"
            if not (rd / "done").exists():
                continue
            rep = pd.read_csv(rd / "fills.csv")
            rep = rep[epoch(rep["ts"]) >= t0]
            s = json.loads((rd / "summary.json").read_text())
            L, R = stats(live, t, m, hours), stats(rep, t, m, hours)
            L["orders_h"], R["orders_h"] = lo["count"].sum() / hours, s["orders"] / hours  # replay orders include the warmup
            rows.append((w, p, L, R))
    keys = [("orders_h", "orders/h (all venues)", "{:,.0f}"), ("fills_h", "fills/h", "{:,.0f}"), ("usd_h", "notional/h", "${:,.0f}"),
            ("binance_spot_fills_h", "Binance fills/h", "{:,.0f}"), ("binance_spot_usd_h", "Binance notional/h", "${:,.0f}"),
            ("binance_spot_avg_usd", "Binance $/fill", "${:,.1f}"), ("coinbase_spot_usd_h", "Coinbase notional/h", "${:,.0f}"),
            ("kraken_spot_usd_h", "Kraken notional/h", "${:,.0f}"), ("bn_mo0", "Binance edge vs mid, bps", "{:+.2f}"),
            ("bn_mo1", "Binance markout 1 s, bps", "{:+.2f}"), ("bn_mo5", "Binance markout 5 s, bps", "{:+.2f}"),
            ("bn_buy_share", "Binance buy share", "{:.2f}")]
    md = []
    for w, p, L, R in rows:
        md += [f"\n### {w} {p.upper()} {WINDOWS[w][0]} .. {WINDOWS[w][1]}\n", "| metric | live paper | replay | replay / live - 1 or diff |", "|---|---:|---:|---:|"]
        for k, name, fmt in keys:
            lv, rv = L.get(k, float("nan")), R.get(k, float("nan"))
            d = (f"{rv - lv:+.2f}" if "bps" in name or "share" in name else (f"{100 * (rv / lv - 1):+.0f} %" if lv else "-"))
            md.append(f"| {name} | {fmt.format(lv)} | {fmt.format(rv)} | {d} |")
    (LIVE / "live_cmp.md").write_text("\n".join(md) + "\n")
    print("\n".join(md))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
