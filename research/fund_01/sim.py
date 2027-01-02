"""FUND-01 hourly event simulation of spot-perp carry (PREREG "Mechanics" and "Rules").

Capital 1 per pair, not compounded. side +1 = long spot / short perp (receives positive funding); side -1 = short spot
(borrowed) / long perp. Decisions on hourly closes T_i. Funding prints with ts in (T_{i-1}, T_i] are booked at bar i to
the position held over that bar (opened at a decision < T_i), so a position closed at T_i receives the T_i print and a
position opened at T_i does not.
"""
from dataclasses import dataclass, field

import numpy as np
import pandas as pd

COMPONENTS = ("funding", "price", "cost", "rebal", "borrow", "liq", "idle")


@dataclass(frozen=True)
class Costs:
    spot_bps: float      # per leg per trade, fee + half-spread
    perp_bps: float
    rebal_spot_bps: float  # rebalances always at base taker cost
    rebal_perp_bps: float


@dataclass(frozen=True)
class Params:
    m: float = 1 / 3            # perp margin fraction of notional
    theta: float = 0.15         # rebalance when perp close moved this much from the reference
    maint: float = 0.01         # maintenance margin, fraction of perp notional
    liq_fee: float = 0.01       # liquidation fee, fraction of perp notional
    idle_apr: float = 0.045     # yield on capital while flat (accounting (b))
    borrow_mult: float = 1.0    # scales the borrow APR series


@dataclass
class PairData:
    """Hourly arrays aligned on bar close times `t` (UTC). fund[i] = sum of prints in (t[i-1], t[i]]."""
    t: pd.DatetimeIndex
    spot: np.ndarray
    perp: np.ndarray
    perp_hi: np.ndarray
    perp_lo: np.ndarray
    fund: np.ndarray
    borrow_apr: np.ndarray
    fund_ts: np.ndarray = field(default=None)   # print times (int64 ns), for signals
    fund_rate: np.ndarray = field(default=None)


def build_pair(spot_k, perp_k, funding, borrow=None, default_borrow=0.10):
    """spot_k / perp_k: candle frames indexed by hourly open time; funding: DataFrame[ts, rate]; borrow: hourly Series."""
    idx = spot_k.index.intersection(perp_k.index).sort_values()
    s, p = spot_k.loc[idx], perp_k.loc[idx]
    t = idx + pd.Timedelta(hours=1)
    ft = funding["ts"].to_numpy(dtype="datetime64[ns]").astype("int64")
    fr = funding["rate"].to_numpy(float)
    order = np.argsort(ft)
    ft, fr = ft[order], fr[order]
    ti = t.to_numpy(dtype="datetime64[ns]").astype("int64")
    cum = np.concatenate([[0.0], np.cumsum(fr)])
    hi = np.searchsorted(ft, ti, side="right")
    lo = np.concatenate([[np.searchsorted(ft, ti[0] - 3_600_000_000_000, side="right")], hi[:-1]])
    fund = cum[hi] - cum[lo]
    if borrow is not None and len(borrow):
        b = borrow.reindex(idx).ffill().fillna(default_borrow).to_numpy(float)
    else:
        b = np.full(len(idx), default_borrow)
    return PairData(t=t, spot=s["close"].to_numpy(float), perp=p["close"].to_numpy(float),
                    perp_hi=p["high"].to_numpy(float), perp_lo=p["low"].to_numpy(float), fund=fund,
                    borrow_apr=b, fund_ts=ft, fund_rate=fr)


def signal_apr(pair, window_days):
    """Trailing funding APR at each close: sum of prints with ts in (t - W, t] / W * 365 (known at t)."""
    ti = pair.t.to_numpy(dtype="datetime64[ns]").astype("int64")
    w = int(window_days * 86_400 * 1e9)
    cum = np.concatenate([[0.0], np.cumsum(pair.fund_rate)])
    hi = np.searchsorted(pair.fund_ts, ti, side="right")
    lo = np.searchsorted(pair.fund_ts, ti - w, side="right")
    return (cum[hi] - cum[lo]) / window_days * 365.0


def desired_always(n):
    d = np.ones(n, dtype=np.int8)
    d[-1] = 0
    return d


def desired_switch(sig, e_in, e_out, reverse=False):
    """Hysteresis state machine on the signal; last bar forced flat. Thresholds as fractions per year."""
    d = np.zeros(len(sig), dtype=np.int8)
    st = 0
    for i, x in enumerate(sig):
        if st == 1 and x < e_out:
            st = 0
        elif st == -1 and x > -e_out:
            st = 0
        if st == 0:
            if x > e_in:
                st = 1
            elif reverse and x < -e_in:
                st = -1
        d[i] = st
    if len(d):
        d[-1] = 0
    return d


def simulate(pair, desired, costs, prm=Params()):
    """Run the carry over the bars of `pair` with target side `desired[i]` decided at close i.

    Returns (hourly components DataFrame indexed by close time, counts dict).
    """
    n = len(pair.t)
    S, F, Fh, Fl, fund, bapr = (pair.spot, pair.perp, pair.perp_hi, pair.perp_lo, pair.fund, pair.borrow_apr)
    dt_h = np.empty(n)
    dt_h[0] = 1.0
    if n > 1:
        dt_h[1:] = np.diff(pair.t.to_numpy(dtype="datetime64[ns]").astype("int64")) / 3.6e12
    N = 1.0 / (1.0 + prm.m)
    out = np.zeros((n, len(COMPONENTS)))
    side, q, ep, fref = 0, 0.0, 0.0, 0.0
    cnt = {"trips": 0, "rebal": 0, "liq": 0, "hours_long": 0.0, "hours_short": 0.0}
    cs, cp = costs.spot_bps / 1e4, costs.perp_bps / 1e4
    for i in range(n):
        row = out[i]
        if side == 0:
            if i > 0:
                row[6] = prm.idle_apr * dt_h[i] / 8760.0
        else:
            if side == 1:
                cnt["hours_long"] += dt_h[i]
            else:
                cnt["hours_short"] += dt_h[i]
            worst = Fh[i] if side == 1 else Fl[i]
            ep_worst = ep - side * q * (worst - F[i - 1])
            if ep_worst < prm.maint * q * worst:
                # perp leg liquidated at the extreme; spot leg closed at the close (taker)
                row[1] += side * q * (S[i] - S[i - 1]) - side * q * (worst - F[i - 1])
                row[5] -= prm.liq_fee * q * worst
                row[2] -= q * S[i] * cs
                if side == -1:
                    row[4] -= q * S[i - 1] * bapr[i] * prm.borrow_mult * dt_h[i] / 8760.0
                cnt["liq"] += 1
                side, q, ep = 0, 0.0, 0.0
                continue
            dp = -side * q * (F[i] - F[i - 1])
            row[1] += side * q * (S[i] - S[i - 1]) + dp
            f = side * fund[i] * q * F[i]
            row[0] += f
            ep += dp + f
            if side == -1:
                row[4] -= q * S[i - 1] * bapr[i] * prm.borrow_mult * dt_h[i] / 8760.0
        want = int(desired[i])
        if want != side:
            if side != 0:
                row[2] -= q * S[i] * cs + q * F[i] * cp
                side, q, ep = 0, 0.0, 0.0
            if want != 0:
                side = want
                q = N / S[i]
                ep = prm.m * N
                fref = F[i]
                row[2] -= q * S[i] * cs + q * F[i] * cp
                cnt["trips"] += 1
        elif side != 0 and abs(F[i] / fref - 1.0) >= prm.theta:
            q2 = N / S[i]
            dq = abs(q - q2)
            row[3] -= dq * S[i] * costs.rebal_spot_bps / 1e4 + dq * F[i] * costs.rebal_perp_bps / 1e4
            q, ep, fref = q2, prm.m * N, F[i]
            cnt["rebal"] += 1
    return pd.DataFrame(out, index=pair.t, columns=list(COMPONENTS)), cnt


def window(pair, start, end):
    """Bars with close time in [start, end) as a new PairData (funding history kept for signals)."""
    k = (pair.t >= start) & (pair.t < end)
    return PairData(t=pair.t[k], spot=pair.spot[k], perp=pair.perp[k], perp_hi=pair.perp_hi[k],
                    perp_lo=pair.perp_lo[k], fund=pair.fund[k], borrow_apr=pair.borrow_apr[k],
                    fund_ts=pair.fund_ts, fund_rate=pair.fund_rate)


def daily(hourly):
    """Hourly components -> daily sums by UTC date of the bar open; adds carry (a) and with_yield (b)."""
    d = hourly.groupby((hourly.index - pd.Timedelta(hours=1)).floor("D")).sum()
    d["carry"] = d[["funding", "price", "cost", "rebal", "borrow", "liq"]].sum(axis=1)
    d["with_yield"] = d["carry"] + d["idle"]
    return d
