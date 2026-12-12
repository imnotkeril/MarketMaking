# Handoff
status: consumed
date: 2026-12-12
from-chat-tokens: 295000

## Goal
Owner wants autonomous progress (report in Russian): finish Sprint S3, build Phase F3 (Strategy runtime), and keep
writing code that does not depend on background tasks.

## State
- Done: F3-01 data part (schema `golden` in the main database, 48 of 48 table windows equal to the source, f58a6a0).
- Done: F3-03 `InstanceCore` + `probe` (fe440de); 158 platform tests pass, clippy clean.
- Running: nothing. Compose stack up; `bot`, `bot-btc`, `platform` untouched.
- Branch/commit: develop @ fe440de (code), tree clean. S3-F1 is only researched, no code written.

## Decisions
- `InstanceCore` protocol: `step(input)`; while `out.intents` is not empty, persist them, then `resume(Ok | Err(reason))`.
- A panic halts the instance and cancels its orders; flatten or hold is the host's choice via `Flatten` (F3-09/10).
- `build_account` refuses unequal per-venue latency / fee tier and `market_data_ms != 0` until F3-08.
- Partial grid research/s3_backtest/out/tune is invalid: never pick a config from it. Rerun after S3-F1..F4.
- F3-01 hash baseline (`baseline.sh`, `baseline_hashes.txt`) only after S3-F1 and S3-F3.

## Next
1. S3-F1 (spec docs/plan.md, "S3-F1"; finding S3R-02 in docs/review/s3-review.md). Places found by reading:
   - routing/router.rs: wall clock at lines 122, 171, 223, 421, 432 and `Instant::now` at 366; unbiased select at 160.
     Add `.with_clock(SharedClock)` like engine / risk / paper; the default stays the wall clock for live.
   - quoting/engine.rs:876 unbiased select. If biased, check that the ticker or the book branch cannot starve the rest.
   - bin/backtest.rs: selects at 388 and 462; `Router::new` at 585 gets no clock; loader SQL has no ORDER BY while the
     sort by time is stable, so ties depend on the database plan: add a total order.
   - Not finished: a search for other sources (HashMap iteration, `Utc::now`, `rand`) in bus, markout, supervisor, risk.
   Check: test "two honest replays give identical fills", and 2026-11-26 03-05Z ETH run twice gives the same fills.csv
   without fill_id.
2. S3-F2 (loss halt in replay), then S3-F3 (shared_core/src/venues/paper.rs: latency sleeps at 638 and 699-700, serial
   `cancel_all` 715-739, `displayed_ahead` maps unknown depth to 0 at 325-331, no duplicate-print filter 452-571).
3. F3-01 hash baseline, S3-F4, S3-B04 rerun.

## Open questions
- Q1 paper risk limits, Q2 ETH parity (was `bot` resumed after its 2026-12-06 halt), Q3 retiring old containers: all in
  docs/plan.md Phase F3 with defaults; none blocks. BLUEPRINT addenda (F3-00, PROPOSED) need the owner's yes.
- Push / PR of S3 to main waits for the owner.

## Traps
- Schema `golden` (about 7.2 GB) is in the main database, so the daily dumps (7 kept) grow with it.
- Long heredoc commands are refused on Windows: create files with the Write tool.
- Auto mode sometimes returns no verdict because a hook rewrites the command: send that command again alone, as told.
- `cargo test` in docker: image rust:1-bookworm, volume mm-target, SQLX_OFFLINE=true, MSYS_NO_PATHCONV=1, repo at /src.
  clippy needs `rustup component add clippy` in each fresh container. Print PIPESTATUS: a pipe hides the test exit code.
- Volume mm-t2 holds the backtest binary; rebuild it only with `e02_e03_sweep.sh build` and no sweep running.
- Plugin sources must not contain HashMap, tokio::, std::fs or wall clocks (test in runtime/strategy.rs scans them).

## Verify
- `git status --short` is empty; `git log --oneline -4` contains fe440de
- `docker ps --filter ancestor=rust:1-bookworm` is empty
- `bash research/f3_parity/freeze.sh verify` -> VERIFY OK
