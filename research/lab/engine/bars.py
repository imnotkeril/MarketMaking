"""Bars engine (kind `bars`): a hypothesis on closed bars (1m .. 1d) -> trades -> one `lab_runs` row per walk-forward block.

What it can and cannot claim: bars have no book, no queue and no intrabar order, so every fill is a taker fill with an
explicit slippage from the spec, and whenever the order of events inside a bar is unknown the worse one is assumed.

Fill rules
- A signal is decided at the close of bar t and filled at the open of bar t+1. All legs of a trade fill at the same bar.
- Every fill is a market order: raw price x (1 +/- slippage) and the taker fee of `config/fees`. A missing slippage is an error.
- Stop and target (one-leg trades only: the path of a multi-leg spread inside a bar is unknown) are market orders sent when
  the bar trades at the level. Both in one bar: the stop is taken. The entry bar can hit either.
- A bar that opens beyond the stop fills at its open, not at the stop. A bar that opens beyond the target still fills at the
  target (never better), except the entry bar, which leaves at the open it entered at.
- Exits decided by the setup (`BarExit`) and the time exit fill at an open. Every hold is capped at `horizon.max_hold_min`, so
  the purge (which covers that hold) covers every trade.
- One open position per `BarSignal.key` (default: the instruments of its legs). Each run starts flat.

Missing bars: no fill is ever invented on one. A bar with volume 0 is a missing bar: venues keep serving flat bars after a
contract stopped trading, and nobody could have traded there. It is dropped before the setup or the engine sees it.
- a leg has no bar at the signal or at the entry: the trade is not opened (counted);
- a leg has no bar at a planned exit: the whole exit waits for the first bar all legs have (counted, `delayed_exits`);
- a stop or target cannot be seen on a missing bar: the next bar decides, by the gap rule;
- no such bar before the data ends (the contract stopped trading, or the data is not there yet): the trade is closed at the last
  close of each leg that had trades, with full costs, `exit_reason = "end"`, `marked` (a valuation, not a fill).

MAE / MFE (`mae_bps`, `mfe_bps`, information only): the worst and the best open P&L from the entry to the exit against the
entry fill, from high and low, the entry bar from its open; no exit costs, fees or funding. A bar an exit opens at is not
held, only its open counts. In a bar an exit happens inside, what may have come after the exit is not credited and what may
have come before is assumed only against the trade (stop: the exit price and the open; target: the target and the adverse
extreme). For several legs the extremes of the legs are added as if they came together: both are outer bounds.

Funding: a settlement is charged when entry < settlement <= exit, `side x rate x qty x price at the settlement` (long pays a
positive rate). After an exit inside a bar it is not known whether the position was still open at a settlement later in the
same bar: it is charged when it costs and not credited when it pays.

Series: P&L is marked to market at every close (costs and funding in the bar they happen), in bps of the fixed deposit, summed
per UTC hour (bars up to 1h) or per UTC day (longer bars; an hourly series of them would be mostly zeros). It starts with the
window and goes on after its end until the last trade is closed, so an exit after the window is never lost.

Walk-forward: a run covers one test block. The setup's `fit` gets the train slice only: bars closed, and funding settled,
before the block start minus the purge. `signals` then gets the bars from one look-back before the block to the last possible
exit; it could look ahead there, so every run records a gate (`metrics.gate`): the signals up to a cut must not change when
everything after the cut is perturbed or removed, and the known-answer trades of the engine and of the setup must come out
right. The gate names the code it was run on. `lab.eval` gives no `evidence` without it.
"""
import copy
import functools
import hashlib
import importlib
import inspect
import json
import math
from bisect import bisect_left
from dataclasses import dataclass, field, replace
from pathlib import Path

import numpy as np
import pandas as pd

from lab.data.klines import STEP
from lab.engine import event

ENGINE = "bars"
COLUMNS = ("open_time", "open", "high", "low", "close", "volume", "quote_volume", "trades", "taker_buy_volume")
HOUR, DAY = pd.Timedelta(hours=1), pd.Timedelta(days=1)
FUNDING_MAX_GAP = pd.Timedelta(hours=8)
BASELINE_DRAWS = 10
GATE_CUTS = 8
SAMPLE_TRADES = 20
FIT_JSON_MAX = 4000


def _file_sha(path):
    return hashlib.sha256(Path(path).read_bytes().replace(b"\r\n", b"\n")).hexdigest()


_ENGINE_SHA = _file_sha(__file__)  # at import: the code that runs, not a later edit of the file


# -- interface -----------------------------------------------------------------------------------------------------------

@dataclass(frozen=True)
class BarData:
    """Closed bars and settled funding per instrument (`"venue:symbol"`), columns `COLUMNS` / `funding_time, rate`, UTC.
    Missing bars are simply absent rows."""
    interval: str
    bars: dict
    funding: dict = field(default_factory=dict)

    @property
    def step(self):
        return pd.Timedelta(seconds=STEP[self.interval])

    def between(self, start=None, end=None):
        """Bars that open at or after `start` and are closed at `end`; funding settled in [start, end). Copies."""
        def cut(df, col, width):
            m = pd.Series(True, index=df.index)
            if start is not None:
                m &= df[col] >= start
            if end is not None:
                m &= df[col] + width <= end if width else df[col] < end
            return df[m].reset_index(drop=True)

        return replace(self, bars={k: cut(v, "open_time", self.step) for k, v in self.bars.items()},
                       funding={k: cut(v, "funding_time", None) for k, v in self.funding.items()})


@dataclass(frozen=True)
class BarSignal:
    """Open a trade. `bar` = open time of the bar whose close decides it; the fill is the next open. `legs` = ((instrument,
    weight), ...): the sign is the side, the size the share of the gross notional (normalised to sum 1)."""
    bar: pd.Timestamp
    legs: tuple
    stop_px: float | None = None  # one leg only
    target_px: float | None = None  # one leg only
    hold_bars: int | None = None  # time exit at the open this many bars after the entry; capped by the horizon
    key: str = ""  # one open position per key; default: the instruments of the legs
    tag: str = ""

    def position(self):
        return self.key or "|".join(i for i, _ in self.legs)


@dataclass(frozen=True)
class BarExit:
    """Close the open position of `key` at the next open. `bar` = open time of the bar whose close decides it."""
    bar: pd.Timestamp
    key: str


@dataclass(frozen=True)
class KnownAnswer:
    """A trade example worked out by hand, part of the gate: `signals` on `data` must give exactly `trades` (dicts with any
    of the trade columns: entry_t, exit_t, exit_reason, net_bps ...). With `train`, the state comes from `fit(train)`."""
    data: BarData
    params: dict
    trades: tuple
    train: BarData | None = None
    state: object = None
    taker_bps: float = 5.0
    slippage_bps: float = 2.0
    max_hold_bars: int = 1_000


class BarsHypothesis:
    """Subclass per setup, module attribute `HYPOTHESIS`. A fresh copy is used for every call: what `fit` learns must be in
    its return value, attributes set on `self` do not survive."""

    def fit(self, train: BarData, params: dict):  # noqa: ARG002
        """Select instruments or parameters on the train slice (empty frames in the first block). Returns any state."""
        return None

    def signals(self, data: BarData, params: dict, state) -> list:
        """`BarSignal`s and `BarExit`s; each may use bars up to and including its `bar`, funding settled before that close."""
        raise NotImplementedError

    def success(self, trade: dict) -> bool:
        return trade["net_bps"] > 0

    def known_answer(self) -> KnownAnswer | None:
        """Required for the gate; None = the gate stays open and the verdict can never be `evidence`."""
        return None


# -- spec ----------------------------------------------------------------------------------------------------------------

@dataclass(frozen=True)
class Plan:
    interval: str
    step: pd.Timedelta
    period: str  # "hour" | "day": the statistics series
    instruments: tuple
    hold_bars: int
    lookback: pd.Timedelta
    purge: pd.Timedelta
    block: pd.Timedelta
    data_from: pd.Timestamp
    train_days: int | None
    slippage_bps: float
    funding: bool

    @property
    def period_td(self):
        return HOUR if self.period == "hour" else DAY

    @property
    def tail(self):
        """Data needed after a window: the longest hold, plus room for an exit delayed by missing bars."""
        return self.hold_bars * self.step + max(self.step, DAY)


def _utc(t):
    t = pd.Timestamp(t)
    return (t.tz_localize("UTC") if t.tzinfo is None else t.tz_convert("UTC")).as_unit("ns")


def _value(v):
    return v.get("value") if isinstance(v, dict) else v


def _number(v, what, low, *, whole=False):
    if isinstance(v, bool) or not isinstance(v, (int, float)) or not math.isfinite(v) or v < low or (whole and v != int(v)):
        raise ValueError(f"{what}: need a {'whole ' if whole else ''}number >= {low}, got {v!r}")
    return int(v) if whole else v


def plan(spec):
    """Everything the engine and the evaluation need from a `bars` spec, checked."""
    hid = spec.get("id")
    ds, eng, wf, hz = (spec.get(k) or {} for k in ("data_spec", "engine", "walk_forward", "horizon"))
    interval = ds.get("interval")
    if interval not in STEP or STEP[interval] > 86400:
        raise ValueError(f"{hid}: data_spec.interval {interval!r} is not one of {', '.join(STEP)}")
    if "interval" in ((spec.get("grid") or {}).get("axes") or {}):
        raise ValueError(f"{hid}: the interval cannot be a grid axis (the sets share one series); register another version")
    if ds.get("from") is None:
        raise ValueError(f"{hid}: data_spec.from is needed (start of the train data and of the block grid)")
    data_from = _utc(ds["from"])
    if data_from != data_from.floor("D"):
        raise ValueError(f"{hid}: data_spec.from must be a UTC midnight")
    slip = _value(eng.get("slippage_bps"))
    if slip is None:
        raise ValueError(f"{hid}: engine.slippage_bps is missing; bars have no book, so it must be stated (0 is not assumed)")
    step = pd.Timedelta(seconds=STEP[interval])
    hold_min = _number(hz.get("max_hold_min"), f"{hid}: horizon.max_hold_min", 0)
    look_min = _number(hz.get("feature_window_min"), f"{hid}: horizon.feature_window_min", 0)
    hold_bars = int(hold_min * 60 // STEP[interval])
    if hold_bars < 1:
        raise ValueError(f"{hid}: horizon.max_hold_min is shorter than one bar")
    days = _number(wf.get("test_days"), f"{hid}: walk_forward.test_days", 1, whole=True)
    train_days = wf.get("train_days")
    if train_days is not None:
        train_days = _number(train_days, f"{hid}: walk_forward.train_days", 1, whole=True)
    period = "hour" if step <= HOUR else "day"
    width = 60 if period == "hour" else 1440
    purge = pd.Timedelta(minutes=math.ceil(max(look_min - 1, hold_min) / width) * width)
    return Plan(interval=interval, step=step, period=period, instruments=tuple(f"{v}:{s}" for v, s in event.instruments(spec)),
                hold_bars=hold_bars, lookback=pd.Timedelta(minutes=look_min), purge=purge, block=days * DAY,
                data_from=data_from, train_days=train_days, slippage_bps=float(_number(slip, f"{hid}: engine.slippage_bps", 0)),
                funding=not str(eng.get("funding", "settled")).lower().startswith("none"))


def blocks(spec, start, end):
    """Whole test blocks inside [start, end): [(fold, (block start, block end))]. The grid starts at `data_spec.from`."""
    p = plan(spec)
    s, e = _utc(start), _utc(end)
    if s < p.data_from or (s - p.data_from) % p.block != pd.Timedelta(0):
        raise ValueError(f"{spec.get('id')}: a run starts on the block grid ({p.block.days} days from {p.data_from:%Y-%m-%d}),"
                         f" not at {s.isoformat()}")
    k0, n = (s - p.data_from) // p.block, (e - s) // p.block
    if n < 1:
        raise ValueError(f"{spec.get('id')}: the range holds no whole block of {p.block.days} days")
    return [(int(k0 + i), (s + i * p.block, s + (i + 1) * p.block)) for i in range(n)]


def on_grid(p, start, end):
    """Is [start, end) exactly one test block?"""
    return end - start == p.block and start >= p.data_from and (start - p.data_from) % p.block == pd.Timedelta(0)


# -- data ----------------------------------------------------------------------------------------------------------------

def reader():
    return importlib.import_module("lab.data.bars")


class Cached:
    """Loads each instrument once for [start, end) and serves slices: a whole `lab run` reads one consistent snapshot."""

    def __init__(self, start, end, source=None):
        self.span, self.source, self.kept = (_utc(start), _utc(end)), source, {}

    def _get(self, name, args, col, start, end, conn):
        lo, hi = self.span
        src = self.source or reader()
        if start < lo or end > hi:
            return getattr(src, name)(*args, start, end, conn=conn)
        if (name, args) not in self.kept:
            self.kept[(name, args)] = getattr(src, name)(*args, lo, hi, conn=conn)
        got = self.kept[(name, args)]
        df = got[0] if name == "load" else got
        t = pd.to_datetime(df[col], utc=True)
        df = df[(t >= start) & (t < end)].reset_index(drop=True)
        return (df, [m for m in got[1] if start <= _utc(m) < end]) if name == "load" else df

    def load(self, venue, symbol, interval, start, end, *, conn=None):
        return self._get("load", (venue, symbol, interval), "open_time", start, end, conn)

    def funding(self, venue, symbol, start, end, *, conn=None):
        return self._get("funding", (venue, symbol), "funding_time", start, end, conn)


def load(p, loader, start, end, conn=None):
    """`BarData` of every instrument of the plan and per instrument the bars dropped as unusable: `bad_bars` (impossible
    prices) and `untraded_bars` (volume 0). Times off the grid or repeated are an error."""
    bars, fund, dropped = {}, {}, {}
    for inst in p.instruments:
        venue, symbol = inst.split(":", 1)
        df, _missing = loader.load(venue, symbol, p.interval, start, end, conn=conn)
        df = pd.DataFrame(df).reindex(columns=list(COLUMNS)).reset_index(drop=True)
        df["open_time"] = pd.to_datetime(df["open_time"], utc=True).astype("datetime64[ns, UTC]")
        t = df["open_time"]
        if not t.is_monotonic_increasing or t.duplicated().any() or (len(t) and (t != t.dt.floor(p.step)).any()):
            raise ValueError(f"{inst}: bars are not sorted, unique and on the {p.interval} grid")
        for c in COLUMNS[1:]:
            df[c] = df[c].astype(float)
        o, h, lo, c = (df[k] for k in ("open", "high", "low", "close"))
        ok = np.isfinite(o + h + lo + c) & (lo > 0) & (lo <= np.minimum(o, c)) & (h >= np.maximum(o, c))
        live = df["volume"] > 0
        dropped[inst] = {"bad_bars": int((~ok).sum()), "untraded_bars": int((ok & ~live).sum())}
        bars[inst] = df[ok & live].reset_index(drop=True)
        if p.funding:
            f = pd.DataFrame(loader.funding(venue, symbol, start, end, conn=conn)).reindex(columns=["funding_time", "rate"])
            f["funding_time"] = pd.to_datetime(f["funding_time"], utc=True).astype("datetime64[ns, UTC]").dt.floor("min")
            f["rate"] = f["rate"].astype(float)
            if f["rate"].isna().any() or f["funding_time"].duplicated().any() or not f["funding_time"].is_monotonic_increasing:
                raise ValueError(f"{inst}: funding rows are not sorted, unique and complete")
            fund[inst] = f.reset_index(drop=True)
    if all(b.empty for b in bars.values()):
        raise ValueError(f"no {p.interval} bars in [{start}, {end})")
    return BarData(p.interval, bars, fund), dropped


def data_sha(data):
    """Hash of every value of the bars and funding frames."""
    h = hashlib.sha256(data.interval.encode())
    for name, frames in (("bars", data.bars), ("funding", data.funding)):
        for inst in sorted(frames):
            h.update(f"|{name}|{inst}|{len(frames[inst])}|".encode())
            for col in frames[inst].columns:
                s = frames[inst][col]
                h.update(event._ns(s).tobytes() if col.endswith("time") else s.to_numpy(dtype=float).tobytes())
    return h.hexdigest()


class _Grid:
    """Bars of all instruments on one gapless time grid; a missing bar is NaN, `mark` carries the last close forward."""

    def __init__(self, data):
        ts = {k: event._ns(b["open_time"]) for k, b in data.bars.items() if len(b)}
        self.step = data.step.value
        self.t0 = min((int(t[0]) for t in ts.values()), default=0)
        self.n = (max(int(t[-1]) for t in ts.values()) - self.t0) // self.step + 1 if ts else 0
        self.px, self.ok, self.mark = {}, {}, {}
        for k, t in ts.items():
            at = (t - self.t0) // self.step
            a = {}
            for c in ("open", "high", "low", "close"):
                a[c] = np.full(self.n, np.nan)
                a[c][at] = data.bars[k][c].to_numpy(dtype=float)
            self.px[k], self.ok[k] = a, np.isfinite(a["open"])
            self.mark[k] = pd.Series(a["close"]).ffill().to_numpy()
        self.fund = {k: (event._ns(f["funding_time"]), f["rate"].to_numpy(dtype=float))
                     for k, f in data.funding.items() if len(f)}

    def time(self, i):
        return self.t0 + i * self.step

    def index(self, t):
        d = _utc(t).value - self.t0
        if d % self.step:
            raise ValueError(f"signal bar {t} is not on the bar grid")
        return d // self.step

    def all_ok(self, insts, i):
        return 0 <= i < self.n and all(k in self.ok and self.ok[k][i] for k in insts)


# -- simulation ----------------------------------------------------------------------------------------------------------

@dataclass(frozen=True)
class Costs:
    taker: dict  # {tier: {instrument: bps}}, first tier = verdict tier
    slippage_bps: float
    notional_usd: float
    hold_bars: int


def _legs(sig):
    legs = [(str(k), float(w)) for k, w in sig.legs]
    gross = sum(abs(w) for _, w in legs)
    if not legs or not math.isfinite(gross) or any(w == 0 for _, w in legs) or len({k for k, _ in legs}) != len(legs):
        raise ValueError(f"signal at {sig.bar}: legs must be different instruments with non-zero weights")
    if len(legs) > 1 and (sig.stop_px is not None or sig.target_px is not None):
        raise ValueError(f"signal at {sig.bar}: stop / target prices are for one leg; close a multi-leg trade with BarExit")
    if sig.hold_bars is not None and sig.hold_bars < 1:
        raise ValueError(f"signal at {sig.bar}: hold_bars must be >= 1")
    return [(k, 1 if w > 0 else -1, abs(w) / gross) for k, w in legs]


def _exit(g, sig, legs, i, exits, cap):
    """Where a trade entered at the open of bar i ends: (bar j, raw price per leg, reason, "open" | "inside" | "mark", due bar)."""
    insts = [k for k, _, _ in legs]
    due, reason = i + min(sig.hold_bars or cap, cap), "time"
    k = bisect_left(exits, i)
    if k < len(exits) and exits[k] + 1 <= due:
        due, reason = exits[k] + 1, "signal"
    if len(legs) == 1 and (sig.stop_px is not None or sig.target_px is not None):
        inst, side, _ = legs[0]
        o, h, lo = (g.px[inst][c] for c in ("open", "high", "low"))
        best, worst = (h, lo) if side > 0 else (lo, h)
        for j in range(i, min(due, g.n)):
            if not g.ok[inst][j]:
                continue
            if sig.stop_px is not None and (worst[j] - sig.stop_px) * side <= 0:
                gap = (o[j] - sig.stop_px) * side <= 0
                return j, [o[j] if gap else float(sig.stop_px)], "stop", "inside", due
            if sig.target_px is not None and (best[j] - sig.target_px) * side >= 0:
                past = j == i and (o[j] - sig.target_px) * side >= 0
                return j, [o[j] if past else float(sig.target_px)], "target", "inside", due
    for j in range(due, g.n):
        if g.all_ok(insts, j):
            return j, [g.px[x]["open"][j] for x in insts], reason, "open", due
    return g.n - 1, [g.mark[x][-1] for x in insts], "end", "mark", due


def _funding(g, inst, side, qty, i, j, how):
    """[(bar, usd paid)] of the settlements the leg was held through (module doc)."""
    if inst not in g.fund:
        return []
    ft, rate = g.fund[inst]
    last = g.time(j) + (0 if how == "open" else g.step)
    out = []
    for m in range(int(np.searchsorted(ft, g.time(i), side="right")), int(np.searchsorted(ft, last, side="right"))):
        k = (int(ft[m]) - g.t0) // g.step
        px = g.px[inst]["open"][k] if k < g.n and g.ok[inst][k] else g.mark[inst][min(k, g.n) - 1]
        paid = side * rate[m] * qty * px
        if how == "inside" and ft[m] > g.time(j) and (ft[m] == last or paid < 0):
            continue  # gone by the end of the bar; inside it only a cost is assumed
        out.append((min(k, j), paid))
    return out


def distribution(x):
    """Count, mean and quantiles of a per-trade list; None without trades."""
    x = np.asarray(x, dtype=float)
    if not len(x):
        return None
    q = np.percentile(x, (0, 10, 25, 50, 75, 90, 100))
    return {"n": int(len(x)), "mean": float(x.mean()),
            **{k: float(v) for k, v in zip(("min", "p10", "p25", "p50", "p75", "p90", "max"), q, strict=True)}}


def _held(g, inst, side, i, j, px_out, reason, how):
    """(adverse, favourable) price of one leg in every bar i..j that the trade can be said to have seen (module doc)."""
    low, high = g.px[inst]["low"], g.px[inst]["high"]
    bad = (low if side > 0 else high)[i:j + 1].copy()
    good = (high if side > 0 else low)[i:j + 1].copy()
    mark = g.mark[inst][i:j + 1]
    bad, good = np.where(np.isfinite(bad), bad, mark), np.where(np.isfinite(good), good, mark)
    if how == "open":
        bad[-1] = good[-1] = px_out
    elif how == "inside":
        first = g.px[inst]["open"][j]
        if reason == "stop":
            bad[-1], good[-1] = px_out, first
        else:
            good[-1] = px_out
            if (first - px_out) * side >= 0:  # opened at or past the target: gone at once
                bad[-1] = px_out
    return bad, good


def _trade(g, sig, i, exits, costs):
    """One trade entered at the open of bar i: (trade dict, P&L per bar i..j at the verdict tier in USD, first free bar)."""
    legs = _legs(sig)
    j, raw_out, reason, how, due = _exit(g, sig, legs, i, exits, costs.hold_bars)
    slip = costs.slippage_bps / 1e4
    tiers = list(costs.taker)
    path, worst, best = np.zeros(j - i + 1), np.zeros(j - i + 1), np.zeros(j - i + 1)
    gross = slipped = funded = 0.0
    fee = dict.fromkeys(tiers, 0.0)
    detail, gap = [], False
    for (inst, side, share), px_out in zip(legs, raw_out, strict=True):
        px_in = g.px[inst]["open"][i]
        in_fill, out_fill = px_in * (1 + side * slip), px_out * (1 - side * slip)
        qty = costs.notional_usd * share / in_fill
        bad, good = _held(g, inst, side, i, j, px_out, reason, how)
        worst += share * side * (bad / in_fill - 1)
        best += share * side * (good / in_fill - 1)
        path += side * qty * np.diff(np.concatenate(([px_in], g.mark[inst][i:j], [px_out])))
        s_in, s_out = qty * abs(in_fill - px_in), qty * abs(out_fill - px_out)
        paid = _funding(g, inst, side, qty, i, j, how)
        for k, usd in paid:
            path[k - i] -= usd
        for t in tiers:
            fee[t] += qty * (in_fill + out_fill) * costs.taker[t][inst] / 1e4
        rate = costs.taker[tiers[0]][inst] / 1e4
        path[0] -= s_in + qty * in_fill * rate
        path[-1] -= s_out + qty * out_fill * rate
        gross += side * qty * (px_out - px_in)
        slipped += s_in + s_out
        funded += sum(usd for _, usd in paid)
        if inst in g.fund:
            ft = g.fund[inst][0]
            held = ft[(ft > g.time(i)) & (ft <= g.time(j))]
            gap |= bool(np.diff(np.concatenate(([g.time(i)], held, [g.time(j)]))).max() > FUNDING_MAX_GAP.value)
        detail.append({"instrument": inst, "side": side, "qty": qty, "entry_px": in_fill, "exit_px": out_fill,
                       "funding_usd": sum(usd for _, usd in paid)})
    n = costs.notional_usd
    tr = {"entry_t": event._ts(g.time(i)), "exit_t": event._ts(g.time(j) + (0 if how == "open" else g.step)),
          "key": sig.position(), "tag": sig.tag, "side": legs[0][1] if len(legs) == 1 else 0, "n_legs": len(legs),
          "bars_held": j - i, "exit_reason": reason, "marked": how == "mark", "delayed": how == "open" and j > due,
          "funding_gap": gap, "mae_bps": float(worst.min()) * 1e4, "mfe_bps": float(best.max()) * 1e4, "gross_bps": gross / n * 1e4, "slippage_bps": slipped / n * 1e4, "funding_bps": funded / n * 1e4}
    for m, t in enumerate(tiers):
        sfx = "" if m == 0 else f"_{t}"
        net = gross - slipped - funded - fee[t]
        tr[f"fee_bps{sfx}"], tr[f"net_bps{sfx}"], tr[f"net_usd{sfx}"] = fee[t] / n * 1e4, net / n * 1e4, net
    tr["legs"] = json.dumps(detail, sort_keys=True)
    tr["_bar"] = i
    return tr, path, j + (how != "open")


def simulate(data, signals, costs, start=None, end=None):
    """Run the signals. Trades are those filled in [start, end); they are followed to their exit, however late.
    Returns (trades DataFrame, counters, P&L per bar of the grid in USD, grid)."""
    g = _Grid(data)
    lo, hi = (None if x is None else _utc(x).value for x in (start, end))
    exits = {}
    for x in signals:
        if isinstance(x, BarExit):
            exits.setdefault(x.key, []).append(g.index(x.bar))
    exits = {k: sorted(v) for k, v in exits.items()}
    cnt = dict.fromkeys(("signals", "skipped_busy", "skipped_missing_signal_bar", "skipped_missing_entry_bar", "delayed_exits",
                         "marked_trades", "trades_funding_gap"), 0)
    pnl, trades, free = np.zeros(g.n), [], {}
    for sig in sorted((x for x in signals if isinstance(x, BarSignal)), key=lambda x: _utc(x.bar)):
        i = g.index(sig.bar) + 1
        t = g.time(i)
        if (lo is not None and t < lo) or (hi is not None and t >= hi):
            continue
        cnt["signals"] += 1
        insts, key = [k for k, _, _ in _legs(sig)], sig.position()
        unknown = [k for k in insts if k not in data.bars]
        if unknown:
            raise ValueError(f"signal at {sig.bar}: {unknown[0]} is not an instrument of this hypothesis")
        if i < free.get(key, 0):
            cnt["skipped_busy"] += 1
        elif not g.all_ok(insts, i - 1):
            cnt["skipped_missing_signal_bar"] += 1
        elif not g.all_ok(insts, i):
            cnt["skipped_missing_entry_bar"] += 1
        else:
            tr, path, free[key] = _trade(g, sig, i, exits.get(key, []), costs)
            pnl[i:i + len(path)] += path
            cnt["delayed_exits"] += tr["delayed"]
            cnt["marked_trades"] += tr["marked"]
            cnt["trades_funding_gap"] += tr["funding_gap"]
            trades.append({**tr, "_sig": sig})
    return pd.DataFrame(trades), cnt, pnl, g


def series(pnl, g, trades, p, start, end, deposit):
    """Marked P&L per period in bps of the deposit: every period from the window start to the later of the window end and the
    period of the last exit."""
    first, width = _utc(start).floor(p.period_td), p.period_td
    last = _utc(end).ceil(width) - width
    if len(trades):  # the bar an open exit happens in opens at exit_t; an exit inside a bar is stamped at that bar's close
        last = max(last, trades["exit_t"].max().floor(width))
    t = pd.to_datetime(g.t0 + np.arange(g.n) * g.step, unit="ns", utc=True).floor(width)
    s = pd.Series(pnl, index=t).groupby(level=0).sum() / deposit * 1e4
    return s.reindex(pd.date_range(first, last, freq=width), fill_value=0.0)


def random_entry(trades, g, costs, start, end, seed, draws=BASELINE_DRAWS):
    """Mean net bps of the same trades (legs, sides, stop / target distances, planned hold, costs) entered at random bars of
    the window. Information only: it says how much of the result is not the entry timing."""
    if trades.empty:
        return None
    rng, out, valid = np.random.default_rng(seed), [], {}
    lo, hi = _utc(start).value, _utc(end).value
    for tr in trades.to_dict("records"):
        sig = tr["_sig"]
        insts = tuple(k for k, _, _ in _legs(sig))
        if insts not in valid:
            valid[insts] = [i for i in range(1, g.n) if lo <= g.time(i) < hi and g.all_ok(insts, i) and g.all_ok(insts, i - 1)]
        hold = max(1, tr["bars_held"]) if tr["exit_reason"] in ("signal", "end") else sig.hold_bars
        for i in rng.choice(valid[insts], size=draws):
            ratio = g.px[insts[0]]["open"][i] / g.px[insts[0]]["open"][tr["_bar"]]
            moved = replace(sig, hold_bars=hold, stop_px=None if sig.stop_px is None else sig.stop_px * ratio,
                            target_px=None if sig.target_px is None else sig.target_px * ratio)
            out.append(_trade(g, moved, int(i), [], costs)[0]["net_bps"])
    return {"seed": seed, "draws_per_trade": draws, "mean_net_bps": float(np.mean(out))}


# -- gate ----------------------------------------------------------------------------------------------------------------

def _call(hyp, data, params, state):
    out = list(copy.deepcopy(hyp).signals(data.between(), copy.deepcopy(params), copy.deepcopy(state)))
    wrong = [type(x).__name__ for x in out if not isinstance(x, (BarSignal, BarExit))]
    if wrong:
        raise TypeError(f"signals() must return BarSignal / BarExit, got {wrong[0]}")
    return out


def _flat(signals, cut):
    """Comparable rows of the signals decided at or before bar `cut`."""
    rows = []
    for x in signals:
        if _utc(x.bar) > cut:
            continue
        if isinstance(x, BarExit):
            rows.append((_utc(x.bar).value, "exit", x.key, "", ()))
        else:
            nums = [w for _, w in x.legs] + [x.stop_px, x.target_px, x.hold_bars]
            rows.append((_utc(x.bar).value, "entry", x.position(), "|".join(k for k, _ in x.legs) + f"#{x.tag}",
                         tuple(math.nan if v is None else float(v) for v in nums)))
    return sorted(rows)


def _same(a, b):
    return len(a) == len(b) and all(
        x[:4] == y[:4] and len(x[4]) == len(y[4]) and np.allclose(x[4], y[4], rtol=1e-9, atol=0, equal_nan=True)
        for x, y in zip(a, b, strict=True))


def _perturb(data, known, rng, shift):
    """Everything not known at time `known` replaced by noise: bars not closed by then, funding settled at or after it."""
    bars, fund = {}, {}
    for k, b in data.bars.items():
        b = b.copy()
        new = (b["open_time"] + data.step > known).to_numpy()
        f = np.where(new, np.exp(shift + rng.normal(0, 0.2, len(b))), 1.0)
        v = np.where(new, np.exp(rng.normal(0, 1.0, len(b))), 1.0)
        for c in ("open", "high", "low", "close"):
            b[c] = b[c].to_numpy(dtype=float) * f
        for c in ("volume", "quote_volume", "trades", "taker_buy_volume"):
            b[c] = b[c].to_numpy(dtype=float) * v
        bars[k] = b
    for k, r in data.funding.items():
        r = r.copy()
        new = (r["funding_time"] >= known).to_numpy()
        r["rate"] = np.where(new, rng.normal(0, 1e-3, len(r)), r["rate"].to_numpy(dtype=float))
        fund[k] = r
    return replace(data, bars=bars, funding=fund)


def causality(hyp, data, params, state, base, start, end, seed, n_cuts=GATE_CUTS):
    """Are the signals up to a cut the same when the future is perturbed, and when it is removed? Cuts sit on bars that gave a
    signal (where a look-ahead must show) and on random bars. Returns {causality, cuts, violation}; `untested` = no signals."""
    rng = np.random.default_rng(seed)
    step = data.step
    lo, hi = _utc(start) - step, _utc(end) - step
    fired = {kind: sorted({_utc(x.bar) for x in base if isinstance(x, kind) and lo <= _utc(x.bar) < hi})
             for kind in (BarSignal, BarExit)}
    if not fired[BarSignal]:
        return {"causality": "untested", "cuts": 0, "violation": None}
    cuts = set()
    for ts, share in ((fired[BarSignal], n_cuts // 2), (fired[BarExit], n_cuts // 4)):
        if ts:
            cuts |= {ts[m] for m in rng.choice(len(ts), size=min(len(ts), max(1, share)), replace=False)}
    cuts |= {lo + int(m) * step for m in rng.integers(0, (hi - lo) // step, size=max(1, n_cuts // 4))}
    for m, cut in enumerate(sorted(cuts)):
        want, known = _flat(base, cut), cut + step
        for name, future in (("perturbed", _perturb(data, known, rng, 0.7 if m % 2 else -0.7)),
                             ("removed", data.between(end=known))):
            if not _same(want, _flat(_call(hyp, future, params, state), cut)):
                return {"causality": "failed", "cuts": len(cuts),
                        "violation": f"signals up to {cut.isoformat()} changed when later data was {name}"}
    return {"causality": "passed", "cuts": len(cuts), "violation": None}


def _check_answer(trades, expected):
    if not expected:
        return "failed: no expected trades"
    if len(trades) != len(expected):
        return f"failed: {len(trades)} trades, expected {len(expected)}"
    for m, (tr, want) in enumerate(zip(trades.to_dict("records"), expected, strict=True)):
        for k, v in want.items():
            got = tr.get(k)
            if isinstance(v, (int, float)) and not isinstance(v, bool):
                same = got is not None and math.isclose(float(got), float(v), rel_tol=1e-9, abs_tol=1e-6)
            else:
                same = _utc(got) == _utc(v) if k.endswith("_t") and got is not None else got == v
            if not same:
                return f"failed: trade {m} {k} = {got}, expected {v}"
    return "passed"


def frame(t0, interval, rows):
    """Bars from (open, high, low, close) rows, one per step from `t0`; None = missing bar. For known answers and tests."""
    t = _utc(t0)
    out = [{"open_time": t + m * pd.Timedelta(seconds=STEP[interval]), **dict(zip(COLUMNS[1:5], map(float, r), strict=True)),
            "volume": 1.0, "quote_volume": float(r[3]), "trades": 1.0, "taker_buy_volume": 0.5}
           for m, r in enumerate(rows) if r is not None]
    df = pd.DataFrame(out, columns=list(COLUMNS))
    df["open_time"] = pd.to_datetime(df["open_time"], utc=True).astype("datetime64[ns, UTC]")
    return df


def funding_frame(rows):
    """Settled funding from (time, rate) rows."""
    df = pd.DataFrame(rows, columns=["funding_time", "rate"])
    df["funding_time"] = pd.to_datetime(df["funding_time"], utc=True).astype("datetime64[ns, UTC]")
    return df.astype({"rate": float})


@functools.cache
def engine_known_answer():
    """Two trades worked out by hand, run through `simulate`.

    1. Two legs, 1000 USD gross, taker 5 bps, no slippage. Entry at 01:00: 5 A at 100, 10 B short at 50. Funding at 02:00:
       A pays 5 x 104 x 0.001 = 0.52, B gets 10 x 50.5 x 0.0005 = 0.2525. Exit at 03:00: A 110 (+50), B 51 (-10).
       Fees 1000 x 5e-4 + (550 + 510) x 5e-4 = 1.03. Net 40 - 0.52 + 0.2525 - 1.03 = 38.7025 USD = 387.025 bps.
    2. One leg, 1001 USD, slippage 10 bps: 5 units at 200.2; the entry bar holds both the stop (190) and the target (210): stop,
       filled at 189.81. Gross -50, slippage 1 + 0.95, fees (1001 + 949.05) x 5e-4 = 0.975025.
       Net -52.925025 USD = -528.7215285 bps."""
    t0 = "2026-01-01T00:00:00Z"
    a = frame(t0, "1h", [(100,) * 4, (100, 104, 100, 104), (104, 110, 104, 110), (110,) * 4])
    b = frame(t0, "1h", [(50,) * 4, (50, 50.5, 50, 50.5), (50.5, 51, 50.5, 51), (51,) * 4])
    fund = {k: funding_frame([("2026-01-01T02:00:00Z", r)]) for k, r in (("v:A", 0.001), ("v:B", 0.0005))}
    two = [BarSignal(pd.Timestamp(t0), (("v:A", 1), ("v:B", -1)), key="p"), BarExit(pd.Timestamp("2026-01-01T02:00:00Z"), "p")]
    got, *_ = simulate(BarData("1h", {"v:A": a, "v:B": b}, fund), two, Costs({"r": {"v:A": 5.0, "v:B": 5.0}}, 0.0, 1000.0, 99))
    r1 = _check_answer(got, ({"entry_t": "2026-01-01T01:00:00Z", "exit_t": "2026-01-01T03:00:00Z", "net_bps": 387.025},))
    c = frame(t0, "1h", [(200,) * 4, (200, 215, 188, 205), (205,) * 4])
    one = [BarSignal(pd.Timestamp(t0), (("v:C", 1),), stop_px=190.0, target_px=210.0)]
    got, *_ = simulate(BarData("1h", {"v:C": c}), one, Costs({"r": {"v:C": 5.0}}, 10.0, 1001.0, 99))
    r2 = _check_answer(got, ({"exit_reason": "stop", "net_bps": -52.925025 / 1001 * 1e4},))
    return r1 if r1 != "passed" else r2


def setup_known_answer(hyp):
    ka = copy.deepcopy(hyp).known_answer()
    if ka is None:
        return "missing"
    state = copy.deepcopy(hyp).fit(ka.train.between(), copy.deepcopy(ka.params)) if ka.train is not None else ka.state
    costs = Costs({"r": dict.fromkeys(ka.data.bars, ka.taker_bps)}, ka.slippage_bps, 1000.0, ka.max_hold_bars)
    trades, *_ = simulate(ka.data, _call(hyp, ka.data, ka.params, state), costs)
    return _check_answer(trades, ka.trades)


def code_sha(hyp):
    """Hash of the engine file and of the file that defines the setup class; None when the setup has no source file."""
    try:
        return hashlib.sha256(f"{_ENGINE_SHA}|{_file_sha(inspect.getfile(type(hyp)))}".encode()).hexdigest()
    except (OSError, TypeError):
        return None


def gate_record(hyp, data, params, state, base, start, end, seed, n_cuts=GATE_CUTS):
    eng, own = engine_known_answer(), setup_known_answer(hyp)
    return {"code": code_sha(hyp), "engine_known_answer": eng, "setup_known_answer": own,
            "known_answer": "passed" if eng == own == "passed" else (eng if eng != "passed" else own),
            **causality(hyp, data, params, state, base, start, end, seed, n_cuts)}


# -- run (dispatched by lab.run for kind `bars`) -------------------------------------------------------------------------

def _fit_record(state):
    blob = json.dumps(state, sort_keys=True, default=str)
    out = {"sha": hashlib.sha256(blob.encode()).hexdigest()}
    return {**out, "state": json.loads(blob)} if len(blob) <= FIT_JSON_MAX else out


def train_slice(p, start):
    """[from, to) of the data `fit` may see for a block that starts at `start`."""
    to = _utc(start) - p.purge
    return (p.data_from if p.train_days is None else max(p.data_from, to - p.train_days * DAY)), to


def data_span(p, start, end):
    """[from, to) of the data a run (or a range of blocks) reads."""
    return min(train_slice(p, start)[0], _utc(start) - p.lookback - p.step), _utc(end) + p.tail


def run(spec, params, *, window, fold=None, conn=None, hypothesis=None, loader=None, out_dir=None,  # noqa: ARG001
        gate_cuts=GATE_CUTS, **_):
    """One parameter set over one window: {engine, status, metrics, digest, config_hash, output_path} for `lab_runs`.
    `loader`: an object with the `load` / `funding` functions of `lab.data.bars` (default: that module)."""
    if hypothesis is None:
        raise ValueError(f"{spec['id']}: no BarsHypothesis implementation given")
    p = plan(spec)
    start, end = (_utc(x) for x in window)
    cfgs = {k: event.config_from_spec(spec, *k.split(":", 1), params) for k in p.instruments}
    cfg = cfgs[p.instruments[0]]
    costs = Costs({t: {k: event.fee_bps(c.venue, t, c.symbol)[1] for k, c in cfgs.items()} for t in cfg.fee_tiers},
                  p.slippage_bps, cfg.notional_usd, p.hold_bars)
    seed = int(hashlib.sha256(f"{spec['id']}@v{spec['version']}|{json.dumps(params, sort_keys=True)}|{start.isoformat()}"
                              .encode()).hexdigest()[:8], 16)

    full, dropped = load(p, loader or reader(), *data_span(p, start, end), conn=conn)
    pristine = copy.deepcopy(hypothesis)
    tr_from, tr_to = train_slice(p, start)
    train = full.between(tr_from, tr_to)
    state = copy.deepcopy(pristine).fit(train.between(), copy.deepcopy(params))
    view = full.between(start - p.lookback - p.step)
    signals = _call(pristine, view, params, state)
    trades, cnt, pnl, g = simulate(view, signals, costs, start, end)
    detail = [json.loads(x) for x in trades["legs"]] if len(trades) else []
    per_inst = dict.fromkeys(p.instruments, 0)
    for legs in detail:
        for leg in legs:
            per_inst[leg["instrument"]] += 1
    dry = [k for k, q in per_inst.items() if q and p.funding and full.funding[k].empty]
    if dry:
        raise ValueError(f"{dry[0]}: no settled funding in the data; state `engine.funding: none` only for spot")
    ser = series(pnl, g, trades, p, start, end, cfg.deposit_usd)
    gate = gate_record(pristine, view, params, state, signals, start, end, seed, gate_cuts)
    baseline = random_entry(trades, g, costs, start, end, seed)
    trades = trades.drop(columns=["_bar", "_sig"], errors="ignore")

    n = len(trades)

    def col(c):
        return trades[c].to_numpy(dtype=float) if n else np.zeros(0)

    def epoch(c):
        return [int(x) for x in event._ns(trades[c]) // 10**9] if n else []

    in_window = {k: int(((b["open_time"] >= start) & (b["open_time"] < end)).sum()) for k, b in full.bars.items()}
    m = {**cnt, "trades": n, "interval": p.interval, "fee_tiers": list(cfg.fee_tiers), "slippage_bps": p.slippage_bps,
         "notional_usd": cfg.notional_usd, "deposit_usd": cfg.deposit_usd,
         "traded_usd": float(sum(q["qty"] * (q["entry_px"] + q["exit_px"]) for legs in detail for q in legs)),
         "mean_gross_bps": float(col("gross_bps").mean()) if n else None,
         "mean_funding_bps": float(col("funding_bps").mean()) if n else None,
         "exit_reasons": {str(k): int(v) for k, v in trades["exit_reason"].value_counts().items()} if n else {},
         "trades_exit_after_window": int((trades["exit_t"] > end).sum()) if n else 0,
         "study_hit_rate": float(np.mean([bool(pristine.success(r)) for r in trades.to_dict("records")])) if n else None,
         "per_trade_entry": epoch("entry_t"), "per_trade_exit": epoch("exit_t"),
         "series_period": p.period, "per_period_net_bps": [round(float(x), 6) for x in ser],
         **{f"per_trade_{c}": [round(float(x), 6) for x in col(c)] for c in ("mae_bps", "mfe_bps")},
         **{c: distribution(col(c)) for c in ("mae_bps", "mfe_bps")},
         "baseline_random": baseline, "gate": gate, "fit": _fit_record(state),
         "train": {"from": tr_from.isoformat(), "to": tr_to.isoformat(), "bars": sum(len(b) for b in train.bars.values())},
         "instruments": {k: {"trades": per_inst[k], **dropped[k],  # dropped: whole range read; missing: window, dropped included
                             "missing_bars": int((end - start) / p.step) - in_window[k]} for k in p.instruments},
         "data_sha": data_sha(full), "code_sha": code_sha(pristine),
         "sample_trades": [{k: (v.isoformat() if hasattr(v, "isoformat") else v) for k, v in r.items()}
                           for r in trades.head(SAMPLE_TRADES).to_dict("records")]}
    for q, t in enumerate(cfg.fee_tiers):
        net = col("net_bps" if q == 0 else f"net_bps_{t}")
        m[f"mean_net_bps_{t}"] = float(net.mean()) if n else None
        m["per_trade_net_bps" if q == 0 else f"per_trade_net_bps_{t}"] = [round(float(x), 6) for x in net]
    m = event._clean(m)
    conf = {"cfg": [vars(c) for c in cfgs.values()], "plan": vars(p),
            "fees": {c.venue: event.fees_file_hash(c.venue) for c in cfgs.values()},
            "data": m["data_sha"], "code": m["code_sha"] or _ENGINE_SHA}
    dig, out_path = event.digest(trades, m), None
    if out_dir is not None and n:
        Path(out_dir).mkdir(parents=True, exist_ok=True)
        out_path = str(Path(out_dir) / f"{spec['id']}_{dig[:12]}.csv")
        trades.to_csv(out_path, index=False)
    return {"engine": ENGINE, "status": "ok", "metrics": m, "digest": dig,
            "config_hash": hashlib.sha256(json.dumps(conf, sort_keys=True, default=str).encode()).hexdigest(),
            "output_path": out_path}
