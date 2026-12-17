# LAT-09: the largest in-process segment and the one change for it

Date 2026-12-17. Paper only; no live call, no key. Measured, not estimated.

## 1. Which segment is largest (live, step 1)

The strategy host stamps every market event that sends orders (F3-31, `runtime/latency.rs`) and stores
p50 / p99 of each 60 s window as `st_events` kind `latency`. Last 24 h on the live host (read only),
median over windows, microseconds:

| instance | windows | steps | queue p50 / p99 | decide p50 / p99 | **send p50 / p99** | total p50 / p99 |
|---|---|---|---|---|---|---|
| mm-eth-fast | 384 | 43,354 | 21 / 8,864 | 92 / 217 | **4,392 / 11,249** | 4,536 / 17,496 |
| mm-btc-fast | 358 | 39,536 | 21 / 9,869 | 96 / 236 | **4,417 / 11,321** | 4,568 / 24,492 |
| mm-eth | 214 | 22,829 | 19 / 72 | 104 / 210 | **4,511 / 8,002** | 4,649 / 9,704 |

`send` (screening, write-ahead and storage of the step until the paper venue has the orders) is about
97 % of the median total; `decide` (runtime + strategy) is about 0.1 ms. Parse and book (LAT-03
benches) are ~60 us at p50, before the host. So none of the listed code items (release profile,
integer ticks, typed parse, single thread) can move more than ~0.2 ms; `send` holds ~4.4 ms.

Why `send` costs ms: the live host runs without the F3-30 journal (`config/strategies.yaml` has no
`journal:`), so `PgStorage::write_ahead` waits for one Postgres commit with `synchronous_commit = on`
(fdatasync, ~5 ms) before the orders execute. After the send the host also awaits the commits of the
results (`flush`), which makes the next event wait: that is the `queue` p99 of 9-10 ms on the fast
instances.

## 2. The change: the write-ahead journal (F3-30) on the order path

Already built, tested (strategy_journal 7/7) and merged; off until configured. No core code changes,
so decisions and fills are identical (storage only decides when the rows reach the database).

## 3. Before / after (scratch TimescaleDB, same host code)

`research/latency/lat09/run.sh 3 1000 60`: test `crates/bot_core/tests/lat09_send.rs` runs the real
host (`launch`, release build) with a strategy that cancels its two quotes and places two new ones at
every book, one book every 60 ms, 1,000 books per run, 3 runs per mode. Numbers are the host's own
`latency` report. Median over the three 60 s windows (min-max of the windows), microseconds;
n = steps measured.

| mode | n | send p50 | send p99 | queue p99 | total p50 | total p99 |
|---|---|---|---|---|---|---|
| pg (live today) | 2,942 | 5,217 (4,945-5,243) | 15,239 (13,907-24,325) | 279,772 (72,566-358,990) | 5,405 | 316,507 |
| **journal, no fsync** | 2,943 | **169 (167-172)** | **508 (370-768)** | 2,810 (603-1,212,550) | **350** | 3,405 |
| journal + fsync | 2,917 | 7,916 (7,774-8,350) | 32,577 (30,963-47,873) | 188,425 | 8,173 | 231,375 |

- `send`: p50 31x lower, p99 30x lower. The harness reproduces the live pg numbers (live send
  4.4 / 11.2 ms, harness 5.2 / 15.2 ms), so the model of the segment holds.
- `queue`: with one book every 60 ms the pg host falls behind (each requote step awaits the intent
  commit and then the result commits), the journal host mostly does not. One journal window had a 1.2 s queue p99 (single stall,
  not reproduced in the other two windows; cause not found: the background writer, the scratch DB
  checkpoint or the Windows host). Live sending steps come ~1 per second, so live `queue` gains less.
- With `fsync: true` the journal is slower than pg (container overlay fsync); keep it `false`.
  Durability without fsync: a killed process loses nothing (append returns after write(2)); a power
  loss can lose the last lines, the restore then closes those orders as never acknowledged (F3-30 note).
- Not measured here: the result commits that still run after the send (they only stop blocking the
  send of the same step); a real TLS / socket path; the live host under the other instances' load.

## 4. Rollout (not done by this worker: config + compose + host restart belong to the orchestrator)

1. `config/strategies.yaml`: `journal: { dir: /journal }` (fsync off, max_mb default 64).
2. `docker-compose.yml` strategy-host: volume `strategy_journal:/journal`.
3. Before: the F3-25 second pass on the journal (G3/G5 note `F3-30-g3-g5-note.md`) was still open.
4. After the restart: compare `latency` events of 24 h with the table in section 1.

Next segment after this one: the result commits after the send (`flush` in `Runner::input`) still hold
the loop for ~2 commits per requote; moving them off the loop is the next LAT-09 item if `queue` p99
stays above 1 ms live.
