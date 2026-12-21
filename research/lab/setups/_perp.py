"""Shared base of the perps event setups H02-H04 (F4-11): data loading with history, usable segments, klines level map,
sizing, and the engine-compatible signal helpers.

Data: `pf_trades` / `pf_book` of Binance USD-M (`ts_local` clock, as the engine), read through `lab.data`. The engine gets
only the window [start, end) (`MarketData`); the features also look back `HIST_H` hours (`FeatData.hist`), which is
information before the window only, so it is causal. Holes: a signal needs its look-back inside one usable segment
(`lab.data.pf.segments`, a book gap > 16 s ends one), and a trade is forced out >= `HOLE_MARGIN_S` before the segment ends
(the engine has no hole notion, so the time exit is capped), so no trade is held through a hole.
"""
from __future__ import annotations

from dataclasses import dataclass, field

import numpy as np
import pandas as pd

from lab.data import klines as klines_mod
from lab.data import pf
from lab.engine.event import EventHypothesis, MarketData, load_pf
from lab.features._common import Prints
from lab.features.levels import TimedLevels

VENUE = "binance_usdm"
HIST_H = 4  # hours of prints before the window given to the features
HOLE_MARGIN_S = 30.0
MIN_LEFT_S = 120.0  # a signal with less than this left in its segment is dropped
BIG = ("BTCUSDT", "ETHUSDT")
RISK_USD = 160.0  # ТС sheet: deposit 16,000, risk 1 %
CAP_USD = {"big": 320_000.0, "alt": 80_000.0}
DAY_MS = 86_400_000


@dataclass(frozen=True)
class FeatData(MarketData):
    """`MarketData` + what the features need: the prints before the window (`hist`, ts_local order), usable segments (ms
    pairs, clipped to the window) and the 15-minute klines (`kl`, closed ones up to the window end)."""
    hist: pd.DataFrame = field(default_factory=pd.DataFrame)
    segments: tuple = ()
    kl: pd.DataFrame = field(default_factory=pd.DataFrame)
    start_ms: int = 0
    end_ms: int = 0


def _ms(t):
    return int(pd.Timestamp(t).tz_convert("UTC").value // 1_000_000)


def prints_ms(df):
    """Frame (ts_local clock) -> `Prints`; features and engine share the `ts_local` clock."""
    if df is None or df.empty:
        return Prints.of([], [], [], [])
    ts = df["ts_local"].astype("datetime64[ms, UTC]").astype("int64").to_numpy()
    return Prints.of(ts, df["px"].to_numpy(float), df["qty"].to_numpy(float), df["side"].eq("buy").to_numpy())


_SEG_CACHE: dict = {}


def usable_segments(conn, start, end):
    key = (_ms(start) // DAY_MS, _ms(end) // DAY_MS)
    if key not in _SEG_CACHE:
        segs = pf.segments(conn, VENUE, since="2026-12-07T00:00:00Z", until=pd.Timestamp.now(tz="UTC").floor("h"))
        _SEG_CACHE[key] = [(_ms(s.start), _ms(s.end)) for s in segs]
    return _SEG_CACHE[key]


def day_klines(symbol, start, end, interval="15m"):
    """Closed klines from 24 h before the window to its end (cached by `lab.data.klines`), open_time in ms."""
    df = klines_mod.klines(symbol, interval, pd.Timestamp(start) - pd.Timedelta(hours=26), end, market="usdm")
    df = df.reset_index(drop=True)
    df["open_ms"] = df["open_time"].astype("datetime64[ms, UTC]").astype("int64")
    return df


def kline_interval_ms(interval="15m"):
    return {"15m": 900_000, "5m": 300_000, "1h": 3_600_000}[interval]


def level_map(kl, *, min_touches, break_tol_pct=None):
    return TimedLevels(kl["open_ms"].to_numpy(), kline_interval_ms(), kl["high"].to_numpy(float), kl["low"].to_numpy(float),
                       kl["close"].to_numpy(float), left=2, right=2, tol_pct=0.15, lookback=48, min_touches=min_touches,
                       break_tol_pct=break_tol_pct)


_MD_CACHE: dict = {}


def load_feat(conn, venue, symbol, start, end):
    """`FeatData` of one instrument and window; cached per process (a `lab run` runs 8 sets over the same data)."""
    key = (venue, symbol, _ms(start), _ms(end))
    if key in _MD_CACHE:
        return _MD_CACHE[key]
    base = load_pf(conn, venue, symbol, start, end)
    s, e = pd.Timestamp(start), pd.Timestamp(end)
    hist = pf.prints(conn, venue, symbol, s - pd.Timedelta(hours=HIST_H), s, clock="ts_local")
    segs = [(max(a, _ms(s) - HIST_H * 3_600_000), b) for a, b in usable_segments(conn, s, e) if b > _ms(s) - HIST_H * 3_600_000 and a < _ms(e)]
    md = FeatData(venue, symbol, base.tape, base.books, base.funding, hist=hist, segments=tuple(segs),
                  kl=day_klines(symbol, s, e), start_ms=_ms(s), end_ms=_ms(e))
    _MD_CACHE.clear()  # one window at a time
    _MD_CACHE[key] = md
    return md


def segment_of(segments, t_ms, need_ms):
    """End (ms) of the segment holding [t - need, t], or None."""
    for a, b in segments:
        if a <= t_ms - need_ms and t_ms <= b:
            return b
    return None


ACTION_ROOM_MS = 1_000  # a signal needs this much of its segment left for the action print (the only hole rule, R-06)


def next_segment_start(segments, seg_end):
    """Start (ms) of the first segment after the one ending at `seg_end` (the feed is down in between), or None."""
    nxt = [a for a, _ in segments if a > seg_end]
    return int(min(nxt)) if nxt else None


def size_usd(symbol, risk_frac):
    cap = CAP_USD["big" if symbol in BIG else "alt"]
    return min(RISK_USD / risk_frac, cap)


def all_prints(md):
    """History + window prints (ts_local ms), window rows flagged by index >= n_hist."""
    h = prints_ms(md.hist)
    w = prints_ms(md.tape.sort_values("ts_local", kind="stable"))
    return Prints.of(np.concatenate([h.ts, w.ts]), np.concatenate([h.px, w.px]), np.concatenate([h.qty, w.qty]),
                     np.concatenate([h.buy, w.buy])), len(h)


def bars_from_prints(p: Prints, bar_ms=300_000):
    """Complete OHLCV bars (UTC aligned; the last, possibly open bar is dropped) as arrays: open_ms, o, h, l, c, v."""
    if len(p) == 0:
        z = np.zeros(0)
        return z.astype(np.int64), z, z, z, z, z
    slot = p.ts // bar_ms
    cut = np.flatnonzero(np.diff(slot)) + 1
    starts = np.r_[0, cut]
    ends = np.r_[cut, len(p)]
    keep = len(starts) - 1  # the last bar has no later print to close it
    om = slot[starts[:keep]] * bar_ms
    o = p.px[starts[:keep]]
    c = p.px[ends[:keep] - 1]
    hi = np.array([p.px[a:b].max() for a, b in zip(starts[:keep], ends[:keep])])
    lo = np.array([p.px[a:b].min() for a, b in zip(starts[:keep], ends[:keep])])
    v = np.array([p.qty[a:b].sum() for a, b in zip(starts[:keep], ends[:keep])])
    return om, o, hi, lo, c, v


class PerpHypothesis(EventHypothesis):
    def load(self, conn, venue, symbol, start, end):
        return load_feat(conn, venue, symbol, start, end)
