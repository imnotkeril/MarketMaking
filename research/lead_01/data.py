"""LEAD-01 data access: recorded prices of one stream as numpy arrays, cached in work/ (git-ignored).

Read-only session on the stack database (the main checkout's .env, never printed). A stream is a (source, venue, symbol)
of trades or level-1 book mids. Every array carries two clocks:
  t_ex  = the venue's own time (ms) where the recorder kept one, else the host time;
  t_loc = the host receive time (ms), on the host clock (drifts vs the venues, see `clock_offset`).
"""
from __future__ import annotations

import os
import subprocess
from datetime import datetime, timezone
from pathlib import Path

import numpy as np
import psycopg2

HERE = Path(__file__).resolve().parent
WORK = HERE / "work"

# name -> (table, venue, symbol, kind, ex_col, loc_col, ex_is_venue_clock)
STREAMS = {
    # Binance USD-M perps: aggTrade T and bookTicker T (venue clock); ts_local = arrival on the host.
    "perp_trades": ("pf_trades", "binance_usdm", "{S}USDT", "trade", "ts", "ts_local", True),
    "perp_bbo": ("pf_bbo", "binance_usdm", "{S}USDT", "bbo", "ts", "ts_local", True),
    # Binance spot (the bot's recorder): trade T (venue clock); book ts = host time when the 100 ms diff was applied,
    # recv_ts = host time of the 250 ms sampler drain. The book has no venue clock.
    "spot_trades": ("md_trades", "binance", "{S}/USDT", "trade", "ts", "recv_ts", True),
    "spot_book": ("md_book", "binance", "{S}/USDT", "book", "ts", "recv_ts", False),
    # MEXC spot: deal time of 100 ms aggregates and the book's sendTime (MEXC clock); recv_ts = arrival.
    "mexc_trades": ("mdx_trades", "mexc", "{S}/USDT", "trade", "ts", "recv_ts", True),
    "mexc_book": ("mdx_book", "mexc", "{S}/USDT", "book", "ts", "recv_ts", True),
}


def _env_file() -> Path:
    here = HERE.parents[1] / ".env"
    if here.exists():
        return here
    common = subprocess.run(["git", "rev-parse", "--path-format=absolute", "--git-common-dir"], cwd=HERE,
                            capture_output=True, text=True, check=True).stdout.strip()
    return Path(common).parent / ".env"


def connect():
    e = {}
    for line in _env_file().read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line and not line.startswith("#") and "=" in line:
            k, v = line.split("=", 1)
            e[k.strip()] = v.strip().strip('"').strip("'")
    e.update({k: v for k, v in os.environ.items() if k.startswith(("POSTGRES_", "MM_TSDB"))})
    return psycopg2.connect(host=e.get("MM_TSDB_HOST", "127.0.0.1"), port=int(e.get("MM_TSDB_PORT", "5434")),
                            user=e.get("POSTGRES_USER", "mm_bot"), password=e["POSTGRES_PASSWORD"],
                            dbname=e.get("POSTGRES_DB", "mm_bot"),
                            options="-c default_transaction_read_only=on -c statement_timeout=900000")


def _ms(col: str) -> str:
    return f"(extract(epoch from {col})*1000)::float8"


def load(stream: str, sym: str, t0: str, t1: str) -> dict:
    """Rows of `stream` for `sym` (BTC / ETH) with venue ts in [t0, t1): dict of t_ex, t_loc (ms) and px."""
    WORK.mkdir(exist_ok=True)
    f = WORK / f"{stream}_{sym}_{t0}_{t1}.npz".replace(":", "")
    if f.exists():
        z = np.load(f)
        return {k: z[k] for k in z.files}
    table, venue, symbol, kind, ex, loc, _ = STREAMS[stream]
    symbol = symbol.format(S=sym)
    if kind == "trade":
        px = "px" if table == "pf_trades" else "price::float8"
    elif kind == "bbo":
        px = "(bid+ask)/2"
    else:
        px = "((bid_px[1]+ask_px[1])/2)::float8"
    sql = (f"select {_ms(ex)}, {_ms(loc)}, {px} from {table} where venue=%s and symbol=%s and ts >= %s and ts < %s "
           f"order by {ex}")
    with connect() as c, c.cursor() as cur:
        cur.execute(sql, (venue, symbol, t0, t1))
        rows = np.array(cur.fetchall(), dtype=np.float64).reshape(-1, 3)
    out = {"t_ex": rows[:, 0], "t_loc": rows[:, 1], "px": rows[:, 2]}
    out = {k: v for k, v in out.items()}
    ok = np.isfinite(out["px"]) & (out["px"] > 0)
    out = {k: v[ok] for k, v in out.items()}
    np.savez(f, **out)
    return out


def clock_offset(t0: str, t1: str) -> tuple[np.ndarray, np.ndarray]:
    """(host ms, offset ms) of `pf_clock` for binance_usdm: offset = venue - host, measured once a minute."""
    with connect() as c, c.cursor() as cur:
        cur.execute(f"select {_ms('ts')}, offset_ms::float8 from pf_clock where venue='binance_usdm' and ts >= "
                    f"%s::timestamptz - interval '10 min' and ts < %s::timestamptz + interval '10 min' order by ts",
                    (t0, t1))
        r = np.array(cur.fetchall(), dtype=np.float64).reshape(-1, 2)
    return r[:, 0], r[:, 1]


def iso(ms: float) -> str:
    return datetime.fromtimestamp(ms / 1000, tz=timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
