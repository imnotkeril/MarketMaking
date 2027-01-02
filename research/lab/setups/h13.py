"""H13 (AL-05): break of the n-day channel, exit at the opposite n/2-day channel. Rule and numbers: hypotheses/H13.yaml."""
import numpy as np

from lab.engine import bars
from lab.setups.h12 import MONDAY, coins


def scan(high, low, close, n, m, memory):
    """(entries, exits) as bar numbers of the long side of one coin on a gapless daily grid (NaN = no bar). The short side is the
    long side of the negated prices.

    Break: close above the highest high of the n bars before. Exit: close below the lowest low of the m bars before. A break is an
    entry only if no other break lies in the `memory` bars before it, or an exit came after that one."""
    top = high.rolling(n).max().shift(1)
    floor = low.rolling(m, min_periods=1).min().shift(1)
    breaks, exits = np.flatnonzero(close > top), np.flatnonzero(close < floor)
    entries = []
    for i, before in zip(breaks, np.concatenate(([-memory - 1], breaks))[:len(breaks)], strict=True):
        k = np.searchsorted(exits, i) - 1  # the last exit before this break (never the same bar: it closes above the channel)
        if i - before > memory or (k >= 0 and exits[k] > before):
            entries.append(int(i))
    return entries, exits.tolist()


class Setup(bars.BarsHypothesis):
    def fit(self, train, params):
        return {"coins": coins(train, params)}

    def signals(self, data, params, state):
        n, hold = params["entry_days"], params["max_hold_days"]
        m = int(n * params["exit_share"])
        out = []
        for k in state["coins"]:
            if data.bars[k].empty:
                continue
            b = data.bars[k].set_index("open_time")[["high", "low", "close"]].asfreq(data.step)
            for side, name in ((1, "long"), (-1, "short")):
                high, low = (b["high"], b["low"]) if side > 0 else (-b["low"], -b["high"])
                entries, exits = scan(high, low, b["close"] * side, n, m, hold)
                key = f"{k}|{name}"  # an exit of one side must not close the other one; both are never open together
                out += [bars.BarSignal(b.index[i], ((k, side),), hold_bars=hold, key=key) for i in entries]
                out += [bars.BarExit(b.index[i], key) for i in exits]
        return out

    def known_answer(self):
        """Channels of 4 and 2 days. Bar 4 closes at 105, above the highest high (101): bought at the open of bar 5, 105. Bar 5
        is a second break of the same trend: no new trade. Bar 7 closes at 104, below the lowest low of bars 5 and 6 (105): sold
        at the open of bar 8, 110.25. 1000 / 105 units x 5.25 = 50 USD, fees 5 bps of 1000 + 1050 = 1.025, net 489.75 bps."""
        a = bars.frame(MONDAY, "1d", [(100, 101, 99, 100)] * 4 + [(100, 105, 100, 105), (105, 112, 105, 112),
                                      (112, 112, 109, 110), (110, 110, 104, 104), (110.25,) * 4])
        return bars.KnownAnswer(bars.BarData("1d", {"v:A": a}), {"entry_days": 4, "exit_share": 0.5, "max_hold_days": 28},
                                ({"entry_t": MONDAY + 5 * bars.DAY, "exit_t": MONDAY + 8 * bars.DAY, "exit_reason": "signal",
                                  "side": 1, "net_bps": 489.75},),
                                state={"coins": ["v:A"]}, slippage_bps=0.0)


HYPOTHESIS = Setup()
