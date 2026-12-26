"""H14 (AL-05): weekly cross-sectional momentum, one trade with many legs. Rule and numbers: hypotheses/H14.yaml.

`python -m lab.setups.h14 sides` prints the out-of-sample result of the long and of the short side separately. It reads the
stored runs and writes nothing. Run it after `lab run H14`. Database: `LAB_DSN`, else the stack database."""
import json
import sys

import numpy as np

from lab import registry
from lab.engine import bars
from lab.setups.h12 import MONDAY, close_table, coins, rebalance_days


def pick(past, groups):
    """(strongest, weakest) group of the coins with a past return; equal returns are ordered by name."""
    order = [k for _, k in sorted((float(v), k) for k, v in past.items() if np.isfinite(v))]
    size = len(order) // groups
    return (order[-size:][::-1], order[:size]) if size else ([], [])


class Setup(bars.BarsHypothesis):
    def fit(self, train, params):
        return {"coins": coins(train, params)}

    def signals(self, data, params, state):
        close = close_table(data)
        if close.empty:
            return []
        past = close / close.shift(params["lookback_days"]) - 1
        past = past[[k for k in state["coins"] if k in past]]
        out = []
        for t in rebalance_days(close.index, data.step, params["hold_days"]):
            if past.loc[t].notna().sum() < params["min_coins"]:
                continue
            best, worst = pick(past.loc[t], params["groups"])
            legs = [(k, 0.5 / len(best)) for k in best] + [(k, -0.5 / len(worst)) for k in worst]
            out.append(bars.BarSignal(t, tuple(legs), hold_bars=params["hold_days"], key="book"))
        return out

    def known_answer(self):
        """Look-back and hold 2 days, 5 coins, so one coin a side. The bar of 2024-01-04 decides: A +10 % is the strongest, E -10 %
        the weakest. 500 USD each at the open of 01-05: A at 110, E at 45. Out at the open of 01-07: A 121 (+50), E 46.8 (-20).
        On 01-06 C has no bar: 4 coins are fewer than min_coins, no trade.
        Fees 5 bps of 1000 + 550 + 520 = 1.035 USD. Net 28.965 USD of 1000 = 289.65 bps."""
        flat = (100, 100, 100, 100, 100, 100, 100)
        px = {"v:A": (100, 100, 105, 110, 110, 110, 121), "v:B": flat, "v:C": (*flat[:5], None, 100), "v:D": flat,
              "v:E": (50, 50, 48, 45, 45, 45, 46.8)}
        data = bars.BarData("1d", {k: bars.frame(MONDAY, "1d", [p and (p,) * 4 for p in v]) for k, v in px.items()})
        return bars.KnownAnswer(data, {"lookback_days": 2, "hold_days": 2, "groups": 5, "min_coins": 5},
                                ({"entry_t": MONDAY + 4 * bars.DAY, "exit_t": MONDAY + 6 * bars.DAY, "n_legs": 2,
                                  "net_bps": 289.65},), state={"coins": list(px)}, slippage_bps=0.0)


HYPOTHESIS = Setup()


# -- the two sides of the stored trades ------------------------------------------------------------------------------------

def side_split(trade):
    """Net P&L of the long and of the short legs of one stored trade, bps of its gross notional; they add up to `net_bps`."""
    legs = json.loads(trade["legs"])
    notional = sum(x["qty"] * x["entry_px"] for x in legs)
    turnover = sum(x["qty"] * (x["entry_px"] + x["exit_px"]) for x in legs)
    fee = trade["fee_bps"] / 1e4 * notional / turnover  # one taker rate for all coins of a venue
    out = {1: 0.0, -1: 0.0}
    for x in legs:
        gross = x["side"] * x["qty"] * (x["exit_px"] - x["entry_px"])
        out[x["side"]] += gross - fee * x["qty"] * (x["entry_px"] + x["exit_px"]) - x["funding_usd"]
    return out[1] / notional * 1e4, out[-1] / notional * 1e4


def sides(spec, runs, result):
    """{"trades", "long", "short"} of the out-of-sample trades of an evaluation: per side the net bps of every trade, by time."""
    from lab.eval import _ts, param_sets, usable  # noqa: PLC0415 - not needed by a run

    sets = [registry.params_hash(p) for p in param_sets(spec)]
    at = {(r["params_hash"], _ts(r["window_start"])): r["metrics"] for r in usable(runs, spec)[0]}
    split = []
    for fold in result["folds"]:
        m = None if fold["chosen"] is None else at.get((sets[fold["chosen"]], _ts(fold["test_from"])))
        if m is None:
            continue
        if len(m["sample_trades"]) != m["trades"]:
            raise ValueError(f"block {fold['test_from']}: {len(m['sample_trades'])} of {m['trades']} trades are stored with legs")
        split += [side_split(t) for t in m["sample_trades"]]
    return {"trades": len(split), "long": [a for a, _ in split], "short": [b for _, b in split]}


def main(argv):
    if argv != ["sides"]:
        print("usage: python -m lab.setups.h14 sides", file=sys.stderr)
        return 2
    from lab.eval import load_runs, mean_ci, run_eval, seed_of  # noqa: PLC0415

    conn = registry.connect()
    try:
        spec, result = run_eval(conn, "H14", 1)
        got = sides(spec, load_runs(conn, "H14", 1), result)
    finally:
        conn.close()
    print(f"H14@v1 out of sample: {got['trades']} trades, net bps of the gross notional (long + short = the result)")
    for name in ("long", "short"):
        mean, lo, hi, _ = mean_ci(got[name], seed_of("H14", 1))
        ci = "" if lo is None else f"  95 % CI {lo:.1f} .. {hi:.1f}"
        print(f"  {name:5} side: " + ("no trades" if mean is None else f"{mean:8.1f}{ci}"))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
