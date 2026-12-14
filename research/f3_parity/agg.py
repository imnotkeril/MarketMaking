"""L3 closed loop (F3-17): table and verdict over the runs of closed_loop.sh.

    python agg.py [--gate] [--runs DIR]

Every number of both sides is computed here, by one formula, from the fills and the recorded books (`mids/`):
`backtest` and `replay` define edge and markout differently (mean mid of the venues / mid of the own venue).

- orders:   orders that came to rest, from the start of the warmup (`backtest` has no other count)
- fills, notional, venue share (of the notional), edge, markout, net: window [from, to) by arrival time
- edge:     notional weighted, against the mean fresh mid when the order was decided
- markout:  notional weighted, against the mean fresh mid 5 s after the arrival, sampled every 250 ms as in `backtest`
- net:      cash of the fills and fees plus the change in value of the inventory, marked at both ends

Gap = mean over the runs of a pair, new against old. Standard error: the warmups of one window share their data, so it
comes from the window means (n = 8), not from the single runs.

--gate, exit 0: each gap is inside its tolerance (docs/plan.md, F3 parity table, level L3) or the fill-model control
shows the same gap. "Same" = new against the control is inside that tolerance, with the control (`shadow/`: the old
command stream through `PaperExecution`) in the place of the old side. Without a control no miss is excused.
"""

from __future__ import annotations

import argparse
import gzip
import re
import sys
from dataclasses import dataclass
from pathlib import Path

import numpy as np
import pandas as pd

HERE = Path(__file__).resolve().parent
RUNS = HERE.parent / "s3_backtest" / "out" / "closed_loop"
VENUES = ("binance", "coinbase", "kraken")
SAMPLE_US = 250_000
STALE_US = 501_000  # whole milliseconds <= 500
MAX_SAMPLE_GAP_US = 2_001_000
MINUTE_US = 60_000_000
RUN_COUNT = 48

# docs/plan.md, "MM parity = four levels", L3. Fixed before the first run.
RELATIVE = {"orders": 0.05, "fills": 0.10, "notional": 0.10}
ABSOLUTE = {"share_binance": 5.0, "share_coinbase": 5.0, "share_kraken": 5.0, "edge": 0.3, "markout_5s": 0.5}
UNGATED = ("net",)
UNITS = {"share_binance": "pp", "share_coinbase": "pp", "share_kraken": "pp", "edge": "bps", "markout_5s": "bps", "net": "bps"}
# Recomputed numbers of the old side against those `backtest` wrote itself, bps.
RECOMPUTE_LIMIT = 0.05


def us(column: pd.Series) -> np.ndarray:
    return pd.to_datetime(column, format="ISO8601", utc=True).dt.tz_localize(None).to_numpy("datetime64[us]").astype("int64")


def stamp(text: str) -> int:
    return int(us(pd.Series([text]))[0])


class Mids:
    """Mean of the fresh venue mids at any time, as `FreshMids` and the engine take it."""

    def __init__(self, path: Path) -> None:
        rows = pd.read_csv(path, header=None, names=["ts", "venue", "mid"]).dropna()
        self.venues = [(g["ts"].to_numpy(), g["mid"].to_numpy()) for _, g in rows.groupby("venue")]

    def at(self, when: np.ndarray) -> np.ndarray:
        total, count = np.zeros(len(when)), np.zeros(len(when))
        for ts, mid in self.venues:
            i = np.searchsorted(ts, when, side="right") - 1
            fresh = (i >= 0) & (when - ts[np.maximum(i, 0)] < STALE_US)
            total += np.where(fresh, mid[np.maximum(i, 0)], 0.0)
            count += fresh
        return np.divide(total, count, out=np.full(len(when), np.nan), where=count > 0)

    def sampled(self, start: int, when: np.ndarray) -> np.ndarray:
        """The last 250 ms sample at or before `when` that has a mid, if it is not older than 2 s."""
        k = (when - start) // SAMPLE_US
        out = np.full(len(when), np.nan)
        for back in range(MAX_SAMPLE_GAP_US // SAMPLE_US + 1):
            at = start + (k - back) * SAMPLE_US
            todo = np.isnan(out) & (when - at < MAX_SAMPLE_GAP_US) & (at >= start)
            if not todo.any():
                break
            out[todo] = self.at(at[todo])
        return out


@dataclass
class Span:
    start: int
    begin: int
    end: int


def old_fills(path: Path) -> pd.DataFrame:
    f = pd.read_csv(path)
    sign = np.where(f["side"].str.lower() == "buy", 1.0, -1.0)
    return pd.DataFrame({
        "at": us(f["arrival"]), "venue": f["venue"], "sign": sign, "price": f["price"], "size": f["size"], "fee": f["fee"],
        "quote_mid": f["mid_at_quote"].fillna(f["mid_at_fill"]),
    })


def new_orders(path: Path) -> tuple[pd.Series, int, dict[str, int]]:
    """Decision time per client id, orders that came to rest, refusals and rejects."""
    intent = re.compile(r'^(\S+) Intent \{"client_id":"([^"]+)"')
    decided: dict[str, str] = {}
    acks = 0
    turned_down: dict[str, int] = {}
    with gzip.open(path, "rt", encoding="utf-8") as log:
        for line in log:
            if m := intent.match(line):
                decided[m[2]] = m[1]
            elif '"type":"ack"' in line:
                acks += 1
            elif '"type":"reject"' in line:
                turned_down["reject"] = turned_down.get("reject", 0) + 1
            elif " Refused " in line:
                turned_down["refused"] = turned_down.get("refused", 0) + 1
    times = pd.Series(list(decided.values()), index=list(decided.keys()))
    return pd.Series(us(times), index=times.index), acks, turned_down


def new_fills(path: Path, decided: pd.Series, mids: Mids) -> pd.DataFrame:
    f = pd.read_csv(path)
    sign = np.where(f["side"] == "buy", 1.0, -1.0)
    return pd.DataFrame({
        "at": us(f["ts"]), "venue": f["instrument"].str.split("_").str[0], "sign": sign, "price": f["price"], "size": f["qty"],
        "fee": f["fee"], "quote_mid": mids.at(decided.loc[f["client_id"]].to_numpy()),
    })


def shadow_fills(path: Path, mids: Mids) -> pd.DataFrame:
    f = pd.read_csv(path)
    return pd.DataFrame({
        "at": us(f["ts"]), "venue": f["venue"], "sign": np.where(f["side"] == "Buy", 1.0, -1.0), "price": f["price"], "size": f["size"],
        "fee": f["fee"], "quote_mid": mids.at(us(f["decided"])),
    })


def measure(fills: pd.DataFrame, orders: float, mids: Mids, span: Span) -> dict[str, float]:
    signed = fills["sign"] * fills["size"]
    before = float(signed[fills["at"] < span.begin].sum())
    f = fills[(fills["at"] >= span.begin) & (fills["at"] < span.end)]
    signed = f["sign"] * f["size"]
    usd = f["price"] * f["size"]
    notional = float(usd.sum())
    later = mids.sampled(span.start, f["at"].to_numpy() + 5_000_000)
    known = ~np.isnan(later)
    edge = signed * (f["quote_mid"] - f["price"])
    moved = signed * (later - f["price"])
    first, last = mids.sampled(span.start, np.array([span.begin, span.end - 1]))
    cash = -float((signed * f["price"] + f["fee"]).sum())
    net = cash + (before + float(signed.sum())) * last - before * first
    out = {
        "orders": float(orders), "fills": float(len(f)), "notional": notional,
        "edge": float(np.nansum(edge)) / notional * 1e4,
        "markout_5s": float(moved[known].sum()) / float(usd[known].sum()) * 1e4,
        "net": net / notional * 1e4,
    }
    for v in VENUES:
        out[f"share_{v}"] = float(usd[f["venue"] == v].sum()) / notional * 100.0
    return out


def resting(summary: Path) -> int:
    line = next(s for s in summary.read_text(encoding="utf-8").splitlines() if s.startswith("orders below the shown book"))
    return sum(int(n) for n in re.findall(r"/(\d+)", line))


def load(runs: Path) -> tuple[pd.DataFrame, pd.DataFrame]:
    """One row per run and side, and the check of the recomputed old numbers."""
    rows, checks = [], []
    cache: dict[str, Mids] = {}
    for done in sorted(runs.glob("*_w*/done")):
        d = done.parent
        pair, label, warm = re.fullmatch(r"(\w+?)_(\w+)_w(\d+)", d.name).groups()  # type: ignore[union-attr]
        key = f"{pair}_{label}"
        mids = cache.setdefault(key, Mids(runs / "mids" / f"{key}.csv.gz"))
        run = pd.read_csv(d / "old" / "run.csv").iloc[0]
        begin, end = stamp(run["from"]), stamp(run["to"])
        span = Span(begin - int(warm) * MINUTE_US, begin, end)
        name = {"pair": pair, "window": label, "warmup": int(warm)}

        old = measure(old_fills(d / "old" / "fills.csv"), resting(d / "old" / "summary.txt"), mids, span)
        decided, acks, turned_down = new_orders(d / "new" / "orders.log.gz")
        new = measure(new_fills(d / "new" / "fills.csv", decided, mids), acks, mids, span)
        rows += [{**name, "side": "old", **old}, {**name, "side": "new", **new, **turned_down}]
        if (d / "shadow" / "done").is_file():
            orders = int(pd.read_csv(d / "shadow" / "shadow_orders.csv")["orders"].sum())
            rows.append({**name, "side": "shadow", **measure(shadow_fills(d / "shadow" / "shadow_fills.csv", mids), orders, mids, span)})
        if (d / "closed" / "done").is_file():
            fills = old_fills(d / "closed" / "fills.csv")
            rows.append({**name, "side": "closed", **measure(fills, resting(d / "closed" / "summary.txt"), mids, span)})

        said = pd.read_csv(d / "old" / "attribution.csv").iloc[0]
        checks.append({**name, "fills": old["fills"] - said["fills"], "edge": old["edge"] - said["edge_bps"],
                       "markout_5s": old["markout_5s"] - said["markout_5s_bps"], "net": old["net"] - run["mtm_net_bps"]})
    return pd.DataFrame(rows), pd.DataFrame(checks)


@dataclass
class Gap:
    old: float
    new: float
    gap: float
    error: float

    def text(self, metric: str) -> str:
        unit = UNITS.get(metric, "%")
        return f"{self.gap:+.2f} +-{self.error:.2f} {unit}"


def compare(runs: pd.DataFrame, pair: str, metric: str, base: str, side: str) -> Gap | None:
    """Mean of `side` against mean of `base`, percent for counts, plain difference otherwise."""
    t = runs[runs["pair"] == pair].pivot(index=["window", "warmup"], columns="side", values=metric)
    if base not in t or side not in t or t[[base, side]].isna().any().any():
        return None
    old, new = t[base], t[side]
    scale = 100.0 / old.mean() if metric in RELATIVE else 1.0
    per_window = ((new - old) * scale).groupby("window").mean()
    return Gap(old.mean(), new.mean(), (new.mean() - old.mean()) * scale, per_window.std(ddof=1) / np.sqrt(len(per_window)))


def limit_of(metric: str) -> float | None:
    return RELATIVE[metric] * 100.0 if metric in RELATIVE else ABSOLUTE.get(metric)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--gate", action="store_true")
    parser.add_argument("--runs", type=Path, default=RUNS)
    args = parser.parse_args()

    runs, checks = load(args.runs)
    if runs.empty:
        print(f"no finished runs in {args.runs}")
        return 1
    runs.to_csv(args.runs / "runs.csv", index=False)
    count = len(checks)
    ok = count == RUN_COUNT
    print(f"runs: {count} of {RUN_COUNT}" + ("" if ok else "  <- INCOMPLETE"))
    worst = checks[["edge", "markout_5s", "net"]].abs().max()
    print(f"old side recomputed against backtest's own numbers, largest difference: fills {checks['fills'].abs().max():.0f}, "
          + ", ".join(f"{k} {v:.4f} bps" for k, v in worst.items()))
    if (worst > RECOMPUTE_LIMIT).any():
        print(f"  <- above {RECOMPUTE_LIMIT} bps: the formulas here do not reproduce backtest")
        ok = False

    for pair in sorted(runs["pair"].unique()):
        print(f"\n{pair}: mean per run")
        print(f"{'metric':<15}{'old':>12}{'new':>12}  {'new - old (s.e.)':<26}{'limit':>7}  {'shadow - old':<26}{'new - shadow':<26}"
              f"{'new - closed':<26}verdict")
        for metric in [*RELATIVE, *ABSOLUTE, *UNGATED]:
            gap = compare(runs, pair, metric, "old", "new")
            if gap is None:
                print(f"{metric:<15} missing values")
                ok = False
                continue
            control = compare(runs, pair, metric, "old", "shadow")
            rest = compare(runs, pair, metric, "shadow", "new")
            closed = compare(runs, pair, metric, "closed", "new")
            limit = limit_of(metric)
            if limit is None:
                verdict = "not gated"
            elif abs(gap.gap) <= limit:
                verdict = "inside"
            elif rest is not None and abs(rest.gap) <= limit:
                verdict = "miss, same in the fill-model control"
            else:
                verdict = "MISS" if rest is not None else "MISS (no control)"
                ok = False
            cells = [g.text(metric) if g else "-" for g in (control, rest, closed)]
            print(f"{metric:<15}{gap.old:>12.2f}{gap.new:>12.2f}  {gap.text(metric):<26}{'' if limit is None else f'{limit:g}':>7}  "
                  + "".join(f"{c:<26}" for c in cells) + verdict)
    print("\nL3 closed loop: " + ("PASSED" if ok else "NOT PASSED"))
    return 0 if ok or not args.gate else 1


if __name__ == "__main__":
    sys.exit(main())
