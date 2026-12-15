"""F3-21: checks the runs of run.sh and prints the tables of REPORT.md.

  python check.py           all checks against results.json; exit code 1 if one fails
  python check.py --write   the same, and stores results.json (digests and numbers) anew

Standard library only. Reads the live database with SELECT in a read-only session.
"""

import csv
import gzip
import json
import math
import subprocess
import sys
from bisect import bisect_right
from datetime import datetime, timedelta, timezone
from decimal import Decimal
from functools import cache
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE / "out"
RESULTS = HERE / "results.json"
INSTANCES = {"grid-sol": ["SOLUSDT"], "cvd-btc": ["BTCUSDT"], "pairs-eth-btc": ["ETHUSDT", "BTCUSDT"]}
HORIZONS = (5, 30, 300)
HOLE_S = 60
HOLD_USD = 3300.0
RETAIL_TAKER = 5e-4
VIP3 = {"maker": Decimal("0.00012"), "taker": Decimal("0.00032")}
SAMPLE = 5
# The mark used for an open position is a float in the database and a decimal in the replay.
MONEY_TOLERANCE = Decimal("0.01")

failures: list[str] = []


def check(ok: bool, what: str) -> None:
    print(("ok    " if ok else "FAIL  ") + what)
    if not ok:
        failures.append(what)


def sql(query: str) -> list[list[str]]:
    cmd = [
        "docker", "exec", "-i", "-e",
        "PGOPTIONS=-c default_transaction_read_only=on -c work_mem=32MB -c max_parallel_workers_per_gather=0",
        "marketmaking-timescaledb-1", "sh", "-c",
        'exec psql -X -q --csv -t -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB"',
    ]
    done = subprocess.run(cmd, input=query, capture_output=True, text=True, encoding="utf-8")
    if done.returncode:
        raise SystemExit(f"database: {done.stderr.strip()}")
    return list(csv.reader(done.stdout.splitlines()))


def when(text: str) -> datetime:
    return datetime.fromisoformat(text.replace("Z", "+00:00"))


def segments() -> dict[str, tuple[datetime, datetime]]:
    rows = (line.split() for line in (HERE / "segments.txt").read_text().splitlines() if line and not line.startswith("#"))
    return {label: (when(a), when(b)) for label, a, b in rows}


@cache
def tops(symbol: str, label: str, span: tuple[datetime, datetime]) -> tuple[list[float], list[float], list[float]]:
    """Epoch seconds, best bid and best ask of every recorded book, exchange time."""
    if span[1] > datetime.now(timezone.utc):
        raise SystemExit(f"segment {label} is not over yet")
    path = OUT / "tops" / f"{symbol}_{label}.csv.gz"
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        rows = sql(
            f"SELECT extract(epoch FROM ts), bid_px[1], ask_px[1] FROM pf_book WHERE venue = 'binance_usdm' "
            f"AND symbol = '{symbol}' AND ts >= '{span[0].isoformat()}' AND ts < '{span[1].isoformat()}' ORDER BY ts;"
        )
        with gzip.open(path, "wt", newline="") as f:
            csv.writer(f).writerows(rows)
    with gzip.open(path, "rt", newline="") as f:
        rows = [[float(x) for x in r] for r in csv.reader(f)]
    return [r[0] for r in rows], [r[1] for r in rows], [r[2] for r in rows]


def read_csv(path: Path) -> list[dict[str, str]]:
    with path.open(newline="") as f:
        return list(csv.DictReader(f))


class Run:
    def __init__(self, path: Path) -> None:
        self.path = path
        self.instance, self.label = path.name.rsplit("_", 1)
        self.summary = json.loads((path / "summary.json").read_text())
        start, end, warmup = (path / "done").read_text().split()
        self.start, self.end, self.warmup = when(start), when(end), int(warmup)
        self.fills = read_csv(path / "fills.csv")
        self.equity = [r for r in read_csv(path / "equity.csv") if when(r["ts"]) >= self.start]
        for f in self.fills:
            f["symbol"] = f["instrument"].split(":")[1]
            f["sign"] = 1 if f["side"] == "buy" else -1

    def d(self, key: str) -> Decimal:
        return Decimal(self.summary["stats"][key])


def check_windows(segs: dict) -> None:
    for symbol in ("SOLUSDT", "BTCUSDT", "ETHUSDT"):
        worst = max((b - a, label) for label, span in segs.items() for t in [tops(symbol, label, span)[0]]
                    for a, b in zip([span[0].timestamp(), *t], [*t, span[1].timestamp()]))
        check(worst[0] <= HOLE_S, f"{symbol}: longest book gap inside the segments {worst[0]:.1f} s (segment {worst[1]})")


def check_money(run: Run) -> None:
    """The split as the engine states it, and the equity again from the fills and the last recorded mark."""
    s, name = run.summary, run.path.name
    parts = run.d("spread") + run.d("inventory") - run.d("fees") + run.d("funding")
    change = Decimal(s["equity"]) - Decimal(s["deposit"])
    cash, held = Decimal(0), dict.fromkeys(INSTANCES[run.instance], Decimal(0))
    for f in run.fills:
        cash -= f["sign"] * Decimal(f["price"]) * Decimal(f["qty"]) + Decimal(f["fee"])
        held[f["symbol"]] += f["sign"] * Decimal(f["qty"])
    for symbol, qty in held.items():
        if qty:
            mark = sql(f"SELECT mark FROM pf_mark WHERE venue = 'binance_usdm' AND symbol = '{symbol}' "
                       f"AND ts < '{run.end.isoformat()}' ORDER BY ts DESC LIMIT 1;")[0][0]
            cash += qty * Decimal(mark)
    own = cash + run.d("funding")
    gap = max(abs(parts - change), abs(run.d("pnl") - change))
    ok = gap <= Decimal("0.000001") and run.d("unattributed") == 0 and abs(own - change) <= MONEY_TOLERANCE
    check(ok, f"{name}: split {parts:.4f} = equity change {change:.4f}, from the fills {own:.4f}")


def check_fills(instance: str, runs: list[Run]) -> None:
    """A print at or through the price for a passive fill, a book level at the price for an aggressive one."""
    fills = [(r, f) for r in runs for f in r.fills]
    n = min(SAMPLE, len(fills))
    picked = [fills[i * (len(fills) - 1) // max(n - 1, 1)] for i in range(n)]
    good = 0
    for run, f in picked:
        t, px = when(f["ts"]), float(f["price"])
        span = f"ts >= '{(t - timedelta(seconds=3)).isoformat()}' AND ts < '{(t + timedelta(seconds=1)).isoformat()}'"
        where = f"venue = 'binance_usdm' AND symbol = '{f['symbol']}' AND {span}"
        if f["role"] == "maker":
            side, cmp = ("sell", "<=") if f["side"] == "buy" else ("buy", ">=")
            found = int(sql(f"SELECT count(*) FROM pf_trades WHERE {where} AND side = '{side}' AND px {cmp} {px!r};")[0][0])
            what = f"{side} prints at or through"
        else:
            column = "ask_px" if f["side"] == "buy" else "bid_px"
            found = int(sql(f"SELECT count(*) FROM pf_book WHERE {where} AND {px!r} = ANY({column});")[0][0])
            what = f"books with the level in {column}"
        good += found > 0
        print(f"      {run.path.name} {f['ts']} {f['side']} {f['qty']} at {f['price']} {f['role']}: {found} {what}")
    check(n == SAMPLE and good == n, f"{instance}: {good} of {n} sampled fills have a print or a level at their price")


def markouts(runs: list[Run], segs: dict) -> dict:
    """Notional-weighted bps per role and horizon."""
    sums: dict = {}
    for run in runs:
        for f in run.fills:
            t, bid, ask = tops(f["symbol"], run.label, segs[run.label])
            for h in HORIZONS:
                due = when(f["ts"]).timestamp() + h
                i = bisect_right(t, due) - 1
                if i < 0 or due > t[-1] or due - t[i] > 5:
                    continue
                px, qty = float(f["price"]), float(f["qty"])
                bps = f["sign"] * ((bid[i] + ask[i]) / 2 / px - 1) * 1e4
                a = sums.setdefault(f"{f['role']}_{h}s", [0.0, 0.0, 0])
                a[0] += bps * px * qty
                a[1] += px * qty
                a[2] += 1
    return {k: {"bps": round(v[0] / v[1], 2), "fills": v[2]} for k, v in sorted(sums.items())}


def realism(runs: list[Run]) -> dict:
    """How much of the result hangs on the fill model, measured on the recorded prints.

    Taker fills meet a book that is up to 1 s old: the same fills at the first print of the same aggressor side at or after the fill.
    Passive fills deeper than the shown book start without a queue ahead: the notional whose price also traded through, from 1 s before
    to 60 s after the fill. Those would have been filled behind any queue.
    """
    fills = [f for r in runs for f in r.fills]
    out: dict = {}
    for role in ("taker", "maker"):
        mine = [f for f in fills if f["role"] == role]
        if not mine:
            continue
        values = ",".join(f"({i}, '{f['symbol']}', '{f['ts']}'::timestamptz, '{f['side']}', {f['price']}::float8)" for i, f in enumerate(mine))
        head = f"SELECT f.i, p.px FROM (VALUES {values}) f(i, symbol, ts, side, px) LEFT JOIN LATERAL (SELECT px FROM pf_trades t " \
               "WHERE t.venue = 'binance_usdm' AND t.symbol = f.symbol AND "
        if role == "taker":
            tail = "t.ts >= f.ts AND t.ts < f.ts + interval '5 s' AND t.side = f.side ORDER BY t.ts, length(t.trade_id), t.trade_id LIMIT 1"
        else:
            tail = "t.ts >= f.ts - interval '1 s' AND t.ts < f.ts + interval '60 s' " \
                   "AND CASE f.side WHEN 'buy' THEN t.px < f.px ELSE t.px > f.px END LIMIT 1"
        price = {int(i): px for i, px in sql(head + tail + ") p ON true ORDER BY f.i;")}
        notional = sum(float(f["price"]) * float(f["qty"]) for f in mine)
        hit = [(f, float(price[i])) for i, f in enumerate(mine) if price[i]]
        if role == "taker":
            worse = sum(f["sign"] * (px - float(f["price"])) * float(f["qty"]) for f, px in hit)
            out["taker_at_next_print"] = {"fills": len(hit), "of": len(mine), "pnl_change": round(-worse, 2),
                                          "bps": round(-worse / notional * 1e4, 2)}
        else:
            through = sum(float(f["price"]) * float(f["qty"]) for f, _ in hit)
            out["maker_traded_through"] = {"fills": len(hit), "of": len(mine), "share_of_notional": round(through / notional, 4)}
    return out


def trips(run: Run) -> list[float]:
    """P&L after fees, without funding, of every trip from flat to flat over all legs."""
    out, held, cash = [], {}, Decimal(0)
    for f in run.fills:
        cash -= f["sign"] * Decimal(f["price"]) * Decimal(f["qty"]) + Decimal(f["fee"])
        held[f["symbol"]] = held.get(f["symbol"], Decimal(0)) + f["sign"] * Decimal(f["qty"])
        if not any(held.values()):
            out.append(float(cash))
            cash = Decimal(0)
    return out


def drawdown(values: list[float]) -> float:
    peak, worst = 0.0, 0.0
    for v in values:
        peak = max(peak, v)
        worst = max(worst, peak - v)
    return worst


def aggregate(runs: list[Run], segs: dict) -> dict:
    total = lambda key: float(sum(r.d(key) for r in runs))  # noqa: E731
    count = lambda key: sum(r.summary[key] for r in runs)  # noqa: E731
    hourly, chained, base = [], [], 0.0
    for r in runs:
        curve = [float(Decimal(p["equity"]) - Decimal(r.summary["deposit"])) for p in r.equity]
        chained += [base + v for v in curve]
        points = [0.0, *curve[60::60]]
        if (len(curve) - 1) % 60:
            points.append(curve[-1])
        hourly += [b - a for a, b in zip(points, points[1:])]
        base += curve[-1]
    mean = sum(hourly) / len(hourly)
    sd = math.sqrt(sum((x - mean) ** 2 for x in hourly) / (len(hourly) - 1))
    se = sd * math.sqrt(len(hourly))
    done = [x for r in runs for x in trips(r)]
    turnover = {role: sum(Decimal(f["price"]) * Decimal(f["qty"]) for r in runs for f in r.fills if f["role"] == role) for role in VIP3}
    notional = float(sum(turnover.values()))
    pnl = total("pnl")
    refused: dict = {}
    for r in runs:
        for code, n in r.summary["refused"].items():
            refused[code] = refused.get(code, 0) + n
    return {
        "hours": round(sum((r.end - r.start).total_seconds() for r in runs) / 3600, 2),
        "orders": count("orders"), "refused": refused, "holes": count("holes"),
        "fills": count("fills"), "maker_fills": count("maker_fills"), "notional": round(notional, 2),
        "pnl": round(pnl, 2), "spread": round(total("spread"), 2), "inventory": round(total("inventory"), 2),
        "fees": round(total("fees"), 2), "funding": round(total("funding"), 2),
        "pnl_retail": round(float(sum(Decimal(r.summary["stats"]["equity_retail"]) - Decimal(r.summary["deposit"]) for r in runs)), 2),
        "pnl_at_vip3_fees": round(pnl + total("fees") - float(sum(turnover[k] * v for k, v in VIP3.items())), 2),
        "pnl_before_fees": round(pnl + total("fees"), 2),
        "bps_of_notional": round(pnl / notional * 1e4, 2) if notional else None,
        "max_drawdown_in_a_segment": round(max(float(r.d("max_drawdown")) for r in runs), 2),
        "max_drawdown_chained": round(drawdown(chained), 2),
        "trips": len(done), "trips_won": sum(x > 0 for x in done),
        "hourly_sd": round(sd, 3), "se_of_total": round(se, 2), "detectable": round(2.8 * se, 2),
        "open_at_end": {r.label: r.summary["positions"] for r in runs if r.summary["positions"]},
        "states": sorted({json.dumps(r.summary["state"]) for r in runs}),
        "markouts": markouts(runs, segs),
        "realism": realism(runs),
        "engine_maker_markouts": {r.label: r.summary["stats"]["markouts"] for r in runs},
        "per_segment": {
            r.label: {
                "digest": r.summary["digest"], "fills": r.summary["fills"], "pnl": round(float(r.d("pnl")), 2),
                "fees": round(float(r.d("fees")), 2), "max_drawdown": round(float(r.d("max_drawdown")), 2),
            } for r in runs
        },
    }


def hold(segs: dict) -> dict:
    out = {}
    for label, span in segs.items():
        _, bid, ask = tops("SOLUSDT", label, span)
        qty = HOLD_USD / ask[0]
        curve = [qty * (b - ask[0]) for b in bid]
        out[label] = {
            "move_pct": round((bid[-1] / ask[0] - 1) * 100, 2),
            "range_pct": round((max(ask) / min(bid) - 1) * 100, 2),
            "pnl": round(curve[-1] - RETAIL_TAKER * qty * (ask[0] + bid[-1]), 2),
            "max_drawdown": round(drawdown(curve), 2),
        }
    return out


def main() -> int:
    segs = segments()
    by_run = {n: {p.parent.name: Run(p.parent) for p in sorted((OUT / n).glob("*/done"))} for n in ("run1", "run2")}
    first, second = by_run["run1"], by_run["run2"]
    expected = {f"{i}_{l}" for i in INSTANCES for l, (a, b) in segs.items()
                if i != "pairs-eth-btc" or b - a >= timedelta(hours=9)}
    check(set(first) == set(second) == expected, f"{len(expected)} runs, each done twice")
    check_windows(segs)
    for name, run in first.items():
        other = second[name]
        same = run.summary == other.summary and all(
            (run.path / f).read_bytes() == (other.path / f).read_bytes() for f in ("fills.csv", "equity.csv", "markouts.csv"))
        check(same, f"{name}: digest {run.summary['digest'][:16]} and all outputs repeat")
        check_money(run)

    results: dict = {"binary_commit": (OUT / "binary_commit.txt").read_text().strip(), "hold": hold(segs)}
    for instance in INSTANCES:
        runs = [r for r in first.values() if r.instance == instance]
        check_fills(instance, runs)
        results[instance] = aggregate(runs, segs)
    if "--write" in sys.argv[1:]:
        RESULTS.write_text(json.dumps(results, indent=1) + "\n", newline="\n")
    print(json.dumps(results, indent=1))
    stored = json.loads(RESULTS.read_text()) if RESULTS.exists() else None
    check(stored == json.loads(json.dumps(results)), "digests and numbers equal results.json")
    print(f"{len(failures)} checks failed" if failures else "all checks passed")
    return bool(failures)


if __name__ == "__main__":
    sys.exit(main())
