# Lab data (F4-01)

What data the lab has, where its holes are, what it costs to keep, and how to read it. Every number below was read from
the stack database (read-only session) and the LAT-02 files on 2026-12-15, data before 15:00Z, by
`python -m lab.data.inventory --until 2026-12-15T15:00:00Z` (full output in the appendix). Rerun it to refresh.

Environment: `python -m venv E:/Main/Dev/venvs/mm-lab` then
`E:/Main/Dev/venvs/mm-lab/Scripts/python -m pip install -r research/lab/requirements.txt`; run everything of the lab with
that interpreter (`... -m pytest research/lab/tests`, `... -m lab.data.inventory` from `research/`). The host Python is
broken (scipy 1.11.4 vs numpy 2.4.6) and is not touched.

## Sources

__SOURCES__

## Holes

__HOLES__

## Keeping `pf_book` / `pf_bbo` (Q-F4-1)

Rule given (orchestrator, owner's default): measure the compressed size per day first; raise the retention of both
tables to 180 days only if it is <= 0.5 GB a day, otherwise change nothing and report.

Measured on the compressed daily chunks (bytes after compression, indexes included, divided by the minutes that hold
rows, times 1440):

__COMPRESSION__

**Result: 0.622 GB per recorded day for the two tables together (pf_book 0.217, pf_bbo 0.405) > 0.5. Retention NOT
changed**; both still have `policy_retention` `drop_after` 30 days (jobs 1028 pf_book, 1029 pf_bbo), so the 12-07 rows go
about 2027-01-06. Nothing in the database was written. Disk, for the decision: the database lives in
`D:\Docker\disk\docker_data.vhdx` (195.8 GB file); D: has 94.6 GB free. 180 days of both tables = about 112 GB (more
than D: has); of `pf_book` alone about 39 GB; of `pf_bbo` alone about 73 GB. The LAT-02 recorder (cap 90 GB) and F4-14
(cap 60 GB) write to D: too, and replay runs stop below 25 GB free.

Measurement (read-only):

```sql
SELECT c.range_start, s.after_compression_total_bytes, s.before_compression_total_bytes
FROM chunk_compression_stats('pf_book') s JOIN timescaledb_information.chunks c USING (chunk_schema, chunk_name)
WHERE s.compression_status = 'Compressed';                        -- same for 'pf_bbo'
SELECT date_trunc('day', ts), count(*), count(DISTINCT date_trunc('minute', ts)) FROM pf_book WHERE ts < '2026-12-14'
GROUP BY 1;                                                       -- same for pf_bbo
SELECT job_id, proc_name, hypertable_name, config FROM timescaledb_information.jobs WHERE hypertable_name LIKE 'pf_%';
```

```
 job_id |     proc_name      | hypertable_name |                      config
   1029 | policy_retention   | pf_bbo          | {"drop_after": "30 days", "hypertable_id": 26}
   1028 | policy_retention   | pf_book         | {"drop_after": "30 days", "hypertable_id": 25}
   1025 | policy_compression | pf_bbo          | {"hypertable_id": 26, "compress_after": "1 day"}
   1024 | policy_compression | pf_book         | {"hypertable_id": 25, "compress_after": "1 day"}
```

The change that was NOT run (for whoever decides; it only lengthens the policy, it drops and rewrites nothing; raising
`pf_book` alone is the first line only):

```sql
SELECT alter_job(1028, config => jsonb_set(config, '{drop_after}', '"180 days"'));  -- pf_book
SELECT alter_job(1029, config => jsonb_set(config, '{drop_after}', '"180 days"'));  -- pf_bbo
SELECT job_id, hypertable_name, config FROM timescaledb_information.jobs WHERE job_id IN (1028, 1029);
```

Deadline: the first rows (12-07, segment A of F3-21) are dropped by the daily retention job once they are 30 days old,
about 2027-01-06 01:49Z; any decision must run before 2027-01-05.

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

Connection: `db.connect()` opens a read-only session (`LAB_DATA_DSN`, else the repo `.env`, also from a worktree).

**Clocks.** `ts` is the venue's time, `ts_local` the host's receive time, and `replay` runs on `ts_local`. The host clock
was about 1.7 s behind until LAT-01 synced it (2026-12-12 ~09:04Z). F3-21 cut its segments on `ts_local`: segment D
starts 07:59 because its first book arrived at 07:58:59.9 host time (07:59:01.6 venue time); by `ts` it would start 08:00.
Bars use `ts` (venue time) by default, `clock="ts_local"` is available.

Checks (`research/lab/tests/test_data.py`): F3-21 segments A-F reproduced exactly from `pf_book`; LAT-02 rebuilt top of
book = `bookTicker` at the same update id on the sampled hour 2026-12-13 05Z (BTC and ETH, 0 different); bars never hold a
print at or after their close (synthetic tape with a print on a boundary, a cut-and-scramble causality test, and 20
minutes of recorded BTCUSDT prints); `book_at` never returns a later book; the klines cache never stores an open day or
returns an open bar.

## Appendix: inventory output

__APPENDIX__
