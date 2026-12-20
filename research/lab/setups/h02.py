"""H02 v1 (F4-11): breakout of a level after consolidation, market entry on a tape that speeds up (hypotheses/H02.yaml).

Features (F4-10): `levels.TimedLevels` (15-minute klines, unbroken levels with >= 2 touches), `consolidation.natr` (approach
filter); the 60 s tape speed / side share is the `tape.tape_acceleration` definition applied against the consolidation's own
average per 60 s (the yaml's `tape_accel_x`), computed with cumulative sums at the one print that triggers.

Deviations from the yaml, all forced by the engine interface (written in results/event/H02.md):
- `no_impulse_exit` is resolved by the engine (`Signal.impulse_s` / `impulse_min`): when the best print within 120 s of the
  fill is not 0.5 stops in favour of the first print at the fill, the trade is closed at market (`no_impulse`). The stop,
  target and size are planned from the trigger print (R-12), not from the action print.
- `min_volume_24h_usd` is read from the 15-minute klines (quote volume of the 24 h closed before the trigger), not from
  `pf_trades`: the recorder has holes, a hole inside the 24 h would lower the sum and switch the filter by data loss.
"""
from __future__ import annotations

import numpy as np

from lab.features.consolidation import natr
from lab.setups import _perp as P

LAT_MS = 50
BREAK = 2e-4  # break_buffer_bps 2
TOL = 0.0015  # touch_tolerance_pct 0.15
STOP = {"tight": {"alt": 0.0020, "big": 0.0008}, "wide": {"alt": 0.0030, "big": 0.0010}}
MIN_VOL24 = 200_000_000.0
TAPE_MS = 60_000
TIME_EXIT_S = 3600.0
IMPULSE_S = 120.0


class H02(P.PerpHypothesis):
    vol24_gate = True  # engine parity (F4-13g) switches the 24 h kline volume gate off: the replay has no klines

    def signals(self, data, params):
        p, nh = P.all_prints(data)
        if len(p) == nh or data.kl.empty:
            return []
        cons_h = int(params["consolidation_h"])
        stop_frac = STOP[params["stop"]]["big" if data.symbol in P.BIG else "alt"]
        r = float(params["target_r"])
        need = max(cons_h * 3_600_000, 75 * 60_000)
        om, _o, hi, lo, c, v = P.bars_from_prints(p)
        nat = natr(hi, lo, c, 14)
        close5 = om + 300_000
        tl = P.level_map(data.kl, min_touches=2)
        kl_close = data.kl["open_ms"].to_numpy() + P.kline_interval_ms()
        kl_qv = data.kl["quote_volume"].to_numpy(float)
        cum_qv = np.r_[0.0, np.cumsum(kl_qv)]
        cv = np.r_[0.0, np.cumsum(p.qty)]
        cb = np.r_[0.0, np.cumsum(np.where(p.buy, p.qty, 0.0))]
        used: set = set()
        out = []
        edges = np.unique(np.r_[data.start_ms, kl_close[(kl_close > data.start_ms) & (kl_close < data.end_ms)], data.end_ms])
        for a, b in zip(edges[:-1], edges[1:], strict=True):
            lvls = tl.at_ms(int(a))
            if not lvls:
                continue
            i0 = max(int(np.searchsorted(p.ts, a, side="left")), nh)
            i1 = int(np.searchsorted(p.ts, b, side="left"))
            if i1 <= i0:
                continue
            px = p.px[i0:i1]
            for lv in lvls:
                up = lv.resistance
                key = (up, round(lv.price, 10))
                if key in used:
                    continue
                hit = px >= lv.price * (1 + BREAK) if up else px <= lv.price * (1 - BREAK)
                if not hit.any():
                    continue
                i = i0 + int(np.argmax(hit))
                used.add(key)  # first print beyond the level uses the level up, whatever the filters say
                sig = self._one(data, p, i, lv, up, cons_h, need, stop_frac, r, om, hi, lo, c, v, nat, close5, kl_close,
                                cum_qv, cv, cb)
                if sig is not None:
                    out.append(sig)
        return out

    def _one(self, data, p, i, lv, up, cons_h, need, stop_frac, r, om, hi, lo, c, v, nat, close5, kl_close, cum_qv, cv, cb):
        t = int(p.ts[i])
        seg_end = P.segment_of(data.segments, t, need)
        if seg_end is None:
            return None
        j = int(np.searchsorted(close5, t, side="right"))  # 5-minute bars closed by t
        n = cons_h * 12
        if j < max(n, 15) or om[j - n] < t - cons_h * 3_600_000 - 300_000:
            return None
        h, lw = hi[j - n:j], lo[j - n:j]
        if up and h.max() > lv.price * (1 + TOL) or (not up) and lw.min() < lv.price * (1 - TOL):
            return None
        if (h.max() - lw.min()) / c[j - 1] * 100 > 1.0:  # consolidation_band_pct
            return None
        # tape: volume of (t - 60 s, t] against the consolidation's average per 60 s; side share in the break direction
        w0 = int(np.searchsorted(p.ts, t - TAPE_MS, side="right"))
        vol_w = cv[i + 1] - cv[w0]
        base = v[j - n:j].sum() / (n * 5)
        if base <= 0 or vol_w < 2.0 * base:
            return None
        buy_w = cb[i + 1] - cb[w0]
        share = buy_w / vol_w if up else 1 - buy_w / vol_w
        if not share > 0.5:
            return None
        # coin volume of the 24 h closed before the trigger
        k1 = int(np.searchsorted(kl_close, t, side="right"))
        k0 = int(np.searchsorted(kl_close, t - 86_400_000, side="right"))
        if self.vol24_gate and (k1 - k0 < 90 or cum_qv[k1] - cum_qv[k0] < MIN_VOL24):
            return None
        # approach filter: the last 5-minute close-to-close move against 3 x NATR
        if nat[j - 1] == nat[j - 1] and abs(c[j - 1] - c[j - 2]) / c[j - 2] * 100 > 3 * nat[j - 1]:
            return None
        ia = int(np.searchsorted(p.ts, t + LAT_MS, side="left"))
        if ia >= len(p):
            return None
        ref = float(p.px[i])  # planned from the trigger print (known at t), not the action print (R-12)
        side = 1 if up else -1
        if seg_end - t < P.ACTION_ROOM_MS:  # a recording hole is not known to the signal (R-06)
            return None
        qty = P.size_usd(data.symbol, stop_frac) / ref
        import pandas as pd  # noqa: PLC0415
        from lab.engine.event import Signal  # noqa: PLC0415

        return Signal(t=pd.Timestamp(t, unit="ms", tz="UTC"), side=side, entry="market",
                      stop_px=ref * (1 - side * stop_frac), target_px=ref * (1 + side * r * stop_frac),
                      time_exit_s=TIME_EXIT_S, qty=qty, hole_exit_ms=P.next_segment_start(data.segments, seg_end), impulse_s=IMPULSE_S, impulse_min=0.5 * stop_frac * ref,
                      tag=f"{lv.price:.8g}|touches={lv.touches}")


HYPOTHESIS = H02()
