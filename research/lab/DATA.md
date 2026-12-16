# Lab data (F4-01)

What data the lab has, where its holes are, what it costs to keep, and how to read it. Rows, holes and the compressed
size per day were read from the stack database (read-only session) and the LAT-02 files on 2026-12-15, data before
15:00Z, by `python -m lab.data.inventory --until 2026-12-15T15:00:00Z` (full output in the appendix; rerun it to refresh).
Table sizes, policies, the `lab_archive` checks and the pf_bbo / pf_trades holes were read on 2026-12-15 ~20:00Z.

Environment: `python -m venv E:/Main/Dev/venvs/mm-lab` then
`E:/Main/Dev/venvs/mm-lab/Scripts/python -m pip install -r research/lab/requirements.txt`; run everything of the lab with
that interpreter (`... -m pytest research/lab/tests`, `... -m lab.data.inventory` from `research/`). The host Python is
broken (scipy 1.11.4 vs numpy 2.4.6) and is not touched.

## Sources

Database hypertables (rows before 2026-12-15 15:00Z; size = `hypertable_size` now, indexes and compressed chunks
included; times UTC, 2026):

| source | what | venues · instruments | rows | first .. last | size now | kept |
|---|---|---|---|---|---|---|
| `pf_book` | perps book, 20 levels (OKX 5), about one per second per instrument | binance_usdm 10, bybit_linear 5, okx_swap 5 | 5,533,911 | 12-07 01:48:16 .. 12-15 14:59:59 | 2.69 GB | 180 d (job 1028, raised 2026-12-16) |
| `pf_bbo` | perps top of book | binance_usdm 39, bybit_linear 43, okx_swap 31, gate 3, mexc 3 | 63,554,675 | 12-07 01:48:15 .. 12-15 14:59:59 | 7.21 GB | 30 d (job 1029); day copies in `lab_archive` |
| `pf_trades` | perps prints | 3 · 20 | 61,258,653 | 12-07 01:48:17 .. 12-15 14:59:59 | 6.53 GB | no retention |
| `pf_mark` | mark and index price (no `ts_local`) | 3 · 20 | 4,017,577 | 12-07 01:48:15 .. 12-15 14:59:59 | 0.36 GB | no retention |
| `pf_oi` | open interest (no `ts_local`) | 3 · 20 | 297,426 | 12-07 01:48:04 .. 12-15 14:59:59 | 0.05 GB | no retention |
| `pf_funding` | funding rate (no `ts_local`) | 3 · 20 | 87,322 | 12-07 01:48:08 .. 12-15 14:59:53 | 0.02 GB | no retention |
| `pf_liquidations` | liquidations | 3 · 20 | 44,241 | 12-06 01:05:57 .. 12-15 14:59:12 | 0.01 GB | no retention |
| `pf_gaps` | reconnect gaps the recorder logged | 5 venues | 1,162 | 12-08 06:19:56 .. 12-15 10:44:59 | 0.00 GB | no retention |
| `pf_clock` | venue clock offset vs the host (`offset_ms`) | 5 venues | 24,370 (4,874 each) | 12-07 01:48:17 .. 12-15 14:59:25 | 0.00 GB | no retention |
| `md_book` | spot books (the bot's feeds) | binance 2, coinbase 2, kraken 2 since 11-23; gate 4, hyperliquid 5 on 12-05 18:49-22:40 only | 12,840,424 | 11-23 01:15:44 .. 12-15 14:59:59 | 5.76 GB | 30 d |
| `md_trades` | spot prints | as `md_book` | 45,268,921 | 11-23 01:15:44 .. 12-15 14:59:59 | 2.17 GB | 30 d |
| `lab_archive.pf_book` | day copy, see "lab_archive" | 3 · 20 | 958,231 | 2026-12-07 | 0.14 GB | none |
| `lab_archive.pf_bbo` | day copy | 5 · 119 | 12,225,947 | 2026-12-07 | 0.29 GB | none |

The database is 36.4 GB; it lives in `D:\Docker\disk\docker_data.vhdx` (216.9 GB file). Per instrument and UTC hour,
`pf_book` holds a median of 3,270-3,547 books (88 hours with rows each); `pf_trades` 2,373 (ADA) to 116,797 (Bybit BTC)
prints. The `md_*` tables lose their 11-23 rows to the 30-day policy from about 12-24 on (not part of Q-F4-1).

Late venue times: `okx_swap` liquidations arrive late (receive minus venue time: median 12 s, 90th percentile 15.8 h;
1,542 rows carry a venue `ts` of 12-06, received 12-07 from 01:56 on). A test that uses them must order them by
`ts_local`, or it sees liquidations before they were known. Binance and Bybit: 90 % within 1 s.

Files and the venue:

| source | what | span | size | kept |
|---|---|---|---|---|
| LAT-02 (`research/latency/record/data` of the main checkout, `LAT02_DATA` overrides) | Binance spot BTCUSDT and ETHUSDT: `bookTicker`, `depth@100ms` diffs + REST snapshots, trades; hourly `jsonl.zst` files by receive time, `meta.jsonl` | 73 hours of files per symbol, 12-12 09Z .. 12-15 20Z (68 at the inventory, 12-15 15:16Z) | 0.96 GB for the one full day 12-14 (BTC 0.59, ETH 0.37); 12-13 0.50 GB (21 h); 2.31 GB in all at the inventory | recorder stops at 90 GB of data or below 25 GB free |
| klines | Binance public REST, spot and USD-M, any interval | what the venue serves | cache only: one `csv.gz` per symbol, interval and whole past UTC day | `research/lab/data/.cache/` (git-ignored); never an open day or bar |

## Holes

The recorders write `pf_gaps` only for reconnects inside a run; when the host or the stack was down nothing was written,
so holes are found from the timestamps. Rule (as F3-21): a gap over 16 s between books of any instrument of a venue.

`pf_book`, `ts_local`, before 12-15 15:00Z: 81.5 h covered of 205 h. The same seven holes on all three venues (within 2 s;
binance_usdm times), 124.0 h in all:

| from | to | hours |
|---|---|---|
| 12-07 15:22:49 | 12-07 23:18:50 | 7.93 |
| 12-07 23:42:13 | 12-08 03:18:37 | 3.61 |
| 12-08 07:53:27 | 12-08 21:53:54 | 14.01 |
| 12-08 21:53:54 | 12-11 22:42:42 | 72.81 |
| 12-12 00:45:57 | 12-12 07:58:59 | 7.22 |
| 12-12 12:19:52 | 12-12 21:36:53 | 9.28 |
| 12-13 17:51:39 | 12-14 03:02:04 | 9.17 |

Short ones on one venue only: `bybit_linear` 24 s at 12-11 22:54:53, `okx_swap` 17 s at 12-11 22:55:33. Usable segments
of `binance_usdm` (>= 1 h, whole minutes): six, 80.7 h, exactly F3-21's A-F (F cut at 15:00 here): 12-07 01:49-15:22,
12-08 03:19-07:53, 12-11 22:43-12-12 00:45, 12-12 07:59-12:19, 12-12 21:37-12-13 17:51, 12-14 03:03-.

`pf_trades` (3 venues) and `pf_bbo` (all 5 venues), `ts_local`, minutes with rows (read 2026-12-15 ~20:05Z with
`inventory.venue_holes`): 8 runs and 81.3 h covered on every venue, the same seven holes to the minute, no other missing
minute. Gaps under a minute inside a run are not seen at this resolution (`pf_gaps` lists the reconnects). `pf_mark`,
`pf_oi`, `pf_funding` and `pf_liquidations` come from the same recorder and are sparse by nature; not checked separately.

`md_book` (venue `ts`, minutes with rows): 153.2 h covered since 11-23 01:15 on binance, coinbase and kraken. Runs before
the `pf_*` recorder started: 11-23 01:15-09:52, 12:35-19:57, 11-25 19:45-11-26 23:29, 11-27 06:23-15:11, 12-05 18:52-22:41,
12-06 06:34-16:38, 20:15-12-07 15:23; holes 11-23 19:57-11-25 19:45 (47.8 h) and 11-27 15:11-12-05 18:52 (195.7 h) are
the long ones. From 12-07 on the holes are those of `pf_book` (to the minute). Kraken has three more one-to-two-minute
gaps (11-23 14:07, 11-26 08:02, 12-15 08:18).

LAT-02: no files for 12-12 13Z-20Z (8 h) and 12-13 18Z-20Z (3 h), both symbols (host down; the recorder came back at
12-12 21:36:44 and 12-13 21:29:41, five starts in `meta.jsonl`). The rebuilt depth book breaks on an update-id gap and
stays broken until the next snapshot (140 snapshots in the meta file, about one an hour).

## Size per day of `pf_book` / `pf_bbo`

Compressed daily chunks (bytes after compression, indexes included), divided by the minutes that hold rows, times 1440:

| table | day | recorded min | before MB | after MB | GB per recorded day |
|---|---|---|---|---|---|
| pf_book | 2026-12-07 | 840 | 778.5 | 150.2 | 0.258 |
| pf_book | 2026-12-08 | 277 | 253.4 | 42.7 | 0.222 |
| pf_book | 2026-12-11 | 78 | 69.0 | 10.2 | 0.189 |
| pf_book | 2026-12-12 | 451 | 411.6 | 58.7 | 0.187 |
| pf_book | 2026-12-13 | 1072 | 986.0 | 148.2 | 0.199 |
| pf_bbo | 2026-12-07 | 840 | 2344.1 | 299.5 | 0.513 |
| pf_bbo | 2026-12-08 | 277 | 712.9 | 88.4 | 0.460 |
| pf_bbo | 2026-12-11 | 78 | 119.0 | 12.9 | 0.238 |
| pf_bbo | 2026-12-12 | 452 | 900.8 | 96.1 | 0.306 |
| pf_bbo | 2026-12-13 | 1072 | 2453.4 | 268.3 | 0.360 |

Over the 1.89 recorded days: **pf_book 0.217, pf_bbo 0.405, together 0.622 GB per recorded day.**

## Keeping `pf_book` / `pf_bbo` (Q-F4-1)

Rules given, in order:

1. Raise both tables to 180 days if they take <= 0.5 GB a day together: 0.622 > 0.5, **no**.
2. Variant A (orchestrator, 2026-12-15): raise `pf_book` alone to 180 days if it takes <= 0.5 GB a day: 0.217 (every day
   0.187-0.258) <= 0.5, **yes**. `pf_bbo` keeps 30 days; its days are copied into `lab_archive` instead.

**Status: applied 2026-12-16 by the orchestrator (job 1028 drop_after 180 days; pf_bbo stays 30 d).** F4-01 changed no policy (its only writes are the `lab_archive` copies). Read on
2026-12-15 19:58Z: job 1028 (`pf_book`) and job 1029 (`pf_bbo`) both `"drop_after": "30 days"`, daily at ~22:42Z, last
runs successful.

```
 job_id |     proc_name      | hypertable_name |                      config
   1029 | policy_retention   | pf_bbo          | {"drop_after": "30 days", "hypertable_id": 26}
   1028 | policy_retention   | pf_book         | {"drop_after": "30 days", "hypertable_id": 25}
   1025 | policy_compression | pf_bbo          | {"hypertable_id": 26, "compress_after": "1 day"}
   1024 | policy_compression | pf_book         | {"hypertable_id": 25, "compress_after": "1 day"}
```

The change to run, `pf_book` only. It only lengthens the policy (job 1028 keeps its id and schedule); it drops, deletes
and rewrites no row, and leaves job 1029 alone. In a writable session:
`docker exec -i marketmaking-timescaledb-1 sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"'`

```sql
SELECT alter_job(1028, config => (SELECT jsonb_set(config, '{drop_after}', '"180 days"') FROM timescaledb_information.jobs WHERE job_id = 1028));  -- pf_book retention: 30 -> 180 days (applied 2026-12-16)
SELECT job_id, hypertable_name, config FROM timescaledb_information.jobs WHERE job_id IN (1028, 1029);
```

Expected after: 1028 `{"drop_after": "180 days", "hypertable_id": 25}`, 1029 unchanged `"30 days"`. Paste the output here
when it has run.

Deadline: chunks are one UTC day; a chunk goes at the first daily run once its end is 30 days old, so the 12-07 chunk
(F3-21 segment A) goes at the run of 2027-01-07 ~22:42Z. Run the change before 2027-01-05 (plan deadline). After it, the
12-07 chunk stays until 2027-06-06 ~22:42Z.

Disk: `pf_book` for 180 days is about 39 GB (0.217 x 180) against 2.69 GB now. D: has 94.8 GB free (2026-12-15 20:00Z);
the LAT-02 recorder (cap 90 GB) and the F4-14 perps recorder (cap 60 GB, ~1.05 GB a day) write to D: too, and replay
runs stop below 25 GB free. `pf_bbo` for 180 days (about 73 GB) does not fit; it is kept by day copies.

## `lab_archive` (day copies)

`python -m lab.data.archive` (from `research/`) copies whole past UTC days of `pf_book` / `pf_bbo` into schema
`lab_archive`: hypertables with one-day chunks, compressed like the sources (segment by venue, symbol; order by ts DESC),
no retention, plus the ledger `lab_archive.copied_days`. A day is copied in one REPEATABLE READ transaction (rows and
ledger row together; the copied count must equal the source count of the same snapshot), so a failed run leaves
nothing. It writes only into `lab_archive`, never into a source table or its policies.

Copied so far (both on 2026-12-15, before variant A; the `pf_book` copy stays, nothing is deleted):

| table | day | rows (= source) | copy, s | with compression, s | archive chunk compressed | copied at |
|---|---|---|---|---|---|---|
| pf_book | 2026-12-07 | 958,231 | 25.8 | 44.2 | 150.2 MB | 15:17:47Z |
| pf_bbo | 2026-12-07 | 12,225,947 | 124.9 | 149.2 | 299.5 MB | 15:18:43Z |

`--verify` (read-only; per venue and symbol: rows, first and last `ts`, sum of the best bid as numeric, source vs copy),
2026-12-15 19:58:32Z, 22.8 s:

```
pf_bbo 2026-12-07: 12225947 rows, equal
pf_book 2026-12-07: 958231 rows, equal
```

Idempotent: a rerun of `--oldest` (19:58:54Z, 1.4 s) skips both days and writes nothing. The skip is decided in a
read-only session before any DDL; a writable session is opened only for a day the ledger does not hold. The ledger,
`pg_stat_user_tables` inserts / updates / deletes of the `lab_archive` tables and chunks, the chunk list and the job
configs, read before and after the rerun, are identical.

```
pf_book 2026-12-07: skipped, 958231 rows, 0.0 s, archive chunk 150.2 MB compressed
pf_bbo 2026-12-07: skipped, 12225947 rows, 0.0 s, archive chunk 299.5 MB compressed
```

Not done (waits for the orchestrator's go): the other `pf_bbo` days, one run per day before it ages out (12-08 goes
2027-01-08 ~22:42Z), about 2.5 min and 0.1-0.3 GB each: `python -m lab.data.archive --day 2026-12-08 --table pf_bbo`.

## Reading the data (`research/lab/data`)

| Need | Call | Rule |
|---|---|---|
| usable windows | `pf.segments(conn, venue, since, until)` | a book gap over 16 s (any instrument of the venue) is a hole; runs cut to whole minutes, >= 1 h; clock `ts_local` |
| prints | `pf.prints(conn, venue, symbol, start, end)` | every print with `ts` in [start, end), recorded order |
| 1 s / 1 m bars | `pf.bars(prints, "1s" or "1min", start=, end=)` | a bar opening at o holds exactly the prints with o <= ts < o + freq; incomplete bars at the bounds are dropped; minutes without prints have no bar |
| book at t | `pf.book_at(conn, venue, symbol, t)`, or `pf.books(...)` + `pf.asof(frame, times)` | the last book with `ts_local` <= t, at most 16 s old, else none; never a book after t |
| 20-level reach | `pf.level_span_bps(conn, start, end)` | median bps from mid to the deepest level, per side |
| LAT-02 depth | `lat02.rebuilt_tops(symbol, hour)`, `lat02.DepthBook` | snapshot + diffs with `u > lastUpdateId`, early diffs replayed; an id gap breaks the book until the next snapshot |
| LAT-02 tape | `lat02.trades(symbol, hour)`, `lat02.book_tickers(symbol, hour)`, `lat02.meta()` | hourly files by receive time |
| klines | `klines.klines(symbol, interval, start, end, market="usdm"/"spot")` | public REST, closed bars only; whole past days cached in `data/.cache/` (git-ignored) |
| archive | `python -m lab.data.archive --oldest / --day D [--table T] / --verify` | see "lab_archive" |

Connection: `db.connect()` opens a read-only session (`LAB_DATA_DSN`, else the repo `.env`, also from a worktree). Only
`lab.data.archive` opens a writable one, and only to copy a day.

**Clocks.** `ts` is the venue's time, `ts_local` the host's receive time, and `replay` runs on `ts_local`. The host clock
was about 1.7 s behind until LAT-01 synced it (2026-12-12 ~09:04Z). F3-21 cut its segments on `ts_local`: segment D
starts 07:59 because its first book arrived at 07:58:59.9 host time (07:59:01.6 venue time); by `ts` it would start 08:00.
Bars use `ts` (venue time) by default, `clock="ts_local"` is available.

**20-level reach** (median bps from mid to the deepest level, books 12-13 00-06Z; full table in the appendix): Binance
and Bybit BTC 0.5-0.8 bps, ETH 1.3-1.4 bps, the alts 25-49 bps (ADA 157); OKX books have 5 levels, 0.1 (BTC) to 9.4
(DOGE) bps. Rule 3 of the plan (a density 0.1-0.5 %, 10-50 bps, away is invisible) holds in full for BTC / ETH on every
venue and for all of OKX; on the Binance / Bybit alts the book reaches 25-49 bps, so densities up to about 0.25-0.5 % are
visible there (ADA 1.6 %).

Checks (`research/lab/tests/test_data.py`): F3-21 segments A-F reproduced exactly from `pf_book`; LAT-02 rebuilt top of
book = `bookTicker` at the same update id on a sampled hour of 12-13 / 12-14 (BTC and ETH, 0 different); bars never hold
a print at or after their close (synthetic tape with a print on a boundary, a cut-and-scramble causality test, and 20
minutes of recorded BTCUSDT prints); `book_at` never returns a later book; the klines cache never stores an open day or
returns an open bar; every archived day equals its source, `lab_archive` has no retention policy, and copying an
archived day again returns `skipped` inside a read-only session (so it writes nothing).

## Appendix: inventory output

### inventory, data before 2026-12-15 15:00Z, computed 2026-12-15 15:16Z

### rows per table and venue

| table | venue | instruments | rows | first | last |
|---|---|---|---|---|---|
| pf_book | binance_usdm | 10 | 2749868 | 12-07 01:48:17 | 12-15 14:59:59 |
| pf_book | bybit_linear | 5 | 1424567 | 12-07 01:48:16 | 12-15 14:59:59 |
| pf_book | okx_swap | 5 | 1359476 | 12-07 01:48:17 | 12-15 14:59:59 |
| pf_bbo | binance_usdm | 39 | 26212458 | 12-07 01:48:17 | 12-15 14:59:59 |
| pf_bbo | bybit_linear | 43 | 17304852 | 12-07 01:48:16 | 12-15 14:59:59 |
| pf_bbo | gate | 3 | 572445 | 12-07 01:48:15 | 12-15 14:59:59 |
| pf_bbo | mexc | 3 | 548777 | 12-07 01:48:16 | 12-15 14:59:59 |
| pf_bbo | okx_swap | 31 | 18916143 | 12-07 01:48:17 | 12-15 14:59:59 |
| pf_trades | binance_usdm | 10 | 16644327 | 12-07 01:48:17 | 12-15 14:59:59 |
| pf_trades | bybit_linear | 5 | 21326049 | 12-07 01:48:17 | 12-15 14:59:59 |
| pf_trades | okx_swap | 5 | 23288277 | 12-07 01:48:17 | 12-15 14:59:59 |
| pf_liquidations | binance_usdm | 10 | 15591 | 12-07 01:49:25 | 12-15 14:59:12 |
| pf_liquidations | bybit_linear | 5 | 15364 | 12-07 01:48:34 | 12-15 14:58:53 |
| pf_liquidations | okx_swap | 5 | 13286 | 12-06 01:05:57 | 12-15 14:59:10 |
| pf_mark | binance_usdm | 10 | 1848242 | 12-07 01:48:17 | 12-15 14:59:59 |
| pf_mark | bybit_linear | 5 | 728792 | 12-07 01:48:15 | 12-15 14:59:59 |
| pf_mark | okx_swap | 5 | 1440543 | 12-07 01:48:16 | 12-15 14:59:59 |
| pf_funding | binance_usdm | 10 | 48786 | 12-07 01:48:17 | 12-15 14:59:53 |
| pf_funding | bybit_linear | 5 | 14492 | 12-07 01:48:15 | 12-15 14:59:04 |
| pf_funding | okx_swap | 5 | 24044 | 12-07 01:48:08 | 12-15 14:59:05 |
| pf_oi | binance_usdm | 10 | 97326 | 12-07 01:48:07 | 12-15 14:59:52 |
| pf_oi | bybit_linear | 5 | 119793 | 12-07 01:48:15 | 12-15 14:59:58 |
| pf_oi | okx_swap | 5 | 80307 | 12-07 01:48:04 | 12-15 14:59:59 |
| pf_gaps | binance_usdm | 32 | 450 | 12-08 06:20:45 | 12-13 05:31:37 |
| pf_gaps | bybit_linear | 33 | 330 | 12-08 06:19:56 | 12-15 00:39:51 |
| pf_gaps | gate | 3 | 9 | 12-11 22:43:28 | 12-14 13:01:29 |
| pf_gaps | mexc | 2 | 8 | 12-11 22:43:09 | 12-15 07:48:59 |
| pf_gaps | okx_swap | 24 | 365 | 12-12 09:40:26 | 12-15 10:44:59 |
| pf_clock | binance_usdm | 0 | 4874 | 12-07 01:48:17 | 12-15 14:59:25 |
| pf_clock | bybit_linear | 0 | 4874 | 12-07 01:48:17 | 12-15 14:59:25 |
| pf_clock | gate | 0 | 4874 | 12-07 01:48:17 | 12-15 14:59:25 |
| pf_clock | mexc | 0 | 4874 | 12-07 01:48:17 | 12-15 14:59:25 |
| pf_clock | okx_swap | 0 | 4874 | 12-07 01:48:17 | 12-15 14:59:25 |
| md_book | binance | 2 | 4400748 | 11-23 01:15:44 | 12-15 14:59:59 |
| md_book | coinbase | 2 | 4141206 | 11-23 01:15:45 | 12-15 14:59:59 |
| md_book | gate | 4 | 109348 | 12-05 18:49:47 | 12-05 22:40:43 |
| md_book | hyperliquid | 5 | 161430 | 12-05 19:05:29 | 12-05 22:40:45 |
| md_book | kraken | 2 | 4027692 | 11-23 01:15:45 | 12-15 14:59:59 |
| md_trades | binance | 2 | 44770844 | 11-23 01:15:44 | 12-15 14:59:59 |
| md_trades | coinbase | 2 | 93154 | 11-23 01:15:47 | 12-15 14:59:53 |
| md_trades | gate | 4 | 75228 | 12-05 18:49:50 | 12-05 22:40:45 |
| md_trades | hyperliquid | 5 | 247075 | 12-05 19:00:21 | 12-05 22:40:45 |
| md_trades | kraken | 2 | 82620 | 11-23 01:15:47 | 12-15 14:59:36 |

### pf_book: rows per instrument per UTC hour (hours with rows)

| venue | symbol | hours | median_per_h | min_per_h | rows |
|---|---|---|---|---|---|
| binance_usdm | ADAUSDT | 88 | 3386 | 1 | 274565 |
| binance_usdm | AVAXUSDT | 88 | 3330 | 1 | 270401 |
| binance_usdm | BTCUSDT | 88 | 3486 | 1 | 282664 |
| binance_usdm | DOGEUSDT | 88 | 3395 | 1 | 275362 |
| binance_usdm | ETHUSDT | 88 | 3490 | 1 | 282893 |
| binance_usdm | LINKUSDT | 88 | 3338 | 1 | 270791 |
| binance_usdm | LTCUSDT | 88 | 3336 | 1 | 270601 |
| binance_usdm | SOLUSDT | 88 | 3386 | 1 | 274917 |
| binance_usdm | SUIUSDT | 88 | 3358 | 1 | 272284 |
| binance_usdm | XRPUSDT | 88 | 3394 | 1 | 275390 |
| bybit_linear | BTCUSDT | 88 | 3538 | 2 | 286936 |
| bybit_linear | DOGEUSDT | 88 | 3460 | 1 | 279878 |
| bybit_linear | ETHUSDT | 88 | 3547 | 1 | 287519 |
| bybit_linear | SOLUSDT | 88 | 3506 | 1 | 284714 |
| bybit_linear | XRPUSDT | 88 | 3524 | 2 | 285520 |
| okx_swap | BTC-USDT-SWAP | 88 | 3390 | 1 | 274911 |
| okx_swap | DOGE-USDT-SWAP | 88 | 3270 | 1 | 266490 |
| okx_swap | ETH-USDT-SWAP | 88 | 3396 | 1 | 274955 |
| okx_swap | SOL-USDT-SWAP | 88 | 3368 | 1 | 273043 |
| okx_swap | XRP-USDT-SWAP | 88 | 3330 | 1 | 270077 |

### pf_trades: rows per instrument per UTC hour (hours with rows)

| venue | symbol | hours | median_per_h | min_per_h | rows |
|---|---|---|---|---|---|
| binance_usdm | ADAUSDT | 87 | 2373 | 21 | 225345 |
| binance_usdm | AVAXUSDT | 87 | 2728 | 49 | 250631 |
| binance_usdm | BTCUSDT | 88 | 77642 | 2 | 8900994 |
| binance_usdm | DOGEUSDT | 88 | 4018 | 1 | 375393 |
| binance_usdm | ETHUSDT | 87 | 44393 | 172 | 4671835 |
| binance_usdm | LINKUSDT | 87 | 3058 | 23 | 281079 |
| binance_usdm | LTCUSDT | 87 | 2607 | 36 | 238129 |
| binance_usdm | SOLUSDT | 87 | 8984 | 92 | 815772 |
| binance_usdm | SUIUSDT | 87 | 3409 | 27 | 306721 |
| binance_usdm | XRPUSDT | 88 | 6208 | 1 | 578428 |
| bybit_linear | BTCUSDT | 88 | 116797 | 1 | 12756298 |
| bybit_linear | DOGEUSDT | 87 | 5951 | 36 | 651436 |
| bybit_linear | ETHUSDT | 87 | 56163 | 240 | 5109272 |
| bybit_linear | SOLUSDT | 87 | 14968 | 81 | 1498171 |
| bybit_linear | XRPUSDT | 87 | 11541 | 44 | 1310872 |
| okx_swap | BTC-USDT-SWAP | 88 | 105750 | 2 | 14847134 |
| okx_swap | DOGE-USDT-SWAP | 87 | 3910 | 26 | 412147 |
| okx_swap | ETH-USDT-SWAP | 88 | 61547 | 3 | 6833952 |
| okx_swap | SOL-USDT-SWAP | 87 | 6571 | 35 | 688857 |
| okx_swap | XRP-USDT-SWAP | 87 | 4664 | 21 | 506187 |

### holes over 16 s (venue level, all instruments of the venue)


pf_book binance_usdm (ts_local): 8 runs, 81.5 h covered, 12-07 01:48:16 .. 12-15 15:19:01; holes:
12-07 15:22:49 - 12-07 23:18:50 (7.93 h); 12-07 23:42:13 - 12-08 03:18:37 (3.61 h); 12-08 07:53:27 - 12-08 21:53:54 (14.01 h); 12-08 21:53:54 - 12-11 22:42:42 (72.81 h); 12-12 00:45:57 - 12-12 07:58:59 (7.22 h); 12-12 12:19:52 - 12-12 21:36:53 (9.28 h); 12-13 17:51:39 - 12-14 03:02:04 (9.17 h)

pf_book bybit_linear (ts_local): 9 runs, 81.5 h covered, 12-07 01:48:17 .. 12-15 15:19:08; holes:
12-07 15:22:48 - 12-07 23:18:50 (7.93 h); 12-07 23:42:13 - 12-08 03:18:37 (3.61 h); 12-08 07:53:27 - 12-08 21:53:54 (14.01 h); 12-08 21:53:55 - 12-11 22:42:42 (72.81 h); 12-11 22:54:53 (24 s); 12-12 00:45:57 - 12-12 07:58:59 (7.22 h); 12-12 12:19:52 - 12-12 21:36:53 (9.28 h); 12-13 17:51:39 - 12-14 03:02:04 (9.17 h)

pf_book okx_swap (ts_local): 9 runs, 81.5 h covered, 12-07 01:48:17 .. 12-15 15:19:11; holes:
12-07 15:22:48 - 12-07 23:18:51 (7.93 h); 12-07 23:42:13 - 12-08 03:18:37 (3.61 h); 12-08 07:53:27 - 12-08 21:53:54 (14.01 h); 12-08 21:53:54 - 12-11 22:42:42 (72.81 h); 12-11 22:55:33 (17 s); 12-12 00:45:57 - 12-12 07:59:00 (7.22 h); 12-12 12:19:52 - 12-12 21:36:53 (9.28 h); 12-13 17:51:39 - 12-14 03:02:04 (9.17 h)

usable segments binance_usdm (>= 1 h, whole minutes, ts_local): 6, 80.7 h: 12-07 01:49-15:22, 12-08 03:19-07:53, 12-11 22:43-00:45, 12-12 07:59-12:19, 12-12 21:37-17:51, 12-14 03:03-15:00

md_book binance (ts): 14 runs, 153.2 h covered, 11-23 01:15:00 .. 12-15 15:00:00; holes:
11-23 09:52:00 - 11-23 12:35:00 (2.72 h); 11-23 19:57:00 - 11-25 19:45:00 (47.80 h); 11-26 23:29:00 - 11-27 06:23:00 (6.90 h); 11-27 15:11:00 - 12-05 18:52:00 (195.68 h); 12-05 22:41:00 - 12-06 06:34:00 (7.88 h); 12-06 16:38:00 - 12-06 20:15:00 (3.62 h); 12-07 15:23:00 - 12-07 23:18:00 (7.92 h); 12-07 23:43:00 - 12-08 03:18:00 (3.58 h); 12-08 07:54:00 - 12-08 21:53:00 (13.98 h); 12-08 21:54:00 - 12-11 22:42:00 (72.80 h); 12-12 00:46:00 - 12-12 07:58:00 (7.20 h); 12-12 12:20:00 - 12-12 21:36:00 (9.27 h); 12-13 17:52:00 - 12-14 03:02:00 (9.17 h)

md_book coinbase (ts): 14 runs, 153.2 h covered, 11-23 01:15:00 .. 12-15 15:00:00; holes:
11-23 09:52:00 - 11-23 12:35:00 (2.72 h); 11-23 19:57:00 - 11-25 19:45:00 (47.80 h); 11-26 23:29:00 - 11-27 06:23:00 (6.90 h); 11-27 15:11:00 - 12-05 18:52:00 (195.68 h); 12-05 22:41:00 - 12-06 06:34:00 (7.88 h); 12-06 16:38:00 - 12-06 20:15:00 (3.62 h); 12-07 15:23:00 - 12-07 23:18:00 (7.92 h); 12-07 23:43:00 - 12-08 03:18:00 (3.58 h); 12-08 07:54:00 - 12-08 21:53:00 (13.98 h); 12-08 21:54:00 - 12-11 22:42:00 (72.80 h); 12-12 00:46:00 - 12-12 07:59:00 (7.22 h); 12-12 12:20:00 - 12-12 21:36:00 (9.27 h); 12-13 17:52:00 - 12-14 03:02:00 (9.17 h)

md_book kraken (ts): 17 runs, 153.2 h covered, 11-23 01:15:00 .. 12-15 15:00:00; holes:
11-23 09:52:00 - 11-23 12:35:00 (2.72 h); 11-23 14:07:00 (60 s); 11-23 19:57:00 - 11-25 19:45:00 (47.80 h); 11-26 08:02:00 (120 s); 11-26 23:29:00 - 11-27 06:23:00 (6.90 h); 11-27 15:11:00 - 12-05 18:52:00 (195.68 h); 12-05 22:41:00 - 12-06 06:34:00 (7.88 h); 12-06 16:38:00 - 12-06 20:15:00 (3.62 h); 12-07 15:23:00 - 12-07 23:18:00 (7.92 h); 12-07 23:43:00 - 12-08 03:18:00 (3.58 h); 12-08 07:54:00 - 12-08 21:53:00 (13.98 h); 12-08 21:54:00 - 12-11 22:42:00 (72.80 h); 12-12 00:46:00 - 12-12 07:58:00 (7.20 h); 12-12 12:20:00 - 12-12 21:36:00 (9.27 h); 12-13 17:52:00 - 12-14 03:02:00 (9.17 h); 12-15 08:18:00 (60 s)

### compressed size per recorded day (pf_book, pf_bbo)

| table | day | recorded_min | before_MB | after_MB | GB_per_recorded_day |
|---|---|---|---|---|---|
| pf_book | 2026-12-07 | 840 | 778.5 | 150.2 | 0.258 |
| pf_book | 2026-12-08 | 277 | 253.4 | 42.7 | 0.222 |
| pf_book | 2026-12-11 | 78 | 69.0 | 10.2 | 0.189 |
| pf_book | 2026-12-12 | 451 | 411.6 | 58.7 | 0.187 |
| pf_book | 2026-12-13 | 1072 | 986.0 | 148.2 | 0.199 |
| pf_bbo | 2026-12-07 | 840 | 2344.1 | 299.5 | 0.513 |
| pf_bbo | 2026-12-08 | 277 | 712.9 | 88.4 | 0.46 |
| pf_bbo | 2026-12-11 | 78 | 119.0 | 12.9 | 0.238 |
| pf_bbo | 2026-12-12 | 452 | 900.8 | 96.1 | 0.306 |
| pf_bbo | 2026-12-13 | 1072 | 2453.4 | 268.3 | 0.36 |

pf_bbo: 0.405 GB per recorded day over 1.89 recorded days

pf_book: 0.217 GB per recorded day over 1.89 recorded days

### 20-level reach from mid, median bps, books 2026-12-13T00:00:00Z .. 2026-12-13T06:00:00Z

| venue | symbol | books | levels | bid_bps | ask_bps |
|---|---|---|---|---|---|
| binance_usdm | ADAUSDT | 20232 | 20 | 157.19 | 157.19 |
| binance_usdm | AVAXUSDT | 19714 | 20 | 33.69 | 33.69 |
| binance_usdm | BTCUSDT | 20648 | 20 | 0.55 | 0.53 |
| binance_usdm | DOGEUSDT | 20343 | 20 | 40.58 | 40.58 |
| binance_usdm | ETHUSDT | 20779 | 20 | 1.33 | 1.33 |
| binance_usdm | LINKUSDT | 19798 | 20 | 27.11 | 27.11 |
| binance_usdm | LTCUSDT | 19838 | 20 | 48.65 | 48.65 |
| binance_usdm | SOLUSDT | 20273 | 20 | 33.86 | 33.86 |
| binance_usdm | SUIUSDT | 19908 | 20 | 33.51 | 33.51 |
| binance_usdm | XRPUSDT | 20358 | 20 | 24.94 | 24.94 |
| bybit_linear | BTCUSDT | 20998 | 20 | 0.75 | 0.76 |
| bybit_linear | DOGEUSDT | 20272 | 20 | 40.58 | 40.58 |
| bybit_linear | ETHUSDT | 21092 | 20 | 1.40 | 1.40 |
| bybit_linear | SOLUSDT | 20876 | 20 | 33.86 | 33.86 |
| bybit_linear | XRPUSDT | 20876 | 20 | 24.94 | 24.94 |
| okx_swap | BTC-USDT-SWAP | 20153 | 5 | 0.09 | 0.09 |
| okx_swap | DOGE-USDT-SWAP | 19306 | 5 | 9.36 | 9.36 |
| okx_swap | ETH-USDT-SWAP | 20082 | 5 | 0.31 | 0.31 |
| okx_swap | SOL-USDT-SWAP | 19913 | 5 | 7.81 | 7.81 |
| okx_swap | XRP-USDT-SWAP | 19584 | 5 | 5.75 | 5.75 |

### LAT-02 files

| day | symbol | bookTicker | depth | trade |
|---|---|---|---|---|
| 20261212 | btcusdt | 38.5 | 29.4 | 10.8 |
| 20261212 | ethusdt | 17.8 | 20.3 | 4.0 |
| 20261213 | btcusdt | 155.7 | 115.3 | 41.2 |
| 20261213 | ethusdt | 82.8 | 82.3 | 19.8 |
| 20261214 | btcusdt | 312.1 | 195.9 | 82.0 |
| 20261214 | ethusdt | 189.3 | 145.5 | 33.8 |
| 20261215 | btcusdt | 245.0 | 142.5 | 78.2 |
| 20261215 | ethusdt | 140.9 | 101.9 | 29.1 |

btcusdt: 68 hours with files, 20261212-09 .. 20261215-15

ethusdt: 68 hours with files, 20261212-09 .. 20261215-15

meta events: clock 3879, connect 6, handover 1, handover_done 1, snapshot 140, start 5, stats 3879, stop 1
- 12-12 09:03:59 start {'min_free_gb': 25.0, 'max_data_gb': 90.0}
- 12-12 09:06:00 start {'min_free_gb': 25.0, 'max_data_gb': 90.0}
- 12-12 09:06:15 stop {}
- 12-12 09:06:17 start {'min_free_gb': 25.0, 'max_data_gb': 90.0}
- 12-12 21:36:44 start {'min_free_gb': 25.0, 'max_data_gb': 90.0}
- 12-13 21:29:41 start {'min_free_gb': 25.0, 'max_data_gb': 90.0}
