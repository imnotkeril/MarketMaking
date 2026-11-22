# Handoff
status: active
date: 2026-11-22
from-chat-tokens: 245000

## Goal
Bring the MM bot (Rust paper market maker + Next.js terminal) to "paper-ready" through the coding-brain workflow (router finance/trading-live): fix review findings, then qa, docs, release-prep, repo-polish. Paper only, never live.

## State
- Done this chat: P2 H-B17 H-B18 H-B19 (+ fix 1c7da34), H-U1, H-V2, H-B8, H-B12, H-B11 (limits as % of capital), BTC 2026-11-22 fills archived to fills_archive (user OK), H-V1, H-R1 review (docs/REVIEW.md: P1 6 / P2 9 / P3 4), P1 fixes H-B13 H-B14 H-B15 H-B16.
- Running (14:55 UTC): full Docker stack; bot (ETH) and bot-btc both Running, halted:false; dashboard http://localhost:3300 (admin / PIN 000000).
- Branch/commit: develop, tree clean after this note's commit; origin still @ 136f4f0 (no push).

## Decisions
- P2 tasks H-B17..H-B19 (reconciliation/restore across days, client order ids + order log, clock offset + UTC day rollover) wait for the user's yes (dev-team rule: P2/P3 are the user's call). Recommend doing them: they are G3/G5/G8/G10 gates.
- Kill now persists per symbol in table kill_state; clear only via PIN-gated POST /api/control/clear-kill (UI button = H-F8).
- Review step still lacks security-reviewer and design-reviewer runs (process/review.md wants all three) - run after fixes, merge into docs/REVIEW.md.

## Next
1. Run `/dev-team`; append the H-B17..H-B19 pitfalls from docs/STATE.md notes to E:/Main/Dev/coding-brain/known-traps.md (snapshot trades, evict_before double window, Timescale unique index, Kaspersky lock), then step-brief H-F8 and dispatch frontend-dev.
2. Dispatch in order with step-brief each: H-F8 (frontend-dev) and H-F7 (frontend-dev/backend-dev) - same dashboard files, sequential; then H-B17..H-B19 if yes.
3. Re-run review: reviewer (opus) re-check R-01..R-06 closed + security-reviewer + design-reviewer in parallel → update docs/REVIEW.md; then H-Q1 → H-D1 → H-P1 → H-G1.

## Open questions
- Every push / PR / merge needs its own yes.

## Traps
- Paper quoting still sends a few post-only crossing orders (rejected by H-B15 guard on kraken) - reviewer to look at why the engine sends them.
- Reconcile compares open orders only (no venue position query); restore reads all fills ever for the symbol.
- Kaspersky Free may lock fresh target/debug/deps/bot_core-*.exe ("Permission denied (os error 5)"); fallback: tests in rust:1-bookworm container with CARGO_TARGET_DIR=/t, MSYS_NO_PATHCONV=1.
- rtk wrapper mangles `grep -c` / piped grep output: save logs to a file, count with awk; python heredocs and `perl -0pi` mangled Rust edits - use the Edit tool.
- Subagents running in parallel must not both edit docs/STATE.md / plan.md: orchestrator does bookkeeping when running agents in parallel.
- H-B15/H-B16 agents wrote tests together with code (no red run) - reviewer should check test strength.
- If the DB is unreachable at bot start, the bot starts HALTED (fail closed, H-B16).

## Verify
- `cargo test --workspace` (bot_core 251 / dashboard_api 29 / shared_core 36) and `cargo clippy --workspace --all-targets -- -D warnings`
- `curl -s localhost:8080/api/health` and `:8081` show halted:false
- `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --task H-F8` prints a brief with no MISSING
