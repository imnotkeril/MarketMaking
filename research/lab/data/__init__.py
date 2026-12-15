"""Lab data layer (F4-01): read-only access to the recorded data. See research/lab/DATA.md.

- `lab.data.db`: read-only connection to the stack database.
- `lab.data.pf`: usable `pf_*` segments, prints, 1 s / 1 m bars, book at t, 20-level span.
- `lab.data.lat02`: LAT-02 spot files (depth rebuilt from snapshot + diffs, `bookTicker`, trades, meta).
- `lab.data.klines`: Binance public klines with a day cache.
- `python -m lab.data.inventory`: the tables of DATA.md, recomputed.
"""
