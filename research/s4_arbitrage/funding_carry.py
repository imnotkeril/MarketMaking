#!/usr/bin/env python3
"""S4-A01 (b) spot-perp funding / basis carry from public data (Binance, Bybit, OKX; no keys).

Carry = long spot + short perpetual of the same notional: delta-neutral, earns the funding the
perp shorts receive (pays it when funding is negative). Per venue and coin over the last N days:

* funding history (8 h, or the venue's interval), annualised mean, share of negative prints;
* "always on": funding sum - one round trip of costs;
* "switching": hold while the trailing 3-day mean funding is above `--enter` (annualised), out
  below 0; every entry/exit pays the round trip / 2;
* current basis (perp mark vs spot index) where the venue publishes it.

Costs per round trip (enter + exit, both legs, lowest retail tier, bps of notional):
  taker: spot 7.5 + perp 5.0 per side -> 25;  maker: spot 7.5 + perp 2.0 per side -> 19.
Capital = notional (spot) + notional / 3 (perp margin at 3x) = 1.33 x notional.

usage: python funding_carry.py [--days 90] [--coins BTC,ETH,SOL,DOGE] [--no-publish]
"""
import argparse
import json
import sys
import time
import urllib.request
from pathlib import Path

import pandas as pd

OUT = Path(__file__).parent / "out"
UA = {"User-Agent": "mm-research/1.0"}
COST_RT_BPS = {"taker": 25.0, "maker": 19.0}
CAPITAL_X = 1 + 1 / 3


def get(url):
    req = urllib.request.Request(url, headers=UA)
    with urllib.request.urlopen(req, timeout=20) as r:
        return json.loads(r.read())


def binance(coin, start_ms):
    out, t = [], start_ms
    while True:
        d = get(f"https://fapi.binance.com/fapi/v1/fundingRate?symbol={coin}USDT&startTime={t}&limit=1000")
        out += [(int(x["fundingTime"]), float(x["fundingRate"])) for x in d]
        if len(d) < 1000:
            return out
        t = int(d[-1]["fundingTime"]) + 1


def bybit(coin, start_ms):
    out, end = [], int(time.time() * 1000)
    while end > start_ms:
        d = get(f"https://api.bybit.com/v5/market/funding/history?category=linear&symbol={coin}USDT&endTime={end}&limit=200")
        lst = d.get("result", {}).get("list", [])
        if not lst:
            break
        out += [(int(x["fundingRateTimestamp"]), float(x["fundingRate"])) for x in lst]
        end = min(int(x["fundingRateTimestamp"]) for x in lst) - 1
    return [x for x in out if x[0] >= start_ms]


def okx(coin, start_ms):
    out, after = [], ""
    for _ in range(40):
        d = get(f"https://www.okx.com/api/v5/public/funding-rate-history?instId={coin}-USDT-SWAP&limit=100{after}")
        lst = d.get("data", [])
        if not lst:
            break
        out += [(int(x["fundingTime"]), float(x["realizedRate"] or x["fundingRate"])) for x in lst]
        oldest = min(int(x["fundingTime"]) for x in lst)
        if oldest < start_ms:
            break
        after = f"&after={oldest}"
    return [x for x in out if x[0] >= start_ms]


def basis_binance(coin):
    d = get(f"https://fapi.binance.com/fapi/v1/premiumIndex?symbol={coin}USDT")
    mark, index = float(d["markPrice"]), float(d["indexPrice"])
    return (mark / index - 1) * 1e4


def analyse(series, days, enter_apr):
    s = pd.Series({pd.Timestamp(t, unit="ms", tz="UTC"): r for t, r in series}).sort_index()
    s = s[~s.index.duplicated()]
    if len(s) < 10:
        return None
    per_day = len(s) / days
    apr = s.mean() * per_day * 365 * 100
    res = {"prints": len(s), "interval_h": round(24 / per_day, 1), "funding_apr_pct": apr,
           "neg_share_pct": float((s < 0).mean() * 100), "sum_bps": float(s.sum() * 1e4)}
    for case, rt in COST_RT_BPS.items():
        res[f"always_net_apr_{case}"] = (s.sum() * 1e4 - rt) / days * 365 / 100 / CAPITAL_X
    # switching on the trailing 3-day mean (known before each print)
    trail = s.rolling(int(round(3 * per_day)), min_periods=3).mean().shift(1) * per_day * 365 * 100
    on, pnl, switches = False, 0.0, 0
    for r, tr in zip(s.values, trail.values):
        if not on and tr > enter_apr:
            on, switches = True, switches + 1
        elif on and tr < 0:
            on, switches = False, switches + 1
        if on:
            pnl += r * 1e4
    res["switch_net_apr_maker"] = (pnl - switches * COST_RT_BPS["maker"] / 2) / days * 365 / 100 / CAPITAL_X
    res["switches"] = switches
    return res


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--days", type=int, default=90)
    ap.add_argument("--coins", default="BTC,ETH,SOL,DOGE")
    ap.add_argument("--enter", type=float, default=10.0, help="enter when trailing funding APR above this, %%")
    ap.add_argument("--no-publish", action="store_true")
    a = ap.parse_args()
    OUT.mkdir(exist_ok=True)
    start = int((time.time() - a.days * 86400) * 1000)
    rows = []
    for coin in a.coins.split(","):
        for venue, fn in (("binance", binance), ("bybit", bybit), ("okx", okx)):
            try:
                ser = fn(coin, start)
            except Exception as e:  # noqa: BLE001 - a venue may be unreachable from here
                print(f"{venue} {coin}: {type(e).__name__} {e}", file=sys.stderr)
                continue
            r = analyse(ser, a.days, a.enter)
            if r:
                if venue == "binance":
                    try:
                        r["basis_now_bps"] = basis_binance(coin)
                    except Exception:  # noqa: BLE001
                        pass
                rows.append({"coin": coin, "venue": venue, **r})
    df = pd.DataFrame(rows)
    df.to_csv(OUT / "funding_carry.csv", index=False, float_format="%.4g")
    print(df.to_string(index=False, float_format=lambda x: f"{x:.3g}"))


if __name__ == "__main__":
    main()
