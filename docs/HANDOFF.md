# Handoff
status: active
date: 2026-11-23
from-chat-tokens: 290000

## Goal
MM bot (Rust paper market maker + Next.js terminal). v0.2.0 released; sprint S1 "measure first" done and in PR #5 (develop -> main). Paper only, never live.

## State
- Done: S1-O05, S1-B05, S1-U08, S1-F05 (a+b), S1-O08, S1-F13, S1-G2, review S1 (P0=P1=0), S1-R1 fixes. See docs/STATE.md tail and docs/plan.md "Sprint S1".
- Running: Docker stack 127.0.0.1, both bots halted:false, recorder writing md_trades/md_book, backup service daily 03:15 UTC.
- Branch/commit: develop pushed, PR #5 https://github.com/imnotkeril/MarketMaking/pull/5 open, CI running, Auto-fix on. Tree clean.

## Decisions
- Owner gave yes to commit/push/PR for this sprint; merge + tag of a v0.3.0 not yet asked (do only with a fresh yes).
- Sprint chosen by the orchestrator (owner away): PROPOSALS section 7 minus F-01/O-07 (needs owner's Telegram token), U-10, B-01.
- fills.seq assigned by DB default in single-writer order (not stamped in FillPnlTracker).

## Next
1. Check PR #5 CI (`gh pr checks 5`); fix failures; when green and the owner says so: merge, tag v0.3.0, GitHub release from CHANGELOG [Unreleased] (rename section to 0.3.0, bump versions in Cargo.toml + dashboard/package.json first).
2. Next sprint candidates (PROPOSALS): F-01 + O-07 Telegram alerts (owner creates bot token, TELEGRAM_* in .env), U-10 Live first screen, B-01 order-path pack, T-02/T-03 against adverse share ~2.4x vs 0.10 goal.
3. Owner items: rotate PIN/password + drop MM_DEV_INSECURE; R-09 decision; Dependabot PRs #2-#4; disk ~15 GB/30 d recorder + ~6 GB order_events.

## Open questions
- v0.3.0 release after PR #5? Which next sprint?

## Traps
- Parallel agents share one git index: always `git commit -- <paths>`.
- rust_decimal max scale 28: round(x, 18) in SQL for computed numerics.
- Screenshots: bots up >= 5 min, page open >= 180 s; app shell scrolls internally (no full_page).
- order_path_fault_injection flaky under parallel load; Kaspersky os error 5 -> docker rust:1-bookworm CARGO_TARGET_DIR=/t.
- DB dumps in timescaledb container /tmp: pre-b05.dump, pre-r1.dump (~190 MB), delete when not needed.

## Verify
- `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`
- `curl -s localhost:8080/api/health` and `:8081` -> halted:false
- `gh pr checks 5`
