"""Data inventory of the lab (F4-01): the tables of research/lab/DATA.md, recomputed from the database and LAT-02 files.

    python -m lab.data.inventory [--until 2026-12-15T15:00Z] > inventory.md

Read-only. Heavy on the database for a minute or two (counts over compressed chunks); run it rarely.
"""
import argparse
from collections import Counter
from datetime import datetime, timezone

import pandas as pd

from . import db, lat02, pf

PF_TS_LOCAL = ("pf_book", "pf_bbo", "pf_trades", "pf_liquidations")
PF_OTHER = ("pf_mark", "pf_funding", "pf_oi", "pf_gaps", "pf_clock")
HOLE_S = pf.HOLE_S


def md(df):
    cols = list(df.columns)
    lines = ["| " + " | ".join(map(str, cols)) + " |", "|" + "---|" * len(cols)]
    lines += ["| " + " | ".join(str(v) for v in row) + " |" for row in df.itertuples(index=False)]
    return "\n".join(lines)


def t(x):
    return pd.Timestamp(x).strftime("%m-%d %H:%M:%S")


def table_rows(conn, until):
    out = []
    for name in PF_TS_LOCAL + PF_OTHER + ("md_book", "md_trades"):
        sym = "0" if name == "pf_clock" else "count(DISTINCT symbol)"  # pf_clock is per venue
        r = db.frame(conn, f"SELECT venue, {sym} AS instruments, count(*) AS rows, min(ts) AS first, "
                           f"max(ts) AS last FROM {name} WHERE ts < %s GROUP BY venue ORDER BY venue", (until,))
        for row in r.itertuples(index=False):
            out.append({"table": name, "venue": row.venue, "instruments": row.instruments, "rows": row.rows,
                        "first": t(row.first), "last": t(row.last)})
    return pd.DataFrame(out)


def per_hour(conn, table, until):
    """Rows per instrument per UTC hour, summarised: hours with rows, median and minimum rows in those hours."""
    h = db.frame(conn, f"SELECT venue, symbol, date_trunc('hour', ts) AS hour, count(*) AS n FROM {table} "
                       f"WHERE ts < %s GROUP BY 1, 2, 3", (until,))
    g = h.groupby(["venue", "symbol"])["n"]
    return pd.DataFrame({"hours": g.size(), "median_per_h": g.median().round(0).astype(int), "min_per_h": g.min(),
                         "rows": g.sum()}).reset_index()


def venue_holes(conn, table, venue, since, until, clock):
    if table == "pf_book":
        runs = pf.book_runs(conn, venue, since, until, clock=clock)
    else:  # 250 ms books over weeks: minute resolution (a run = consecutive minutes with rows)
        sql = f"""
            WITH m AS (SELECT DISTINCT date_trunc('minute', {clock}) AS c FROM {table}
                       WHERE venue = %(venue)s AND ts >= %(a)s AND ts < %(b)s),
            g AS (SELECT c, CASE WHEN c - lag(c) OVER (ORDER BY c) > interval '1 minute' THEN 1 ELSE 0 END AS brk FROM m),
            r AS (SELECT c, sum(brk) OVER (ORDER BY c) AS run FROM g)
            SELECT min(c), max(c) + interval '1 minute', count(*) FROM r GROUP BY run ORDER BY 1"""
        runs = [pf.Run(a, b, n) for a, b, n in db.rows(conn, sql, {"venue": venue, "a": since, "b": until})]
    return runs


def compression(conn):
    """Compressed bytes per recorded day of pf_book / pf_bbo (compressed chunks only; day = 1440 recorded minutes)."""
    out = []
    for name in ("pf_book", "pf_bbo"):
        stats = db.frame(conn, f"""
            SELECT c.range_start AS day, s.after_compression_total_bytes AS after, s.before_compression_total_bytes AS before
            FROM chunk_compression_stats('{name}') s JOIN timescaledb_information.chunks c
              ON c.chunk_name = s.chunk_name AND c.chunk_schema = s.chunk_schema
            WHERE s.compression_status = 'Compressed' ORDER BY 1""")
        for row in stats.itertuples(index=False):
            minutes = db.rows(conn, f"SELECT count(DISTINCT date_trunc('minute', ts)) FROM {name} WHERE ts >= %s AND "
                                    f"ts < %s + interval '1 day'", (row.day, row.day))[0][0]
            out.append({"table": name, "day": pd.Timestamp(row.day).strftime("%Y-%m-%d"), "recorded_min": minutes,
                        "before_MB": round(row.before / 1e6, 1), "after_MB": round(row.after / 1e6, 1),
                        "GB_per_recorded_day": round(row.after / minutes * 1440 / 1e9, 3) if minutes else None})
    return pd.DataFrame(out)


def lat02_summary():
    root = lat02.data_dir()
    size, hours = Counter(), {}
    for p in root.glob("2*/*.jsonl.zst"):
        sym, kind, rest = p.name.split("-", 2)
        size[(rest[:8], sym, kind)] += p.stat().st_size
        hours.setdefault(sym, set()).add(rest[:11])
    days = pd.DataFrame([{"day": d, "symbol": s, "kind": k, "MB": round(b / 1e6, 1)} for (d, s, k), b in sorted(size.items())])
    ev = lat02.meta(root)
    count = Counter(e["ev"] for e in ev)
    gaps = [e for e in ev if e["ev"] in ("gap", "disconnect", "start", "stop", "disk_stop")]
    return days, {s: sorted(h) for s, h in hours.items()}, count, gaps


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--since", default="2026-11-20T00:00:00Z")
    ap.add_argument("--until", default=datetime.now(timezone.utc).replace(minute=0, second=0, microsecond=0).isoformat())
    ap.add_argument("--span-from", default="2026-12-13T00:00:00Z")
    ap.add_argument("--span-to", default="2026-12-13T06:00:00Z")
    a = ap.parse_args()
    since, until = pf._utc(a.since), pf._utc(a.until)
    conn = db.connect()
    print(f"# inventory, data before {until:%Y-%m-%d %H:%MZ}, computed {datetime.now(timezone.utc):%Y-%m-%d %H:%MZ}\n")
    print("## rows per table and venue\n")
    print(md(table_rows(conn, until)))
    for name in ("pf_book", "pf_trades"):
        print(f"\n## {name}: rows per instrument per UTC hour (hours with rows)\n")
        print(md(per_hour(conn, name, until)))
    print(f"\n## holes over {HOLE_S:.0f} s (venue level, all instruments of the venue)\n")
    for table, venues, clock in (("pf_book", ("binance_usdm", "bybit_linear", "okx_swap"), "ts_local"),
                                 ("md_book", ("binance", "coinbase", "kraken"), "ts")):
        for venue in venues:
            runs = venue_holes(conn, table, venue, since, until, clock)
            hs = [h for h in pf.holes(runs) if h[2] > HOLE_S]
            covered = sum((r.last - r.first).total_seconds() for r in runs) / 3600
            print(f"\n{table} {venue} ({clock}): {len(runs)} runs, {covered:.1f} h covered, "
                  f"{t(runs[0].first)} .. {t(runs[-1].last)}; holes:")
            print("; ".join(f"{t(x)} - {t(y)} ({s / 3600:.2f} h)" if s >= 3600 else f"{t(x)} ({s:.0f} s)" for x, y, s in hs))
        if table == "pf_book":
            segs = pf.segments_from_runs(pf.book_runs(conn, "binance_usdm", "2026-12-07", until), "2026-12-07", until)
            print(f"\nusable segments binance_usdm (>= 1 h, whole minutes, ts_local): {len(segs)}, "
                  f"{sum(s.hours for s in segs):.1f} h: " + ", ".join(f"{t(s.start)[:-3]}-{t(s.end)[6:-3]}" for s in segs))
    print("\n## compressed size per recorded day (pf_book, pf_bbo)\n")
    comp = compression(conn)
    print(md(comp))
    for name, g in comp.groupby("table"):
        print(f"\n{name}: {g['after_MB'].sum() / 1e3 * 1440 / g['recorded_min'].sum():.3f} GB per recorded day over "
              f"{g['recorded_min'].sum() / 1440:.2f} recorded days")
    print(f"\n## 20-level reach from mid, median bps, books {a.span_from} .. {a.span_to}\n")
    print(md(pf.level_span_bps(conn, a.span_from, a.span_to)))
    days, hours, count, gaps = lat02_summary()
    print("\n## LAT-02 files\n")
    print(md(days.pivot_table(index=["day", "symbol"], columns="kind", values="MB", aggfunc="sum").reset_index()))
    for s, h in hours.items():
        print(f"\n{s}: {len(h)} hours with files, {h[0]} .. {h[-1]}")
    print("\nmeta events: " + ", ".join(f"{k} {v}" for k, v in sorted(count.items())))
    for e in gaps:
        when = datetime.fromtimestamp(e["r"] / 1e9, timezone.utc).strftime("%m-%d %H:%M:%S")
        extra = {k: v for k, v in e.items() if k not in ("r", "run", "ev", "url", "symbols")}
        print(f"- {when} {e['ev']} {extra}")


if __name__ == "__main__":
    main()
