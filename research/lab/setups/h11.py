"""H11 (INT-P13): follow the first reaction to a US macro release. Rule and numbers: hypotheses/H11.yaml.

The release times come from a file, which the engine's gate cannot see. `EVENTS_SHA256` pins its content: another calendar needs
another constant here and so gives another code hash. The times are known in advance; a signal uses closes after the release."""
import pandas as pd

from lab.data import events
from lab.engine import bars

EVENTS_SHA256 = "02934433519e2fe38567618545492262894de19c9816cc4ddb8ec38c28c8957a"
RELEASES = tuple(sorted(set(events.load(EVENTS_SHA256)["release_utc"])))


class Setup(bars.BarsHypothesis):
    def signals(self, data, params, state):  # noqa: ARG002
        out = []
        for inst, b in data.bars.items():
            close = dict(zip(b["open_time"], b["close"].to_numpy(dtype=float), strict=True))
            for release in RELEASES:
                before = release.floor(data.step) - data.step  # the last bar closed at or before the release
                after = release.ceil(data.step)  # the first bar opened at or after it
                if before not in close or after not in close:
                    continue
                move = (close[after] / close[before] - 1) * 100
                if move != 0 and abs(move) >= params["min_move_pct"]:
                    out.append(bars.BarSignal(after, ((inst, 1 if move > 0 else -1),), hold_bars=params["hold_bars"], key=inst))
        return out

    def known_answer(self):
        """Rate decision of 2024-01-31 19:00 UTC: 100 before it, 101 at 20:00. Bought at 101 (20:00), sold 2 bars later at 103.
        1000 / 101 units x 2 = 19.801980 USD, fees 5 bps of 1000 + 1019.801980 = 1.009901, net 187.9207921 bps."""
        t0 = pd.Timestamp("2024-01-31T18:00", tz="UTC")
        a = bars.frame(t0, "1h", [(100,) * 4, (100, 101, 100, 101), (101, 102, 101, 102), (102, 103, 102, 103), (103,) * 4])
        return bars.KnownAnswer(bars.BarData("1h", {"v:A": a}), {"min_move_pct": 0.5, "hold_bars": 2},
                                ({"entry_t": t0 + 2 * bars.HOUR, "exit_t": t0 + 4 * bars.HOUR, "side": 1,
                                  "net_bps": 187.92079207920793},), slippage_bps=0.0)


HYPOTHESIS = Setup()
