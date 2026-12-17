# LAT-09d: result writes off the runner loop (journal on)

Date 2026-12-17. Paper only. Only with the F3-30 journal configured; without `journal:` nothing changes
(`PgStorage` still stores every result inside `save`, the runner awaits it as before).

## What the runner guarantees today (G3 and the results)

G3 proper is about intents: every order is in the journal (or `tm_orders`) before it executes, the
client id is fixed, a restart never sends it again. The results (`Exec`, `Reject`, snapshots, risk day,
equity, markouts, events) add these rules, all kept by `Runner::flush` today:

1. **Order.** Results reach the database in the order the runner produced them; a snapshot is stored
   after the results it describes. Each `Exec` is one transaction (events + order views + positions), so
   the database is always a consistent prefix: positions = sum of fills, order rows = their events.
2. **Row first.** A result that updates an order row is stored only after that row (LAT-09c: after the
   journal line of its own orders).
3. **No new orders while results are not stored.** A failed or timed-out save keeps the backlog; new
   orders are refused ("N earlier results are not stored yet") until it drains; retries pass
   `retry = true` so a commit that landed after the timeout is not stored twice.
4. **Loss on a crash.** Results of the step in flight (not yet committed) are lost. The paper venue lives
   in the same process and dies with them, so the next start works from the stored prefix: orders never
   acknowledged are closed ("never acknowledged before the restart"), journal lines without rows are
   stored first and closed the same way (F3-30 `recover`), positions are checked against stored fills.
   On a clean stop `finish` flushes everything.

Cost: rule 3 is enforced by awaiting every commit on the loop, so one slow commit stalls the next event
(LAT-09c harness queue p99 up to 102 ms).

## Change

`JournalStorage` gets a second background task, the **results writer**, which owns the inner
`PgStorage`. `save` only checks and enqueues (µs) and returns; the writer stores the queue strictly in
order, each result after the journal line of its own orders, with the same 2 s timeout and the same
retry rule (`retry = true` after a failure, 1 s apart).

How each rule is kept:

1. Order: one FIFO, one writer, nothing stored outside it (snapshots and events go through it too).
2. Row first: the writer waits for `stored >= line_of(result)` before storing it, as `save` did.
3. No new orders while results fail: the writer marks an *outage* while a save fails or a result has
   waited over 2 s for its row; during an outage `write_ahead` refuses with "results not stored" (no
   line appended, cancels unaffected) and `save` refuses, so the runner's own backlog and 1 s retry take
   over exactly as without the journal. A queue longer than `MAX_PENDING` (1,024) is refused the same way.
4. Clean stop: `finish` calls the new `Storage::settle` (default: nothing to wait for) and waits up to
   5 s for the writer to drain; what is left is logged as lost, as the runner's backlog was.

Crash (kill, panic, power loss): the results still queued in memory are lost, at most `MAX_PENDING`
and in practice the last few ms of steps. Because they are lost as a **suffix** of one ordered stream
of whole transactions, the database stays a consistent earlier state and the start handles it as
today: `recover` stores journal lines that have no row, `restore` closes the orders never
acknowledged, reconciles positions with stored fills, keeps resting orders only after a break shorter
than `stale_ms`. The paper venue lost the same orders and fills, so paper stays consistent; what a
crash can lose grows from "the step in flight" to "the steps whose results were not stored yet".
Before live this is the same open point as J-03: the venue keeps its fills, so results must be
journaled too or reconciled against the venue (G5).

## Evidence (2026-12-17, Docker f332-rust:1.96 --offline, target volume mm-lat09d, scratch DB mm-lat09-db)

Test-first, each new test red on the LAT-09c `journal.rs`:

| test | old code | new |
|---|---|---|
| lib `should_take_results_at_once_while_a_result_commit_is_slow` | FAILED (save waits) | ok |
| lib `should_store_results_in_order_and_never_before_the_row_of_their_order` | hangs (save waits for line 2) | ok |
| lib `should_refuse_new_orders_while_results_fail_and_store_them_once_the_database_is_back` | FAILED | ok |
| lib `should_refuse_results_over_the_limit_of_what_waits` | hangs | ok |
| `strategy_journal` `should_keep_taking_events_while_a_result_commit_is_slow` (0.5 s per result commit) | FAILED: 5 steps took 4.23 s | ok (< 0.5 s) |
| `strategy_journal` `should_start_from_a_consistent_database_after_a_crash_with_results_not_stored` | - | ok |

The LAT-09c lib test is replaced by the order test above (same rule, `save` no longer blocks). Existing
`strategy_journal` tests read the database after the background writer (`statuses_become`), and the
"file starts over" check appends one more step: the file starts over at the first append after the
database caught up, which the runner no longer forces between two steps.

- `cargo test -p bot_core --lib platform::runtime::journal`: 11 passed / 0 failed.
- `--test strategy_journal --include-ignored --test-threads=1`: 9 passed / 0 failed.
- `--test strategy_restore` (same flags): 24 passed / 0 failed.
- workspace: 1448 passed / 0 failed / 65 ignored (develop 1445/0/63; +4 lib, -1 replaced, +2 ignored DB tests).
- `cargo clippy --workspace --all-targets -- -D warnings`: clean.

Harness `LAT09_VOL=mm-lat09d LAT09_MODES=journal research/latency/lat09/run.sh 3 1000 60` (release, host's own
`latency` reports, full windows only), microseconds:

| journal mode | steps | queue p99 per window | send p50 | send p99 | total p50 / p99 |
|---|---|---|---|---|---|
| LAT-09c (before) | ~2.9k | 42,000 / 3,800 / 102,000 | 165-171 | 494-563 | - |
| **LAT-09d (after)** | 2,948 | **149 / 127 / 153** | 117-119 | 244-283 | 243 / 447 |

The stall is gone: queue p99 is 0.13-0.15 ms in every window (was up to 102 ms); `send` also fell
(the loop no longer competes with result commits for the runtime).

## G3 after the change

Unchanged for orders: every order is in the journal before it executes, one client id, never sent twice
after a restart. Results: stored in the order produced, each after its order's row, none twice; new
orders refused while results fail (or > 1,024 wait); a clean stop drains them (5 s). A crash loses the
results not yet stored as a suffix (was: the step in flight); the database stays a consistent prefix and
the start closes what was never acknowledged. Journal off: identical to before.
