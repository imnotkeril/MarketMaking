"""Orders that the position cap per venue removes, apart from a fault of the port (F3-34).

    python cap_share.py [--runs DIR]

Three sides on the same books and the same fill model, orders at rest and notional:

- control: the old engine, no cap (`closed/`, backtest --control closed)
- no cap:  `replay` of this commit with nocap.patch (`new_f334nocap/`), a diagnostic build that is never shipped
- new:     `replay` as it is (`new/`)

no cap against control = what the port does differently; new against no cap = what the cap removes.

The diagnostic runs: git apply nocap.patch, build `replay` as replay_f334nocap, git checkout the two files, then
NEW_TAG=f334nocap closed_loop.sh, and closed_loop.sh once more to put the runs of the real build back.
"""

from __future__ import annotations

import argparse
import gzip
import json
import re
from collections import Counter
from pathlib import Path

import pandas as pd

from agg import RUNS, VENUES

REAL, NO_CAP = "new/replay_f334.done", "new_f334nocap/replay_f334nocap.done"


def orders(path: Path) -> tuple[Counter[str], int]:
    """Orders that came to rest per venue, and refusals of the risk gate."""
    venue_of: dict[str, str] = {}
    acks: Counter[str] = Counter()
    refused = 0
    with gzip.open(path, "rt", encoding="utf-8") as log:
        for line in log:
            _, kind, rest = line.split(" ", 2)
            if kind == "Intent":
                order = json.loads(rest)
                on = order["instrument"]
                venue_of[order["client_id"]] = (on["venue"] if isinstance(on, dict) else on).split("_")[0]
            elif kind == "Refused":
                refused += 1
            elif '"type":"ack"' in line and (m := re.search(r'"client_id":"([^"]+)"', line)):
                acks[venue_of[m[1]]] += 1
    return acks, refused


def replay_side(path: Path) -> tuple[Counter[str], int, dict[str, float], dict[str, float]]:
    """Orders, refusals, notional and largest position (USD at the last fill price) per venue."""
    acks, refused = orders(path / "orders.log.gz")
    fills = pd.read_csv(path / "fills.csv")
    venue = fills["instrument"].str.split("_").str[0]
    signed = fills["qty"].where(fills["side"] == "buy", -fills["qty"])
    notional = (fills["price"] * fills["qty"]).groupby(venue).sum().to_dict()
    largest = {v: float((signed[venue == v].cumsum() * fills["price"][venue == v]).abs().max()) for v in VENUES}
    return acks, refused, notional, largest


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--runs", type=Path, default=RUNS)
    runs: Path = parser.parse_args().runs
    rows = []
    for done in sorted(runs.glob("*_w*/done")):
        d = done.parent
        if not ((d / REAL).is_file() and (d / NO_CAP).is_file()):
            print(f"skipped, a side is missing: {d.name}")
            continue
        shown = next(s for s in (d / "closed" / "summary.txt").read_text(encoding="utf-8").splitlines() if s.startswith("orders below"))
        control = {v: int(n) for v, n in re.findall(r"(\w+) \d+/(\d+)", shown)}
        old = pd.read_csv(d / "closed" / "fills.csv")
        old_usd = (old["price"] * old["size"]).groupby(old["venue"]).sum().to_dict()
        new, refused, usd, top = replay_side(d / "new")
        free, free_refused, free_usd, free_top = replay_side(d / "new_f334nocap")
        rows += [{"pair": d.name[:3], "run": d.name, "venue": v, "control": control[v], "no cap": free[v], "new": new[v],
                  "control usd": old_usd.get(v, 0.0), "no cap usd": free_usd.get(v, 0.0), "new usd": usd.get(v, 0.0),
                  "largest no cap": free_top[v], "largest new": top[v], "refused": refused, "refused no cap": free_refused} for v in VENUES]
    t = pd.DataFrame(rows)
    t.to_csv(runs / "cap_share.csv", index=False)
    once = t.drop_duplicates("run")
    print(f"{len(once)} runs, refusals of the risk gate: new {once['refused'].sum()}, no cap {once['refused no cap'].sum()}")

    def table(keys: list[str]) -> pd.DataFrame:
        s = t.groupby(keys)[["control", "no cap", "new", "control usd", "no cap usd", "new usd"]].sum()
        out = s[["control", "no cap", "new"]].copy()
        out["port %"] = (s["no cap"] / s["control"] - 1) * 100
        out["cap %"] = (s["new"] / s["no cap"] - 1) * 100
        out["port usd %"] = (s["no cap usd"] / s["control usd"] - 1) * 100
        out["cap usd %"] = (s["new usd"] / s["no cap usd"] - 1) * 100
        out["largest no cap"] = t.groupby(keys)["largest no cap"].max()
        out["largest new"] = t.groupby(keys)["largest new"].max()
        return out.round(2)

    print(table(["pair"]).to_string())
    print(table(["pair", "venue"]).to_string())
    per_run = t.groupby("run")[["control", "no cap", "new", "control usd", "no cap usd"]].sum()
    port = (per_run["no cap"] / per_run["control"] - 1) * 100
    usd = (per_run["no cap usd"] / per_run["control usd"] - 1) * 100
    print(f"port, single runs: orders {port.min():+.2f} to {port.max():+.2f} %, notional {usd.min():+.2f} to {usd.max():+.2f} %, "
          f"runs with equal notional (0.01 %): {(usd.abs() < 0.01).sum()}")


if __name__ == "__main__":
    main()
