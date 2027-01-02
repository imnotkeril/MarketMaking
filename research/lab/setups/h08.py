"""H08 (INT-P06): pairs selected on the train slice of a block, traded in the block. Rule and numbers: hypotheses/H08.yaml.

`fit` sees the train slice only and returns the pairs with their train line (alpha, beta, sigma). `signals` judges every bar
by that fixed line: nothing is re-estimated on test data.

`python -m lab.setups.h08 trials` records every pair the stored runs scanned as a trial (one `aborted` run per pair, never
pooled as data). Run it after `lab run H08` and before `lab eval H08`. Database: `LAB_DSN`, else the stack database.
"""
from __future__ import annotations

import itertools
import math
import sys

import numpy as np
import pandas as pd

from lab import registry
from lab.engine import bars
from lab.pairs import stats

HOUR = pd.Timedelta(hours=1)
TRIAL_ENGINE = "bars-pair-scan"


def eligible(closes: dict, train_bars: int, coverage: float) -> list:
    """Instruments that traded in enough hours of the train window and still traded in its last day."""
    live = {k: s for k, s in closes.items() if len(s)}
    if not live:
        return []
    end = max(s.index[-1] for s in live.values())
    return [k for k, s in live.items() if len(s) >= coverage * train_bars and s.index[-1] > end - 24 * HOUR]


def pick(rows: list, params: dict) -> list:
    """The pairs that pass the filters, lowest p first, at most `top_pairs` and `max_pairs_per_coin`."""
    ok = [(pair, m) for pair, m in rows
          if "error" not in m and m["q"] <= params["q_max"] and m["half_life_bars"] is not None
          and params["min_half_life_h"] <= m["half_life_bars"] <= params["max_half_life_h"]
          and 1 / params["max_beta"] <= m["beta"] <= params["max_beta"] and m["net_edge_bps"] > 0]
    used, out = {}, []
    for pair, m in sorted(ok, key=lambda r: (r[1]["p"], r[0])):
        legs = pair.split("/")
        if len(out) >= params["top_pairs"]:
            break
        if any(used.get(x, 0) >= params["max_pairs_per_coin"] for x in legs):
            continue
        for x in legs:
            used[x] = used.get(x, 0) + 1
        out.append((pair, m))
    return out


class Setup(bars.BarsHypothesis):
    def fit(self, train, params):
        closes = {k: stats.closes(b) for k, b in train.bars.items()}
        coins = eligible(closes, params["train_bars"], params["min_coverage"])
        rows = stats.scan_interval(
            coins, closes, train.funding, bar_seconds=int(train.step.total_seconds()), max_lag=params["adf_max_lag"],
            min_bars=int(params["min_coverage"] * params["train_bars"]), entry_z=params["entry_z"],
            exit_z=params["exit_z"], order_cost_bps=params["order_cost_bps"])
        pairs = []
        for pair, m in pick(rows, params):
            a, b = pair.split("/")
            hold = math.ceil(params["time_stop_half_lives"] * m["half_life_bars"])
            pairs.append([a, b, m["alpha"], m["beta"], m["sigma"], hold])
        return {"coins": coins, "pairs": pairs}

    def signals(self, data, params, state):
        entry, leave, stop = params["entry_z"], params["exit_z"], params["stop_z"]
        out = []
        for a, b, alpha, beta, sigma, hold in (state or {}).get("pairs", []):
            both = pd.concat([stats.closes(data.bars[a]), stats.closes(data.bars[b])], axis=1, join="inner").dropna()
            z = (np.log(both.iloc[:, 0]) - alpha - beta * np.log(both.iloc[:, 1])) / sigma
            key = f"{a.split(':')[-1]}/{b.split(':')[-1]}"
            armed, side = True, 0  # as the plugin: after an entry the next one waits until z is back inside the exit level
            for t, v in zip(both.index, z.to_numpy(), strict=True):
                if side and (v * side >= -leave or v * side <= -stop):
                    out.append(bars.BarExit(t, key))
                    side = 0
                if abs(v) <= leave:
                    armed = True
                if armed and entry <= abs(v) < stop:
                    side = 1 if v < 0 else -1  # 1 = buy a, sell b
                    out.append(bars.BarSignal(t, ((a, side), (b, -side * beta)), hold_bars=hold, key=key))
                    armed = False
        return out

    def known_answer(self):
        """log A - log B with sigma 1 %: A falls 3 % (z = -3.05) at the close of bar 1, so A is bought and B sold at the open
        of bar 2 (97 and 100, 500 USD each). A is back at the close of bar 3, so both leave at the open of bar 4 (101, 100).
        A earns 500 / 97 x 4 = 20.618557 USD, B nothing; fees are 5 bps of 500 + 500 + 520.618557 + 500 = 1.010309 USD.
        Net 19.608247 USD of 1000 = 196.0824742 bps."""
        t0 = pd.Timestamp("2026-01-01", tz="UTC")
        a = bars.frame(t0, "1h", [(100,) * 4, (100, 100, 97, 97), (97,) * 4, (97, 100, 97, 100), (101,) * 4, (101,) * 4])
        b = bars.frame(t0, "1h", [(100,) * 4] * 6)
        data = bars.BarData("1h", {"v:A": a, "v:B": b})
        params = {"entry_z": 2, "exit_z": 0.5, "stop_z": 4}
        state = {"pairs": [["v:A", "v:B", 0.0, 1.0, 0.01, 100]]}
        return bars.KnownAnswer(data, params, ({"entry_t": t0 + 2 * HOUR, "exit_t": t0 + 4 * HOUR,
                                                 "exit_reason": "signal", "net_bps": 196.08247422680412},),
                                state=state, slippage_bps=0.0)


HYPOTHESIS = Setup()


def scanned(runs: list) -> dict:
    """{pair: (blocks that scanned it, blocks that selected it)} over the stored `ok` runs, one count per block."""
    blocks = {}
    for r in runs:
        if r["status"] == "ok" or (r["metrics"] or {}).get("aux_status") == "ok":
            fit = (r["metrics"] or {}).get("fit") or {}
            if "state" not in fit:
                raise ValueError(f"run {r['id']}: the fit state is not stored, the scanned pairs cannot be counted")
            blocks[r["fold"]] = fit["state"]
    out = {}
    for state in blocks.values():
        name = {k: k.split(":")[-1] for k in state["coins"]}
        chosen = {f"{name[p[0]]}/{name[p[1]]}" for p in state["pairs"]}
        for a, b in itertools.combinations(state["coins"], 2):
            pair = f"{name[a]}/{name[b]}"
            n, m = out.get(pair, (0, 0))
            out[pair] = (n + 1, m + (pair in chosen))
    return out


def record_trials(conn, hid: str = "H08", version: int = 1) -> int:
    """Write one `aborted` run per scanned pair that is not recorded yet; returns how many were written."""
    with conn.cursor() as cur:
        cur.execute("SELECT id, fold, status, engine, metrics, params_hash FROM lab_runs"
                    " WHERE hypothesis_id = %s AND hypothesis_version = %s ORDER BY id", (hid, version))
        rows = [dict(zip(("id", "fold", "status", "engine", "metrics", "params_hash"), r, strict=True))
                for r in cur.fetchall()]
    conn.rollback()
    have = {r["params_hash"] for r in rows}
    new = 0
    for pair, (seen, chosen) in sorted(scanned([r for r in rows if r["engine"] != TRIAL_ENGINE]).items()):
        if registry.params_hash({"pair": pair}) in have:
            continue
        registry.record_run(conn, hid, version, {"pair": pair}, engine=TRIAL_ENGINE, status="aborted",
                            metrics={"scan_candidate": True, "blocks_scanned": seen, "blocks_selected": chosen})
        new += 1
    return new


def main(argv: list) -> int:
    if argv != ["trials"]:
        print("usage: python -m lab.setups.h08 trials", file=sys.stderr)
        return 2
    conn = registry.connect()
    try:
        new = record_trials(conn)
        print(f"H08@v1: {new} pair trials recorded, {registry.trial_count(conn, 'H08', 1)} trials in total")
    finally:
        conn.close()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
