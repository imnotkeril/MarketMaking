"""BIG-04 hedge part, off-line: `replay --source md` has no perp rows, so the hedge of mm_pro is replayed here on the spot
fills of a finished run and the recorded perp books (pf_book of binance_usdm, about one row per 3 s).

python hedge_sim.py RUN_DIR PERP_CSV [--band 1000] [--mode taker|maker] [--taker-bps 5] [--maker-bps 2] [--cycle-ms 500]
                    [--latency-ms 80]

Same rule as `MmPro::hedge`: once a cycle, residual = spot net + perp; above `band` USD it is traded back to zero.
taker: at the perp bid / ask of the last book `latency` after the decision, taker fee. maker: assumed filled at the own touch of
that book with the maker fee and no adverse selection = an upper bound, not a result. PERP_CSV: ts_us,bid,ask (gzip ok).
Prints one JSON line: spot net, hedge pnl, fees, hedge notional, and the sd / max drawdown of the minute equity with and without.
"""
import argparse
import bisect
import csv
import gzip
import json
import math
import os
from datetime import datetime, timezone


def ts_us(text):
    return int(datetime.fromisoformat(text.replace("Z", "+00:00")).timestamp() * 1e6)


def read_perp(path):
    opener = gzip.open if path.endswith(".gz") else open
    t, bid, ask = [], [], []
    with opener(path, "rt") as f:
        for row in csv.reader(f):
            t.append(int(row[0]))
            bid.append(float(row[1]))
            ask.append(float(row[2]))
    return t, bid, ask


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("run")
    ap.add_argument("perp")
    ap.add_argument("--band", type=float, default=1000)
    ap.add_argument("--mode", default="taker")
    ap.add_argument("--taker-bps", type=float, default=5)
    ap.add_argument("--maker-bps", type=float, default=2)
    ap.add_argument("--cycle-ms", type=int, default=500)
    ap.add_argument("--latency-ms", type=int, default=80)
    a = ap.parse_args()
    pt, pbid, pask = read_perp(a.perp)

    def book(at):
        i = bisect.bisect_right(pt, at) - 1
        return (pbid[i], pask[i]) if i >= 0 else None

    fills = []
    for r in csv.DictReader(open(os.path.join(a.run, "fills.csv"))):
        sign = 1 if r["side"].lower() == "buy" else -1
        fills.append((ts_us(r["ts"]), sign * float(r["qty"])))
    fills.sort()
    equity = [(ts_us(r["ts"]), float(r["equity"])) for r in csv.DictReader(open(os.path.join(a.run, "equity.csv")))]
    if not equity:
        print(json.dumps({"run": a.run, "error": "no equity rows"}))
        return
    start, end = equity[0][0], equity[-1][0]
    step = a.cycle_ms * 1000
    spot = perp = cash = fees = notional = 0.0
    trades = 0
    fi = 0
    marks = []  # (ts, hedge leg value)
    ei = 0
    t = start
    while t <= end:
        while fi < len(fills) and fills[fi][0] <= t:
            spot += fills[fi][1]
            fi += 1
        b = book(t)
        if b:
            mid = (b[0] + b[1]) / 2
            residual = spot + perp
            if abs(residual) * mid > a.band:
                at = book(t + a.latency_ms * 1000) or b
                qty = -residual
                if a.mode == "taker":
                    price, fee_bps = (at[1] if qty > 0 else at[0]), a.taker_bps
                else:
                    price, fee_bps = (at[0] if qty > 0 else at[1]), a.maker_bps
                cash -= qty * price
                fee = abs(qty) * price * fee_bps / 1e4
                fees += fee
                cash -= fee
                notional += abs(qty) * price
                perp += qty
                trades += 1
            while ei < len(equity) and equity[ei][0] <= t:
                marks.append((equity[ei][1], cash + perp * mid))
                ei += 1
        t += step
    last = book(end)
    leg = cash + perp * ((last[0] + last[1]) / 2) if last else float("nan")

    def risk(series):
        diffs = [b - a_ for a_, b in zip(series, series[1:])]
        sd = math.sqrt(sum(d * d for d in diffs) / len(diffs) - (sum(diffs) / len(diffs)) ** 2) if len(diffs) > 1 else float("nan")
        peak, dd = -1e18, 0.0
        for v in series:
            peak = max(peak, v)
            dd = max(dd, peak - v)
        return sd, dd

    spot_sd, spot_dd = risk([m[0] for m in marks])
    both_sd, both_dd = risk([m[0] + m[1] for m in marks])
    deposit = json.load(open(os.path.join(a.run, "summary.json")))["deposit"]
    spot_net = equity[-1][1] - float(deposit)
    print(json.dumps({
        "run": a.run, "mode": a.mode, "band": a.band, "spot_net": round(spot_net, 2), "hedge_pnl": round(leg, 2),
        "hedge_fees": round(fees, 2), "hedge_notional": round(notional, 0), "hedge_trades": trades, "total": round(spot_net + leg, 2),
        "end_spot_pos": round(spot, 6), "end_perp_pos": round(perp, 6), "sd_1m_spot": round(spot_sd, 3), "sd_1m_hedged": round(both_sd, 3),
        "maxdd_spot": round(spot_dd, 2), "maxdd_hedged": round(both_dd, 2),
    }))


if __name__ == "__main__":
    main()
