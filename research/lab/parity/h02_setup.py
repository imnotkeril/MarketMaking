"""F4-11's real H02 setup (`lab.setups.h02`) fed for engine parity (F4-13g): the same input as the Rust replay of `brk`.

As `h04_setup` for H04 (read its notes first): `hist` empty, the piece (warmup included) is the whole history, `kl` =
15-minute bars from the piece prints as the plug-in builds them, one usable segment = the piece, a recorded gap of the
trades stream runs the setup separately on each part (`h04_setup.split`), signals before `trade_from` are dropped
afterwards (their levels stay used up).

What differs from the lab run, on purpose, because the replay has nothing else to read:
- the clock: the setup runs on exchange time made non-decreasing in recorded order (the plug-in's bar clock). The
  frame given to it carries that clock in `ts_local`, and its signals are stated on it (`Signal.clock = "ts"`: the
  engine decides at the trigger print, as the replay does);
- the 24 h coin volume gate (`H02.vol24_gate`) is off: it reads 24 h of Binance klines, a piece holds a few hours of
  prints and the plug-in has no klines.
"""
from __future__ import annotations

from dataclasses import replace

import numpy as np
import pandas as pd

from lab.engine import event as ev
from lab.parity import h04_setup
from lab.parity.h04_local import prints
from lab.setups.h02 import H02


class H02Parity(H02):
    vol24_gate = False


HYPOTHESIS = H02Parity()


def exchange_clock(md: ev.MarketData) -> ev.MarketData:
    """The tape with `ts_local` = exchange time made non-decreasing in recorded order (rows keep their order)."""
    t = md.tape.sort_values("ts_local", kind="stable").reset_index(drop=True)
    if t.empty:
        return md
    ms = prints(md.tape)["ts"].to_numpy()
    return ev.MarketData(md.venue, md.symbol, t.assign(ts_local=pd.to_datetime(ms, unit="ms", utc=True).astype("datetime64[ns, UTC]")),
                         md.books, md.funding)


def signals(md: ev.MarketData, start, end, params: dict, trade_from, gaps=()) -> list[ev.Signal]:
    tf = pd.Timestamp(trade_from)
    out = []
    for part, a, b in h04_setup.split(md, start, end, gaps):
        fd = h04_setup.feat_data(exchange_clock(part), a, b)
        fd = replace(fd, kl=fd.kl.assign(quote_volume=fd.kl["volume"] * fd.kl["close"]))  # read, not gated (vol24_gate off)
        out += [replace(s, clock="ts") for s in HYPOTHESIS.signals(fd, params) if s.t >= tf]
    return out
