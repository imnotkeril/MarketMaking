# Handoff
status: consumed
date: 2026-11-23
from-chat-tokens: 300000

## Goal
MM bot (Rust paper market maker + Next.js terminal). v0.3.0 released (sprint S1). NOW: execute sprint S2 exactly as written in docs/plan.md "Sprint S2". The scope is decided - do NOT ask the owner to pick a scope. Paper only, never live.

## State
- Done: v0.2.0 and v0.3.0 released; sprint S1 fully done (see docs/STATE.md tail).
- Running: NOTHING - at the end of the S1 chat `docker compose ps` was empty (stack down) and CI run 45125872347 on main (9033e37) failed. Both are task S2-O00.
- Branch/commit: develop = working branch, main 9033e37 (tag v0.3.0).

## Decisions
- S2 scope (decided by orchestrator, owner asked for a ready plan): S2-O00 baseline fix, S2-B01 order-path pack, S2-O07 watchdog, S2-T03 microprice, S2-T02 toxicity spread, S2-U10 Live first screen, S2-R review.
- Owner wants work done by agents without menus; commit locally after each task; push develop + PR to main at sprint end is pre-approved; merge + tag need a fresh yes.
- F-01 Telegram only after the owner puts TELEGRAM_BOT_TOKEN / TELEGRAM_CHAT_ID in .env.

## Next
1. `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --task S2-O00`, then do S2-O00: `docker compose up -d`, health check, `gh run view 45125872347 --log-failed`, fix on develop.
2. After S2-O00, run S2-B01, S2-O07 and S2-U10 in parallel via agents (disjoint owns), then S2-T03 -> S2-T02 -> S2-R; step-brief before each task, tick plan + STATE line + `git commit -- <paths>` after each.
3. Sprint end: push develop, PR develop -> main, report to the owner in Russian with adverse_share before (~2.4x) and after.

## Open questions
- none for scope. Owner items: Telegram token, rotate PIN/password + drop MM_DEV_INSECURE, Dependabot PRs #2-#4.

## Traps
- Parallel agents share one git index: always `git commit -- <paths>`.
- rust_decimal max scale 28: round(x, 18) in SQL for computed numerics.
- Screenshots: bots up >= 5 min, page open >= 180 s; app shell scrolls internally (no full_page).
- order_path_fault_injection flaky under parallel load; Kaspersky os error 5 -> docker rust:1-bookworm CARGO_TARGET_DIR=/t.
- Bash heredocs with apostrophes inside a multi-heredoc command can break; write long text via a file.

## Verify
- `docker compose ps` (expect all services up after S2-O00)
- `curl -s localhost:8080/api/health` and `:8081` -> halted:false
- `gh run list --branch main --limit 3`
