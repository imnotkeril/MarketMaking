"""SIM-01: aggregate the sensitivity runs (sens.sh) and split their fills by how they were made.

    python research/sim_01/agg.py [set]      # reads out/<set>/<pair>_<deposit>_<variant>/<label>/, writes out/<set>/sens.{md,json}

Per cell over its windows (6 h, same as BIG-03): gross bps = (equity - deposit + fees) / notional (open position marked,
every fill maker), net bps at retail_bnb = what the run paid, fills, notional, fills per hour.
Fill split (needs out/md/<label>_<pair>.*, export.sh): a fill at the arrival time of a recorded print is "at" when the
print is at the order's price, "through" when the print is beyond it; a fill with no print at that time came from a book
(cross fill). The order's price is the fill price without the BIG-03 impact (recomputed from the model, rounded to the
0.01 tick). Markout of a fill at h s = side x (Binance mid at fill + h - fill price) / fill price, bps, notional weighted;
the mid is the last recorded best bid/ask at or before that time (<= 2 s old).
"""

import json
import math
import statistics as st
import sys
from pathlib import Path

import numpy as np
import pandas as pd

HERE = Path(__file__).resolve().parent
SET = sys.argv[1] if len(sys.argv) > 1 else "sens"
OUT = HERE / "out" / SET
MD = HERE / "out" / "md"
TICK = 0.01
IMPACT = {"btc": (0.29, 0.31), "eth": (0.74, 0.19)}  # a_bps, rest_bps at $100k, d = 0.5 (sens.sh, BIG-03 `full`)
HORIZONS = (1, 5)
ORDER = ["through", "base", "lat250", "lat125", "lat50", "prorata", "cross", "front", "opt", "optcross", "prx50"]


def epoch(ts: pd.Series) -> pd.Series:
    """Seconds since 1970 of timestamp strings (independent of the datetime unit pandas picks)."""
    return (pd.to_datetime(ts, utc=True, format="mixed") - pd.Timestamp(0, tz="UTC")).dt.total_seconds()


def load_md(label: str, pair: str):
    tr = pd.read_csv(MD / f"{label}_{pair}.trades.csv.gz", names=["t", "price", "size", "side"])
    bbo = pd.read_csv(MD / f"{label}_{pair}.bbo.csv.gz", names=["t", "bid", "ask", "bsz", "asz"]).dropna()
    bbo = bbo[bbo["ask"] > bbo["bid"]]
    return tr, bbo["t"].to_numpy(), ((bbo["bid"] + bbo["ask"]) / 2).to_numpy()


def mid_at(tq: np.ndarray, t: np.ndarray, m: np.ndarray) -> np.ndarray:
    i = np.searchsorted(t, tq, side="right") - 1
    ok = i >= 0
    v = np.where(ok, m[np.clip(i, 0, None)], np.nan)
    age = tq - np.where(ok, t[np.clip(i, 0, None)], -1e18)
    return np.where(age <= 2.0, v, np.nan)


def split(fills: pd.DataFrame, tr: pd.DataFrame, t: np.ndarray, m: np.ndarray, pair: str, t0: float) -> pd.DataFrame:
    f = fills.copy()
    f["t"] = epoch(f["ts"])
    f = f[f["t"] >= t0].copy()
    sgn = np.where(f["side"].str.lower() == "buy", 1.0, -1.0)
    # order quantity = fills of the order so far + this fill + what remains after it
    f["cum"] = f.groupby("client_id")["qty"].cumsum()
    oq = f["cum"] + f["remaining"]
    a, rest = IMPACT[pair]
    px = f["price"].to_numpy()
    for _ in range(3):  # fixed point: impact bps is computed on the price before impact
        bps = a * np.sqrt(f["qty"] * px / 1e5) + rest * np.sqrt(oq * px / 1e5)
        px = f["price"].to_numpy() / (1 + sgn * bps / 1e4)
    f["order_px"] = np.round(px / TICK) * TICK
    # prints arriving at the fill time (exact float equality of the same epoch)
    tr_last = tr.assign(us=np.round(tr["t"] * 1e6).astype("int64")).groupby("us")["price"].agg(["min", "max"])
    us = np.round(epoch(f["ts"]).to_numpy() * 1e6).astype("int64")
    j = tr_last.reindex(us)
    has = j["min"].notna().to_numpy()
    lo, hi = j["min"].to_numpy(), j["max"].to_numpy()
    op = f["order_px"].to_numpy()
    through = np.where(sgn > 0, lo < op - TICK / 2, hi > op + TICK / 2)
    f["kind"] = np.where(~has, "cross", np.where(through, "through", "at"))
    f["notional"] = f["qty"] * f["price"]
    for h in HORIZONS:
        mm = mid_at(f["t"].to_numpy() + h, t, m)
        f[f"mo{h}"] = sgn * (mm - f["price"].to_numpy()) / f["price"].to_numpy() * 1e4
    return f


def wavg(x: pd.Series, w: pd.Series) -> float:
    ok = x.notna()
    return float((x[ok] * w[ok]).sum() / w[ok].sum()) if w[ok].sum() > 0 else float("nan")


def cell(d: Path, pair: str) -> dict | None:
    rows, parts = [], []
    for w in sorted(p for p in d.iterdir() if p.is_dir()):
        if not (w / "done").exists():
            continue
        s = json.loads((w / "summary.json").read_text())
        net = float(s["equity"]) - float(s["deposit"])
        fees = float(s["fees"])
        notional = float(s["notional"])
        hours = float(s["stats"]["hours"])
        rows.append({"label": w.name, "net": net, "fees": fees, "notional": notional, "fills": int(s["fills"]),
                     "orders": int(s["orders"]), "hours": hours, "digest": s["digest"]})
        if (MD / f"{w.name}_{pair}.trades.csv.gz").exists():
            tr, t, m = load_md(w.name, pair)
            t0 = pd.Timestamp(s["from"]).timestamp() + 15 * 60
            parts.append(split(pd.read_csv(w / "fills.csv"), tr, t, m, pair, t0))
    if not rows:
        return None
    notional = sum(r["notional"] for r in rows)
    net = sum(r["net"] for r in rows)
    fees = sum(r["fees"] for r in rows)
    gb = [1e4 * (r["net"] + r["fees"]) / r["notional"] for r in rows if r["notional"] > 0]
    out = {
        "windows": len(rows), "fills": sum(r["fills"] for r in rows), "orders": sum(r["orders"] for r in rows),
        "notional": notional, "fills_h": sum(r["fills"] for r in rows) / sum(r["hours"] for r in rows),
        "gross_bps": 1e4 * (net + fees) / notional if notional else float("nan"),
        "gross_se": st.stdev(gb) / math.sqrt(len(gb)) if len(gb) > 1 else float("nan"),
        "net_bps": 1e4 * net / notional if notional else float("nan"),
        "digests": {r["label"]: r["digest"] for r in rows},
    }
    if parts:
        f = pd.concat(parts)
        out["mo1"], out["mo5"] = wavg(f["mo1"], f["notional"]), wavg(f["mo5"], f["notional"])
        for k in ("at", "through", "cross"):
            g = f[f["kind"] == k]
            out[f"share_{k}"] = float(g["notional"].sum() / f["notional"].sum())
            out[f"mo1_{k}"], out[f"mo5_{k}"] = wavg(g["mo1"], g["notional"]), wavg(g["mo5"], g["notional"])
    return out


def main() -> int:
    cells = {}
    for d in sorted(OUT.iterdir()):
        if d.is_dir() and d.name.count("_") == 2:
            pair, dep, var = d.name.split("_")
            if (c := cell(d, pair)) and c["windows"] == 8:  # a cell with missing windows is not compared
                cells[(pair, int(dep), var)] = c
    key = lambda k: (k[0], k[1], ORDER.index(k[2]) if k[2] in ORDER else 99)
    md = ["| pair | deposit | variant | windows | fills/h | notional | gross bps (SE) | d gross vs base | net bps | markout 1 s / 5 s bps | "
          "notional share at / through / cross | 5 s markout at / through / cross |",
          "|---|---:|---|---:|---:|---:|---:|---:|---:|---:|---|---|"]
    for k in sorted(cells, key=key):
        c = cells[k]
        b = cells.get((k[0], k[1], "base"))
        dg = c["gross_bps"] - b["gross_bps"] if b else float("nan")
        sh = mo = "-"
        if "share_at" in c:
            sh = " / ".join(f"{100 * c[f'share_{x}']:.0f} %" for x in ("at", "through", "cross"))
            mo = " / ".join(f"{c[f'mo5_{x}']:+.2f}" if not math.isnan(c[f"mo5_{x}"]) else "-" for x in ("at", "through", "cross"))
        md.append(f"| {k[0]} | {k[1]:,} | {k[2]} | {c['windows']} | {c['fills_h']:.0f} | ${c['notional']:,.0f} | {c['gross_bps']:+.2f} ({c['gross_se']:.2f}) | "
                  f"{dg:+.2f} | {c['net_bps']:+.2f} | {c.get('mo1', float('nan')):+.2f} / {c.get('mo5', float('nan')):+.2f} | {sh} | {mo} |")
    (OUT / "sens.md").write_text("\n".join(md) + "\n")
    (OUT / "sens.json").write_text(json.dumps({"|".join(map(str, k)): v for k, v in cells.items()}, indent=1))
    print("\n".join(md))
    return 0


if __name__ == "__main__":
    sys.exit(main())
