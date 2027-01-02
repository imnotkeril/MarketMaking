"""PM-02 inventory / stop / trend rules evaluated by CENSORING pm_bot's own fills (exact for rules stricter than
pm_bot's, up to queue-position effects): walk each (run, market) in time order, drop every fill on a side the rule
would not have quoted, and cut the reward of a reward sample whose side the rule blocks (one side blocked -> our
Q_min / c in the [0.10, 0.90] band, else 0; both blocked or stopped -> 0). Kept fills are marked at the run's last
mid, as pm_bot marks them (a restart flattens inventory at the mark).

This avoids the replay's fill model (replay.py: 10 s book snapshots, fills not reproducible one by one) for exactly the
question where fills matter most: how much inventory a rule lets the maker pile up into a trend.
"""
from dataclasses import dataclass

import numpy as np
import pandas as pd

from pm_02 import scoring as S
from pm_02.replay import apply_fill


@dataclass(frozen=True)
class Rule:
    inv_rule: str = "worst"  # worst (pm_bot) | shares | cost
    cap_usd: float = 300.0  # worst: resolution loss at the mark; cost: cost basis of the open position
    cap_k: float = 4.0  # shares: |inventory| <= cap_k x quote size
    stop_usd: float = 0.0  # per (run, market) mark-to-market stop, 0 = off
    trend_c: float = 0.0  # stop ADDING against a mid move > trend_c cents over trend_h hours, 0 = off
    trend_h: float = 6.0

    def label(self):
        cap = f"k={self.cap_k:g}" if self.inv_rule == "shares" else f"${self.cap_usd:g}"
        s = f"{self.inv_rule} {cap}"
        if self.stop_usd:
            s += f", stop ${self.stop_usd:g}"
        if self.trend_c:
            s += f", trend {self.trend_c:g} c/{self.trend_h:g} h"
        return s


def side_allowed(side, inv, cost, mid, size, rule: Rule, move_c=0.0):
    """Would `rule` quote `side` (bid = buy YES) with inventory `inv`, cost basis `cost`, mark `mid`, quote `size`
    and a mid move of `move_c` cents over the trend window?

    The `cost` rule is the one the report was made with. pm_bot has changed since (860fcf1): a quote larger than the open
    position it closes pays there only for the shares past flat, here for the whole quote, so this one blocks it earlier."""
    after = inv + size if side == "bid" else inv - size
    if abs(after) <= abs(inv) + 1e-9:
        return True  # the reducing side always quotes
    if rule.trend_c > 0 and ((side == "bid" and move_c < -rule.trend_c) or (side == "ask" and move_c > rule.trend_c)):
        return False  # adding against the trend: buying into a fall, selling into a rise
    if rule.inv_rule == "shares":
        return abs(after) <= rule.cap_k * size + 1e-9
    if rule.inv_rule == "cost":
        unit = mid if side == "bid" else 1.0 - mid
        return cost + size * unit <= rule.cap_usd + 1e-9
    loss = after * mid if after >= 0 else -after * (1.0 - mid)
    return loss <= rule.cap_usd + 1e-9


def _ns(ts):
    """Timestamps -> int64 nanoseconds whatever the datetime unit of the column."""
    return pd.Series(ts).astype("datetime64[ns, UTC]").astype("int64").to_numpy()


def _asof(times_ns, mids_t, mids_v):
    i = np.searchsorted(mids_t, times_ns, side="right") - 1
    return np.where(i >= 0, mids_v[np.maximum(i, 0)], np.nan)


def evaluate(d, rw, fills, rule: Rule, mids=None, quote_size=None):
    """Per (run, market): kept fills, trade P&L, rewards under `rule`; plus the kept fills and per-day sums."""
    from pm_02.analysis import book_mid
    mids = book_mid(d) if mids is None else mids
    m = d["markets"].set_index("condition_id")
    qsize = quote_size if quote_size is not None else np.maximum(m.min_size, m.min_order_size).round()
    end_mid = d["pnl"].sort_values("ts").groupby(["run_id", "condition_id"]).mid.last()
    mid_by = {c: (_ns(g.ts), g.mid.to_numpy()) for c, g in mids.groupby("condition_id")}
    f_by = {k: g for k, g in fills.sort_values("ts").groupby(["run_id", "condition_id"])}
    rows, kept, rew_rows = [], [], []
    for (run, cond), r in rw.groupby(["run_id", "condition_id"], sort=False):
        size = float(qsize.get(cond, 100.0))
        f = f_by.get((run, cond))
        mt, mv = mid_by.get(cond, (np.array([], dtype=np.int64), np.array([])))
        r_t = _ns(r.ts)
        r_usd, r_q, r_mid = r.usd.to_numpy(), r.our_q.to_numpy(), r.adj_mid.to_numpy()
        r_crowd, r_rate = r.crowd_q.to_numpy(), r.rate.to_numpy()
        ev = [(t, 1, i) for i, t in enumerate(r_t)]
        if f is not None:
            f_t = _ns(f.ts)
            f_side, f_px, f_sz = f.side.to_numpy(), f.price.to_numpy(), f["size"].to_numpy()
            f_mid = f.mid.to_numpy(dtype=float)
            ev += [(t, 0, i) for i, t in enumerate(f_t)]
        ev.sort()  # fills (0) before a reward sample (1) at the same instant
        all_t = np.array([e[0] for e in ev], dtype=np.int64)
        now_mid = _asof(all_t, mt, mv) if len(mt) else np.full(len(all_t), np.nan)
        then_mid = _asof(all_t - int(rule.trend_h * 3.6e12), mt, mv) if (rule.trend_c and len(mt)) else None
        inv = cash = cost = 0.0
        stopped = False
        usd = usd_base = 0.0
        nk = 0
        for j, (t, kind, i) in enumerate(ev):
            mid = now_mid[j]
            if not np.isfinite(mid):
                mid = f_mid[i] if kind == 0 and np.isfinite(f_mid[i]) else (r_mid[i] if kind == 1 and r_mid[i] > 0 else 0.5)
            move = (mid - then_mid[j]) * 100.0 if then_mid is not None and np.isfinite(then_mid[j]) else 0.0
            if kind == 0:
                if stopped or not side_allowed(f_side[i], inv, cost, mid, size, rule, move):
                    continue
                inv, cash, cost = apply_fill(inv, cash, cost, f_side[i], f_px[i], f_sz[i])
                nk += 1
                kept.append((t, cond, run, f_side[i], f_px[i], f_sz[i]))
                if rule.stop_usd > 0 and cash + inv * mid < -rule.stop_usd:
                    stopped = True
            else:
                usd_base += r_usd[i]
                u = 0.0
                if not stopped and r_q[i] > 0:
                    ob = side_allowed("bid", inv, cost, mid, size, rule, move)
                    oa = side_allowed("ask", inv, cost, mid, size, rule, move)
                    if ob and oa:
                        u = r_usd[i]
                    elif (ob or oa) and S.in_band(r_mid[i]):
                        u = r_rate[i] * float(S.share(r_q[i] / S.C, r_crowd[i])) / 1440.0
                usd += u
                rew_rows.append((t, run, cond, u, r_usd[i], cash + inv * mid, inv * mid if inv >= 0 else -inv * (1 - mid)))
        last = end_mid.get((run, cond), np.nan)
        last = last if np.isfinite(last) else (now_mid[-1] if len(now_mid) and np.isfinite(now_mid[-1]) else 0.5)
        rows.append({"run": run, "cond": cond, "fills": 0 if f is None else len(f), "kept": nk,
                     "trade": cash + inv * last, "rewards": usd, "rewards_base": usd_base, "stopped": stopped})
    res = pd.DataFrame(rows)
    kf = pd.DataFrame(kept, columns=["t", "condition_id", "run_id", "side", "price", "size"])
    rew = pd.DataFrame(rew_rows, columns=["t", "run_id", "condition_id", "usd", "usd_base", "mtm", "worst"])
    rew["ts"] = pd.to_datetime(rew.t, unit="ns", utc=True)
    rew = rew.sort_values("t").reset_index(drop=True)
    rew["dmtm"] = rew.groupby(["run_id", "condition_id"]).mtm.diff().fillna(rew.mtm)
    return res, kf, rew


def daily(rew):
    """Per UTC day: rewards and the change of the marked trade P&L (per run and market, from 0 at the run start)."""
    day = rew.ts.dt.floor("D")
    return pd.DataFrame({"rewards": rew.usd.groupby(day).sum(), "trade": rew.dmtm.groupby(day).sum()})
