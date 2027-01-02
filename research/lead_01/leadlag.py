"""LEAD-01 step 1: lead-lag between Binance USD-M perps, Binance spot and MEXC spot (BTC, ETH), recorded data only.

    python leadlag.py [--clock ex|loc|both] [--only A|B]     -> out/leadlag.json, out/leadlag.md

Three estimators per (leader, follower, window), each per hour so the spread over hours gives an SE:
  * HY: Hayashi-Yoshida correlation of log-price increments with the leader's clock shifted by +lag (asynchronous ticks,
    no interpolation). Peak lag > 0 = the leader leads.
  * CCF: correlation of 10 ms last-tick returns, leader at t vs follower at t + lag.
  * Copy: leader "moves" (|move over the last 100 ms| >= k bps, first tick of a cluster, 1 s cool-down); share of them the
    follower copies (moves >= k/2 bps the same way) within N ms, the share it had already made before (pre), the median
    delay, and the follower move still to come after a reaction latency L (the usable part for a quoting pull/skew).
Both clocks are run: `ex` = venue timestamps, `loc` = host receive time (one host clock; drift ~0.5 ms/min, common to
all streams of a window, so it cancels in a difference of two streams up to the drift over the lag).
Windows are fixed here, before any number was read; the BIG-04 hold-out (2026-12-14 04-16Z) and the MM-X01 hold-out
(2026-12-21 05:15-06:35Z) are left out on purpose.
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path

import numpy as np

from data import STREAMS, iso, load

OUT = Path(__file__).resolve().parent / "out"

WINDOWS_A = [("a1", "2026-12-12T22:00:00Z", "2026-12-13T04:00:00Z"),
             ("a2", "2026-12-13T08:00:00Z", "2026-12-13T14:00:00Z"),
             ("a3", "2026-12-15T00:00:00Z", "2026-12-15T06:00:00Z")]
WINDOWS_B = [("b1", "2026-12-21T00:35:00Z", "2026-12-21T00:58:00Z"),
             ("b2", "2026-12-21T03:35:00Z", "2026-12-21T05:15:00Z"),
             ("b3", "2026-12-22T02:45:00Z", "2026-12-22T05:00:00Z")]
# (group, leader stream, follower stream, symbols, windows)
PAIRS = [
    ("A", "perp_trades", "spot_trades", ("BTC", "ETH"), WINDOWS_A),
    ("A", "perp_bbo", "spot_book", ("BTC", "ETH"), WINDOWS_A),
    ("B", "perp_trades", "mexc_trades", ("BTC", "ETH"), WINDOWS_B),
    ("B", "perp_bbo", "mexc_book", ("BTC", "ETH"), WINDOWS_B),
    ("B", "spot_trades", "mexc_trades", ("ETH",), WINDOWS_B),
    ("B", "spot_trades", "perp_trades", ("ETH",), WINDOWS_B),
]
HY_LAGS = [-2000, -1000, -500, -300, -200, -150, -100, -75, -50, -30, -20, -10, 0, 10, 20, 30, 50, 75, 100, 150, 200,
           300, 500, 1000, 2000]
CCF_STEP = 10
CCF_MAX = 2000
COPY_K = (1.0, 2.0, 3.0)
COPY_W = 100
COPY_N = (10, 25, 50, 100, 150, 250, 500, 1000, 2000)
LATENCIES = (50, 100, 150, 250)
HOUR = 3_600_000


def series(d: dict, clock: str) -> tuple[np.ndarray, np.ndarray]:
    """(t ms, log price) ordered by the chosen clock; same-ms ticks keep the last price."""
    t = d["t_ex"] if clock == "ex" else d["t_loc"]
    if clock == "loc" and d.get("host_ts"):  # spot_book: `ts` is the host arrival, `recv_ts` the 250 ms drain
        t = d["t_ex"]
    o = np.argsort(t, kind="stable")
    t, p = np.floor(t[o]), np.log(d["px"][o])
    last = np.r_[t[1:] != t[:-1], True]
    return t[last], p[last]


def at(t: np.ndarray, p: np.ndarray, q: np.ndarray) -> np.ndarray:
    """Last price at or before each time in q (NaN before the first tick)."""
    i = np.searchsorted(t, q, side="right") - 1
    out = p[np.clip(i, 0, None)]
    return np.where(i >= 0, out, np.nan)


def hy_corr(tx, x, ty, y, lag: float) -> float:
    """Hayashi-Yoshida correlation of X (times shifted by +lag) and Y over their common span."""
    tx = tx + lag
    lo, hi = max(tx[0], ty[0]), min(tx[-1], ty[-1])
    mx = (tx >= lo) & (tx <= hi)
    my = (ty >= lo) & (ty <= hi)
    tx, x, ty, y = tx[mx], x[mx], ty[my], y[my]
    if len(tx) < 3 or len(ty) < 3:
        return np.nan
    a, b, dx = tx[:-1], tx[1:], np.diff(x)
    m = len(ty)
    jmin = np.maximum(np.searchsorted(ty, a, side="right"), 1)
    jmax = np.minimum(np.searchsorted(ty, b, side="left"), m - 1)
    ok = jmax >= jmin
    s = np.zeros_like(dx)
    s[ok] = y[jmax[ok]] - y[jmin[ok] - 1]
    cov = float(np.sum(dx * s))
    return cov / np.sqrt(np.sum(dx**2) * np.sum(np.diff(y) ** 2))


def ccf(tx, x, ty, y, t0, t1) -> np.ndarray:
    """Correlation of 10 ms returns, leader at t vs follower at t + k*10 ms, k = -200..200."""
    g = np.arange(t0, t1, CCF_STEP, dtype=np.float64)
    rx, ry = np.diff(at(tx, x, g)), np.diff(at(ty, y, g))
    ok = np.isfinite(rx) & np.isfinite(ry)
    rx, ry = np.where(ok, rx, 0.0), np.where(ok, ry, 0.0)
    rx, ry = rx - rx.mean(), ry - ry.mean()
    n, kmax = len(rx), CCF_MAX // CCF_STEP
    size = 1 << int(np.ceil(np.log2(2 * n)))
    c = np.fft.irfft(np.conj(np.fft.rfft(rx, size)) * np.fft.rfft(ry, size), size)
    c = np.r_[c[-kmax:], c[: kmax + 1]]  # lags -kmax..kmax: sum rx[t] ry[t+k]
    return c / np.sqrt(np.sum(rx**2) * np.sum(ry**2))


def copy_stats(tl, pl, tf, pf, t0, t1, k_bps: float) -> dict:
    """Leader moves of >= k bps over COPY_W ms and what the follower does around them."""
    i = np.nonzero((tl >= t0 + COPY_W) & (tl < t1 - max(COPY_N)))[0]
    move = (pl[i] - at(tl, pl, tl[i] - COPY_W)) * 1e4
    cand = i[np.abs(move) >= k_bps]
    ev, last = [], -np.inf
    for j in cand:
        if tl[j] >= last + 1000:
            ev.append(j)
            last = tl[j]
    ev = np.array(ev, dtype=int)
    if len(ev) == 0:
        return {"events": 0}
    te = tl[ev]
    d = np.sign((pl[ev] - at(tl, pl, te - COPY_W)))
    base = at(tf, pf, te)
    half = k_bps / 2
    pre = d * (base - at(tf, pf, te - COPY_W)) * 1e4 >= half
    res = {"events": int(len(ev)), "per_hour": len(ev) / ((t1 - t0) / HOUR), "pre": float(np.nanmean(pre))}
    for n in COPY_N:
        r = d * (at(tf, pf, te + n) - base) * 1e4
        res[f"copied_{n}"] = float(np.nanmean(r >= half))
        res[f"move_{n}"] = float(np.nanmean(r))
    # first follower tick that copies (within 2 s)
    delays = []
    for e, dd, b in zip(te, d, base):
        a0, a1 = np.searchsorted(tf, e, "right"), np.searchsorted(tf, e + max(COPY_N), "right")
        hit = np.nonzero(dd * (pf[a0:a1] - b) * 1e4 >= half)[0]
        delays.append(tf[a0 + hit[0]] - e if len(hit) else np.nan)
    delays = np.array(delays)
    res["delay_p50"] = float(np.nanmedian(delays)) if np.isfinite(delays).any() else None
    res["delay_p25"] = float(np.nanpercentile(delays, 25)) if np.isfinite(delays).any() else None
    end = at(tf, pf, te + max(COPY_N))
    for lat in LATENCIES:
        mid = at(tf, pf, te + lat)
        not_yet = (d * (mid - base) * 1e4 < half) & ~pre
        res[f"open_after_{lat}"] = float(np.nanmean(not_yet & (d * (end - base) * 1e4 >= half)))
        res[f"rest_move_{lat}"] = float(np.nanmean(d * (end - mid) * 1e4))
    # placebo: the same follower statistic at random times, random direction
    rng = np.random.default_rng(1)
    tr = rng.uniform(t0 + COPY_W, t1 - max(COPY_N), size=4 * len(ev))
    dr = rng.choice([-1.0, 1.0], size=len(tr))
    br = at(tf, pf, tr)
    for n in (100, 250, 1000):
        res[f"placebo_copied_{n}"] = float(np.nanmean(dr * (at(tf, pf, tr + n) - br) * 1e4 >= half))
    return res


def one_hour(L, F, t0, t1, clock) -> dict:
    tl, pl = series(L, clock)
    tf, pf = series(F, clock)
    sel = lambda t, p: (t[(t >= t0 - 5000) & (t < t1 + 5000)], p[(t >= t0 - 5000) & (t < t1 + 5000)])  # noqa: E731
    tl, pl = sel(tl, pl)
    tf, pf = sel(tf, pf)
    if len(tl) < 100 or len(tf) < 100:
        return {}
    win = lambda t, p: (t[(t >= t0) & (t < t1)], p[(t >= t0) & (t < t1)])  # noqa: E731
    hy = [hy_corr(*win(tl, pl), *win(tf, pf), lag) for lag in HY_LAGS]
    c = ccf(tl, pl, tf, pf, t0, t1)
    lags = np.arange(-CCF_MAX, CCF_MAX + 1, CCF_STEP)
    pos, neg = c[lags > 0], c[lags < 0]
    out = {"n_leader": int(np.sum((tl >= t0) & (tl < t1))), "n_follower": int(np.sum((tf >= t0) & (tf < t1))),
           "hy": hy, "hy_peak": HY_LAGS[int(np.nanargmax(hy))],
           "ccf_peak": int(lags[np.argmax(c)]), "ccf_max": float(c.max()), "ccf0": float(c[lags == 0][0]),
           "ccf_llr": float(np.sum(pos**2) / np.sum(neg**2)),
           "ccf_sel": {int(k): float(c[lags == k][0]) for k in (-500, -200, -100, -50, -20, 0, 20, 50, 100, 200, 500)}}
    out["copy"] = {str(k): copy_stats(tl, pl, tf, pf, t0, t1, k) for k in COPY_K}
    return out


def run(clocks, only=None):
    OUT.mkdir(exist_ok=True)
    res = []
    for group, lead, foll, syms, wins in PAIRS:
        if only and group != only:
            continue
        for sym in syms:
            for label, a, b in wins:
                L, F = load(lead, sym, a, b), load(foll, sym, a, b)
                for d, name in ((L, lead), (F, foll)):
                    d["host_ts"] = not STREAMS[name][6]
                if len(L["px"]) == 0 or len(F["px"]) == 0:
                    print(f"skip {lead}->{foll} {sym} {label}: no rows")
                    continue
                t0 = float(np.floor(max(L["t_ex"].min(), F["t_ex"].min()) / 60000 + 1) * 60000)
                t_end = float(min(L["t_ex"].max(), F["t_ex"].max()))
                hours = []
                while t0 + 600_000 <= t_end:
                    hours.append((t0, min(t0 + HOUR, t_end)))
                    t0 += HOUR
                for clock in clocks:
                    if clock == "ex" and (L["host_ts"] or F["host_ts"]):
                        continue  # no venue clock on one side
                    for h0, h1 in hours:
                        r = one_hour(L, F, h0, h1, clock)
                        if r:
                            res.append({"group": group, "leader": lead, "follower": foll, "sym": sym, "window": label,
                                        "clock": clock, "from": iso(h0), "to": iso(h1), "minutes": (h1 - h0) / 60000,
                                        **r})
                            print(f"{lead}->{foll} {sym} {label} {clock} {iso(h0)} hy_peak {r['hy_peak']} "
                                  f"ccf_peak {r['ccf_peak']} llr {r['ccf_llr']:.2f} "
                                  f"copy2 {r['copy']['2.0'].get('copied_250')}", flush=True)
    (OUT / f"leadlag{'_' + only if only else ''}.json").write_text(json.dumps(res, indent=1))
    return res


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--clock", default="both", choices=["ex", "loc", "both"])
    ap.add_argument("--only", default=None)
    a = ap.parse_args()
    run(["ex", "loc"] if a.clock == "both" else [a.clock], a.only)
