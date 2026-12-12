# Handoff
status: active
date: 2026-12-12
from-chat-tokens: 250000

## Goal
Owner wants autonomous progress (report in Russian): finish Sprint S3, build Phase F3 (Strategy runtime). Latest
instruction: after the plan, keep writing code that does not depend on background tasks.

## State
- Branch develop, code commit 9349ccb. Nothing is running in the background (tuning grid stopped on purpose).
- S3-T01 closed: AS not adopted. S3-R review done: P0 0, P1 4 (all in the honest backtest), docs/review/s3-review.md.
- F3 plan written (docs/plan.md, end). F3-02 done: platform/runtime + platform/strategies contract and stubs.
- Compose stack up; `bot`, `bot-btc`, `platform` untouched.

## Decisions
- Partial grid research/s3_backtest/out/tune is invalid: never pick a config from it. Rerun after S3-F1..F4.
- The honest backtest must become deterministic first (S3-F1); F3 parity level L1 (identical hashes) depends on it.
- F3-01 is split in effect: the data freeze can run now, the hash baseline only after S3-F1 and S3-F3.
- Strategies read `World` and write `Outbox` through `Ctx`; they cannot reach execution. `Subscription` is the
  existing `shared_core::market` type (instruments x streams).
- `LimitsCfg` already holds max_order_usd, max_open_orders and max_drawdown_pct, but the gate enforces them only after
  F3-07. F3-03 must map what RiskCfg supports and must not claim the rest is active.

## Next
1. F3-01, data freeze part only: research/f3_parity/{freeze.sql,freeze.sh}, 8 windows into schema `golden`. Check the
   real retention policy and measure the size first. Deadline 2026-12-22.
2. F3-03 `InstanceCore` + `probe` plugin (runtime/{core,testkit}.rs, strategies/probe.rs), TDD; spec in docs/plan.md.
3. S3-F1 deterministic backtest (router on the injected clock, biased selects or seeded RNG, replay-equality test),
   then S3-F2, S3-F3, S3-F4 and the S3-B04 rerun.

## Open questions
- Q1 paper risk limits, Q2 ETH parity (was `bot` resumed after its 2026-12-06 halt), Q3 retiring old containers: all in
  docs/plan.md Phase F3 with defaults; none blocks a start. BLUEPRINT addenda (F3-00, PROPOSED) need the owner's yes.
- Push / PR of S3 to main waits for the owner.

## Traps
- Long heredoc commands are refused on Windows: create files with the Write tool.
- Auto mode sometimes returns no verdict because a hook rewrites the command: send that command again alone, as told.
- `cargo test` in docker: image rust:1-bookworm, volume mm-target, SQLX_OFFLINE=true, MSYS_NO_PATHCONV=1, repo at /src.
  clippy needs `rustup component add clippy` in each fresh container.
- Volume mm-t2 holds the backtest binary; rebuild it only with `e02_e03_sweep.sh build` and no sweep running.
- Plugin sources must not contain HashMap, tokio::, std::fs or wall clocks (test in runtime/strategy.rs scans them).

## Verify
- `git status --short` is empty; `git log --oneline -3` contains 9349ccb
- `docker ps --filter ancestor=rust:1-bookworm` is empty
- `docker compose ps` -> platform, terminal, dashboard healthy
