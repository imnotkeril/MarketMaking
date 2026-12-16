"""F4-11's real H04 setup (`lab.setups.h04`) fed for engine parity (F4-13): the same input as the Rust replay.

The lab run gives `setups.h04` 4 h of prints before its window and 15-minute Binance klines from 26 h before it. The
replay of `fbo` reads nothing before its piece start, and builds its level bars from the recorded prints. For parity the
setup gets exactly that input:
- `hist` empty: the piece (warmup included) is the whole history;
- `kl` = 15-minute bars from the piece prints, as `fbo` builds them (`h04_local.bars`: recorded order, exchange time
  made non-decreasing, the last bar dropped), so the level map is the same in both engines;
- one usable segment = the piece; `start_ms` = the piece start, so levels stabbed in the warmup are used up as in the
  replay; signals before `trade_from` are dropped afterwards.

What is left different from `fbo` is the setup's own definition (see `compare.py` notes and result.json `setup_diff`).
"""
from __future__ import annotations

import pandas as pd

from lab.engine import event as ev
from lab.parity.h04_local import LEVEL_BAR_MS, bars, prints
from lab.setups import _perp as P
from lab.setups.h04 import HYPOTHESIS


def _ms(t) -> int:
    return int(pd.Timestamp(t).tz_convert("UTC").value // 1_000_000)


def feat_data(md: ev.MarketData, start, end) -> P.FeatData:
    kb = bars(prints(md.tape), LEVEL_BAR_MS, 2.0)
    kl = pd.DataFrame({"open_ms": kb.open_ms, "open": kb.open, "high": kb.high, "low": kb.low, "close": kb.close,
                       "volume": kb.volume})
    hist = md.tape.iloc[0:0]
    s, e = _ms(start), _ms(end)
    return P.FeatData(md.venue, md.symbol, md.tape, md.books, md.funding, hist=hist, segments=((s, e),), kl=kl,
                      start_ms=s, end_ms=e)


def signals(md: ev.MarketData, start, end, params: dict, trade_from) -> list[ev.Signal]:
    fd = feat_data(md, start, end)
    tf = pd.Timestamp(trade_from)
    return [s for s in HYPOTHESIS.signals(fd, params) if s.t >= tf]
