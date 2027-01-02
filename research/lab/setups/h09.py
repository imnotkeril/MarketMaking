"""H09 (INT-P13): fade a move away from the Monday 00:00 UTC open. Rule and numbers: hypotheses/H09.yaml."""
import numpy as np
import pandas as pd

from lab.engine import bars

WEEK = pd.Timedelta(days=7)


def monday(t):
    """Monday 00:00 UTC of the week of every time in the index."""
    return t.normalize() - pd.to_timedelta(t.day_of_week, unit="D")


class Setup(bars.BarsHypothesis):
    def signals(self, data, params, state):  # noqa: ARG002
        out = []
        for inst, b in data.bars.items():
            t = pd.DatetimeIndex(b["open_time"])
            weeks, close = monday(t), b["close"].to_numpy()
            for i0 in np.flatnonzero(t == weeks):  # a week without its Monday 00:00 bar has no open and is left out
                week, wo = t[i0], float(b["open"].iloc[i0])
                i1 = i0 + int((weeks[i0:] == week).sum())
                far = np.flatnonzero(np.abs(close[i0:i1] / wo - 1) * 100 >= params["min_distance_pct"])
                if not len(far):
                    continue
                i = i0 + int(far[0])  # the first one only: one trade per week and coin
                hold = int((week + WEEK - t[i]) / data.step) - 1  # from the next open to the next Monday 00:00
                if hold < 1:
                    continue
                away = float(close[i]) - wo
                out.append(bars.BarSignal(t[i], ((inst, -1 if away > 0 else 1),), target_px=wo, hold_bars=hold,
                                          stop_px=float(close[i]) + params["stop_mult"] * away, key=inst))
        return out

    def known_answer(self):
        """Monday 2026-01-05 opens at 100, bar 1 closes at 102: sold at 102, target 100, stop 104. Bar 3 trades at 99.5:
        out at 100. 1000 / 102 units x 2 = 19.607843 USD, fees 5 bps of 1000 + 980.392157 = 0.990196, net 186.1764706 bps."""
        t0 = pd.Timestamp("2026-01-05", tz="UTC")
        a = bars.frame(t0, "1h", [(100,) * 4, (100, 102, 100, 102), (102, 102, 101, 101), (101, 101, 99.5, 100), (100,) * 4])
        return bars.KnownAnswer(bars.BarData("1h", {"v:A": a}), {"min_distance_pct": 1, "stop_mult": 1},
                                ({"entry_t": t0 + 2 * bars.HOUR, "exit_reason": "target", "side": -1,
                                  "net_bps": 186.1764705882353},), slippage_bps=0.0)


HYPOTHESIS = Setup()
