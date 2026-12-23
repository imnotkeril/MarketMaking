"""DCA-01 data: the coin choice (volume and listing dates only) and the daily bars from the lab store.

  python -m dca_01.data coins    # public REST, no keys: the rule of PREREG "Coins" -> coins.csv; reads no price
"""
import csv
import json
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import numpy as np
import pandas as pd

from dca_01.engine import Market
from lab.data import bars

HERE = Path(__file__).resolve().parent
COINS_CSV = HERE / "coins.csv"
VENUE = "binance_spot"
START, END = pd.Timestamp("2017-08-01", tz="UTC"), pd.Timestamp("2026-12-01", tz="UTC")  # END exclusive
LISTED_BY = pd.Timestamp("2018-06-01", tz="UTC")
RANK = (pd.Timestamp("2018-06-01", tz="UTC"), pd.Timestamp("2018-07-01", tz="UTC"))
TOP = 12
MAX_HOLE = 3
STRAY = 30  # fewer bars than this after a longer hole: the coin's life ended before the hole (PREREG amendment 1)
API = "https://api.binance.com/api/v3/"
ARCHIVE = "https://s3-ap-northeast-1.amazonaws.com/data.binance.vision?delimiter=/&prefix=data/spot/monthly/klines/"
NOT_COINS = set("USDC TUSD PAX USDP USDS USDSB BUSD DAI FDUSD SUSD UST USTC USD1 USDE XUSD BFUSD AEUR EUR EURI GBP AUD TRY BRL "
                "RUB UAH NGN ZAR IDRT BIDR BKRW BVND PAXG XAUT".split())
LEVERAGED = re.compile(r"^(?:\w+)(UP|DOWN|BULL|BEAR)$")


def _get(url, tries=5):
    for k in range(tries):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": "mm-lab-research"})
            with urllib.request.urlopen(req, timeout=20) as r:
                return r.read().decode()
        except urllib.error.HTTPError as e:
            if e.code == 400:  # unknown symbol: the archive knows it, the API no longer does
                return "[]"
            if e.code in (418, 429):
                time.sleep(float(e.headers.get("Retry-After") or 60))
            else:
                time.sleep(2.0**k)
        except (urllib.error.URLError, TimeoutError, ConnectionError):
            time.sleep(2.0**k)
    raise RuntimeError(f"gave up: {url.split('?')[0]}")


def candidates():
    """(symbols of the exchange information, symbols of the archive): `<base>USDT`, any status."""
    info = {s["symbol"]: s["baseAsset"] for s in json.loads(_get(API + "exchangeInfo"))["symbols"] if s["quoteAsset"] == "USDT"}
    archive, marker = set(), ""
    while True:
        page = _get(ARCHIVE + (f"&marker={urllib.parse.quote(marker)}" if marker else ""))
        found = re.findall(r"<Prefix>data/spot/monthly/klines/([^/<]+)/</Prefix>", page)
        archive |= {s for s in found if s.endswith("USDT")}
        if "<IsTruncated>true" not in page or not found:
            break
        marker = f"data/spot/monthly/klines/{found[-1]}/"
    return info, archive


def is_coin(base):
    return base not in NOT_COINS and not LEVERAGED.match(base)


def early_volume(symbol):
    """(first daily bar, median quote volume of the ranking month, its days) from open times and quote volume only."""
    q = urllib.parse.urlencode({"symbol": symbol, "interval": "1d", "startTime": int(START.timestamp() * 1000),
                                "endTime": int(RANK[1].timestamp() * 1000) - 1, "limit": 1000})
    rows = [(pd.Timestamp(r[0], unit="ms", tz="UTC"), float(r[7])) for r in json.loads(_get(API + "klines?" + q))]
    time.sleep(0.2)
    if not rows:
        return None
    vol = [v for t, v in rows if RANK[0] <= t < RANK[1]]
    return rows[0][0], float(np.median(vol)) if vol else 0.0, len(vol)


def choose(table):
    """The rule: listed by LISTED_BY, then the TOP largest by early volume."""
    t = table[pd.to_datetime(table["first_bar"], utc=True) <= LISTED_BY]
    return t.sort_values("median_quote_volume", ascending=False).head(TOP)["symbol"].tolist()


def coins():
    info, archive = candidates()
    names = sorted(s for s in set(info) | archive if is_coin(info.get(s, s[:-4])))
    print(f"{len(info)} USDT symbols in the exchange information, {len(archive - set(info))} more in the archive, "
          f"{len(names)} candidates")
    with ThreadPoolExecutor(4) as pool:
        got = dict(zip(names, pool.map(early_volume, names)))
    rows = [{"symbol": s, "first_bar": v[0].date(), "median_quote_volume": round(v[1]), "days": v[2],
             "source": "exchange info" if s in info else "archive only"} for s, v in got.items() if v]
    table = pd.DataFrame(rows).sort_values("median_quote_volume", ascending=False)
    picked = choose(table)
    table["chosen"] = table["symbol"].isin(picked)
    table.to_csv(COINS_CSV, index=False, quoting=csv.QUOTE_MINIMAL, lineterminator="\n")
    print(table.to_string(index=False))
    print("chosen:", " ".join(picked))


def chosen():
    t = pd.read_csv(COINS_CSV)
    return t[t["chosen"]]["symbol"].tolist()


def fill_holes(frame, days, symbol):
    """open and close on `days`; holes inside the life of up to MAX_HOLE days get the last close; a longer one ends the
    life if fewer than STRAY bars follow it, else raises."""
    gap = frame["open_time"].diff() > pd.Timedelta(days=MAX_HOLE + 1)
    if gap.any() and len(frame) - gap.to_numpy().argmax() < STRAY:
        frame = frame.iloc[: gap.to_numpy().argmax()]
    f = frame.set_index("open_time")[["open", "close"]].reindex(days)
    alive = (days >= frame["open_time"].iloc[0]) & (days <= frame["open_time"].iloc[-1])
    hole = f["close"].isna().to_numpy() & alive
    run = longest = 0
    for h in hole:
        run = run + 1 if h else 0
        longest = max(longest, run)
    if longest > MAX_HOLE:
        raise ValueError(f"{symbol}: a hole of {longest} days inside the coin's life")
    last = f["close"].ffill()
    for c in ("open", "close"):
        f.loc[hole, c] = last[hole]
    return f, int(hole.sum())


def load(conn=None):
    """(Market, days, symbols, {symbol: frame hash}, {symbol: filled days}) of the chosen coins."""
    days, syms = pd.date_range(START, END, freq="D", inclusive="left").as_unit("ns"), chosen()
    parts, hashes, filled = [], {}, {}
    for s in syms:
        frame, _ = bars.load(VENUE, s, "1d", START.to_pydatetime(), END.to_pydatetime(), conn=conn)
        if frame.empty:
            raise ValueError(f"{s}: no bars in the store")
        hashes[s] = bars.frame_hash(frame)
        f, filled[s] = fill_holes(frame, days, s)
        parts.append(f)
    o, c = (np.column_stack([f[k].to_numpy() for f in parts]) for k in ("open", "close"))
    return Market(o, c, np.asarray(days.day == 1)), days, syms, hashes, filled


if __name__ == "__main__":
    {"coins": coins}[sys.argv[1]]()
