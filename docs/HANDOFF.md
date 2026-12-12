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
- Branch/commit: develop @ 28a242b (code), tree clean.
- Done: S3-F1 (28a242b): same fills.csv hash in three replays. S3-F2 is designed below, no code written.

## Decisions
- `InstanceCore` protocol: `step(input)`; while `out.intents` is not empty, persist them, then `resume(Ok | Err(reason))`.
- A panic halts the instance and cancels its orders; flatten or hold is the host's choice via `Flatten` (F3-09/10).
- `build_account` refuses unequal per-venue latency / fee tier and `market_data_ms != 0` until F3-08.
- Partial grid research/s3_backtest/out/tune is invalid: never pick a config from it. Rerun after S3-F1..F4.
- F3-01 hash baseline (`baseline.sh`, `baseline_hashes.txt`) only after S3-F1 and S3-F3.

## Next
1. S3-F2 in bin/backtest.rs only (live risk unchanged). Design:
   - `--loss-halt on|off` (default on). Off = set `cfg.risk.daily_loss_pct` and `max_drawdown_pct` to 1 in the replay.
   - `Router::run` returns on a kill: await its JoinHandle, record `halted_at` from the simulated clock, then cancel_all
     on every client. Read `halted_at` before the final `trigger_kill_switch`.
   - In `collect`, keep the last mid before `from` and before `to`; mark-to-market net = cash flow of the window + end
     inventory x end mid - start inventory x start mid.
   - Write `halted_at` to summary.txt always, plus a new one-row `run.csv` (halted_at, inventory, mids, mtm usd / bps);
     attribution.csv keeps its columns because the aggregation scripts read it.
   Check: a run losing over $300 keeps quoting with the switch off and reports `halted_at` with it on.
2. S3-F3 (shared_core/src/venues/paper.rs: latency sleeps in place / cancel_order, serial `cancel_all`,
   `displayed_ahead` maps unknown depth to 0, `process_trade` has no duplicate or late print filter).
3. F3-01 hash baseline, S3-F4, S3-B04 rerun.

## Open questions
- Q1 paper risk limits, Q2 ETH parity (was `bot` resumed after its 2026-12-06 halt), Q3 retiring old containers: all in
  docs/plan.md Phase F3 with defaults; none blocks. BLUEPRINT addenda (F3-00, PROPOSED) need the owner's yes.
- Push / PR of S3 to main waits for the owner.

## Traps
- `run.sh` builds from the working tree on every call: do not edit sources while it runs.
- Schema `golden` (about 7.2 GB) is in the main database, so the daily dumps (7 kept) grow with it.
- Long heredoc commands are refused on Windows: create files with the Write tool.
- Auto mode sometimes returns no verdict because a hook rewrites the command: send that command again alone, as told.
- `cargo test` in docker: image rust:1-bookworm, volume mm-target, SQLX_OFFLINE=true, MSYS_NO_PATHCONV=1, repo at /src.
  clippy needs `rustup component add clippy` in each fresh container. Print PIPESTATUS: a pipe hides the test exit code.
- Volume mm-t2 holds the backtest binary; rebuild it only with `e02_e03_sweep.sh build` and no sweep running.
- Plugin sources must not contain HashMap, tokio::, std::fs or wall clocks (test in runtime/strategy.rs scans them).

## Verify
- `git status --short` is empty; `git log --oneline -4` contains 28a242b
- `docker ps --filter ancestor=rust:1-bookworm` is empty
- `bash research/f3_parity/freeze.sh verify` -> VERIFY OK
