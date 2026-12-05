#!/usr/bin/env python3
"""S4-D01 (a) Uniswap v3 LP simulator: fees vs LVR on a real pool's public history (no keys, no wallet).

Data (public, read-only):
* pool hourly OHLCV + USD volume from GeckoTerminal (default: WETH/USDC 0.05 % on Ethereum);
* current in-range pool liquidity `liquidity()` via one eth_call on a public RPC (assumed constant);
* Binance ETHUSDC 1-minute closes as the reference ("CEX") price the arbitrageurs move the pool to.

Model: arbitrageurs keep the pool at the CEX price every minute. A position of liquidity L over
[pa, pb] holds x = L(1/sqrt(S) - 1/sqrt(pb)) ETH and y = L(sqrt(S) - sqrt(pa)) USDC (clamped at the
edges); value V(S) = x S + y. Per minute:
  fees = (hour volume * minute share of the CEX volume) * fee tier * L / (L_pool + L), if pa < S < pb
  LVR  = -(V(S1) - V(S0) - x(S0) (S1 - S0))   (Milionis et al. 2022: loss vs the rebalancing portfolio)
So a delta-hedged LP earns fees - LVR; an unhedged LP earns that plus the hedge P&L (= HODL-like delta).
Modes: static (set once at the start) and recenter (re-centre the range when the price leaves it,
paying the pool fee on the swapped amount + gas).

Sanity: a full-range position's LVR rate is sigma^2 / 8 of its value per unit time.

usage: python uni_v3_lp.py [--hours 1000] [--widths 0.5,1,2,5,10,25,full] [--capital 10000] [--gas-usd 5]
"""
import argparse
import json
import math
import time
import urllib.request
from pathlib import Path

import numpy as np
import pandas as pd

OUT = Path(__file__).parent / "out"
UA = {"User-Agent": "mm-research/1.0", "Accept": "application/json"}
POOL = "0x88e6a0c2ddd26feeb64f039a2c41296fcb3f5640"  # Uniswap v3 WETH/USDC 0.05 % (token0 USDC 6 dp, token1 WETH 18 dp)
RPC = "https://ethereum-rpc.publicnode.com"
FEE = 0.0005
MIN_PER_YEAR = 525_600


def get(url, data=None):
    req = urllib.request.Request(url, data=data, headers={**UA, **({"Content-Type": "application/json"} if data else {})})
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.loads(r.read())


def pool_hours(hours):
    out, before = [], int(time.time())
    while len(out) < hours:
        n = min(1000, hours - len(out))
        d = get(f"https://api.geckoterminal.com/api/v2/networks/eth/pools/{POOL}/ohlcv/hour?limit={n}&before_timestamp={before}&currency=usd")
        lst = d["data"]["attributes"]["ohlcv_list"]
        if not lst:
            break
        out += lst
        before = min(r[0] for r in lst)
        time.sleep(2.5)  # public API: ~30 calls / min
    df = pd.DataFrame(out, columns=["t", "o", "h", "l", "c", "vol_usd"]).drop_duplicates("t").sort_values("t")
    df["hour"] = pd.to_datetime(df.t, unit="s", utc=True)
    return df.set_index("hour")


def pool_liquidity():
    """In-range liquidity in human units sqrt(USDC * ETH) = raw / 1e12."""
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "eth_call",
                       "params": [{"to": POOL, "data": "0x1a686502"}, "latest"]}).encode()
    return int(get(RPC, body)["result"], 16) / 1e12


def cex_minutes(t0_ms, t1_ms):
    out, t = [], t0_ms
    while t < t1_ms:
        d = get(f"https://data-api.binance.vision/api/v3/klines?symbol=ETHUSDC&interval=1m&startTime={t}&endTime={t1_ms}&limit=1000")
        if not d:
            break
        out += [(int(k[0]), float(k[4]), float(k[7])) for k in d]
        t = int(d[-1][0]) + 60_000
    df = pd.DataFrame(out, columns=["t", "px", "qvol"]).drop_duplicates("t")
    df["ts"] = pd.to_datetime(df.t, unit="ms", utc=True)
    return df.set_index("ts")


def amounts(L, s, sa, sb):
    """ETH and USDC held by liquidity L at sqrt price s in [sa, sb] (sb = inf for full range)."""
    s = min(max(s, sa), sb)
    x = L * (1 / s - (0 if math.isinf(sb) else 1 / sb))
    y = L * (s - sa)
    return x, y


def liq_for(capital, S, width):
    """Range [S/(1+w), S(1+w)] (or full range) holding `capital` at price S -> (L, sa, sb)."""
    if width == "full":
        sa, sb = 0.0, math.inf
    else:
        w = float(width) / 100
        sa, sb = math.sqrt(S / (1 + w)), math.sqrt(S * (1 + w))
    x1, y1 = amounts(1.0, math.sqrt(S), sa, sb)
    return capital / (x1 * S + y1), sa, sb


def simulate(px, vol, L_pool, width, capital, gas, recenter):
    S0 = px[0]
    L, sa, sb = liq_for(capital, S0, width)
    x0, y0 = amounts(L, math.sqrt(S0), sa, sb)
    fees = lvr = costs = hedge = 0.0
    inr = recenters = 0
    for i in range(len(px) - 1):
        S, S1 = px[i], px[i + 1]
        s = math.sqrt(S)
        x, y = amounts(L, s, sa, sb)
        if sa < s < sb:
            inr += 1
            fees += vol[i] * FEE * L / (L_pool + L)
        x1, y1 = amounts(L, math.sqrt(S1), sa, sb)
        dv = (x1 * S1 + y1) - (x * S + y)
        lvr += -(dv - x * (S1 - S))
        hedge += x * (S1 - S)
        if recenter and width != "full" and not (sa < math.sqrt(S1) < sb):
            value = x1 * S1 + y1 + 0.0
            L, sa, sb = liq_for(value, S1, width)
            xn, _ = amounts(L, math.sqrt(S1), sa, sb)
            costs += abs(xn - x1) * S1 * FEE + gas
            recenters += 1
    n = len(px) - 1
    years = n / MIN_PER_YEAR
    lp_end = None
    xe, ye = amounts(L, math.sqrt(px[-1]), sa, sb)
    lp_end = xe * px[-1] + ye
    hodl_end = x0 * px[-1] + y0  # the initial token mix, never rebalanced
    apr = lambda v: v / capital / years * 100  # noqa: E731
    return {
        "width_pct": width, "mode": "recenter" if recenter else "static", "days": round(n / 1440, 1),
        "in_range_pct": round(inr / n * 100, 1), "recenters": recenters,
        "fees_apr": apr(fees), "lvr_apr": apr(lvr), "costs_apr": apr(costs),
        "hedged_net_apr": apr(fees - lvr - costs),
        "unhedged_vs_usd_pct": (lp_end + fees - costs - capital) / capital * 100,
        "unhedged_vs_hodl_pct": (lp_end + fees - costs - hodl_end) / capital * 100,
        "fee_share_pct": L / (L_pool + L) * 100 if L_pool else math.nan,
        "fees_usd": round(fees, 2), "lvr_usd": round(lvr, 2), "costs_usd": round(costs, 2),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--hours", type=int, default=1000)
    ap.add_argument("--widths", default="0.5,1,2,5,10,25,full", help="half-width in %% of price, or full")
    ap.add_argument("--capital", type=float, default=10_000)
    ap.add_argument("--gas-usd", type=float, default=5.0, help="per recenter (burn + swap + mint)")
    a = ap.parse_args()
    OUT.mkdir(exist_ok=True)
    hours = pool_hours(a.hours)
    L_pool = pool_liquidity()
    t0, t1 = int(hours.t.iloc[0]) * 1000, (int(hours.t.iloc[-1]) + 3600) * 1000
    cex = cex_minutes(t0, t1)
    cex["hour"] = cex.index.floor("h")
    cex["share"] = cex.qvol / cex.groupby("hour").qvol.transform("sum")
    cex = cex.join(hours[["vol_usd"]], on="hour")
    cex["vol"] = (cex.vol_usd * cex.share).fillna(0)
    px, vol = cex.px.to_numpy(), cex.vol.to_numpy()

    r = np.diff(np.log(px))
    sigma = r.std() * math.sqrt(MIN_PER_YEAR)
    tvl_now = 2 * L_pool * math.sqrt(px[-1])  # virtual in-range depth, not TVL
    vol_day = hours.vol_usd.sum() / (len(hours) / 24)
    meta = {"pool": "Uniswap v3 WETH/USDC 0.05 % (Ethereum)", "from": str(cex.index[0]), "to": str(cex.index[-1]),
            "minutes": len(px), "sigma_annual_pct": round(sigma * 100, 1),
            "full_range_lvr_theory_apr": round(sigma ** 2 / 8 * 100, 2),
            "pool_volume_usd_per_day": round(vol_day), "pool_L_human": round(L_pool),
            "virtual_inrange_depth_usd": round(tvl_now), "price_first": px[0], "price_last": px[-1]}
    print(json.dumps(meta, indent=1))
    rows = []
    for w in a.widths.split(","):
        for rec in (False, True):
            if w == "full" and rec:
                continue
            rows.append(simulate(px, vol, L_pool, w, a.capital, a.gas_usd, rec))
    df = pd.DataFrame(rows)
    df["fees_over_lvr"] = df.fees_apr / df.lvr_apr
    print(df.to_string(index=False, float_format=lambda v: f"{v:.3g}"))
    df.to_csv(OUT / "uni_v3_lp.csv", index=False, float_format="%.5g")

    # per month, full range: fees / LVR does not depend on the width while in range, so this is the
    # pool's "LP economics" ratio; it is also the multiple of today's liquidity at which fees would equal LVR
    month = cex.index.strftime("%Y-%m").to_numpy()
    mrows = []
    for m in sorted(set(month)):
        idx = np.where(month == m)[0]
        if len(idx) < 1440 * 7:
            continue
        r = simulate(px[idx], vol[idx], L_pool, "full", a.capital, a.gas_usd, False)
        mrows.append({"month": m, "days": r["days"], "pool_vol_usd_day": round(vol[idx].sum() / r["days"]),
                      "sigma_pct": round(np.diff(np.log(px[idx])).std() * math.sqrt(MIN_PER_YEAR) * 100, 1),
                      "fees_apr": r["fees_apr"], "lvr_apr": r["lvr_apr"], "fees_over_lvr": r["fees_apr"] / r["lvr_apr"]})
    mdf = pd.DataFrame(mrows)
    print(mdf.to_string(index=False, float_format=lambda v: f"{v:.3g}"))
    mdf.to_csv(OUT / "uni_v3_monthly.csv", index=False, float_format="%.5g")
    (OUT / "uni_v3_meta.json").write_text(json.dumps(meta, indent=1, default=str))


if __name__ == "__main__":
    main()
