# OPS-03: growth of `tm_orders` and `tm_events`, a proposal

Measured 2026-12-14 23:49Z on the live database (read-only) and on a scratch copy of both tables (TimescaleDB 2.32.1, same image). Nothing is changed in the live database. **Every option that deletes rows or stores less needs the owner's yes.**

## Size today

| Table | Rows | Table | Indexes | Total |
|---|---|---|---|---|
| `tm_events` | 865 k | 265 MB | 47 MB (`account_ts` 28, `pkey` 19) | 312 MB |
| `tm_orders` | 424 k | 175 MB | 44 MB (`pkey` 39, `open` 5) | 219 MB |
| `tm_fills`, `st_*` together | < 100 k | | | about 22 MB |

The history index of migration 024 (F3-22) adds about 44 MB to `tm_orders` once it is live. The whole database is 28 GB.

Two instances make the growth: `mm-btc` 22,700 and `mm-eth` 24,100 orders an hour (full hours 10:00 to 16:00Z), so **about 1.1 million orders and 2.2 million events a day** if neither is locked. 95.9 % of all orders are strategy quotes cancelled without a fill, median life 0.6 s. Each leaves one order row and two events (`ack`, `cancelled`).

One order costs about 1.4 kB with its events and all indexes. Projected from this one day, on which both instances were stopped early by their daily loss lock:

| | per day | 30 days | 90 days | 1 year |
|---|---|---|---|---|
| As it is | 1.5 GB | 46 GB | 138 GB | 560 GB |
| Both tables compressed | 0.1 GB | 3 GB | 9 GB | 35 GB |
| One daily dump (compressed or not) | + 0.07 GB | 2 GB | 6 GB | 25 GB |

**The disk of the database is D:, not E:.** Its volume is in `D:\Docker\disk\docker_data.vhdx` (166 GB); D: has 138 GB free. These two tables alone would fill it in about 90 days, with the market data tables sooner. The file does not shrink by itself when rows are deleted. E: (100 GB free) holds the dumps, seven are kept: 90 days of rows are about 44 GB there, a year does not fit. Compressing the tables does not make the dumps smaller (25.6 MB before, 27.0 MB after).

## Who reads old rows

| Reader | What it needs |
|---|---|
| Restart of an instance (`restore.rs`, `terminal/store.rs::load`) | Open orders only (16 rows), by the index `tm_orders_open`. The account is rebuilt from **`tm_fills`**, all of it since the last `reset`: never shorten `tm_fills` |
| Write-ahead (`store.rs::write_intents`) | The primary key `(account, client_id)` refuses a reused id. Ids of strategies contain the generation and never repeat, so old rows are not needed for it |
| Repeat after a database error (`host.rs::stored`) | The event of a few seconds ago; the only running code that reads `tm_events` |
| API order history (`records.rs::orders`), page `/strategies` | `tm_orders`, newest first, as far back as somebody pages |
| Terminal: orders, idempotency, journal | Rows of the account `owner` (18 fills in total) and `tm_fills` |
| Replay | Nothing: it reads the capture files and the `pf_*` tables |
| Research `f3_parity/v01_check.sh` | Orders and events of `probe-a` / `probe-b`, all generations |

So only the history page needs finished orders, and nothing that runs needs an old event. Their value is for looking into a past day: when was which quote placed, acknowledged and cancelled.

## Options

**A. Compression, nothing lost.** On the copy: `tm_events` 299 -> 23.6 MB, `tm_orders` 183 -> 13.2 MB (12.7 and 13.9 times smaller), no row missing.
- `tm_events` becomes a hypertable by `ts` (chunks of one day, compressed after one day, segmented by `account`). The unused primary key on `id` goes (0 scans), because a unique key of a hypertable must contain `ts`. Moving today's rows into chunks took 7 s, and about 20 s more for each day of waiting. The table is locked meanwhile and the host gives up on a write after 2 s, so `strategy-host` and `terminal` must be stopped for it.
- `tm_orders` cannot simply become a hypertable: its key has no time, and the write-ahead and the terminal's idempotency rely on it. Instead a compressed table `tm_orders_old` takes finished `st:*` orders after 2 days, copied and removed in one transaction (133 k rows: 1.8 s). The history API and `v01_check.sh` read both tables through a view. Orders of the owner stay where they are.
- Cost: a migration, a mover in `strategy-host`, the view, tests; about one worker session. A history page out of a compressed day took 59 ms.
- Moving takes rows *out of* `tm_orders`, so it needs the owner's yes as well.

**B. Retention, rows are deleted.** Drop finished `st:*` orders and their events after N days, without compression. 7 days: level at 11 GB; 30 days: 46 GB.
- Lost for good: every unfilled quote older than N days ("why did it quote there in November" has no answer), and the A/A check covers the last N days only. Fills, equity and markouts stay.
- Cost: small, a daily job; deleting 3 million rows a day is work for vacuum.

**C. Store less per quote.** No `ack` and `cancelled` events for an order that never fills: 96 % of the event rows and 95 % of their bytes, 0.7 GB a day instead of 1.5.
- Lost for good: the time of the acknowledgement, so the order latency of unfilled quotes. Creation, end and reason are still in `tm_orders`.
- Cost: a change of the write path that the terminal shares (tier A): whether an order fills is not known at its `ack`. `host.rs::stored` looks for exactly such an event and needs another marker, else a repeated write could book a fill twice. `v01_check.sh` loses its proofs on events.

| | Growth a day | Loses | Risk |
|---|---|---|---|
| A | 0.1 GB, plus 3 GB for the last 2 days | nothing | a stop of some minutes, moving rows |
| B, 30 days | none after 30 days, at 46 GB | quotes older than 30 days | low |
| C | 0.7 GB | ack times of unfilled quotes | write path |
| A + B, 90 days | none after 90 days, at about 12 GB | quotes older than 90 days | as A |

## Recommendation: A now, the question of deleting later

A removes 94 % of the growth and loses nothing; C risks the write path for less. Two steps, before F3-V04:
1. `tm_events`: the larger half (57 %), one migration, no reader changes, a short stop of the two services.
2. `tm_orders_old` with the mover and the view.

A does not help the dumps on E:. Within about 90 days the owner should choose between deleting unfilled strategy quotes after 90 days, like `alerts` and `pnl_snapshots` today, and leaving the archive out of the daily dump (then a lost D: loses the old quotes, not the fills).

**For the owner to decide now:** yes to A, including the move of finished strategy orders into the archive table.

**Not measured:** a day with neither instance locked; the mover and updates of `tm_orders` under live load; a restore of a dump with compressed chunks.
