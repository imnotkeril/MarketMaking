# LAT-09e: crash-safe results (G5) and the journal P3 findings J-01, J-03, J-04

Date 2026-12-17. Paper only. Only with the F3-30 journal; without `journal:` the only change is one
`SELECT` at the start (the J-01 marker) and an `Event` retry that no longer stores an event twice.

## G5: results are journaled

LAT-09d stored results in a background writer, so a crash lost the results not stored yet. Now
`JournalStorage::save` appends each result as a line of the same journal file before it returns
(`write(2)`, no flush, as the order lines), then hands it to the writer as before.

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
- What a crash loses now: nothing `save` accepted. Left as before: a result `save` refused (over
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

## Evidence

See the report section below (tests, harness).
