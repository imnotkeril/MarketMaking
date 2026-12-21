"""LAT-05 analysis: net bps per fill and 5 s markout vs total latency, split by condition.

    python analyze.py [--tag main]   -> out/<tag>/results.json, out/<tag>/tables.md

Per run (pair x block x latency) from fills.csv and the block's touch series (work/*.l1.npz):
- edge_bps    = side * (mid at fill - price) / mid * 1e4        (spread captured at the fill)
- mo5_bps     = side * (mid 5 s after fill - price) / price * 1e4 (5 s markout, gross)
- fee_bps     = fee / notional * 1e4 (the run's tier, retail_bnb); other tiers: maker rate swapped
- net_bps     = mo5_bps - fee_bps                                 ("net bps per fill")
Means are notional-weighted per fill. A replicate is one block (4 h, independent run, fresh deposit);
a delta is computed per block (paired: same data, other latency), then mean and sd over the blocks.
Conditions (bins fixed per pair from the 250 ms fills, so every latency is cut the same way):
- vol:    realised volatility of the mid over the 60 s before the fill (bps, sum of squared 1 s returns)
- spread: touch spread at the fill (ticks)
- dist:   distance of the order price from its own-side touch when the order was decided (ticks)
- size:   order notional (USD)
"""

from __future__ import annotations

import argparse
import gzip
import json
import os
from collections import defaultdict

import numpy as np
import pandas as pd

HERE = os.path.dirname(os.path.abspath(__file__))
LATS = [250, 50, 10, 5, 2]
MAKER_BPS = {"retail": 10.0, "retail_bnb": 7.5, "vip9": 1.1}  # config/fees/binance_spot.yaml (checked 2026-12-07)
RUN_TIER = "retail_bnb"
TICK = {"btc": 0.01, "eth": 0.01}


def blocks() -> list[str]:
    out = []
    with open(os.path.join(HERE, "blocks.txt")) as fh:
        for line in fh:
            if line.strip() and not line.startswith("#"):
                out.append(line.split()[0])
    return out


def ts_us(s: pd.Series) -> np.ndarray:
    return (pd.to_datetime(s, utc=True).dt.as_unit("us").astype("int64")).to_numpy()


class Touch:
    def __init__(self, path: str) -> None:
        z = np.load(path)
        self.t, self.bid, self.ask = z["t"], z["bid"], z["ask"]
        self.mid = (self.bid + self.ask) / 2
        # 1 s mid grid for volatility
        g0, g1 = self.t[0] // 1_000_000, self.t[-1] // 1_000_000
        self.grid = np.arange(g0, g1 + 1) * 1_000_000
        self.gmid = self.at(self.grid)[2]
        r = np.diff(np.log(self.gmid), prepend=np.log(self.gmid[0])) * 1e4
        self.csq = np.cumsum(r * r)

    def at(self, t: np.ndarray):
        i = np.clip(np.searchsorted(self.t, t, side="right") - 1, 0, len(self.t) - 1)
        return self.bid[i], self.ask[i], self.mid[i]

    def vol60(self, t: np.ndarray) -> np.ndarray:
        k = np.clip(np.searchsorted(self.grid, t, side="right") - 1, 0, len(self.grid) - 1)
        k0 = np.clip(k - 60, 0, None)
        return np.sqrt(np.maximum(self.csq[k] - self.csq[k0], 0.0))


def placements(path: str) -> tuple[dict[str, tuple[int, float, float]], set[str]]:
    """client id -> (decision time us, order price, order notional) from the Intent lines of decisions.log,
    and the client ids sent as the new half of a cancel-replace (LAT-05c)."""
    out: dict[str, tuple[int, float, float]] = {}
    replaced: set[str] = set()
    if not os.path.exists(path):
        return out, replaced
    with gzip.open(path, "rt") as fh:
        for line in fh:
            ts, _, rest = line.partition(" ")
            if rest.startswith('Action {"type":"cancel_replace"'):
                replaced.add(json.loads(rest[7:])["data"]["order"]["client_id"])
                continue
            if not rest.startswith("Intent "):
                continue
            o = json.loads(rest[7:])
            k = o.get("kind") or {}
            if k.get("type") != "limit":
                continue
            px = float(k["price"])
            out[o["client_id"]] = (int(pd.Timestamp(ts).value // 1000), px, px * float(o["qty"]))
    return out, replaced


def run_frame(pair: str, block: str, lat: int, tag: str, touch: Touch) -> pd.DataFrame | None:
    d = os.path.join(HERE, "out", tag, f"{pair}_{block}", f"L{lat}")
    if not os.path.exists(os.path.join(d, "done")):
        return None
    f = pd.read_csv(os.path.join(d, "fills.csv"))
    f = f[f["role"].str.lower() == "maker"] if len(f) else f
    if not len(f):
        return pd.DataFrame()
    t = ts_us(f["ts"])
    px = f["price"].to_numpy(float)
    qty = f["qty"].to_numpy(float)
    side = np.where(f["side"].str.lower().str.startswith("b"), 1.0, -1.0)
    bid, ask, mid = touch.at(t)
    mid5 = touch.at(t + 5_000_000)[2]
    notional = px * qty
    pl, replaced = placements(os.path.join(d, "decisions.log.gz"))
    dist = np.full(len(f), np.nan)
    size = notional.copy()
    if pl:
        for i, cid in enumerate(f["client_id"].astype(str)):
            if cid in pl:
                tp, opx, size[i] = pl[cid]
                b0, a0, _ = touch.at(np.array([tp]))
                dist[i] = ((b0[0] - opx) if side[i] > 0 else (opx - a0[0])) / TICK[pair]
    return pd.DataFrame(
        {
            "block": block,
            "lat": lat,
            "t": t,
            "notional": notional,
            "edge": side * (mid - px) / mid * 1e4,
            "mo5": side * (mid5 - px) / px * 1e4,
            "fee": f["fee"].to_numpy(float) / notional * 1e4,
            "vol": touch.vol60(t),
            "spread": np.rint((ask - bid) / TICK[pair]),
            "dist": dist,
            "size": size,
            "cr": f["client_id"].astype(str).isin(replaced).to_numpy(float),
        }
    )


def wmean(df: pd.DataFrame, col: str) -> float:
    w = df["notional"].to_numpy()
    return float(np.sum(df[col].to_numpy() * w) / np.sum(w)) if len(df) and np.sum(w) > 0 else float("nan")


def per_block(df: pd.DataFrame) -> pd.DataFrame:
    rows = []
    for (b, lat), g in df.groupby(["block", "lat"]):
        rows.append(
            {
                "block": b,
                "lat": lat,
                "fills": len(g),
                "notional": g["notional"].sum(),
                "edge": wmean(g, "edge"),
                "mo5": wmean(g, "mo5"),
                "net": wmean(g.assign(net=g["mo5"] - g["fee"]), "net"),
                # notional share of fills whose order was decided at the own-side touch (dist <= 0.5 tick)
                "touch": wmean(g.assign(touch=(g["dist"] <= 0.5).astype(float)), "touch"),
                # notional share of fills whose order was the new half of a cancel-replace (LAT-05c)
                "cr": wmean(g, "cr"),
                # net USD of the block's fills (5 s markout - fee), not bps
                "usd": float(np.sum(g["notional"] * (g["mo5"] - g["fee"])) / 1e4),
            }
        )
    return pd.DataFrame(rows)


def delta_stats(pb: pd.DataFrame, col: str, a: int, b: int) -> dict:
    """Mean and replicate sd over blocks of col(b) - col(a) (gain of going from a to b)."""
    x = pb.pivot(index="block", columns="lat", values=col)
    if a not in x or b not in x:
        return {"n": 0}
    d = (x[b] - x[a]).dropna()
    n = len(d)
    if n == 0:
        return {"n": 0}
    sd = float(d.std(ddof=1)) if n > 1 else float("nan")
    return {"n": n, "mean": float(d.mean()), "sd": sd, "se": sd / np.sqrt(n) if n > 1 else float("nan")}


def cut(series: pd.Series, edges: list[float]) -> pd.Series:
    return pd.cut(series, [-np.inf, *edges, np.inf], labels=False)


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--tag", default="main")
    a = ap.parse_args()
    res: dict = {"tag": a.tag, "pairs": {}}
    for pair in ("btc", "eth"):
        frames = []
        for blk in blocks():
            npz = os.path.join(HERE, "work", f"{pair}usdt_{blk}.l1.npz")
            if not os.path.exists(npz):
                continue
            touch = Touch(npz)
            for lat in LATS:
                fr = run_frame(pair, blk, lat, a.tag, touch)
                if fr is not None:
                    frames.append(fr)
        if not frames:
            continue
        df = pd.concat(frames, ignore_index=True)
        pb = per_block(df)
        out: dict = {"blocks": int(pb["block"].nunique()), "levels": {}, "deltas": {}, "splits": {}, "fee_tiers": {}}
        for lat in LATS:
            g = pb[pb["lat"] == lat]
            out["levels"][lat] = {
                k: {"mean": float(g[k].mean()), "sd": float(g[k].std(ddof=1))} for k in ("fills", "notional", "edge", "mo5", "net", "touch", "cr", "usd")
            }
        for lat in LATS[1:]:
            out["deltas"][lat] = {k: delta_stats(pb, k, 250, lat) for k in ("net", "mo5", "edge", "fills", "usd")}
        # fee tiers: the quoting does not read fees, so a tier only shifts every fill by its maker rate
        for tier, bps in MAKER_BPS.items():
            out["fee_tiers"][tier] = {
                lat: float(out["levels"][lat]["net"]["mean"] + MAKER_BPS[RUN_TIER] - bps) for lat in LATS
            }
        # splits
        base = df[df["lat"] == 250]
        defs = {
            "vol": list(np.nanquantile(base["vol"], [1 / 3, 2 / 3])) if len(base) else [],
            "spread": [1.5],
            "dist": [0.5, 2.5],
            "size": list(np.nanquantile(base["size"], [1 / 3, 2 / 3])) if len(base) else [],
        }
        for name, edges in defs.items():
            if not edges or df[name].isna().all():
                out["splits"][name] = {"untested": "no data"}
                continue
            edges = sorted(set(float(e) for e in edges))
            df["_bin"] = cut(df[name], edges)
            sp = {"edges": [float(e) for e in edges], "bins": {}}
            for k, g in df.dropna(subset=["_bin"]).groupby("_bin"):
                pbk = per_block(g)
                cell = {"fills_250": int((g["lat"] == 250).sum())}
                for lat in LATS[1:]:
                    cell[lat] = delta_stats(pbk, "net", 250, lat)
                cell["net_250"] = wmean(g[g["lat"] == 250].assign(net=lambda x: x["mo5"] - x["fee"]), "net")
                sp["bins"][int(k)] = cell
            out["splits"][name] = sp
        res["pairs"][pair] = out
    os.makedirs(os.path.join(HERE, "out", a.tag), exist_ok=True)
    with open(os.path.join(HERE, "out", a.tag, "results.json"), "w") as fh:
        json.dump(res, fh, indent=1, default=float)
    print(json.dumps({p: v["deltas"].get(10, {}).get("net") for p, v in res["pairs"].items()}))


if __name__ == "__main__":
    main()
