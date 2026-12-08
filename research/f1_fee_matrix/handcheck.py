#!/usr/bin/env python3
"""Prints one short window (books, prints, replay fills) so fills can be verified by hand."""
import replay

conn = replay.mmdb.connect()
books, trades = replay.load(conn, "binance_usdm", "ADAUSDT", "2026-12-07 10:00+00", "2026-12-07 10:10+00")
conn.close()
f, _, _ = replay.run_instrument(books, trades, 1.0, 100.0, 0)
t = int(f.t.iloc[0])
b0 = books[(books.t >= t - 3000) & (books.t <= t + 6000)]
print(b0.to_string(index=False))
print(trades[(trades.t >= b0.t.iloc[0]) & (trades.t <= t + 1500)].to_string(index=False))
print(f[(f.t >= t) & (f.t <= t + 1500)].drop(columns="i").to_string(index=False))
