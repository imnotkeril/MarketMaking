"""FUND-01 public market data (no keys, GET only) with a disk cache in `out/cache`.

Endpoints (all public market data):
  Binance funding   https://fapi.binance.com/fapi/v1/fundingRate
  Binance candles   https://api.binance.com/api/v3/klines (spot), https://fapi.binance.com/fapi/v1/klines (USD-M)
  Binance universe  https://fapi.binance.com/fapi/v1/exchangeInfo, https://api.binance.com/api/v3/exchangeInfo
  Bybit funding     https://api.bybit.com/v5/market/funding/history?category=linear
  Bybit candles     https://api.bybit.com/v5/market/kline?category=spot|linear
  OKX funding       https://www.okx.com/api/v5/public/funding-rate-history (last ~3 months only)
  OKX candles       https://www.okx.com/api/v5/market/history-candles
  OKX lending rate  https://www.okx.com/api/v5/finance/savings/lending-rate-history (borrow proxy)

Frames: funding = DataFrame[ts (UTC, floored to the hour), rate]; candles = DataFrame indexed by hourly open time (UTC)
with open/high/low/close/qvol.
"""
import json
import time
import urllib.error
import urllib.request
from pathlib import Path

import pandas as pd

OUT = Path(__file__).parent / "out"
CACHE = OUT / "cache"
UA = {"User-Agent": "mm-research/1.0"}
H = 3_600_000
DATA_END = pd.Timestamp("2026-12-21 23:00", tz="UTC")
_last_call = {"t": 0.0}


def get(url, pause=0.25, tries=8):
    """GET JSON politely (min `pause` s between calls, retries with back-off on 429/5xx/timeouts)."""
    for k in range(tries):
        wait = _last_call["t"] + pause - time.time()
        if wait > 0:
            time.sleep(wait)
        _last_call["t"] = time.time()
        try:
            req = urllib.request.Request(url, headers=UA)
            with urllib.request.urlopen(req, timeout=30) as r:
                return json.loads(r.read())
        except (urllib.error.URLError, TimeoutError, ConnectionError) as e:
            code = getattr(e, "code", None)
            if code is not None and code not in (403, 418, 429) and code < 500:
                raise
            time.sleep(60 * (k + 1) if code in (403, 418, 429) else 2 ** k)
    raise RuntimeError(f"GET failed after {tries} tries: {url.split('?')[0]}")


def _ms(ts):
    return int(pd.Timestamp(ts).timestamp() * 1000)


def _cached(name, fn):
    CACHE.mkdir(parents=True, exist_ok=True)
    path = CACHE / f"{name}.pkl"
    if path.exists():
        return pd.read_pickle(path)
    df = fn()
    df.to_pickle(path)
    return df


def _funding_frame(rows):
    df = pd.DataFrame(rows, columns=["ms", "rate"]).drop_duplicates("ms").sort_values("ms")
    df["ts"] = pd.to_datetime(df["ms"] // H * H, unit="ms", utc=True)
    df = df.drop_duplicates("ts", keep="last")
    return df[df["ts"] <= DATA_END][["ts", "rate"]].reset_index(drop=True)


def _candle_frame(rows):
    df = pd.DataFrame(rows, columns=["ms", "open", "high", "low", "close", "qvol"])
    df = df.astype({"ms": "int64", "open": float, "high": float, "low": float, "close": float, "qvol": float})
    df = df.drop_duplicates("ms").sort_values("ms")
    df.index = pd.to_datetime(df["ms"], unit="ms", utc=True)
    df.index.name = "ts"
    return df[df.index <= DATA_END].drop(columns="ms")


# ---------------------------------------------------------------- funding

def funding(venue, coin, start):
    return _cached(f"fund_{venue}_{coin}_{start:%Y%m%d}", lambda: _funding_frame(_FUND[venue](coin, _ms(start))))


def _fund_binance(coin, start_ms):
    out, t, end = [], start_ms, _ms(DATA_END)
    while t <= end:
        d = get(f"https://fapi.binance.com/fapi/v1/fundingRate?symbol={coin}USDT&startTime={t}&limit=1000", pause=1.0)
        out += [(int(x["fundingTime"]), float(x["fundingRate"])) for x in d]
        if len(d) < 1000:
            break
        t = int(d[-1]["fundingTime"]) + 1
    return out


def _fund_bybit(coin, start_ms):
    out, end = [], _ms(DATA_END) + H
    while end > start_ms:
        d = get(f"https://api.bybit.com/v5/market/funding/history?category=linear&symbol={coin}USDT&endTime={end}&limit=200")
        lst = d.get("result", {}).get("list", [])
        if not lst:
            break
        out += [(int(x["fundingRateTimestamp"]), float(x["fundingRate"])) for x in lst]
        end = min(int(x["fundingRateTimestamp"]) for x in lst) - 1
    return [x for x in out if x[0] >= start_ms]


def _fund_okx(coin, start_ms):
    out, after = [], ""
    for _ in range(200):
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


_FUND = {"binance": _fund_binance, "bybit": _fund_bybit, "okx": _fund_okx}


# ---------------------------------------------------------------- candles

def candles(venue, market, coin, start, interval="1h"):
    """market: spot | perp."""
    key = f"k_{venue}_{market}_{coin}_{interval}_{start:%Y%m%d}"
    return _cached(key, lambda: _candle_frame(_KL[venue](market, coin, _ms(start), interval)))


def _kl_binance(market, coin, start_ms, interval):
    base, lim = (("https://api.binance.com/api/v3/klines", 1000) if market == "spot"
                 else ("https://fapi.binance.com/fapi/v1/klines", 1500))
    out, t, end = [], start_ms, _ms(DATA_END)
    while t <= end:
        d = get(f"{base}?symbol={coin}USDT&interval={interval}&startTime={t}&limit={lim}", pause=0.3)
        out += [(int(x[0]), x[1], x[2], x[3], x[4], x[7]) for x in d]
        if len(d) < lim:
            break
        t = int(d[-1][0]) + 1
    return out


def _kl_bybit(market, coin, start_ms, interval):
    cat = "spot" if market == "spot" else "linear"
    iv = {"1h": "60", "1d": "D"}[interval]
    step = {"1h": H, "1d": 24 * H}[interval]
    out, t, end = [], start_ms, _ms(DATA_END)
    while t <= end:
        e = t + 999 * step
        url = f"https://api.bybit.com/v5/market/kline?category={cat}&symbol={coin}USDT&interval={iv}&start={t}&end={e}&limit=1000"
        lst = []
        # an empty chunk after the listing start is a transient API miss (seen as exact 1000-bar holes): retry
        for k in range(4 if out else 1):
            d = get(url)
            lst = d.get("result", {}).get("list", []) if d.get("retCode") == 0 else []
            if lst:
                break
            time.sleep(2 ** k)
        if out and not lst:
            raise RuntimeError(f"bybit {cat} {coin}: empty chunk inside history at {t}")
        out += [(int(x[0]), x[1], x[2], x[3], x[4], x[6]) for x in lst]
        t = e + step
    return out


def _kl_okx(market, coin, start_ms, interval):
    inst = f"{coin}-USDT" if market == "spot" else f"{coin}-USDT-SWAP"
    bar = {"1h": "1H", "1d": "1Dutc"}[interval]
    out, after = [], f"&after={_ms(DATA_END) + H}"
    for _ in range(5000):
        d = get(f"https://www.okx.com/api/v5/market/history-candles?instId={inst}&bar={bar}&limit=100{after}", pause=0.12)
        lst = d.get("data", [])
        if not lst:
            break
        # spot volCcyQuote = x[7]; swap volCcyQuote = x[7] too (quote currency volume)
        out += [(int(x[0]), x[1], x[2], x[3], x[4], x[7]) for x in lst if x[8] == "1"]
        oldest = min(int(x[0]) for x in lst)
        if oldest <= start_ms:
            break
        after = f"&after={oldest}"
    return [x for x in out if x[0] >= start_ms]


_KL = {"binance": _kl_binance, "bybit": _kl_bybit, "okx": _kl_okx}


# ---------------------------------------------------------------- universe, borrow

def binance_universe():
    def build():
        perp = get("https://fapi.binance.com/fapi/v1/exchangeInfo")["symbols"]
        spot = get("https://api.binance.com/api/v3/exchangeInfo?permissions=SPOT")["symbols"]
        spot_ok = {s["baseAsset"] for s in spot if s["quoteAsset"] == "USDT" and s["status"] == "TRADING"}
        rows = [{"coin": s["baseAsset"], "onboard": pd.to_datetime(s["onboardDate"], unit="ms", utc=True),
                 "spot": s["baseAsset"] in spot_ok}
                for s in perp if s["contractType"] == "PERPETUAL" and s["quoteAsset"] == "USDT"
                and s["status"] == "TRADING" and s["symbol"] == f"{s['baseAsset']}USDT"]
        return pd.DataFrame(rows)
    return _cached("universe_binance", build)


def okx_lending(coin, start):
    """Hourly OKX market lending rate (`rate`, annual fraction) from `start`; empty frame if the coin is not served."""
    def build():
        out, after = [], ""
        start_ms = _ms(start)
        for _ in range(3000):
            d = get(f"https://www.okx.com/api/v5/finance/savings/lending-rate-history?ccy={coin}&limit=100{after}", pause=0.2)
            lst = d.get("data", [])
            if not lst:
                break
            out += [(int(x["ts"]), float(x["rate"])) for x in lst]
            oldest = min(int(x["ts"]) for x in lst)
            if oldest <= start_ms:
                break
            after = f"&after={oldest}"
        df = pd.DataFrame(out, columns=["ms", "rate"]).drop_duplicates("ms").sort_values("ms")
        df.index = pd.to_datetime(df["ms"] // H * H, unit="ms", utc=True)
        return df["rate"][~df.index.duplicated(keep="last")]
    return _cached(f"lend_okx_{coin}_{start:%Y%m%d}", build)
