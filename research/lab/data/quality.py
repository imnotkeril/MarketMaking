"""Quality flags on stored bars and funding, and which coins really traded when (AL-04). Read only.

It flags and never repairs or deletes: a flag says "look here", an outlier is not an error by itself. A bar "traded" when it
has volume: after a contract stops trading the venue keeps serving flat bars without volume.

Survivorship: the store holds only coins somebody chose to backfill, and there is no list of all contracts delisted before
today. `universe_warning` can show that a coin was not there for a whole window, never that no coin is missing.
"""
from __future__ import annotations

from dataclasses import dataclass, field

import numpy as np
import pandas as pd

from . import bars, db

# A close-to-close return is large above this many robust sigmas. The sigma is 1.4826 x median |return|, well below the
# standard deviation on fat-tailed crypto returns, so the usual "5 sigma" would flag ordinary news bars.
K_SIGMA = 8.0
SIGMA_WINDOW = 501  # bars around the return: volatility changes over the years, one global sigma would flag whole regimes
SIGMA_MIN = 30  # returns; with fewer the median says nothing
REVERT_SHARE = 0.7  # a large return is a spike when the next bar gives back at least this share of it
VOLUME_X = 20.0  # times the median volume around the bar; 5-10x happens in ordinary news hours
GRACE = pd.Timedelta(days=2)  # a listing day boundary or a maintenance halt must not read as a late listing or a delisting

LIMIT_NOTE = ("the list of coins was chosen with today's knowledge and there is no list of all contracts delisted before today:"
              " this is not a survivorship-free universe")


@dataclass(frozen=True)
class Flags:
    bars: int = 0
    first: pd.Timestamp | None = None  # open time of the first and the last bar with volume
    last: pd.Timestamp | None = None
    holes: list = field(default_factory=list)  # (first missing, last missing, count) between stored bars
    no_volume: int = 0  # bars without volume up to the last traded one
    tail: int = 0  # flat bars after the last traded one
    spikes: list = field(default_factory=list)  # open times: large return given back by the next bar
    moves: list = field(default_factory=list)  # large return that stays (or cannot be seen turning back)
    volume_outliers: list = field(default_factory=list)
    broken: list = field(default_factory=list)  # open or close outside [low, high]

    @property
    def missing(self):
        return sum(n for _, _, n in self.holes)


def _around(x):
    return x.rolling(SIGMA_WINDOW, center=True, min_periods=SIGMA_MIN).median()


def _holes(times, step):
    gap = times.diff()
    return [(times.iloc[i - 1] + step, times.iloc[i] - step, int(gap.iloc[i] / step) - 1)
            for i in np.flatnonzero((gap > step).to_numpy())]


def _returns(traded, step):
    """(spikes, moves) from close to close of neighbouring bars; a return across a hole is not judged."""
    t, close = traded["open_time"], traded["close"]
    r = np.log(close / close.shift()).where(t.diff() == step)
    sigma = 1.4826 * _around(r.abs())
    large = ((r.abs() > K_SIGMA * sigma) & (sigma > 0)).to_numpy()
    ret = r.to_numpy()
    spikes, moves, back = [], [], -1
    for i in np.flatnonzero(large):
        if i == back:  # the way back of the spike before it
            continue
        nxt = ret[i + 1] if i + 1 < len(ret) else np.nan
        if np.isfinite(nxt) and nxt * ret[i] < 0 and abs(ret[i] + nxt) <= (1 - REVERT_SHARE) * abs(ret[i]):
            spikes.append(t.iloc[i])
            back = i + 1
        else:
            moves.append(t.iloc[i])
    return spikes, moves


def check(frame: pd.DataFrame, interval: str) -> Flags:
    """Flags of one coin's bars of one interval (columns as `bars.load` returns them, any row order)."""
    if frame.empty:
        return Flags()
    step = pd.Timedelta(seconds=bars.step_seconds(interval))
    f = frame.sort_values("open_time").reset_index(drop=True)
    has_volume = f["volume"] > 0
    inside = (f["open"].between(f["low"], f["high"]) & f["close"].between(f["low"], f["high"]))
    out = {"bars": len(f), "holes": _holes(f["open_time"], step), "broken": list(f.loc[~inside, "open_time"])}
    if not has_volume.any():
        return Flags(**out, no_volume=len(f))
    end = int(np.flatnonzero(has_volume.to_numpy())[-1]) + 1
    traded = f[has_volume].reset_index(drop=True)
    spikes, moves = _returns(traded, step)
    loud = traded["volume"] > VOLUME_X * _around(traded["volume"])
    return Flags(**out, first=traded["open_time"].iloc[0], last=traded["open_time"].iloc[-1],
                 no_volume=int((~has_volume.iloc[:end]).sum()), tail=len(f) - end, spikes=spikes, moves=moves,
                 volume_outliers=list(traded.loc[loud, "open_time"]))


def funding_holes(times: pd.Series, max_gap: pd.Timedelta) -> list:
    """(time before, time after) of every gap between settlements longer than the longest funding interval."""
    t = times.sort_values().reset_index(drop=True)
    return [(t.iloc[i - 1], t.iloc[i]) for i in np.flatnonzero((t.diff() > max_gap).to_numpy())]


# -- coins by date ------------------------------------------------------------------------------------------------------

@dataclass(frozen=True)
class Store:
    """What the store holds for one venue and interval: {symbol: (first, last bar with volume)} and its own range."""
    interval: str
    traded: dict
    start: pd.Timestamp | None  # first stored open time of any coin, and the close time of the last one
    end: pd.Timestamp | None

    @property
    def step(self):
        return pd.Timedelta(seconds=bars.step_seconds(self.interval))


def _ts(t):
    return None if t is None else pd.Timestamp(bars.utc(t) if isinstance(t, str) else t).tz_convert("UTC")


def read_store(conn, venue: str = bars.VENUE, interval: str = "1h") -> Store:
    rows = db.rows(conn, "SELECT symbol, min(ts) FILTER (WHERE volume > 0), max(ts) FILTER (WHERE volume > 0), min(ts),"
                         " max(ts) FROM bars WHERE venue = %s AND interval = %s GROUP BY symbol", (venue, interval))
    step = pd.Timedelta(seconds=bars.step_seconds(interval))
    return Store(interval, {r[0]: (_ts(r[1]), _ts(r[2])) for r in rows if r[1] is not None},
                 min((_ts(r[3]) for r in rows), default=None), max((_ts(r[4]) + step for r in rows), default=None))


def coins_at(store: Store, date) -> list[str]:
    """Coins with a traded bar on or before and on or after that UTC day."""
    day = _ts(date).floor("D")
    return sorted(s for s, (first, last) in store.traded.items() if first.floor("D") <= day <= last.floor("D"))


def listed_late(store: Store, symbol: str, start=None) -> pd.Timestamp | None:
    """The first traded bar, when it is later than `start` (never earlier than the store's own start) by more than GRACE."""
    first = store.traded[symbol][0]
    since = store.start if start is None else max(_ts(start), store.start)
    return first if first > since + GRACE else None


def stopped_early(store: Store, symbol: str, end=None) -> pd.Timestamp | None:
    """The last traded bar, when trading ends before `end` (never later than the store's own end) by more than GRACE."""
    last = store.traded[symbol][1]
    until = store.end if end is None else min(_ts(end), store.end)
    return last if last + store.step < until - GRACE else None


def universe_warning(symbols, start, end, store: Store) -> list[str]:
    """What is wrong with taking `symbols` as the universe of [start, end). The last line is always the limit of the check."""
    out = []
    if store.start is None:
        out.append(f"no stored {store.interval} bars: nothing can be checked")
    else:
        if _ts(start) < store.start:
            out.append(f"stored bars start at {store.start:%Y-%m-%d}: listings before it are not seen")
        if _ts(end) > store.end:
            out.append(f"stored bars end at {store.end:%Y-%m-%d}: nothing is known after it")
        for s in dict.fromkeys(x.upper() for x in symbols):
            if s not in store.traded:
                out.append(f"{s}: no traded bar in the store")
                continue
            if late := listed_late(store, s, start):
                out.append(f"{s}: listed later, first traded bar {late:%Y-%m-%d}")
            if gone := stopped_early(store, s, end):
                out.append(f"{s}: stopped earlier, last traded bar {gone:%Y-%m-%d}")
    return [*out, LIMIT_NOTE]
