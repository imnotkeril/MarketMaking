"""F4-11's real H03 setup (`lab.setups.h03`) fed for engine parity (F4-13f): the same input as the Rust replay of `absorb`.

As `h04_setup` for H04: no history before the piece (the piece, warmup included, is the whole history), one usable
segment = the piece, the setup is run on each part between recorded gaps of the trades stream (the plug-in starts anew
at a gap) and signals before `trade_from` are dropped. H03 reads no klines.
"""
from __future__ import annotations

import pandas as pd

from lab.engine import event as ev
from lab.parity.h04_setup import _ms, split, trades_gaps  # noqa: F401  (re-exported for compare_h03)
from lab.setups import _perp as P
from lab.setups.h03 import HYPOTHESIS


def feat_data(md: ev.MarketData, start, end) -> P.FeatData:
    s, e = _ms(start), _ms(end)
    return P.FeatData(md.venue, md.symbol, md.tape, md.books, md.funding, hist=md.tape.iloc[0:0],
                      segments=((s - 86_400_000, e),), kl=pd.DataFrame(), start_ms=s, end_ms=e)


def signals(md: ev.MarketData, start, end, params: dict, trade_from, gaps=()) -> list[ev.Signal]:
    tf = pd.Timestamp(trade_from)
    out = []
    for part, a, b in split(md, start, end, gaps):
        out += [s for s in HYPOTHESIS.signals(feat_data(part, a, b), params) if s.t >= tf]
    return out
