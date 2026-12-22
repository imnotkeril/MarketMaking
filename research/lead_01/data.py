"""LEAD-01 data access: recorded prices of one stream as numpy arrays, cached in work/ (git-ignored).

Read-only session on the stack database (the main checkout's .env, never printed). A stream is a (source, venue, symbol)
of trades or level-1 book mids. Every array carries two clocks:
  t_ex  = the venue's own time (ms) where the recorder kept one, else the host time;
  t_loc = the host receive time (ms), on the host clock (drifts vs the venues, see `clock_offset`).
"""
from __future__ import annotations

from datetime import datetime, timezone
from pathlib import Path

import numpy as np

from common import loaders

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


def connect():
    """Read-only session on the stack database (credentials of the repo `.env`, never printed): `lab.data.db.connect`."""
    from lab.data.db import connect as lab_connect  # noqa: PLC0415 - needs research/ on the path, like the other studies

    return lab_connect()


def _ms(col: str) -> str:
    return f"(extract(epoch from {col})*1000)::float8"


def load(stream: str, sym: str, t0: str, t1: str) -> dict:
    """Rows of `stream` for `sym` (BTC / ETH) with venue ts in [t0, t1): dict of t_ex, t_loc (ms) and px."""
    WORK.mkdir(exist_ok=True)
    f = WORK / f"{stream}_{sym}_{t0}_{t1}.npz".replace(":", "")
    if f.exists():
        z = np.load(f)
        return {k: z[k] for k in z.files}
    table, venue, symbol, _kind, ex, loc, _ = STREAMS[stream]
    with connect() as c:
        out = loaders.fetch_prices(c, table, symbol.format(S=sym), t0, t1, venue=venue, ex_col=ex, loc_col=loc).as_dict()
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
