"""PM-02 counterfactual replay of the pm_bot paper run: what other settings would have earned on the same recorded
markets, books (10 s top-10 snapshots), prints and reward samples.

Per market and pm_bot run (a restart flattens inventory at the mark, as pm_bot does), events in time order:
- book snapshot: new adjusted mid / touch; quotes are re-placed from it (bid floor((mid - d) / tick) x tick, never at or
  above the best ask; ask mirrored), so a quote can be up to 10 s stale - pm_bot re-quotes on every WS book change
  with 500 ms latency, so the replay sees somewhat MORE adverse fills than pm_bot (calibrated in the report);
- print: a taker SELL below our bid (or BUY above our ask) fills us up to the print size; a print AT our price fills
  only the part beyond the displayed size ahead of us (back of the queue). The quote refills after a fill;
- reward sample (pm_bot's own once-a-minute samples): our Q_min at the logged adjusted mid vs the logged crowd_q
  (central scenario), times the recovered pool rate.
Guards: pm_bot's recorded jump / print-burst pulls are replayed as is (`guards=True`) or ignored; out-of-band mid
(< mid_min or > mid_max) always stops quoting. Inventory rules: `worst` (pm_bot: a side stops when the position's
resolution loss at the current mark would pass `cap_usd`), `shares` (|inventory| <= k x quote size), `cost`
(position cost basis at risk = shares x entry price for long YES, shares x (1 - entry) for long NO <= cap_usd) and an
optional per-market mark-to-market stop (`stop_usd`: quoting stops for the rest of the run after trade P&L < -stop).
"""
import math
from dataclasses import dataclass, replace

import numpy as np
import pandas as pd

from pm_02 import scoring as S

GUARD_REASONS = ("jump", "print_burst")
LATENCY_MS = 500


@dataclass(frozen=True)
class Params:
    offset_c: float = 1.0
    size_mult: float = 1.0
    inv_rule: str = "worst"  # worst | shares | cost
    cap_usd: float = 300.0
    cap_k: float = 4.0  # shares rule: |inv| <= cap_k x quote size
    stop_usd: float = 0.0  # 0 = off
    guards: bool = True
    mid_min: float = 0.10
    mid_max: float = 0.90
    trend_c: float = 0.0  # 0 = off; else one-sided trend guard: stop adding to a position against a mid move > trend_c
    trend_h: float = 6.0  # over this many hours

    def label(self):
        return (f"d={self.offset_c:g} x{self.size_mult:g} {self.inv_rule}"
                + (f" k={self.cap_k:g}" if self.inv_rule == "shares" else f" ${self.cap_usd:g}")
                + (f" stop${self.stop_usd:g}" if self.stop_usd else "") + ("" if self.guards else " noguard")
                + (f" trend{self.trend_c:g}c/{self.trend_h:g}h" if self.trend_c else ""))


def quote_prices(mid, bb, ba, tick, d_c, v_c):
    """(bid, ask) prices or NaN when outside the reward band / book."""
    off = d_c / 100.0
    bid = math.floor((mid - off) / tick + 1e-9) * tick
    bid = min(bid, ba - tick)
    ask = math.ceil((mid + off) / tick - 1e-9) * tick
    ask = max(ask, bb + tick)
    v = v_c / 100.0
    if not (0 < bid < 1) or mid - bid < -1e-12 or mid - bid >= v - 1e-12:
        bid = math.nan
    if not (0 < ask < 1) or ask - mid < -1e-12 or ask - mid >= v - 1e-12:
        ask = math.nan
    return bid, ask


def allowed(side, inv, cost, mid, size, p: Params):
    """May `side` quote `size` given inventory `inv` (YES shares, < 0 = long NO) and cost basis `cost`?"""
    after = inv + size if side == "bid" else inv - size
    if abs(after) <= abs(inv):
        return True  # reducing side always quotes
    if p.inv_rule == "shares":
        return abs(after) <= p.cap_k * size + 1e-9
    if p.inv_rule == "cost":
        px = mid if side == "bid" else 1.0 - mid  # cost of the added shares at the mark
        return cost + size * px <= p.cap_usd + 1e-9
    loss = after * mid if after >= 0 else -after * (1.0 - mid)
    return loss <= p.cap_usd + 1e-9


def apply_fill(inv, cash, cost, side, price, q):
    """New (inventory, cash, cost basis) after a fill of `q` shares at `price` on `side` (bid = buy YES, ask = sell
    YES = buy NO at 1 - price). Cost basis = USD paid for the open position (YES shares x their price, or NO shares x
    their price); a reducing fill releases it pro rata, a flip opens the remainder at this fill's price."""
    signed = q if side == "bid" else -q
    unit = price if side == "bid" else 1.0 - price  # cost of one share of what this fill buys
    if inv == 0 or (inv > 0) == (signed > 0):
        cost += q * unit
    else:
        closed = min(q, abs(inv))
        cost *= 1.0 - closed / abs(inv)
        if q > abs(inv):
            cost = (q - abs(inv)) * unit
    inv += signed
    cash -= signed * price
    if abs(inv) < 1e-9:
        inv, cost = 0.0, 0.0
    return inv, cash, cost


def _book_state(b, min_size):
    bp, bs, ap, az = (S.pad(list(b[c])) for c in ("bid_px", "bid_sz", "ask_px", "ask_sz"))
    ms = np.full(len(b), min_size)
    adj = S.adj_mid(bp, bs, ap, az, ms)
    return adj, bp[:, 0], ap[:, 0], bp, bs, ap, az


def _guard_intervals(quotes):
    """(run_id, condition_id) -> sorted arrays (start_ms, end_ms) of recorded jump / burst pulls."""
    out = {}
    for key, g in quotes.groupby(["run_id", "condition_id"], sort=False):
        g = g.sort_values("ts")
        ts = _ms(g.ts)
        pulled = g.price.isna().to_numpy() & g.reason.isin(GUARD_REASONS).to_numpy()
        placed = g.price.notna().to_numpy()
        iv, start = [], None
        for t, pu, pl in zip(ts, pulled, placed):
            if pu and start is None:
                start = t
            elif pl and start is not None:
                iv.append((start, t))
                start = None
        if start is not None:
            iv.append((start, ts[-1] + 3_600_000))
        if iv:
            a = np.array(iv, dtype=np.int64)
            out[key] = (a[:, 0], a[:, 1])
    return out


def _ms(s):
    s = pd.Series(s)
    unit = {"ns": 1_000_000, "us": 1000, "ms": 1, "s": 0}[s.dt.unit]
    v = s.astype("int64").to_numpy()
    return v * 1000 if unit == 0 else v // unit


def prepare(d, rw):
    """Per (run_id, condition_id) segment: arrays the replay loops over."""
    m = d["markets"].set_index("condition_id")
    book = d["book"].sort_values("ts")
    prints = d["prints"].sort_values("ts")
    guards = _guard_intervals(d["quotes"])
    segs = []
    for (run, cond), r in rw.groupby(["run_id", "condition_id"], sort=False):
        if cond not in m.index:
            continue
        t0, t1 = r.ts.min() - pd.Timedelta("2min"), r.ts.max()
        b = book[(book.condition_id == cond) & (book.ts >= t0) & (book.ts <= t1)]
        if b.empty:
            continue
        mk = m.loc[cond]
        adj, bb, ba, bp, bs, ap, az = _book_state(b, mk.min_size)
        pr = prints[(prints.condition_id == cond) & (prints.ts >= t0) & (prints.ts <= t1)]
        segs.append({
            "run": run, "cond": cond, "tick": float(mk.tick), "v": float(mk.max_spread_c), "min_size": float(mk.min_size),
            "base_size": float(max(mk.min_size, mk.min_order_size)),
            "b_ts": _ms(b.ts), "adj": adj, "bb": bb, "ba": ba, "bp": bp, "bs": bs, "ap": ap, "az": az,
            "p_ts": _ms(pr.ts), "p_px": pr.price.to_numpy(), "p_sz": pr["size"].to_numpy(), "p_buy": (pr.taker == "BUY").to_numpy(),
            "r_ts": _ms(r.ts), "r_mid": r.adj_mid.to_numpy(), "r_crowd": r.crowd_q.to_numpy(), "r_rate": r.rate.to_numpy(),
            "guard": guards.get((run, cond)),
        })
    return segs


def _in_guard(g, t):
    if g is None:
        return False
    i = np.searchsorted(g[0], t, side="right") - 1
    return i >= 0 and t < g[1][i]


def _ahead(levels_px, levels_sz, price):
    hit = np.isclose(levels_px, price, atol=1e-9)
    return float(np.nansum(np.where(hit, levels_sz, 0.0)))


def run_segment(sg, p: Params):
    """Replays one segment; returns (fills list, reward usd, quoting samples, last mid, inventory, cash)."""
    size = round(sg["base_size"] * p.size_mult)
    tick, v = sg["tick"], sg["v"]
    ev = [(t, 0, i) for i, t in enumerate(sg["b_ts"])] + [(t, 1, i) for i, t in enumerate(sg["p_ts"])] \
        + [(t, 2, i) for i, t in enumerate(sg["r_ts"])]
    ev.sort()
    inv = cash = cost = 0.0
    bi = -1
    bid = ask = math.nan
    stopped = False
    fills, usd, quoting = [], 0.0, 0
    mids_hist = []  # (t, mid) for the trend guard
    last_mid = math.nan
    rem = {"bid": float(size), "ask": float(size)}  # remaining size of the resting order
    live_at = {"bid": 0, "ask": 0}  # a new order is live LATENCY_MS after placement

    def can_quote(t):
        if stopped or bi < 0:
            return False
        mid = sg["adj"][bi]
        if not (p.mid_min <= mid <= p.mid_max):
            return False
        return not (p.guards and _in_guard(sg["guard"], t))

    def side_ok(side, t):
        mid = sg["adj"][bi]
        if not allowed(side, inv, cost, mid, size, p):
            return False
        if p.trend_c > 0 and mids_hist:
            # drop history older than trend_h
            lim = t - p.trend_h * 3_600_000
            while mids_hist and mids_hist[0][0] < lim:
                mids_hist.pop(0)
            move = (mid - mids_hist[0][1]) * 100.0 if mids_hist else 0.0
            adds = (side == "bid" and inv >= 0) or (side == "ask" and inv <= 0)
            # rising mid: selling YES (ask) fights the trend; falling mid: buying YES (bid) does
            if adds and ((move > p.trend_c and side == "ask") or (move < -p.trend_c and side == "bid")):
                return False
        return True

    for t, kind, i in ev:
        if kind == 0:
            bi = i
            mid = sg["adj"][i]
            last_mid = mid
            if p.trend_c > 0:
                mids_hist.append((t, mid))
            if math.isfinite(mid) and math.isfinite(sg["bb"][i]) and math.isfinite(sg["ba"][i]):
                nb, na = quote_prices(mid, sg["bb"][i], sg["ba"][i], tick, p.offset_c, v)
            else:
                nb = na = math.nan
            for side, old, new in (("bid", bid, nb), ("ask", ask, na)):
                if not (old == new or (math.isnan(old) and math.isnan(new))):
                    rem[side], live_at[side] = float(size), t + LATENCY_MS  # replaced: back of the queue, latency
            bid, ask = nb, na
            continue
        if not can_quote(t):
            continue
        if kind == 1:
            px, q, buy = sg["p_px"][i], sg["p_sz"][i], sg["p_buy"][i]
            side, our = ("ask", ask) if buy else ("bid", bid)
            if not math.isfinite(our) or t < live_at[side] or not side_ok(side, t):
                continue
            if (buy and px > our + 1e-9) or (not buy and px < our - 1e-9):
                fq, through = min(q, rem[side]), True
            elif abs(px - our) <= 1e-9:
                lv_px, lv_sz = (sg["ap"][bi], sg["az"][bi]) if buy else (sg["bp"][bi], sg["bs"][bi])
                fq, through = min(max(q - _ahead(lv_px, lv_sz, our), 0.0), rem[side]), False
            else:
                continue
            if fq <= 0:
                continue
            mid0 = sg["adj"][bi]
            inv, cash, cost = apply_fill(inv, cash, cost, side, our, fq)
            rem[side] -= fq
            if rem[side] < sg["min_size"] - 1e-9:  # below the rewards min size: pm_bot re-places a full order
                rem[side], live_at[side] = float(size), t + LATENCY_MS
            fills.append((t, sg["cond"], side, our, fq, through, mid0))
            if p.stop_usd > 0 and cash + inv * mid0 < -p.stop_usd:
                stopped = True
        else:
            mid = sg["r_mid"][i]
            if mid <= 0:
                continue
            lb = math.isfinite(bid) and t >= live_at["bid"] and side_ok("bid", t)
            la = math.isfinite(ask) and t >= live_at["ask"] and side_ok("ask", t)
            qb = S.order_score((mid - bid) * 100.0, rem["bid"], v) if lb else 0.0
            qa = S.order_score((ask - mid) * 100.0, rem["ask"], v) if la else 0.0
            ours = float(S.qmin(qb, qa, mid))
            if ours > 0:
                quoting += 1
                usd += sg["r_rate"][i] * float(S.share(ours, sg["r_crowd"][i])) / 1440.0
    return fills, usd, quoting, last_mid, inv, cash


def run(segs, p: Params):
    rows, fills = [], []
    for sg in segs:
        f, usd, quoting, last_mid, inv, cash = run_segment(sg, p)
        trade = cash + inv * (last_mid if math.isfinite(last_mid) else 0.5)
        rows.append({"run": sg["run"], "cond": sg["cond"], "samples": len(sg["r_ts"]), "quoting": quoting, "rewards": usd,
                     "trade": trade, "inv_end": inv, "fills": len(f), "shares": sum(x[4] for x in f)})
        fills += f
    res = pd.DataFrame(rows)
    fl = pd.DataFrame(fills, columns=["t", "condition_id", "side", "price", "size", "through", "mid0"])
    return res, fl


def grid(base=Params(), **axes):
    """All single-axis variations of `base`: grid(offset_c=[...], size_mult=[...])."""
    out = [base]
    for k, vals in axes.items():
        out += [replace(base, **{k: v}) for v in vals if getattr(base, k) != v]
    return out
