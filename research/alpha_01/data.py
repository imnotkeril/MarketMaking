"""ALPHA-01 data: mm_pro fills of finished replays and the recorded market data around them.

Fills: the BIG-05 / MM-Q01 `mm_pro` toxkeep runs ($10k, Binance spot, own impact `full`):
  dev      <main>/research/quoting_q01/out/dev/base_<pair>_10000/<label>/fills.csv     (8 golden windows x ETH, BTC)
  holdout  <main>/research/big_account/out/capacity_holdout/binance_<pair>_10000_full/<label>/fills.csv  (h14a, h14b)
Both are git-ignored outputs of the main checkout; `ALPHA01_RUNS_DEV` / `ALPHA01_RUNS_HOLDOUT` override the roots.

Market data: Binance books + prints of both pairs and Coinbase books (cross-venue), schema `golden` for the dev windows
and `public` for the hold-out. Read-only session (lab.data.db), cached as .npz under alpha_01/out/cache (git-ignored).
Times are venue `ts` in float seconds since the epoch.
"""
import io
import json
import os
from datetime import datetime
from pathlib import Path

import numpy as np
import pandas as pd

HERE = Path(__file__).resolve().parent
OUT = HERE / "out"
CACHE = OUT / "cache"
PAIRS = ("eth", "btc")
SYMBOL = {"eth": "ETH/USDT", "btc": "BTC/USDT"}
TICK = {"eth": 0.01, "btc": 0.01}
LEVELS = 10
# Fixed before any model was fit. Dev = the 8 golden windows of research/s3_backtest/windows.txt; hold-out = BIG-04's.
DEV = ["d23a", "d23b", "d26b", "d26a", "d27", "d06", "d07a", "d07b"]
HOLDOUT = ["h14a", "h14b"]
PAD_S = 120.0  # market data before the first and after the last fill


def _main_checkout():
    from lab.data.db import main_checkout
    return main_checkout(HERE.parents[1])


def run_dir(label, pair):
    main = _main_checkout()
    if label in HOLDOUT:
        root = Path(os.environ.get("ALPHA01_RUNS_HOLDOUT", main / "research/big_account/out/capacity_holdout"))
        return root / f"binance_{pair}_10000_full" / label
    root = Path(os.environ.get("ALPHA01_RUNS_DEV", main / "research/quoting_q01/out/dev"))
    return root / f"base_{pair}_10000" / label


def _epoch(s):
    d = pd.to_datetime(s, utc=True, format="ISO8601")
    return ((d - pd.Timestamp(0, tz="UTC")) / pd.Timedelta(microseconds=1)).to_numpy(dtype=float) / 1e6


def load_fills(label, pair):
    """One row per fill: t, side (+1 buy / -1 sell), price, qty, notional, quote_px (the resting quote: fill price
    rounded to the tick away from the impact, which is known before the fill; the fill price itself is not)."""
    d = run_dir(label, pair)
    f = pd.read_csv(d / "fills.csv")
    summ = json.loads((d / "summary.json").read_text())
    out = pd.DataFrame({
        "t": _epoch(f["ts"]),
        "side": np.where(f["side"].str.lower() == "buy", 1, -1),
        "price": f["price"].astype(float),
        "qty": f["qty"].astype(float),
    })
    out["notional"] = out["price"] * out["qty"]
    # own impact moves the fill price against us: a sell fills below its quote, a buy above it
    x = out["price"].to_numpy() / TICK[pair]
    out["quote_px"] = np.where(out["side"] > 0, np.floor(x + 1e-6), np.ceil(x - 1e-6)) * TICK[pair]
    out["label"], out["pair"] = label, pair
    out = out.sort_values("t", kind="stable").reset_index(drop=True)
    meta = {"from": _epoch(pd.Series([summ["from"]]))[0], "to": _epoch(pd.Series([summ["to"]]))[0],
            "gross_usd": float(summ["equity"]) - float(summ["deposit"]) + float(summ["fees"]),
            "notional": float(summ["notional"]), "fills": int(summ["fills"]),
            "markout5_bps": float(summ["stats"]["markouts"]["5"]["bps"])}
    return out, meta


def _copy(conn, sql):
    buf = io.StringIO()
    with conn.cursor() as cur:
        cur.copy_expert(f"COPY ({sql}) TO STDOUT WITH CSV", buf)
    buf.seek(0)
    return pd.read_csv(buf, header=None)


def _iso(t):
    return datetime.utcfromtimestamp(t).strftime("%Y-%m-%dT%H:%M:%S.%fZ")


def fetch(conn, schema, venue, pair, t0, t1, kind):
    sym = SYMBOL[pair]
    where = f"symbol = '{sym}' AND venue = '{venue}' AND ts >= '{_iso(t0)}' AND ts < '{_iso(t1)}'"
    if kind == "book":
        cols = ", ".join([f"bid_px[{i}]::float8, bid_sz[{i}]::float8, ask_px[{i}]::float8, ask_sz[{i}]::float8"
                          for i in range(1, LEVELS + 1)])
        df = _copy(conn, f"SELECT extract(epoch FROM ts)::float8, {cols} FROM {schema}.md_book WHERE {where} ORDER BY ts")
        a = df.to_numpy(dtype=float)
        n = len(a)
        lv = a[:, 1:].reshape(n, LEVELS, 4)
        return {"t": a[:, 0], "bp": lv[:, :, 0], "bs": lv[:, :, 1], "ap": lv[:, :, 2], "as": lv[:, :, 3]}
    df = _copy(conn, f"SELECT extract(epoch FROM ts)::float8, price::float8, size::float8, (side = 'BUY')::int "
                     f"FROM {schema}.md_trades WHERE {where} ORDER BY ts")
    a = df.to_numpy(dtype=float)
    return {"t": a[:, 0], "px": a[:, 1], "sz": a[:, 2], "buy": a[:, 3]}


def market(label, t0, t1, conn=None):
    """Market data of one window, cached. Keys: '<venue>_<pair>_<book|trades>'."""
    CACHE.mkdir(parents=True, exist_ok=True)
    path = CACHE / f"{label}.npz"
    if path.exists():
        z = np.load(path)
        md = {}
        for k in z.files:
            name, field = k.split("__")
            md.setdefault(name, {})[field] = z[k]
        return md
    from lab.data.db import connect
    own = conn is None
    conn = conn or connect()
    schema = "public" if label in HOLDOUT else "golden"
    md = {}
    try:
        for pair in PAIRS:
            md[f"binance_{pair}_book"] = fetch(conn, schema, "binance", pair, t0, t1, "book")
            md[f"binance_{pair}_trades"] = fetch(conn, schema, "binance", pair, t0, t1, "trades")
            md[f"coinbase_{pair}_book"] = fetch(conn, schema, "coinbase", pair, t0, t1, "book")
    finally:
        if own:
            conn.close()
    np.savez(path, **{f"{name}__{f}": v for name, d in md.items() for f, v in d.items()})
    return md
