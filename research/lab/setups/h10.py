"""H10 (INT-P13): entry at one Fibonacci retracement level of an impulse. Rule and numbers: hypotheses/H10.yaml."""
import pandas as pd

from lab.engine import bars


def scan(high, low, close, params):
    """[(bar, side, start of the swing, extreme)] of one coin; every bar is judged with the bars up to it only.

    A down impulse is an up impulse of the negated prices, so the code below knows "up" only."""
    n, x = params["impulse_bars"], params["impulse_pct"] / 100
    view = {1: (high, low, close), -1: ([-v for v in low], [-v for v in high], [-v for v in close])}
    out, free, side, start, ext, ext_at = [], 0, 0, 0.0, 0.0, 0
    for t in range(len(close)):
        if side:
            h, lo, c = (v[t] for v in view[side])
            if lo <= start:  # through the start of the swing: over, also when the level was touched in the same bar
                side, free = 0, t + 1
            elif lo <= ext - params["level"] * (ext - start):
                if c < ext:  # otherwise the old extreme is passed already: nothing left to aim at
                    out.append((t, side, abs(start), abs(ext)))
                side, free = 0, t + 1
            elif h > ext:
                ext, ext_at = h, t
            elif t - ext_at >= params["wait_bars"]:
                side, free = 0, t + 1
            continue
        first = max(free, t - n + 1)  # bars of an earlier setup are never used again
        if first >= t:
            continue
        found = []
        for s, (h, lo, _) in view.items():
            base = min(lo[first:t])
            if h[t] > max(h[first:t]) and lo[t] >= base and h[t] - base >= x * abs(base):
                found.append((s, base, h[t]))
        if len(found) == 1:
            side, start, ext = found[0]
            ext_at = t
    return out


class Setup(bars.BarsHypothesis):
    def signals(self, data, params, state):  # noqa: ARG002
        out = []
        for inst, b in data.bars.items():
            t = pd.DatetimeIndex(b["open_time"])
            for i, side, start, ext in scan(*(b[c].tolist() for c in ("high", "low", "close")), params):
                out.append(bars.BarSignal(t[i], ((inst, side),), stop_px=start, target_px=ext, hold_bars=params["hold_bars"],
                                          key=inst))
        return out

    def known_answer(self):
        """100 to 104 is an impulse of 4 %, its half is 102. Bar 2 trades at 101.8: bought at 102 (bar 3), stop 100, target 104,
        reached in bar 4. 1000 / 102 units x 2 = 19.607843 USD, fees 5 bps of 1000 + 1019.607843 = 1.009804,
        net 185.9803922 bps."""
        t0 = pd.Timestamp("2026-01-05", tz="UTC")
        a = bars.frame(t0, "1h", [(100,) * 4, (100.5, 104, 100.5, 104), (104, 104, 101.8, 102), (102, 103, 102, 103),
                                  (103, 105, 103, 105), (105,) * 4])
        params = {"level": 0.5, "impulse_pct": 3, "impulse_bars": 24, "wait_bars": 48, "hold_bars": 72}
        return bars.KnownAnswer(bars.BarData("1h", {"v:A": a}), params,
                                ({"entry_t": t0 + 3 * bars.HOUR, "exit_reason": "target", "side": 1,
                                  "net_bps": 185.98039215686273},), slippage_bps=0.0)


HYPOTHESIS = Setup()
