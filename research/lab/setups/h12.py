"""H12 (AL-05): weekly time-series momentum, one trade per coin. Rule and numbers: hypotheses/H12.yaml.

`close_table`, `coins` and `rebalance_days` are shared with H13 and H14."""
import numpy as np
import pandas as pd

from lab.engine import bars
from lab.pairs import stats
from lab.setups.h08 import eligible

MONDAY = pd.Timestamp("2024-01-01", tz="UTC")  # the clock of the rebalances, the same in every block


def close_table(data):
    """Closes on a gapless daily index, one column per coin; a day without a bar is NaN."""
    table = pd.DataFrame({k: stats.closes(b) for k, b in data.bars.items() if len(b)})
    return table.asfreq(data.step) if len(table) else table


def coins(train, params):
    """The coins that take part in a block: enough bars in the train slice and still trading on its last day."""
    return eligible({k: stats.closes(b) for k, b in train.bars.items()}, params["train_bars"], params["min_coverage"])


def rebalance_days(index, step, hold_days):
    """Bars whose close decides a rebalance: the next open is a whole number of holds after MONDAY."""
    return index[(index + step - MONDAY) % (hold_days * bars.DAY) == pd.Timedelta(0)]


class Setup(bars.BarsHypothesis):
    def fit(self, train, params):
        return {"coins": coins(train, params)}

    def signals(self, data, params, state):
        close = close_table(data)
        if close.empty:
            return []
        past = close / close.shift(params["lookback_days"]) - 1
        return [bars.BarSignal(t, ((k, int(np.sign(past.at[t, k]))),), hold_bars=params["hold_days"], key=k)
                for t in rebalance_days(close.index, data.step, params["hold_days"])
                for k in state["coins"] if k in past and np.isfinite(past.at[t, k]) and past.at[t, k] != 0]

    def known_answer(self):
        """Look-back and hold 2 days. The bar of 2024-01-02 decides nothing: 2 days before it is no bar. The bar of 01-04 decides
        for the open of 01-05: A went 100 -> 110, bought at 110; B 50 -> 45, sold at 45; both leave at the open of 01-07.
        The bar of 01-06 closes where 01-04 did: no direction, no trade.
        A: 1000 / 110 units x 11 = 100 USD, fees 5 bps of 1000 + 1100 = 1.05, net 989.5 bps.
        B: 1000 / 45 units x 4.5 = 100 USD, fees 5 bps of 1000 + 900 = 0.95, net 990.5 bps."""
        a, b = (bars.frame(MONDAY, "1d", [(p,) * 4 for p in x])
                for x in ((100, 100, 105, 110, 110, 110, 121), (50, 50, 48, 45, 45, 45, 40.5)))
        t = {"entry_t": MONDAY + 4 * bars.DAY, "exit_t": MONDAY + 6 * bars.DAY, "exit_reason": "time"}
        return bars.KnownAnswer(bars.BarData("1d", {"v:A": a, "v:B": b}), {"lookback_days": 2, "hold_days": 2},
                                ({**t, "key": "v:A", "side": 1, "net_bps": 989.5},
                                 {**t, "key": "v:B", "side": -1, "net_bps": 990.5}),
                                state={"coins": ["v:A", "v:B"]}, slippage_bps=0.0)


HYPOTHESIS = Setup()
