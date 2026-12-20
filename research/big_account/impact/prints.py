"""BIG-03 part 1: mid response to aggressive flow (prints), per venue and pair, from md_trades + md_book best quotes.

    python research/big_account/impact/prints.py      # reads out/impact/{trades,bbo}.csv.gz, writes out/impact/prints.json

Unit: 1 s bins of signed aggressor flow F (USD, + = buyers). Response r(h) = signed mid move in bps from the bin end to
bin end + h, positive = in the direction of the flow (against a maker who took the other side). Bins whose quote at
either end is older than 2 s are dropped: that removes the recording holes (12-13 17:51 - 12-14 03:02Z, power loss).
Error band: bucket means are computed per UTC day, the band is the SE across days (days are the independent units).
Fit: r = a * (|F| / 100k)^d on the bucket means with |F| >= 3k (weighted by 1 / SE^2), per h.
"""

import json
import sys
from pathlib import Path

import numpy as np
import pandas as pd

OUT = Path(__file__).resolve().parents[1] / "out" / "impact"
HORIZONS = [1, 5, 30, 60]
EDGES = [0, 1e3, 3e3, 1e4, 3e4, 1e5, 3e5, 1e6, 1e9]
STALE = 2.0


def mids(bbo: pd.DataFrame) -> tuple[np.ndarray, np.ndarray]:
    t = bbo["t"].to_numpy()
    m = ((bbo["bid"] + bbo["ask"]) / 2).to_numpy()
    ok = (bbo["ask"] > bbo["bid"]).to_numpy()
    return t[ok], m[ok]


def at(t_q: np.ndarray, t: np.ndarray, m: np.ndarray) -> np.ndarray:
    """Last mid at or before t_q, NaN when older than STALE."""
    i = np.searchsorted(t, t_q, side="right") - 1
    v = np.where(i >= 0, m[np.clip(i, 0, None)], np.nan)
    age = t_q - np.where(i >= 0, t[np.clip(i, 0, None)], -1e18)
    return np.where(age <= STALE, v, np.nan)


def one(tr: pd.DataFrame, bbo: pd.DataFrame) -> dict:
    t, m = mids(bbo)
    tr = tr.assign(sec=np.floor(tr["t"]).astype(np.int64), f=tr["px"] * tr["sz"] * np.where(tr["side"] == "BUY", 1.0, -1.0))
    g = tr.groupby("sec")["f"].sum()
    end = g.index.to_numpy().astype(float) + 1.0
    flow = g.to_numpy()
    m0 = at(end, t, m)
    res = {"bins": int(len(flow)), "horizons": {}}
    day = (end // 86400).astype(np.int64)
    b = np.digitize(np.abs(flow), EDGES) - 1
    for h in HORIZONS:
        mh = at(end + h, t, m)
        r = 1e4 * (mh - m0) / m0 * np.sign(flow)
        ok = np.isfinite(r) & (flow != 0)
        df = pd.DataFrame({"r": r[ok], "b": b[ok], "day": day[ok], "a": np.abs(flow[ok])})
        rows = []
        for k, grp in df.groupby("b"):
            per_day = grp.groupby("day")["r"].mean()
            se = float(per_day.std(ddof=1) / np.sqrt(len(per_day))) if len(per_day) > 1 else float("nan")
            rows.append({"lo": EDGES[k], "hi": EDGES[k + 1], "n": int(len(grp)), "days": int(len(per_day)),
                         "usd_mean": float(grp["a"].mean()), "bps": float(grp["r"].mean()), "se": se})
        fit_rows = [x for x in rows if x["lo"] >= 3e3 and x["n"] >= 30 and np.isfinite(x["se"]) and x["se"] > 0 and x["bps"] > 0]
        fit = None
        if len(fit_rows) >= 2:
            x = np.log([r_["usd_mean"] / 1e5 for r_ in fit_rows])
            y = np.log([r_["bps"] for r_ in fit_rows])
            w = np.array([(r_["bps"] / r_["se"]) ** 2 for r_ in fit_rows])  # 1/var of log(bps)
            d, la = np.polyfit(x, y, 1, w=np.sqrt(w))
            fit = {"a_bps_at_100k": float(np.exp(la)), "d": float(d), "rows": len(fit_rows)}
        res["horizons"][str(h)] = {"buckets": rows, "fit": fit}
    return res


def main() -> int:
    tr = pd.read_csv(OUT / "trades.csv.gz", names=["t", "venue", "sym", "px", "sz", "side"])
    bbo = pd.read_csv(OUT / "bbo.csv.gz", names=["t", "venue", "sym", "bid", "ask", "bsz", "asz"],
                      usecols=["t", "venue", "sym", "bid", "ask"])
    out = {}
    for (v, s), g in tr.groupby(["venue", "sym"]):
        q = bbo[(bbo["venue"] == v) & (bbo["sym"] == s)].sort_values("t")
        out[f"{v} {s}"] = one(g.sort_values("t"), q)
        f30 = out[f"{v} {s}"]["horizons"]["30"]["fit"]
        print(v, s, out[f"{v} {s}"]["bins"], "fit30", f30, flush=True)
    (OUT / "prints.json").write_text(json.dumps(out, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
