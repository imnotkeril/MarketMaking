"""Event engine (F4-04, ADR-P8 kind `event`): a hypothesis + recorded prints and books -> trades -> one `lab_runs` row.

Fill rules (plan F4, "What the 1 s top-20 books rule out"):
- Decision at the first print, in recorded order, that tells the strategy the signal happened: the first print at or after
  the signal time on its clock (`Signal.clock`; "ts" = exchange time, made non-decreasing in recorded order, so the print
  that closes an exchange-time bar). The order arrives `latency` after that print (F4-13b, as the replay's paper venue);
  the fill is stamped at arrival.
- Rule 2, taker: price = the worse of (a) a walk of the last book strictly before arrival and (b) the volume-weighted
  price of the first prints of the taker's side (buy prints for a buy) from arrival on, up to the order size, within
  `taker_print_window_s`: never better than the book at arrival. A stop that gaps is therefore filled where the market
  actually traded, not at the stop.
- Rule 1, passive: a resting limit fills only on prints strictly through it (below a buy limit, above a sell limit), the filled
  size capped by the size of those prints. A touch (print at the limit) never fills. The run reports how many orders a
  touch rule would have filled differently (`touch_rule_changed_share`).
- One position per instrument; a signal while an order rests or a position is open is skipped and counted.
- A trade still open at the end of the data is closed at the last print, `exit_reason = "end"` (marked, not traded): a
  longer tape can change it, every other trade it cannot (the truncation test).

MAE / MFE (`mae_bps`, `mfe_bps`, information only): the worst and the best open P&L from the entry to the exit, side x
(price - entry price) / entry price, over the prints with a position open and the exit fill prices; no fees or funding in it.
The entry price is the average of all entry fills and the prints count from the first fill, so a fill better than the
average is itself an adverse print for the whole trade.
As in `bars`: a print that fills the rest of the target is not credited beyond the target; MAE is never positive (0 when no
price was worse than the entry), MFE is negative for a trade that was never in favour. A partial entry or exit does not weigh
it: it is the price excursion, not dollars.

Costs: maker / taker bps per tier from `config/fees/<venue>.yaml` (the first tier of `fee_tiers` is the verdict tier, the
others are shown beside it); funding from `pf_funding` (settled rate x position value at each funding time held across, long
pays a positive rate). Markouts 5 / 30 / 300 s: signed bps of the book mid at fill + h against the entry price.

Hypothesis interface (Backtester condition pattern): `EventHypothesis.signals(data, params)` returns the trigger series as
`Signal`s, each built from data at or before its `t` only; `success(trade)` labels a filled trade (default: net > 0). The
success set is a subset of the trigger set by construction, and `event_study` checks it.
"""
import hashlib
import json
import math
from dataclasses import asdict, dataclass, field, replace
from pathlib import Path

import numpy as np
import pandas as pd
import yaml

REPO = Path(__file__).resolve().parents[3]
FEES_DIR = REPO / "config" / "fees"
MARKOUTS_S = (5, 30, 300)
ENGINE = "event"
NS = 1_000_000_000


# -- interface -----------------------------------------------------------------------------------------------------------

@dataclass(frozen=True)
class Signal:
    """One trigger. Prices are absolute; `None` = not used. `side` +1 long, -1 short."""
    t: pd.Timestamp
    side: int
    entry: str = "market"  # "market" (taker, rule 2) or "limit" (passive, rule 1)
    limit_px: float | None = None
    stop_px: float | None = None  # taker exit once a print reaches it
    target_px: float | None = None  # passive exit (rule 1)
    time_exit_s: float | None = None  # after the first fill, taker exit
    order_life_s: float | None = None  # unfilled limit is cancelled after this (from the action time)
    qty: float | None = None  # default: notional_usd / reference price
    tag: str = ""
    # no-impulse rule: when the best print within `impulse_s` of the fill is less than `impulse_min` (price units) in the
    # trade's favour from the first print at the fill, the trade is closed taker at the next print (`no_impulse`)
    impulse_s: float | None = None
    impulse_min: float = 0.0
    hole_exit_ms: int | None = None  # the recorded feed is down after the trade's segment until this time (ms): a trade
    # still open then is closed taker at the first print at or after it (`hole`), as a live position would have to sit it out
    clock: str | None = None  # clock of `t`: None = Config.clock, "ts" = exchange time (non-decreasing in recorded order)


@dataclass(frozen=True)
class MarketData:
    """One instrument. `tape`: ts, ts_local, px, qty, side ('buy' / 'sell' = aggressor), in recorded order.
    `books`: ts, ts_local, bid_px, bid_sz, ask_px, ask_sz (lists, best first). `funding`: funding_time, rate (settled)."""
    venue: str
    symbol: str
    tape: pd.DataFrame
    books: pd.DataFrame
    funding: pd.DataFrame = field(default_factory=lambda: pd.DataFrame(columns=["funding_time", "rate"]))

    def until(self, t):
        """Everything known strictly before `t` on both clocks (truncating the future)."""
        t = pd.Timestamp(t)
        tape = self.tape[(self.tape["ts"] < t) & (self.tape["ts_local"] < t)]
        books = self.books[(self.books["ts"] < t) & (self.books["ts_local"] < t)]
        fund = self.funding[self.funding["funding_time"] < t]
        return replace(self, tape=tape.reset_index(drop=True), books=books.reset_index(drop=True),
                       funding=fund.reset_index(drop=True))


class EventHypothesis:
    """Subclass per setup. `signals` must use only data at or before each signal's `t` (F4-10 causality tests)."""

    def signals(self, data: MarketData, params: dict) -> list[Signal]:
        raise NotImplementedError

    def success(self, trade: dict) -> bool:
        return trade["net_bps"] > 0

    def load(self, conn, venue, symbol, start, end):  # noqa: ARG002 - override for LAT-02 data
        return load_pf(conn, venue, symbol, start, end)


@dataclass(frozen=True)
class Config:
    venue: str
    symbol: str
    latency_ms: float = 50.0
    notional_usd: float = 1000.0
    deposit_usd: float = 16_000.0  # hourly returns are in bps of this fixed deposit, whatever the trade size (R-11)
    fee_tiers: tuple = ("retail",)  # first = verdict tier
    clock: str = "ts_local"  # replay runs on ts_local
    max_book_age_s: float = 5.0  # older book at an entry: signal skipped (`stale_book`)
    taker_print_window_s: float = 1.0  # rule 2 prints looked at after the action print


def event_study(trigger, success):
    """Hit rate of a trigger series; `success` must be a subset of `trigger` (same index)."""
    trigger, success = trigger.astype(bool), success.reindex(trigger.index, fill_value=False).astype(bool)
    if (success & ~trigger).any():
        raise ValueError("success outside trigger")
    n = int(trigger.sum())
    return {"triggers": n, "successes": int(success.sum()), "hit_rate": (int(success.sum()) / n) if n else None}


# -- fees and funding ----------------------------------------------------------------------------------------------------

def fee_bps(venue, tier, symbol, *, fees_dir=FEES_DIR):
    """(maker_bps, taker_bps) of one tier, resolving per-group values (`groups:` in the yaml, else `default`)."""
    doc = yaml.safe_load((Path(fees_dir) / f"{venue}.yaml").read_text(encoding="utf-8"))
    row = next((r for r in doc["tiers"] if r["id"] == tier), None)
    if row is None:
        raise KeyError(f"{venue}: no fee tier {tier!r}")
    group = next((g for g, syms in (doc.get("groups") or {}).items() if symbol in syms), "default")

    def one(v):
        if isinstance(v, dict):
            v = v.get(group, v["default"])
        return float(v)

    return one(row["maker_bps"]), one(row["taker_bps"])


def fees_file_hash(venue, *, fees_dir=FEES_DIR):
    return hashlib.sha256((Path(fees_dir) / f"{venue}.yaml").read_bytes()).hexdigest()


def settled_funding(rows):
    """`pf_funding` rows (ts, rate, funding_time) -> one settled rate per funding_time: the last rate seen at or before it."""
    if rows.empty:
        return pd.DataFrame(columns=["funding_time", "rate"])
    r = rows.dropna(subset=["funding_time"])
    r = r[pd.to_datetime(r["ts"], utc=True) <= pd.to_datetime(r["funding_time"], utc=True)]
    r = r.sort_values("ts").groupby("funding_time", sort=True).tail(1)
    out = r[["funding_time", "rate"]].reset_index(drop=True)
    out["funding_time"] = pd.to_datetime(out["funding_time"], utc=True)
    return out


def load_pf(conn, venue, symbol, start, end):
    """`pf_*` data of one instrument for [start, end), books and funding with a margin before `start`."""
    from lab.data import pf  # noqa: PLC0415
    from lab.data.db import frame  # noqa: PLC0415

    s, e = pd.Timestamp(start), pd.Timestamp(end)
    tape = pf.prints(conn, venue, symbol, s, e, clock="ts_local")
    books = pf.books(conn, venue, symbol, s - pd.Timedelta(minutes=1), e + pd.Timedelta(minutes=6), clock="ts_local")
    raw = frame(conn, "SELECT ts, rate, funding_time FROM pf_funding WHERE venue = %s AND symbol = %s"
                      " AND ts >= %s AND ts < %s ORDER BY ts", (venue, symbol, s - pd.Timedelta(hours=9), e))
    return MarketData(venue, symbol, tape, books, settled_funding(raw))


# -- simulation ----------------------------------------------------------------------------------------------------------

class _Tape:
    def __init__(self, data, cfg):
        tape = data.tape.sort_values(cfg.clock, kind="stable").reset_index(drop=True)
        self.t = _ns(tape[cfg.clock])
        self.px = tape["px"].to_numpy(dtype=float)
        self.qty = tape["qty"].to_numpy(dtype=float)
        self.side = np.where(tape["side"].to_numpy() == "buy", 1, -1)
        self.clock = cfg.clock
        self.xmax = np.maximum.accumulate(_ns(tape["ts"])) if len(tape) else np.zeros(0, dtype=np.int64)
        books = data.books.sort_values(cfg.clock, kind="stable").reset_index(drop=True)
        self.books = books
        self.bt = _ns(books[cfg.clock]) if len(books) else np.zeros(0, dtype=np.int64)
        self.n = len(self.t)

    def first_at(self, t_ns):
        """Index of the first print at or after t (n if none)."""
        return int(np.searchsorted(self.t, t_ns, side="left"))

    def decision(self, t_ns, clock):
        """Index of the first print (recorded order) at or after t on `clock` (n if none)."""
        if clock in (None, self.clock):
            return self.first_at(t_ns)
        if clock != "ts":
            raise ValueError(f"unknown signal clock {clock!r}")
        return int(np.searchsorted(self.xmax, t_ns, side="left"))

    def book(self, t_ns, max_age_ns, strict=False):
        """Last book at or before t (strictly before with `strict`: an order arriving at t meets it)."""
        i = int(np.searchsorted(self.bt, t_ns, side="left" if strict else "right")) - 1
        if i < 0 or t_ns - self.bt[i] > max_age_ns:
            return None
        return self.books.iloc[i]

    def mid(self, t_ns, max_age_ns):
        b = self.book(t_ns, max_age_ns)
        if b is None or not len(b["bid_px"]) or not len(b["ask_px"]):
            return math.nan
        return (float(b["bid_px"][0]) + float(b["ask_px"][0])) / 2


def _ns(col):
    s = pd.to_datetime(col, utc=True)
    return s.dt.tz_convert("UTC").dt.tz_localize(None).to_numpy(dtype="datetime64[ns]").astype(np.int64)


def _ts(ns):
    return pd.Timestamp(int(ns), unit="ns", tz="UTC")


def _walk(levels_px, levels_sz, qty):
    """VWAP of taking `qty` through the levels; past the last level the rest is priced at the last level."""
    left, cost = qty, 0.0
    for p, s in zip(levels_px, levels_sz, strict=False):
        take = min(left, float(s))
        cost += take * float(p)
        left -= take
        if left <= 0:
            return cost / qty, True
    if not len(levels_px):
        return math.nan, False
    return (cost + left * float(levels_px[-1])) / qty, False


def _taker(tp, cfg, side, qty, t0):
    """Rule 2 fill of a taker order of `side` arriving at t0 (ns). Returns (price, time_ns, flags)."""
    i0 = tp.first_at(t0)
    flags = []
    b = tp.book(t0, int(cfg.max_book_age_s * NS), strict=True)
    book_px = math.nan
    if b is not None:
        book_px, deep = _walk(b["ask_px"] if side > 0 else b["bid_px"], b["ask_sz"] if side > 0 else b["bid_sz"], qty)
        if not deep:
            flags.append("book_exhausted")
    else:
        flags.append("no_book")
    end = t0 + int(cfg.taker_print_window_s * NS)
    left, cost, i = qty, 0.0, i0
    while i < tp.n and tp.t[i] <= end and left > 0:
        if tp.side[i] == side:
            take = min(left, tp.qty[i])
            cost += take * tp.px[i]
            left -= take
        i += 1
    print_px = cost / (qty - left) if left < qty else math.nan
    if math.isnan(print_px):
        flags.append("no_prints")
    cands = [p for p in (book_px, print_px) if not math.isnan(p)]
    if not cands:
        price = tp.px[min(i0, tp.n - 1)]  # neither book nor same-side print: the print at arrival
        flags.append("print_only")
    else:
        price = max(cands) if side > 0 else min(cands)
    return price, int(t0), flags


def simulate(data: MarketData, signals, cfg: Config, fees: dict | None = None):
    """Run the signals over one instrument. Returns (trades DataFrame, counters dict).

    `fees`: {tier: (maker_bps, taker_bps)}; default read from `config/fees/<venue>.yaml` for `cfg.fee_tiers`.
    """
    fees = fees or {t: fee_bps(cfg.venue, t, cfg.symbol) for t in cfg.fee_tiers}
    tp = _Tape(data, cfg)
    lat = int(cfg.latency_ms * 1e6)
    fund = data.funding
    fund_t = _ns(fund["funding_time"]) if len(fund) else np.zeros(0, dtype=np.int64)
    fund_r = fund["rate"].to_numpy(dtype=float) if len(fund) else np.zeros(0)
    cnt = {"signals": 0, "skipped_busy": 0, "skipped_stale": 0, "skipped_no_print": 0, "unfilled": 0,
           "limit_orders": 0, "touch_rule_changed": 0}
    trades = []
    busy_until = -1
    last_t = None
    for sig in sorted(signals, key=lambda s: pd.Timestamp(s.t)):
        cnt["signals"] += 1
        st = int(pd.Timestamp(sig.t).value)
        if last_t is not None and st < last_t:
            raise ValueError("signals out of order")
        last_t = st
        idx = tp.decision(st, sig.clock)
        if idx >= tp.n:
            cnt["skipped_no_print"] += 1
            continue
        arrive = int(tp.t[idx]) + lat
        if tp.t[idx] < busy_until:
            cnt["skipped_busy"] += 1
            continue
        ia = tp.first_at(arrive)
        if ia >= tp.n:
            cnt["skipped_no_print"] += 1
            continue
        res = _one(tp, cfg, sig, ia, lat, cnt, arrive)
        if res is None:
            continue
        trade, busy_until = res
        if trade is None:
            continue
        _costs(trade, fees, fund_t, fund_r)
        _markouts(trade, tp)
        trades.append(trade)
    df = pd.DataFrame(trades)
    return df, cnt


def _one(tp, cfg, sig, ia, lat, cnt, arrive):
    side = 1 if sig.side > 0 else -1
    ref = tp.px[ia]
    qty = sig.qty or cfg.notional_usd / ref
    fills = []  # entry fills: (time_ns, qty, px, maker)
    exits = []  # exit fills: (time_ns, qty, px, maker)
    flags = []
    i = ia
    if sig.entry == "market":
        if tp.book(arrive, int(cfg.max_book_age_s * NS), strict=True) is None:
            cnt["skipped_stale"] += 1
            return None
        px, t_fill, f = _taker(tp, cfg, side, qty, arrive)
        flags += [f"entry_{x}" for x in f]
        fills.append((t_fill, qty, px, False))
    elif sig.entry == "limit":
        cnt["limit_orders"] += 1
        lim = float(sig.limit_px)
        life_end = arrive + int(sig.order_life_s * NS) if sig.order_life_s else None
        touched = False
        while i < tp.n and (life_end is None or tp.t[i] <= life_end):
            p = tp.px[i]
            if (p - lim) * side < 0:  # strictly through: rule 1
                fills.append((int(tp.t[i]), min(qty, tp.qty[i]), lim, True))
                break
            if (p - lim) * side <= 0:
                touched = True
            i += 1
        if not fills:
            cnt["touch_rule_changed"] += touched
            cnt["unfilled"] += 1
            # the order rested until its life ended (or the data did): later signals were blocked by it
            busy = life_end if life_end is not None else tp.t[-1]
            return None, int(busy) + 1
    else:
        raise ValueError(f"unknown entry {sig.entry!r}")

    first_t = fills[0][0]
    i_fill = i if sig.entry == "limit" else ia
    pos = fills[0][1]
    entry_open = sig.entry == "limit" and pos < qty
    life_end = arrive + int(sig.order_life_s * NS) if (sig.entry == "limit" and sig.order_life_s) else None
    touch_extra = False
    flat = []  # prints that are no part of the excursion: nothing open, or the print that closed what was open
    reason, trig_t = None, None
    j = i_fill
    imp_ref, imp_best, imp_open = float(tp.px[i_fill]), float(tp.px[i_fill]), sig.impulse_s is not None
    while j < tp.n:
        tj, p, q = tp.t[j], tp.px[j], tp.qty[j]
        if entry_open and j > i_fill:
            if life_end is not None and tj > life_end:
                entry_open = False
            else:
                lim = float(sig.limit_px)
                if (p - lim) * side < 0:
                    take = min(qty - pos, q)
                    fills.append((int(tj), take, lim, True))
                    pos += take
                    entry_open = pos < qty
                elif (p - lim) * side == 0:
                    touch_extra = True
        if exits and pos - sum(e[1] for e in exits) <= 1e-12:
            flat.append(j)
        if sig.stop_px is not None and (p - float(sig.stop_px)) * side <= 0:
            reason, trig_t = "stop", tj
            break
        if sig.time_exit_s is not None and tj >= first_t + int(sig.time_exit_s * NS):
            reason, trig_t = "time", tj
            break
        if imp_open:
            if tj <= first_t + int(sig.impulse_s * NS):
                imp_best = max(imp_best, float(p)) if side > 0 else min(imp_best, float(p))
            else:
                imp_open = False
                if (imp_best - imp_ref) * side < sig.impulse_min:
                    reason, trig_t = "no_impulse", tj
                    break
        if sig.hole_exit_ms is not None and tj >= int(sig.hole_exit_ms) * 1_000_000 and tj > first_t:
            reason, trig_t = "hole", tj
            break
        if sig.target_px is not None and j > i_fill and tj >= first_t + lat:
            tgt = float(sig.target_px)
            if (p - tgt) * side > 0:  # strictly through, rule 1
                held = pos - sum(e[1] for e in exits)
                take = min(held, q)
                if take > 0:
                    exits.append((int(tj), take, tgt, True))
                    if held - take <= 1e-12:
                        flat.append(j)
                if held - take <= 1e-12 and not entry_open:
                    reason = "target"
                    break
        j += 1
    held = pos - sum(e[1] for e in exits)
    if reason in ("stop", "time", "hole", "no_impulse") and held > 1e-12:
        ix = tp.first_at(trig_t + lat)
        if ix < tp.n:
            px, tx, f = _taker(tp, cfg, -side, held, trig_t + lat)
            flags += [f"exit_{x}" for x in f]
            exits.append((tx, held, px, False))
        else:
            reason = "end"
    if reason is None or (reason == "end"):
        reason = "end"
        held = pos - sum(e[1] for e in exits)
        if held > 1e-12:
            exits.append((int(tp.t[-1]), held, float(tp.px[-1]), False))
    if sig.entry == "limit" and touch_extra and pos < qty:
        cnt["touch_rule_changed"] += 1
    q_in = sum(f[1] for f in fills)
    entry_px = sum(f[1] * f[2] for f in fills) / q_in
    q_out = sum(e[1] for e in exits)
    exit_px = sum(e[1] * e[2] for e in exits) / q_out
    exit_t = max(e[0] for e in exits)
    # held through: from the first fill to the trigger print, on to the exit fill (latency); to the last print if marked there
    last = tp.n if reason == "end" else max(j + 1, int(np.searchsorted(tp.t, exit_t, side="left")))
    path = np.concatenate((np.delete(tp.px[i_fill:last], [k - i_fill for k in flat]), [e[2] for e in exits]))
    trade = {
        "signal_t": pd.Timestamp(sig.t), "tag": sig.tag, "side": side, "entry_kind": sig.entry,
        "entry_t": _ts(first_t), "entry_px": entry_px, "qty": q_in, "qty_wanted": qty,
        "exit_t": _ts(exit_t), "exit_px": exit_px, "exit_reason": reason,
        "mae_bps": min(0.0, float(np.min(side * (path - entry_px)))) / entry_px * 1e4,
        "mfe_bps": float(np.max(side * (path - entry_px))) / entry_px * 1e4,
        "stop_px": sig.stop_px, "target_px": sig.target_px, "flags": ",".join(flags),
        "_fills": fills, "_exits": exits,
    }
    return trade, exit_t + 1


def _costs(tr, fees, fund_t, fund_r):
    fills, exits = tr.pop("_fills"), tr.pop("_exits")
    side = tr["side"]
    notional = tr["entry_px"] * tr["qty"]
    gross = side * sum(e[1] * (e[2] - tr["entry_px"]) for e in exits)
    # funding: position held across each funding time (after the first fill, at or before the last exit)
    fund = 0.0
    if len(fund_t):
        for ft, rate in zip(fund_t, fund_r, strict=True):
            held = sum(f[1] for f in fills if f[0] < ft) - sum(e[1] for e in exits if e[0] < ft)  # open at the timestamp pays (R-14)
            if held > 1e-12:
                fund += side * rate * held * tr["entry_px"]
    tr["gross_bps"] = gross / notional * 1e4
    tr["funding_bps"] = fund / notional * 1e4
    first = True
    for tier, (mk, tk) in fees.items():
        fee = sum(f[1] * f[2] * (mk if f[3] else tk) for f in fills) / 1e4
        fee += sum(e[1] * e[2] * (mk if e[3] else tk) for e in exits) / 1e4
        net = gross - fee - fund
        sfx = "" if first else f"_{tier}"
        tr[f"fee_bps{sfx}"] = fee / notional * 1e4
        tr[f"net_bps{sfx}"] = net / notional * 1e4
        tr[f"net_usd{sfx}"] = net
        first = False
    tr["maker_entry"] = all(f[3] for f in fills)
    tr["maker_exit_share"] = sum(e[1] for e in exits if e[3]) / sum(e[1] for e in exits)


def _markouts(tr, tp):
    t0 = int(tr["entry_t"].value)
    for h in MARKOUTS_S:
        m = tp.mid(t0 + h * NS, 5 * NS)
        tr[f"markout_{h}s_bps"] = tr["side"] * (m - tr["entry_px"]) / tr["entry_px"] * 1e4 if not math.isnan(m) else math.nan


# -- returns, metrics, digest --------------------------------------------------------------------------------------------

def hourly(trades, start, end, col="net_usd", notional=1.0):
    """Net P&L per UTC hour of exit over [start, end), every hour present (0 when nothing closed), in bps of notional."""
    idx = pd.date_range(pd.Timestamp(start).floor("h"), pd.Timestamp(end), freq="h", inclusive="left", tz="UTC")
    if trades.empty:
        return pd.Series(0.0, index=idx)
    s = trades.groupby(trades["exit_t"].dt.floor("h"))[col].sum() / notional * 1e4
    return s.reindex(idx, fill_value=0.0)


def _excursions(trades):
    """MAE and MFE distributions, the shape `bars` and `lab.eval` use."""
    # imported here: bars imports this module. Do not move `distribution` over here to tidy this up: the gate of the stored
    # bars runs hashes bars.py, and after any edit of it new blocks cannot be pooled with them.
    from lab.engine.bars import distribution  # noqa: PLC0415

    return {c: distribution(trades[c] if len(trades) else []) for c in ("mae_bps", "mfe_bps")}


def metrics(trades, cnt, cfg, start, end, hyp=None):
    m = dict(cnt)
    n = len(trades)
    m["trades"] = n
    m["fee_tiers"] = list(cfg.fee_tiers)
    m["touch_rule_changed_share"] = cnt["touch_rule_changed"] / cnt["limit_orders"] if cnt["limit_orders"] else None
    for i, tier in enumerate(cfg.fee_tiers):
        sfx = "" if i == 0 else f"_{tier}"
        col = f"net_bps{sfx}"
        m[f"mean_net_bps_{tier}"] = float(trades[col].mean()) if n else None
        m[f"sum_net_usd_{tier}"] = float(trades[f"net_usd{sfx}"].sum()) if n else 0.0
    m["mean_gross_bps"] = float(trades["gross_bps"].mean()) if n else None
    m["mean_funding_bps"] = float(trades["funding_bps"].mean()) if n else None
    for h in MARKOUTS_S:
        c = f"markout_{h}s_bps"
        m[f"mean_{c}"] = float(trades[c].mean()) if n and trades[c].notna().any() else None
    m.update(_excursions(trades))
    m["exit_reasons"] = {str(k): int(v) for k, v in trades["exit_reason"].value_counts().items()} if n else {}
    hr = hourly(trades, start, end, notional=cfg.deposit_usd)
    m["hours"] = len(hr)
    m["hourly_mean_bps"] = float(hr.mean()) if len(hr) else None
    m["hourly_std_bps"] = float(hr.std(ddof=1)) if len(hr) > 1 else None
    m["per_trade_net_bps"] = [round(float(x), 6) for x in trades["net_bps"]] if n else []
    m["per_hour_net_bps"] = [round(float(x), 6) for x in hr]
    if n:
        succ = trades.apply(lambda r: bool((hyp or EventHypothesis()).success(r.to_dict())), axis=1)
        trig = pd.Series(True, index=trades.index)
        m.update({f"study_{k}": v for k, v in event_study(trig, succ).items()})
    return _clean(m)


def _clean(v):
    if isinstance(v, dict):
        return {k: _clean(x) for k, x in v.items()}
    if isinstance(v, (list, tuple)):
        return [_clean(x) for x in v]
    if isinstance(v, (np.integer,)):
        return int(v)
    if isinstance(v, (float, np.floating)):
        return None if not math.isfinite(float(v)) else float(v)
    return v


def digest(trades, m):
    """sha256 of the trades (rounded to 1e-9) and metrics: two runs on the same data give the same digest."""
    rows = []
    for r in trades.to_dict("records"):
        rows.append({k: (round(v, 9) if isinstance(v, float) and math.isfinite(v) else
                         (v.isoformat() if hasattr(v, "isoformat") else (None if isinstance(v, float) else v)))
                     for k, v in sorted(r.items())})
    blob = json.dumps({"trades": rows, "metrics": m}, sort_keys=True, default=str, separators=(",", ":"))
    return hashlib.sha256(blob.encode()).hexdigest()


# -- run (dispatched by lab.run for kind `event`) ------------------------------------------------------------------------

def config_from_spec(spec, venue, symbol, params):
    eng = spec.get("engine") or {}
    lat = eng.get("latency_ms", 50)
    lat = lat["value"] if isinstance(lat, dict) else lat
    nu = eng.get("notional_usd", 1000)
    nu = nu["value"] if isinstance(nu, dict) else nu
    dep = eng.get("deposit_usd", Config.deposit_usd)
    dep = dep["value"] if isinstance(dep, dict) else dep
    fees = eng.get("fees") or {}
    tiers = (fees.get("verdict_tier", "retail"), *[t for t in fees.get("beside", []) if t != fees.get("verdict_tier")])
    return Config(venue=venue, symbol=symbol, latency_ms=float(params.get("latency_ms", lat)),
                  notional_usd=float(nu), deposit_usd=float(dep), fee_tiers=tuple(tiers))


def instruments(spec):
    ds = spec["data_spec"]
    venues = ds.get("venues") or [ds["venue"]]
    return [(v, s) for v in venues for s in ds["instruments"]]


def run(spec, params, *, window, conn=None, hypothesis=None, data=None, out_dir=None, **_):
    """Run one parameter set over one window, every instrument of the spec. Returns the run output for `lab_runs`:
    {engine, status, metrics, digest, config_hash, output_path}. `data` = {(venue, symbol): MarketData} skips loading."""
    if hypothesis is None:
        raise ValueError(f"{spec['id']}: no EventHypothesis implementation given")
    start, end = (pd.Timestamp(x) for x in window)
    frames, per, cfgs = [], {}, []
    for venue, symbol in instruments(spec):
        cfg = config_from_spec(spec, venue, symbol, params)
        cfgs.append(cfg)
        md = (data or {}).get((venue, symbol)) or hypothesis.load(conn, venue, symbol, start, end)
        sigs = hypothesis.signals(md, params)
        tr, cnt = simulate(md, sigs, cfg)
        if not tr.empty:
            tr.insert(0, "symbol", symbol)
            tr.insert(0, "venue", venue)
            frames.append(tr)
        per[f"{venue}:{symbol}"] = metrics(tr, cnt, cfg, start, end, hypothesis)
    trades = pd.concat(frames, ignore_index=True) if frames else pd.DataFrame(columns=["venue", "symbol", "net_bps",
                                                                                         "net_usd", "exit_t", "mae_bps",
                                                                                         "mfe_bps"])
    cfg0 = cfgs[0]
    hr = hourly(trades, start, end, notional=cfg0.deposit_usd)
    m = {"instruments": per, "trades": len(trades),
         f"mean_net_bps_{cfg0.fee_tiers[0]}": float(trades["net_bps"].mean()) if len(trades) else None,
         "per_trade_net_bps": [round(float(x), 6) for x in trades["net_bps"]],
         **{f"per_trade_{c}": [round(float(x), 6) for x in trades[c]] for c in ("mae_bps", "mfe_bps")},
         **_excursions(trades),
         "per_hour_net_bps": [round(float(x), 6) for x in hr], "fee_tiers": list(cfg0.fee_tiers),
         "latency_ms": cfg0.latency_ms, "notional_usd": cfg0.notional_usd, "deposit_usd": cfg0.deposit_usd, "clock": cfg0.clock}
    m = _clean(m)
    conf = {"cfg": [asdict(c) for c in cfgs], "fees": {c.venue: fees_file_hash(c.venue) for c in cfgs}}
    out_path = None
    if out_dir is not None and len(trades):
        out_path = str(Path(out_dir) / f"{spec['id']}_{digest(trades, m)[:12]}.csv")
        Path(out_dir).mkdir(parents=True, exist_ok=True)
        trades.to_csv(out_path, index=False)
    return {"engine": ENGINE, "status": "ok", "metrics": m, "digest": digest(trades, m),
            "config_hash": hashlib.sha256(json.dumps(conf, sort_keys=True, default=str).encode()).hexdigest(),
            "output_path": out_path}
