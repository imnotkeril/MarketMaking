"""H03 v1 (F4-11): fade of an absorption cell at a wick end, 5-minute footprint bars (hypotheses/H03.yaml).

Feature (F4-10): `absorption.absorptions` over `footprint.footprint_bars` (2 bps cells, imbalance 0.6, bar activity >= the
average of the 12 bars before, held, no book refill: `refilled` stays None, rule 4). The signal is the close of the bar;
entry mode, stop, target and sizing are the yaml's rules.

Engine interface notes: market mode plans the risk distance and the target from the bar close (known at the signal; R-12);
the fill itself is rule 2; limit mode rests at the cell's inner edge for 10 minutes.
A recording hole is not known to the signal (R-06): the trade keeps its time exit and the engine closes it at the first
print after the hole (`Signal.hole_exit_ms`).
"""
from __future__ import annotations

import numpy as np
import pandas as pd

from lab.engine.event import Signal
from lab.features.absorption import absorptions
from lab.features.footprint import footprint_bars
from lab.setups import _perp as P

LAT_MS = 50
BAR_MS = 300_000
STOP_BEYOND = 2e-4
MIN_RISK = 10e-4
MAX_RISK = 50e-4
LIMIT_LIFE_S = 600.0
TIME_EXIT_S = 1800.0
NEED_MS = 65 * 60_000


class H03(P.PerpHypothesis):
    def signals(self, data, params):
        p, nh = P.all_prints(data)
        if len(p) == nh:
            return []
        bars = _bars(data, p, nh)
        share = float(params["cluster_share"])
        limit = params["entry_mode"] == "limit"
        r = float(params["target_r"])
        out = []
        for a in absorptions(p, bars, cluster_share=share, imbalance_min=0.6, activity_bars=12, activity_x=1.0):
            bar = bars[a.bar]
            t = bar.end_ms
            if t <= data.start_ms or t >= data.end_ms:
                continue
            seg_end = P.segment_of(data.segments, t, NEED_MS)
            if seg_end is None:
                continue
            long = a.side > 0
            cell, step = a.cell, bar.step
            outer = cell if long else cell + step
            inner = cell + step if long else cell
            stop0 = outer * (1 - STOP_BEYOND) if long else outer * (1 + STOP_BEYOND)
            ia = int(np.searchsorted(p.ts, t + LAT_MS, side="left"))
            if ia >= len(p) or (not limit and ia < nh):
                continue
            ref = inner if limit else float(bar.close)  # planned from the bar close (R-12), not the action print
            risk = abs(ref - stop0) / ref
            if (ref - stop0) * (1 if long else -1) <= 0:
                risk = 0.0
            risk = max(risk, MIN_RISK)
            if risk > MAX_RISK:
                continue
            stop = ref * (1 - risk) if long else ref * (1 + risk)
            target = ref + (r * risk * ref if long else -r * risk * ref)
            if seg_end - t < P.ACTION_ROOM_MS:  # a recording hole is not known to the signal (R-06)
                continue
            out.append(Signal(t=pd.Timestamp(t, unit="ms", tz="UTC"), side=1 if long else -1,
                              entry="limit" if limit else "market", limit_px=ref if limit else None, stop_px=stop,
                              target_px=target, time_exit_s=TIME_EXIT_S, hole_exit_ms=P.next_segment_start(data.segments, seg_end),
                              order_life_s=LIMIT_LIFE_S if limit else None, qty=P.size_usd(data.symbol, risk) / ref,
                              tag=f"cell={cell:.8g}|imb={a.imbalance:.2f}"))
        return out


_FP_CACHE: dict = {}


def _bars(data, p, nh):
    key = (data.symbol, data.start_ms, data.end_ms, len(p))
    if key not in _FP_CACHE:
        _FP_CACHE.clear()
        _FP_CACHE[key] = footprint_bars(p, bar_ms=BAR_MS, bucket_bps=2.0)
    return _FP_CACHE[key]


HYPOTHESIS = H03()
