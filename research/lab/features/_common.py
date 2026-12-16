"""Shared input shapes for the setup features (F4-10).

Prints are plain numpy arrays: ``ts`` (int64 ms, non-decreasing), ``px``, ``qty`` (float), ``buy`` (bool, True = buy
aggressor). ``prints_from_frame`` converts a frame of ``lab.data.pf.prints`` (columns ts, px, qty, side) or of the
LAT-02 reader tuples into that shape.
"""
from __future__ import annotations

from dataclasses import dataclass

import numpy as np


@dataclass(frozen=True)
class Prints:
    ts: np.ndarray
    px: np.ndarray
    qty: np.ndarray
    buy: np.ndarray

    def __post_init__(self) -> None:
        n = len(self.ts)
        if not (len(self.px) == len(self.qty) == len(self.buy) == n):
            raise ValueError("prints arrays must have one length")

    def __len__(self) -> int:
        return len(self.ts)

    def head(self, n: int) -> Prints:
        return Prints(self.ts[:n], self.px[:n], self.qty[:n], self.buy[:n])

    @staticmethod
    def of(ts, px, qty, buy) -> Prints:
        return Prints(np.asarray(ts, dtype=np.int64), np.asarray(px, dtype=float), np.asarray(qty, dtype=float),
                      np.asarray(buy, dtype=bool))


def prints_from_frame(df) -> Prints:
    """``lab.data.pf.prints`` frame (ts: UTC datetime, px, qty, side 'buy' / 'sell') -> ``Prints``."""
    ts = df["ts"].astype("datetime64[ms, UTC]").astype("int64").to_numpy()
    return Prints.of(ts, df["px"].to_numpy(float), df["qty"].to_numpy(float), df["side"].eq("buy").to_numpy())


def prints_from_lat02(rows) -> Prints:
    """``lab.data.lat02.trades`` tuples (id, exchange time us, receive ns, px, qty, buyer is maker) -> ``Prints``.
    Exchange time is used; a buyer-maker print is a sell aggressor."""
    rows = list(rows)
    if not rows:
        return Prints.of([], [], [], [])
    a = np.array([(r[1] // 1000, r[3], r[4], not r[5]) for r in rows], dtype=float)
    return Prints.of(a[:, 0].astype(np.int64), a[:, 1], a[:, 2], a[:, 3].astype(bool))


def bucket(price: float, step: float) -> float:
    """Floor of ``price`` to a multiple of ``step`` (Rust ``indicators::bucket``); ``step <= 0`` returns the price."""
    if step <= 0:
        return price
    # Small epsilon so 100.0 / 0.01 does not floor to 9999.
    return round(float(np.floor(price / step + 1e-9) * step), 10)
