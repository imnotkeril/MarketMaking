"""Local H04 adapter for engine parity (F4-13): the trigger and trade plan of the Rust plug-in `fbo`, as an
`EventHypothesis` of the event engine (`lab.engine.event`).

F4-11 owns the real H04 setup (`research/lab/setups/H04.py`, kline level map). Until it is merged, parity runs on this
adapter; `compare.py --setup` takes the F4-11 one once it exists. Both engines here read the SAME input: recorded prints
of the window (the replay reads nothing before its start either), so a difference in the trades is an engine
difference, not a data one.

Definitions (crates/bot_core/src/platform/strategies/fbo.rs, `research/lab/features`):
- prints in recorded order (`ts_local`, as the replay feeds them), exchange time made non-decreasing (a late print
  stays in the bar it arrived in, as in `fbo`);
- signal bars and 15-minute level bars from those prints, epoch aligned; footprint cells of `bucket_bps` of the bar
  open (`features._common.bucket`), POC = busiest cell, lowest price on a tie (`features.footprint.Bar.poc`);
- level map = `features.levels.LevelMap` over the closed level bars (left = right = 2, `lookback` 48, `tol_pct` 0.15,
  `break_tol_pct` 0, `min_touches` 1), read at the signal bar's open (`TimedLevels.at_ms`);
- volume average = `features.footprint.avg_prev_volume` (empty slots count 0, no signal before the data reaches back);
- stab / close back / POC beyond as `features.false_breakout`; of several levels the outermost; the short side first,
  one plan per bar; a level that gave a plan is used up;
- plan from the bar close c: stop = extreme +/- 2 bps, risk >= 10 bps of c, > 100 bps = no trade; target r3 = c -/+ 3
  risks, or range = the outermost opposite swing of the map window when >= 3 risks away (else no trade); size =
  160 USD / risk, notional capped (80,000 alts, 320,000 BTC / ETH).
"""
from __future__ import annotations

from dataclasses import dataclass

import numpy as np
import pandas as pd

from lab.engine.event import EventHypothesis, MarketData, Signal
from lab.features.levels import LevelMap

LEVEL_BAR_MS = 900_000
BIG = ("BTCUSDT", "ETHUSDT")


@dataclass(frozen=True)
class Rules:
    bar_min: int = 5
    volume_x: float = 1.5
    target: str = "r3"
    swing_bars: int = 2
    level_lookback_bars: int = 48
    level_tol_pct: float = 0.15
    min_touches: int = 1
    stab_min_bps: float = 5.0
    volume_bars: int = 12
    bucket_bps: float = 2.0
    stop_beyond_bps: float = 2.0
    min_risk_bps: float = 10.0
    max_risk_bps: float = 100.0
    min_rr: float = 3.0
    time_exit_min: int = 240
    risk_usd: float = 160.0

    @staticmethod
    def of(params: dict) -> Rules:
        known = Rules.__dataclass_fields__
        return Rules(**{k: type(getattr(Rules, k))(v) for k, v in params.items() if k in known})


def max_notional(symbol: str) -> float:
    return 320_000.0 if symbol in BIG else 80_000.0


@dataclass(frozen=True)
class Bars:
    """Closed bars of one size: open ms, OHLC, volume, POC middle, step; plus the first bar's open."""
    open_ms: np.ndarray
    open: np.ndarray
    high: np.ndarray
    low: np.ndarray
    close: np.ndarray
    volume: np.ndarray
    poc_mid: np.ndarray
    first_open: int


def prints(tape: pd.DataFrame) -> pd.DataFrame:
    """Recorded order (`ts_local`, stable), exchange ms made non-decreasing."""
    t = tape.sort_values("ts_local", kind="stable")
    ts = t["ts"].astype("datetime64[ms, UTC]").astype("int64").to_numpy()
    return pd.DataFrame({"ts": np.maximum.accumulate(ts) if len(ts) else ts, "px": t["px"].to_numpy(float),
                         "qty": t["qty"].to_numpy(float)})


def bars(p: pd.DataFrame, bar_ms: int, bucket_bps: float) -> Bars:
    """Closed bars (a later print closed them; the last one is dropped) with their footprint POC."""
    if p.empty:
        z = np.zeros(0)
        return Bars(z.astype(np.int64), z, z, z, z, z, z, 0)
    o = (p["ts"].to_numpy() // bar_ms) * bar_ms
    df = pd.DataFrame({"o": o, "px": p["px"].to_numpy(), "qty": p["qty"].to_numpy()})
    g = df.groupby("o", sort=True)
    agg = g.agg(open=("px", "first"), high=("px", "max"), low=("px", "min"), close=("px", "last"), volume=("qty", "sum"))
    agg = agg.iloc[:-1]  # the last bar has no print after it
    step = agg["open"] * bucket_bps / 1e4
    df = df[df["o"].isin(agg.index)]
    st = df["o"].map(step).to_numpy()
    # features._common.bucket: floor(price / step + 1e-9) * step, rounded to 1e-10
    df = df.assign(cell=np.round(np.floor(df["px"].to_numpy() / st + 1e-9) * st, 10))
    cells = df.groupby(["o", "cell"], sort=True)["qty"].sum().reset_index()
    best = cells.groupby("o")["qty"].transform("max")
    poc = cells[cells["qty"] == best].groupby("o")["cell"].min()  # lowest price on a tie
    return Bars(agg.index.to_numpy(np.int64), agg["open"].to_numpy(float), agg["high"].to_numpy(float),
                agg["low"].to_numpy(float), agg["close"].to_numpy(float), agg["volume"].to_numpy(float),
                (poc.reindex(agg.index) + step).to_numpy(float) - step.to_numpy(float) / 2, int(o[0]))


def avg_prev_volume(b: Bars, i: int, n: int, bar_ms: int) -> float:
    """`features.footprint.avg_prev_volume` on the arrays."""
    start = b.open_ms[i] - n * bar_ms
    if b.first_open > start:
        return float("nan")
    lo = int(np.searchsorted(b.open_ms, start, side="left"))
    return float(b.volume[lo:i].sum()) / n


class H04Local(EventHypothesis):
    """`signals(data, params)` with `params["trade_from"]` (UTC): plans before it still use up their level."""

    def plans(self, data: MarketData, params: dict) -> list[dict]:
        r = Rules.of(params)
        p = prints(data.tape)
        bar_ms = r.bar_min * 60_000
        sb = bars(p, bar_ms, r.bucket_bps)
        kb = bars(p, LEVEL_BAR_MS, r.bucket_bps)
        if not len(sb.open_ms) or not len(kb.open_ms):
            return []
        lm = LevelMap(kb.high, kb.low, kb.close, left=r.swing_bars, right=r.swing_bars, tol_pct=r.level_tol_pct,
                      lookback=r.level_lookback_bars, break_tol_pct=0.0, min_touches=r.min_touches)
        kclose = kb.open_ms + LEVEL_BAR_MS
        used: set[tuple[bool, float]] = set()
        out = []
        for i in range(len(sb.open_ms)):
            avg = avg_prev_volume(sb, i, r.volume_bars, bar_ms)
            if not (avg == avg) or avg <= 0 or sb.volume[i] < r.volume_x * avg:
                continue
            k = int(np.searchsorted(kclose, sb.open_ms[i], side="right")) - 1
            lv = [x for x in lm.at(k) if (x.resistance, x.price) not in used]
            hi, lo, c, poc = sb.high[i], sb.low[i], sb.close[i], sb.poc_mid[i]
            res = [x.price for x in lv if x.resistance and hi >= x.price * (1 + r.stab_min_bps / 1e4) and c < x.price
                   and poc > x.price]
            sup = [x.price for x in lv if not x.resistance and lo <= x.price * (1 - r.stab_min_bps / 1e4)
                   and c > x.price and poc < x.price]
            plan = None
            if res:
                plan = self._plan(-1, max(res), hi, c, lm, k, r, data.symbol)
            if plan is None and sup:
                plan = self._plan(1, min(sup), lo, c, lm, k, r, data.symbol)
            if plan is None:
                continue
            used.add((plan["side"] < 0, plan["level"]))
            plan["t"] = pd.Timestamp(int(sb.open_ms[i]) + bar_ms, unit="ms", tz="UTC")
            out.append(plan)
        return out

    @staticmethod
    def _plan(side, level, extreme, c, lm, k, r, symbol):
        beyond = extreme * (1 - side * r.stop_beyond_bps / 1e4)
        risk = max((c - beyond) * side, c * r.min_risk_bps / 1e4)
        if risk > c * r.max_risk_bps / 1e4 or risk <= 0:
            return None
        if r.target == "r3":
            target = c + side * r.min_rr * risk
        else:
            lo_bar, last = max(0, k - lm.lookback + 1), k - lm.right
            idx = range(lo_bar, last + 1)
            if side < 0:
                far = [lm.low[j] for j in idx if lm.sl[j] and lm.low[j] < c]
                far = min(far) if far else None
            else:
                far = [lm.high[j] for j in idx if lm.sh[j] and lm.high[j] > c]
                far = max(far) if far else None
            if far is None or (far - c) * side < r.min_rr * risk:
                return None
            target = float(far)
        notional = min(r.risk_usd * c / risk, max_notional(symbol))
        return {"side": side, "level": float(level), "reference": float(c), "stop": float(c - side * risk),
                "target": float(target), "qty": notional / c}

    def signals(self, data: MarketData, params: dict) -> list[Signal]:
        r = Rules.of(params)
        start = pd.Timestamp(params["trade_from"]) if params.get("trade_from") is not None else None
        return [Signal(t=x["t"], clock="ts", side=x["side"], entry="market", stop_px=x["stop"], target_px=x["target"],
                       time_exit_s=r.time_exit_min * 60.0, qty=x["qty"], tag=f"level={x['level']}")
                for x in self.plans(data, params) if start is None or x["t"] >= start]
