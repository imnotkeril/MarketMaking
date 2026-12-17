# LAT-09e: crash-safe results (G5) and the journal P3 findings J-01, J-03, J-04

Date 2026-12-17. Paper only. Only with the F3-30 journal; without `journal:` the only change is one
`SELECT` at the start (the J-01 marker) and an `Event` retry that no longer stores an event twice.

## G5: results are journaled

LAT-09d stored results in a background writer, so a crash lost the results not stored yet. Now
`JournalStorage::save` encodes each result as a line of the same journal file and hands it to the
writer as before; the lines of one runner flush are written with one `write(2)` at its end (new
`Storage::sync`, no-op without a journal), or together with the next order line. A first version wrote
each result on its own and cost queue p99 0.34 ms / send p99 0.37 ms in the harness (LAT-09d: 0.15 /
0.25), see Evidence.

- Line format: the order line of F3-30 is unchanged (`<checksum> {"instance","generation","seq","at","orders"}`).
  A result line is `<checksum> {"instance","generation","n","write"}` (`n` counted from 1 per run). A reader
  tries the order shape first: files written by LAT-09d (the live paper journal) read as before (lib test
  `should_read_a_journal_written_before_results_were_journaled`). Rollback note: an older binary reads a
  result line as broken and refuses the start, so roll back only after a clean stop (it empties the file).
- `<journal>.stored` (fixed width `<generation> <n>`, rewritten in place by the writer after each commit)
  names the last result the database has.
- Start (`recover` -> `replay`): order lines first (as before), then every result line the `.stored` mark
  does not cover, in file order, through `PgStorage::try_save(write, retry = true)`. Each kind is checked or
  idempotent: `Exec` / `Reject` by their event, `Event` now by (instance, generation, ts, kind, detail),
  snapshots / equity / risk day / markouts are upserts. Results come after every row, in the order taken;
  a snapshot of the old generation still lands because recover runs before the generation is bumped.
- What a crash loses now: nothing of a finished flush (a kill inside one flush loses that step's results, as the step in flight before LAT-09d). Left as before: a result `save` refused (over
  `MAX_PENDING` = 1,024 waiting, which only a long outage reaches) stays in the runner's memory; a result
  the file cannot take (disk full, over `max_mb`) is still stored, only not crash-safe (warned once), so a
  bad disk refuses new orders but never freezes the results.
- File size: the file starts over at any append once the database has every line; while it lags, a file
  over min(`max_mb`, 4 MiB) whose stored head is at least half of it is rewritten without that head
  (tmp + rename). `max_mb` still refuses beyond.
- Behaviour change: during a results outage `save` keeps taking results (they are journaled);
  `write_ahead` still refuses new orders until they are stored.

## J-01: journal switched off after an unclean stop

An `st_events` line of kind `journal` (`{"path", "open"}`) says which file may hold lines the database
lacks: written `open: true` when a journaled start begins, `open: false` by a clean stop (`settle`: every
order line and result stored, then the marker, then the file emptied). A start whose last marker is open
for another path than its own `journal:` (or with no journal) stores that file first and empties it; if the
file's directory is missing the start is refused: `journal: <path> of an unclean stop cannot be read, its
directory is missing: mount it, or set journal.dir to it` (and the usual kill). Runbook rule of the review
is no longer needed for correctness.

## J-04: results after a reused client id

When the intents writer meets `ReusedClientId`, the batch's client ids are marked foreign; the results
writer skips (error log) every result that touches one of them (`Exec` events or order views, `Reject`),
so somebody else's row is never updated. New orders stay refused and the restart refuses to start, as
before.

## J-03: fsync

Kept off in paper (`config/strategies.yaml`, not changed). With `fsync: true` every line, now also each
result, is flushed on the runner's loop; measured for intents alone on Docker Desktop: send 7.9 / 32.6 ms
p50 / p99, slower than no journal. Without fsync a power loss (not a process crash) can lose the last
lines; paper stays consistent because its venue is in the same process. Before live: `fsync` on a real
(non-virtualised) disk, re-measured, or reconcile with the venue at start (G5 for live).

## Evidence (2026-12-17, Docker f332-rust:1.96 --offline, target volume mm-lat09e, scratch DB mm-lat09-db)

Test-first: red on the LAT-09d code: lib `should_not_store_the_results_of_orders_whose_client_id_belongs_to_another_request`
(J-04); `strategy_journal` `should_store_after_a_crash_every_result_it_took_in_order_and_once` (G5),
`should_recover_the_journal_of_an_unclean_stop_after_it_was_switched_off`, `should_refuse_to_start_when_the_journal_of_an_unclean_stop_is_gone`,
`should_start_without_the_journal_after_a_clean_stop` (J-01). New green: lib format / compaction / `.stored`
tests, `should_not_store_twice_the_results_stored_before_the_crash`; `audit` also checks that no event is
stored twice. Changed expectation: `should_store_and_close_an_order_that_executed_before_its_database_write`
now keeps the fill (G5) instead of closing the order as never acknowledged.

- lib `platform::runtime::journal`: 16 passed / 0 failed.
- `strategy_journal` (`--include-ignored --test-threads=1`): 13 / 0; `strategy_restore`: 24 / 0.
- workspace: 1454 passed / 0 failed / 69 ignored (develop 1449/0/65); `cargo clippy --workspace --all-targets -- -D warnings`: clean.

Harness `LAT09_VOL=... LAT09_MODES=journal research/latency/lat09/run.sh 3 1000 60` (release, 3 windows,
~2,945 steps), microseconds, p50 / p99 over runs, develop (LAT-09d) re-run the same hour as the baseline:

| build | queue p50 / p99 | send p50 / p99 | total p50 / p99 |
|---|---|---|---|
| develop LAT-09d (baseline, same hour) | 76 / 278 | 129 / 346 | 266 / 569 |
| LAT-09e v1: one write(2) per result | 81 / 344 | 139 / 366 | 284 / 851 |
| **LAT-09e: one write(2) per flush** | **77 / 177** | **131 / 267** | **268 / 572** |

The LAT-09d note had queue p99 0.13-0.15 ms and send p99 0.24-0.28 ms on an earlier hour; the same code
gave 0.28 / 0.35 ms now, so compare within the table. No segment got worse beyond run-to-run noise.
