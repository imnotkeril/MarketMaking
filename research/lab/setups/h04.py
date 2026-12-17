"""H04 v1 (F4-11): false breakout (stab of a level, volume at the extreme, close back inside), market entry (H04.yaml).

Feature (F4-10): `false_breakout.false_breakouts` over `footprint.footprint_bars` (bar_min 5 / 15, 2 bps cells) with the
unbroken levels of `levels.TimedLevels` (15-minute klines, >= 1 touch, a close beyond the level itself breaks it). The signal is
the bar's close; stop = the bar's extreme +/- 2 bps (risk moved out to 10 bps, > 100 bps no trade); target r3 = 3 risks, or
the far side of the 12 h range (outermost opposite confirmed swing beyond the entry) when it is >= 3 risks away, else no trade.
Bars run on exchange time made non-decreasing in recorded order (as the Rust twin `fbo`); the signal is stated on that
clock (`Signal.clock = "ts"`: the engine decides at the bar-closing print). Stop, target and size are planned from the
bar close (F4-13b, as `fbo`). A level is used up when a plan is made from it (also one that could not be traded); short side first, one plan per bar. A recording hole is not known to the signal (R-06): the trade keeps its time exit and the engine closes it at the first print after the hole (`Signal.hole_exit_ms`).
"""
from __future__ import annotations

import numpy as np
import pandas as pd

from lab.engine.event import Signal
from lab.features.false_breakout import false_breakouts
from lab.features.footprint import footprint_bars
from lab.setups import _perp as P

LAT_MS = 50
STOP_BEYOND = 2e-4
MIN_RISK = 10e-4
MAX_RISK = 100e-4
MIN_RR = 3.0
TIME_EXIT_S = 14_400.0
ACTION_ROOM_MS = 1_000  # the action print must fall inside the segment of the signal


class H04(P.PerpHypothesis):
    def signals(self, data, params):
        p, nh = _exchange_prints(data)
        if len(p) == nh or data.kl.empty:
            return []
        bar_ms = int(params["bar_min"]) * 60_000
        bars = _bars(data, p, bar_ms)
        tl = P.level_map(data.kl, min_touches=1, break_tol_pct=0.0)
        kl_close = data.kl["open_ms"].to_numpy() + P.kline_interval_ms()
        need = 13 * bar_ms
        used: set = set()
        out = []
        # bars that qualify with some level; the free-level check (as `fbo`: used up only by a plan) is made per bar
        cand = sorted({fb.bar for fb in false_breakouts(bars, tl.at_ms, stab_min_bps=5.0, volume_bars=12,
                                                        volume_x=float(params["volume_x"]))})
        opens = np.array([b.open_ms for b in bars])
        for i in cand:
            bar = bars[i]
            t = bar.end_ms
            if t >= data.end_ms:
                continue
            seg_end = P.segment_of(data.segments, t, need) if t > data.start_ms else 0
            if seg_end is None:
                continue
            if int(np.searchsorted(p.ts, t, side="left")) >= len(p):
                continue  # no print closes the bar
            j = max(0, int(np.searchsorted(opens, bar.open_ms - 12 * bar_ms, side="right")) - 1)
            free = lambda ms: [x for x in tl.at_ms(ms) if (-1 if x.resistance else 1, round(x.price, 10)) not in used]  # noqa: E731
            fbs = sorted((e for e in false_breakouts(bars[j:i + 1], free, stab_min_bps=5.0, volume_bars=12,
                                                     volume_x=float(params["volume_x"])) if e.bar == i - j),
                         key=lambda e: e.side)  # short (-1) first
            for fb in fbs:
                sig = _plan(fb, bar, tl, kl_close, params, data.symbol)
                if sig is None:
                    continue
                used.add((fb.side, round(fb.level, 10)))  # a plan uses the level up, also when it cannot be traded
                if t <= data.start_ms:
                    break
                # a recording hole is not known to a live trader (R-06): the trade keeps its full time exit and the engine
                # closes it at the first print after the hole; only a signal with no room for its action print is dropped
                if seg_end - t >= ACTION_ROOM_MS:
                    out.append(Signal(t=pd.Timestamp(t, unit="ms", tz="UTC"), clock="ts", side=fb.side, entry="market",
                                      stop_px=sig[0], target_px=sig[1], time_exit_s=TIME_EXIT_S, qty=sig[2],
                                      hole_exit_ms=_next_start(data.segments, seg_end),
                                      tag=f"lvl={fb.level:.8g}|touches={fb.touches}|stab={fb.stab_bps:.1f}"))
                break  # one plan per bar
        return out


def _plan(fb, bar, tl, kl_close, params, symbol):
    """(stop, target, qty) planned from the bar close, or None (risk too large, range target too near)."""
    ref = float(bar.close)
    long = fb.side > 0
    stop0 = fb.extreme * (1 - STOP_BEYOND) if long else fb.extreme * (1 + STOP_BEYOND)
    risk = max((ref - stop0) / ref if long else (stop0 - ref) / ref, MIN_RISK)
    if risk > MAX_RISK:
        return None
    stop = ref * (1 - risk) if long else ref * (1 + risk)
    if params["target"] == "range":
        far = _far_side(tl, kl_close, bar.open_ms, long, ref)
        if far is None or abs(far - ref) / ref < MIN_RR * risk:
            return None
        target = far
    else:
        target = ref * (1 + MIN_RR * risk) if long else ref * (1 - MIN_RR * risk)
    return stop, target, P.size_usd(symbol, risk) / ref


def _next_start(segments, seg_end):
    """Start (ms) of the first segment after the one ending at `seg_end`, or None."""
    nxt = [a for a, _ in segments if a > seg_end]
    return int(min(nxt)) if nxt else None


def _exchange_prints(md):
    """History + window prints in recorded (ts_local) order, exchange ms made non-decreasing; window rows from n_hist."""
    h, w = P.prints_ms(md.hist), P.prints_ms(md.tape.sort_values("ts_local", kind="stable"))
    frames = [f.sort_values("ts_local", kind="stable") for f in (md.hist, md.tape) if f is not None and not f.empty]
    if not frames:
        return h, 0
    ts = np.concatenate([f["ts"].astype("datetime64[ms, UTC]").astype("int64").to_numpy() for f in frames])
    ts = np.maximum.accumulate(ts)
    return P.Prints.of(ts, np.concatenate([h.px, w.px]), np.concatenate([h.qty, w.qty]),
                       np.concatenate([h.buy, w.buy])), len(h)


def _far_side(tl, kl_close, open_ms, long, ref):
    """Outermost opposite swing of the last 48 15-minute klines closed at or before the signal bar OPEN (as `fbo`:
    confirmed, swing bar <= k - 2) beyond the bar close."""
    m = tl.map
    k = int(np.searchsorted(kl_close, open_ms, side="right")) - 1
    lo = max(0, k - 47)
    idx = np.arange(lo, k - 1)  # swing bars lo .. k - 2
    if long:  # long fades a stab below a support: far side = the highest swing high above the entry
        px = m.high[idx][m.sh[idx]]
        px = px[px > ref]
        return float(px.max()) if len(px) else None
    px = m.low[idx][m.sl[idx]]
    px = px[px < ref]
    return float(px.min()) if len(px) else None


_FP_CACHE: dict = {}


def _bars(data, p, bar_ms):
    key = (data.symbol, data.start_ms, data.end_ms, len(p), bar_ms)
    if key not in _FP_CACHE:
        if len(_FP_CACHE) > 4:
            _FP_CACHE.clear()
        _FP_CACHE[key] = footprint_bars(p, bar_ms=bar_ms, bucket_bps=2.0)
    return _FP_CACHE[key]


HYPOTHESIS = H04()
