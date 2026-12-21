# LAT-09b: second look at the F3-30 write-ahead journal before it is enabled (paper)

Date 2026-12-17, develop 93a18e9. Read-only review by a session that did not write F3-30. I changed no product file.
Read: `runtime/journal.rs` (all of it), `runtime/host.rs` (`input`, `write_ahead`, `flush`, `PgStorage`), `bin/strategy_host.rs`
(journal start path :403-423), `Dockerfile.bot`, `docker-compose.yml` strategy-host, F3-25 pass 2 (`docs/reviews/F3-review.md`,
which already lists the journal as checked, :190-193). The G3/G5 note `F3-30-g3-g5-note.md` was not found in the repo or the notes folders.

Evidence run (scratch TimescaleDB `mm-lat09-db`, never the main one):
- `cargo test -p bot_core --test strategy_journal -- --include-ignored --test-threads=1`: **7 passed / 0 failed**.
- `--test strategy_restore` (same flags): 23 passed / **1 failed** (see "Outside the journal").
- develop full check (Docker f332-rust:1.96, volume mm-lat09): workspace **1444 passed / 0 failed / 63 ignored**, clippy -D warnings clean.

Severity: P0 money / safety, P1 bug, P2 risk or missing evidence, P3 minor / before-live note.

| id | sev | where | finding | fix / rule |
|---|---|---|---|---|
| J-01 | P3 (before live: P1) | `bin/strategy_host.rs:403`, `restore.rs:453-458` | `recover` runs only while `journal:` is configured. If the journal is switched off after an unclean stop, its unstored lines are never read. In paper this stays consistent, because results wait for their rows (`journal.rs:428-431`): the order and its results are both missing from the DB, and the in-process paper venue lost them as well. Live, the venue would still hold the order. | Runbook: switch the journal off only after a clean stop. Before live: recover any `<dir>/<id>.journal` that exists, whether or not it is configured. |
| J-02 | P3 (latency) | `journal.rs:428-431`, `host.rs:1391-1392`, `journal.rs:41-44,395` | `save` of an `Exec` / `Reject` waits until the **newest** appended line is stored (`seq = self.seq`), not the line of its own order. The runner awaits this in `flush` inside `input`, so one slow background commit stops the loop. If the commit takes over 2 s, the host times out, marks storage failed and refuses new orders for `RETRY_EVERY_MS` (the safe direction). Probable cause of the single 1.2 s `queue` stall in REPORT.md. Not proven: the scratch DB logged no checkpoint, and the stall happened in only 1 of 3 windows. | Wait for the line of the order the result touches. Next item: move result commits off the loop (REPORT.md section 4). |
| J-03 | P3 (before live) | `journal.rs:9-11`, `journal.rs:218` | With `fsync: false` a power loss can lose the last lines. Paper stays consistent because the paper venue is in the same process and dies with it. Measured cost of `fsync: true` on Docker Desktop: send 7.9 / 32.6 ms p50 / p99, slower than no journal. | Paper: fsync off. Live: fsync on a real disk, or venue reconciliation (G5). |
| J-04 | P3 | `journal.rs:386-392`, `:415-417` | After `ReusedClientId` in the background, the fault refuses new orders until a restart, and the restart refuses to start (`recover` :285-287). The executed order's results are still passed to `inner.save` and may update the other request's row. Needs two writers on one instance, which the host lock prevents (R-09 fixed). | Accept for paper. Before live: skip results of a faulted batch. |
| J-05 | info | `journal.rs:76-78`, `Dockerfile.bot` (no `USER`), compose `strategy_captures:/captures` | If `journal.dir` is not a directory, the config is refused and the host does not start (restart loop). The container runs as root, so a named volume is writable, as `/captures` already shows. | Land `journal: { dir: /journal }` and the `strategy_journal:/journal` volume in **one** change. |

Checked and fine: a torn last line is ignored and a broken earlier line refuses the start (`journal.rs:129-151`). `recover` runs before the account
loads and before the file is truncated (`strategy_host.rs:403-423`, `journal.rs:172-181`). A commit that times out but did land is
retried through `write_intents_again` (`journal.rs:323-328`). A full or unwritable journal refuses new orders while cancels still work
(test `should_refuse_new_orders_and_still_cancel_when_the_journal_is_full`). The file restarts only once every line is stored
(`journal.rs:208-210`, `:418`). A writer that dies makes `save` fail (sender dropped) and `write_ahead` refuse, so nothing executes without a line.

Outside the journal (not this review, for the orchestrator): `tests/strategy_restore.rs`
`should_store_the_last_fill_of_an_order_older_than_the_retained_ones` failed 3 times out of 3 on the scratch DB with "the runner hangs"
(`strategy_restore.rs:255`, PATIENCE 10 s at `:45`). That test uses no journal: it is about 200 synchronous steps against a slow Docker
disk. Most likely a timing limit, not a logic bug; not checked further.

## Verdict

**Yes: safe to enable `journal: { dir: /journal }` (fsync off) on strategy-host in paper.** Nothing must be fixed first. Conditions:
(1) the config and the compose volume land in one change (J-05); (2) runbook rule: switch it off only after a clean stop (J-01).
J-02 is the next latency fix; J-01, J-03 and J-04 must be settled before any live run.

## LAT-09c (2026-12-17): J-02 fixed, the stall is not gone

`JournalStorage` now keeps the line of each order appended since the database last had every line. An `Exec` / `Reject` waits only
for the newest line of the orders it updates, and orders from stored lines do not wait at all (`journal.rs` `line_of`). Test
`should_store_a_result_once_its_own_line_is_stored_while_a_later_line_waits`: red before the fix, green after. A result of the held
line still waits for its row (G3).

Harness, journal mode, 3 x 1000 books, gap 60 ms, queue p99 per window: before 0.6 / 2.8 / 1,212 ms, after 42 / 3.8 / 102 ms
(send p50 165-171 us, p99 494-563 us, unchanged). Stalls remain. Every requote's `Exec` (the acks of the orders it just placed) needs
the line of that same step, so the runner still awaits that line's commit in `flush`. Only moving the result writes off the runner
loop removes the stall (next item). That change touches G3 (results order and loss on crash) and is not cheap: not done here.

`strategy_restore` `should_store_the_last_fill_of_an_order_older_than_the_retained_ones`: passes in a release build (4.0 s) and
fails in debug at its 10 s PATIENCE on this disk. It uses no journal. It is a timing limit of the debug run, not a logic bug, and the
same on develop.
