"""`python -m lab quality [--symbols A,B] [--intervals 1h,1d] [--examples N]`: quality flags of the stored bars and funding
(AL-04), per coin and interval, as markdown. Reads only (`lab.data.quality` for what each flag means); changes nothing.
"""
import argparse
import sys

import pandas as pd

from lab.backfill import MAX_FUNDING_GAP
from lab.data import bars, db, quality

HEAD = ("symbol", "interval", "bars", "traded from", "traded to", "holes (missing)", "no volume / flat tail", "spikes",
        "real moves", "volume outliers", "broken", "listing")
COLUMNS = ["open_time", "open", "high", "low", "close", "volume"]
KINDS = ("spikes", "moves", "volume_outliers", "broken")


def _split(values):
    return [v for value in values or [] for v in value.split(",") if v]


def _d(t):
    return "-" if t is None else f"{t:%Y-%m-%d}"


def read(conn, venue, symbol, interval):
    rows = db.rows(conn, "SELECT ts, open, high, low, close, volume FROM bars WHERE venue = %s AND symbol = %s"
                         " AND interval = %s ORDER BY ts", (venue, symbol, interval))
    frame = pd.DataFrame(rows, columns=COLUMNS)
    frame["open_time"] = pd.to_datetime(frame["open_time"], utc=True)
    return frame


def row(symbol, flags, store):
    notes = []
    if symbol in store.traded:
        if late := quality.listed_late(store, symbol):
            notes.append(f"listed later ({late:%Y-%m-%d})")
        if gone := quality.stopped_early(store, symbol):
            notes.append(f"stopped ({gone:%Y-%m-%d})")
    else:
        notes.append("never traded")
    return (symbol, store.interval, flags.bars, _d(flags.first), _d(flags.last), f"{len(flags.holes)} ({flags.missing})",
            f"{flags.no_volume} / {flags.tail}", len(flags.spikes), len(flags.moves), len(flags.volume_outliers),
            len(flags.broken), ", ".join(notes) or "-")


def examples(symbol, interval, flags, n):
    """The first n open times of each kind of flag, and the first n holes."""
    if n <= 0:
        return []
    out = [f"  {symbol} {interval} {kind}: " + ", ".join(f"{t:%Y-%m-%d %H:%M}" for t in getattr(flags, kind)[:n])
           for kind in KINDS if getattr(flags, kind)]
    out += [f"  {symbol} {interval} hole: {a:%Y-%m-%d %H:%M} .. {b:%Y-%m-%d %H:%M} ({k} bars)" for a, b, k in flags.holes[:n]]
    return out


def funding_lines(conn, venue, symbols):
    rows = db.rows(conn, "SELECT symbol, funding_time FROM funding_hist WHERE venue = %s ORDER BY symbol, funding_time",
                   (venue,))
    frame = pd.DataFrame(rows, columns=["symbol", "funding_time"])
    out = ["| symbol | settlements | from | to | holes |", "|---|---|---|---|---|"]
    for symbol, g in frame.groupby("symbol"):
        if symbols and symbol not in symbols:
            continue
        t = pd.to_datetime(g["funding_time"], utc=True)
        out.append(f"| {symbol} | {len(t)} | {_d(t.min())} | {_d(t.max())} |"
                   f" {len(quality.funding_holes(t, pd.Timedelta(MAX_FUNDING_GAP)))} |")
    return out


def report(conn, venue=bars.VENUE, symbols=(), intervals=(), n_examples=0):
    if not intervals:
        intervals = [r[0] for r in db.rows(conn, "SELECT DISTINCT interval FROM bars WHERE venue = %s ORDER BY 1", (venue,))]
    lines, shown, totals = ["| " + " | ".join(HEAD) + " |", "|" + "---|" * len(HEAD)], [], dict.fromkeys(KINDS, 0)
    count = 0
    for interval in intervals:
        store = quality.read_store(conn, venue, interval)
        present = [r[0] for r in db.rows(conn, "SELECT DISTINCT symbol FROM bars WHERE venue = %s AND interval = %s ORDER BY 1",
                                         (venue, interval))]
        for symbol in symbols or present:
            flags = quality.check(read(conn, venue, symbol, interval), interval)
            lines.append("| " + " | ".join(map(str, row(symbol, flags, store))) + " |")
            shown += examples(symbol, interval, flags, n_examples)
            for k in KINDS:
                totals[k] += len(getattr(flags, k))
            count += 1
    lines += ["", f"{count} series. Flagged bars: " + ", ".join(f"{k.replace('_', ' ')} {v}" for k, v in totals.items())
              + f". A return is large above {quality.K_SIGMA:g} robust sigmas; a flag is not an error by itself, nothing"
              " was changed."]
    if shown:
        lines += ["", *shown]
    lines += ["", "Funding:", "", *funding_lines(conn, venue, symbols), "", f"Limit: {quality.LIMIT_NOTE}."]
    return "\n".join(lines)


def main(argv, *, connect=db.connect):
    ap = argparse.ArgumentParser(prog="python -m lab quality")
    ap.add_argument("--venue", default=bars.VENUE)
    ap.add_argument("--symbols", nargs="*", help="default: every symbol stored for the interval")
    ap.add_argument("--intervals", nargs="*", help="default: every stored interval")
    ap.add_argument("--examples", type=int, default=0, help="also print the first N flagged times of each kind")
    a = ap.parse_args(argv)
    conn = connect()
    try:
        if not db.rows(conn, "SELECT to_regclass('bars') IS NOT NULL AND to_regclass('funding_hist') IS NOT NULL")[0][0]:
            print("tables bars / funding_hist are missing: apply migrations/20260101000032_bars.up.sql, then run"
                  " `python -m lab backfill`")
            return 1
        print(report(conn, a.venue, [s.upper() for s in _split(a.symbols)], _split(a.intervals), a.examples))
    finally:
        conn.close()
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
