"""BIG-03 part 2: mid response to a large resting order appearing near the touch (LAT-02 files, Binance spot BTC / ETH).

    python research/big_account/impact/resting.py [--every 2]   # writes out/impact/resting.json

Book: the 5000-level snapshots and the depth@100ms diffs of research/latency/record/data (Binance spot), rebuilt per hour
file from its first snapshot. Event: one diff raises the size at one price within 10 bps of the mid by >= $25k (an order
of that size arriving or a quick sum of them). Response r(h) = mid move from the event to event + h in bps, sign + =
AWAY from the level (a bid added and the mid goes up), i.e. what our own displayed size would do to the price: + means
the market steps away and our order fills less often, - means the level draws the price to it (fills, at a worse price).
Mid = bookTicker of the same symbol; an event whose mid at either end is older than 2 s is dropped (holes: 12-12 power
loss, 12-13 17:51-21:30Z, 12-18 08:25Z - 12-20 04:20Z have no files or stale quotes). Every `--every`-th hour is read.
Error: per-day bucket means, SE across days.
"""

import argparse
import io
import json
import sys
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

import numpy as np
import pandas as pd
import zstandard

ROOT = Path(__file__).resolve().parents[3]
DATA = ROOT / "research" / "latency" / "record" / "data"
if not DATA.exists():  # a worktree has no recorder files: read the main checkout's
    DATA = Path("E:/Main/Dev/Projects/Trading Systems/MarketMaking/research/latency/record/data")
OUT = Path(__file__).resolve().parents[1] / "out" / "impact"
EDGES = [25e3, 50e3, 100e3, 250e3, 500e3, 1e6, 1e12]
NEAR_BPS = 10.0
HORIZONS = [5, 30]
STALE_NS = 2_000_000_000


def lines(path: Path):
    """Lines of one file; a file cut short (the hour being written, a power loss) ends at its last whole frame."""
    with path.open("rb") as fh:
        try:
            yield from io.TextIOWrapper(zstandard.ZstdDecompressor(max_window_size=2**31).stream_reader(fh, read_across_frames=True), encoding="utf-8")
        except (zstandard.ZstdError, UnicodeDecodeError, EOFError):
            return


def ticker(path: Path) -> tuple[np.ndarray, np.ndarray]:
    t, m = [], []
    for ln in lines(path):
        try:
            j = json.loads(ln)
        except json.JSONDecodeError:
            break
        d = j.get("d")
        if not d:
            continue
        b, a = float(d["b"]), float(d["a"])
        if a > b > 0:
            t.append(j["r"])
            m.append((a + b) / 2)
    return np.array(t, dtype=np.int64), np.array(m)


def one(depth: str) -> list[tuple]:
    dp = Path(depth)
    tk = Path(depth.replace("-depth-", "-bookTicker-"))
    if not tk.exists():
        return []
    tt, mm = ticker(tk)
    if len(tt) < 100:
        return []
    bids: dict[float, float] = {}
    asks: dict[float, float] = {}
    synced = False
    ev = []
    for ln in lines(dp):
        try:
            j = json.loads(ln)
        except json.JSONDecodeError:
            break
        if "snap" in j:
            s = j["snap"]
            bids = {float(p): float(q) for p, q in s["bids"]}
            asks = {float(p): float(q) for p, q in s["asks"]}
            synced = True
            continue
        d = j.get("d")
        if not d or not synced:
            continue
        r = j["r"]
        i = np.searchsorted(tt, r, side="right") - 1
        if i < 0 or r - tt[i] > STALE_NS:
            for p, q in d["b"]:
                bids[float(p)] = float(q)
            for p, q in d["a"]:
                asks[float(p)] = float(q)
            continue
        mid = mm[i]
        for book, side, upd in ((bids, 1, d["b"]), (asks, -1, d["a"])):
            for p, q in upd:
                p, q = float(p), float(q)
                add = (q - book.get(p, 0.0)) * p
                book[p] = q
                if add >= EDGES[0] and abs(p - mid) / mid * 1e4 <= NEAR_BPS:
                    ev.append((r, side, add, abs(p - mid) / mid * 1e4, mid))
    out = []
    for r, side, add, dist, mid in ev:
        row = [dp.name[:7], r // 86_400_000_000_000, side, add, dist]
        for h in HORIZONS:
            th = r + h * 1_000_000_000
            j = np.searchsorted(tt, th, side="right") - 1
            ok = j >= 0 and th - tt[j] <= STALE_NS
            row.append(1e4 * (mm[j] - mid) / mid * side if ok else np.nan)
        out.append(tuple(row))
    return out


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--every", type=int, default=2)
    a = ap.parse_args()
    files = sorted(str(p) for p in DATA.glob("*/*-depth-*.jsonl.zst"))
    files = [f for f in files if int(Path(f).name.split("-")[3]) % a.every == 0]
    rows = []
    with ProcessPoolExecutor(max_workers=4) as ex:
        for r in ex.map(one, files):
            rows.extend(r)
    df = pd.DataFrame(rows, columns=["sym", "day", "side", "usd", "dist", *[f"r{h}" for h in HORIZONS]])
    df["b"] = np.digitize(df["usd"], EDGES) - 1
    res = {"files": len(files), "events": len(df), "by": {}}
    for sym, g in df.groupby("sym"):
        res["by"][sym] = {}
        for h in HORIZONS:
            col = f"r{h}"
            rows_ = []
            for k, gg in g.dropna(subset=[col]).groupby("b"):
                pdm = gg.groupby("day")[col].mean()
                se = float(pdm.std(ddof=1) / np.sqrt(len(pdm))) if len(pdm) > 1 else float("nan")
                rows_.append({"lo": EDGES[k], "n": int(len(gg)), "days": int(len(pdm)), "bps": float(gg[col].mean()), "se": se,
                              "dist_bps": float(gg["dist"].mean())})
            res["by"][sym][str(h)] = rows_
            print(sym, h, " ".join(f"{x['lo']:.0e}:{x['bps']:+.2f}({x['se']:.2f},n{x['n']})" for x in rows_), flush=True)
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / "resting.json").write_text(json.dumps(res, indent=1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
