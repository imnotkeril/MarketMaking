"""`python -m lab scan`: test every pair of the registered universe on stored bars (INT-P03, SPEC-INTEGRATION M3).

Reads `bars` and `funding_hist` (`LAB_DATA_DSN`, else the stack database, read-only) and stores one `lab_runs` row per
(pair, interval) with `lab.run.record_scan` (`LAB_DSN`, else the stack database), so each one counts as a trial. What is
wrong with the universe (listed late, stopped early: `lab.data.quality`) is printed and stored; it drops no pair. A scan
nominates candidates and nothing else: its verdict is always `no evidence`. `q` is over the n (n - 1) / 2 pairs of one
interval, `q_all` over every candidate of the scan.
"""
from __future__ import annotations

import argparse
import sys
from datetime import datetime, timezone
from pathlib import Path

import yaml

from lab import registry, run
from lab.data import bars, db, quality
from lab.pairs import stats

REPO = Path(__file__).resolve().parents[2]
SPEC = Path(__file__).resolve().parent / "hypotheses" / "S01.yaml"
VERDICT = "no evidence"


def taker_bps(spec) -> float:
    """Taker fee of the verdict tier from the committed fee file of the venue."""
    venue = spec["data_spec"]["venue"]
    tier = spec["engine"]["fees"]["verdict_tier"]
    table = yaml.safe_load((REPO / "config" / "fees" / f"{venue}.yaml").read_text(encoding="utf-8"))
    return float(next(t for t in table["tiers"] if t["id"] == tier)["taker_bps"])


def load_interval(spec, interval, start, end, conn):
    """(closes by symbol, funding by symbol, hash of the frames). A symbol without a single bar stops the scan: it was not
    backfilled, and storing its pairs as failed would count trials that never happened."""
    venue = spec["data_spec"]["venue"]
    series, funding, hashes = {}, {}, []
    for symbol in spec["data_spec"]["instruments"]:
        frame, _ = bars.load(venue, symbol, interval, start, end, conn=conn)
        settled = bars.funding(venue, symbol, start, end, conn=conn)
        series[symbol] = stats.closes(frame)
        if series[symbol].empty:
            raise RuntimeError(f"no {interval} bars of {symbol} on {venue} in [{start}, {end}): run `python -m lab backfill`")
        funding[symbol] = settled
        hashes += [bars.frame_hash(frame), bars.frame_hash(settled)]
    return series, funding, hashes


def universe_lines(spec, start, end, conn):
    """`quality.universe_warning` over the stored bars of every interval of the scan, each line once."""
    venue, coins = spec["data_spec"]["venue"], spec["data_spec"]["instruments"]
    lines = [line for interval in spec["grid"]["axes"]["interval"]["values"]
             for line in quality.universe_warning(coins, start, end, quality.read_store(conn, venue, interval))]
    return [*dict.fromkeys(x for x in lines if x != quality.LIMIT_NOTE), quality.LIMIT_NOTE]


def compute(spec, start, end, conn, log=print):
    """(rows for `record_scan`, digest of the inputs, bars read per interval)."""
    engine = spec["engine"]
    cost = taker_bps(spec) + float(engine["slippage_bps"]["value"])
    by_interval, hashes, read = {}, [], {}
    for interval in spec["grid"]["axes"]["interval"]["values"]:
        series, funding, h = load_interval(spec, interval, start, end, conn)
        hashes += h
        read[interval] = sum(len(s) for s in series.values())
        log(f"{interval}: {len(series)} coins, {read[interval]} traded bars")
        by_interval[interval] = stats.scan_interval(
            list(spec["data_spec"]["instruments"]), series, funding, bar_seconds=bars.step_seconds(interval),
            max_lag=int(engine["adf_max_lag"]["value"]), min_bars=int(engine["min_bars"][interval]),
            entry_z=float(engine["entry_z"]["value"]), exit_z=float(engine["exit_z"]["value"]), order_cost_bps=cost)
    stats.add_q([row for rows in by_interval.values() for row in rows], "q_all")
    rows = [({"pair": pair, "interval": interval}, m) for interval, found in by_interval.items() for pair, m in found]
    return rows, registry.sha256(hashes), read


def table(rows, interval, top=None):
    """The candidates of one interval, best q first: p, q, beta, half-life, net edge."""
    def num(v, fmt):
        return "-" if v is None else format(v, fmt)

    found = [(p["pair"], m) for p, m in rows if p["interval"] == interval]
    ok = sorted((f for f in found if "error" not in f[1]), key=lambda f: (f[1]["q"], f[1]["p"], f[0]))
    out = [f"{interval}: family size {len(found)}, computed {len(ok)}, failed {len(found) - len(ok)}, "
           f"q <= 0.05: {sum(m['q'] <= 0.05 for _, m in ok)}, of them net edge > 0: "
           f"{sum(m['q'] <= 0.05 and (m['net_edge_bps'] or 0) > 0 for _, m in ok)}",
           f"{'pair':<24} {'p':>9} {'q':>9} {'beta':>8} {'half-life':>10} {'net bps':>9} {'bars':>7}"]
    for pair, m in ok[:top]:
        out.append(f"{pair:<24} {m['p']:>9.2e} {m['q']:>9.2e} {m['beta']:>8.3f} {num(m['half_life_bars'], '.1f'):>10} "
                   f"{num(m['net_edge_bps'], '.1f'):>9} {m['n_bars']:>7}")
    return "\n".join(out)


def store(spec, rows, *, window, digest, meta, conn):
    """Register the spec, write one run per candidate and the summary row of the scan."""
    registry.register(conn, spec)
    config_hash = registry.sha256({"spec": registry.spec_hash(spec), "taker_bps": taker_bps(spec)})
    run.record_scan(spec, rows, window=window, config_hash=config_hash, digest=digest, write=run.db_writer(conn))
    return registry.save_result(conn, spec["id"], spec["version"], verdict=VERDICT, metrics=meta)


def main(argv=None):
    ap = argparse.ArgumentParser(prog="python -m lab scan", description=__doc__.splitlines()[0])
    ap.add_argument("spec", nargs="?", default=str(SPEC), help="scan hypothesis file (default: hypotheses/S01.yaml)")
    ap.add_argument("--from", dest="start", help="UTC, default data_spec.from")
    ap.add_argument("--to", dest="end", help="UTC, excluded; default today 00:00")
    ap.add_argument("--top", type=int, default=30, help="table rows per interval (0 = all)")
    ap.add_argument("--dry-run", action="store_true", help="compute and print, store nothing")
    a = ap.parse_args(argv)

    spec = registry.load_spec(a.spec)
    if spec.get("kind") != run.SCAN:
        print(f"lab scan: {spec.get('id')} is not of kind `scan`", file=sys.stderr)
        return 2
    n = len(spec["data_spec"]["instruments"])
    family = n * (n - 1) // 2
    today = datetime.now(timezone.utc).replace(hour=0, minute=0, second=0, microsecond=0)
    start, end = bars.utc(a.start or spec["data_spec"]["from"]), bars.utc(a.end) if a.end else today
    print(f"{spec['id']}@v{spec['version']}: {n} coins, family size {family} = {n}*{n - 1}/2 per interval, "
          f"{spec['grid']['sets']} trials, window [{start:%Y-%m-%d %H:%M}, {end:%Y-%m-%d %H:%M}) UTC")

    if not a.dry_run:
        try:
            registry.connect().close()  # no way to store the result: say so before the long part, not after it
        except RuntimeError as e:
            print(f"lab scan: {e}", file=sys.stderr)
            return 1

    data = db.connect()
    try:
        warnings = universe_lines(spec, start, end, data)
        for line in warnings:
            print(f"universe: {line}")
        rows, digest, read = compute(spec, start, end, data)
    except RuntimeError as e:
        print(f"lab scan: {e}", file=sys.stderr)
        return 1
    finally:
        data.close()

    for interval in spec["grid"]["axes"]["interval"]["values"]:
        print(table(rows, interval, a.top or None))
    if a.dry_run:
        print("dry run: nothing stored")
        return 0

    meta = {"family_size": family, "candidates": len(rows), "window": [start.isoformat(), end.isoformat()],
            "bars_read": read, "failed": sum("error" in m for _, m in rows), "digest": digest, "universe_warning": warnings}
    conn = registry.connect()
    try:
        trials = store(spec, rows, window=(start, end), digest=digest, meta=meta, conn=conn)
    finally:
        conn.close()
    print(f"stored {len(rows)} runs; {spec['id']}@v{spec['version']} now has {trials} trials; verdict: {VERDICT}")
    return 0
