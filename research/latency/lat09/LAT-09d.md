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

## Evidence

See section "Results" below (filled in after the runs).
