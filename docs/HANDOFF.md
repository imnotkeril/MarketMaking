# Handoff
status: consumed
date: 2026-11-23
from-chat-tokens: 175000

## Goal
Finish sprint S2 (docs/plan.md "Sprint S2") for the MM bot, paper only. Owner (this chat) asked: after all tasks run code tests + a browser click-through QA of the dashboard, then continue per spec, then commit, push develop, open PR develop -> main (push + PR approved by the owner in chat). Merge + tag still need a fresh yes. Use the coding-brain workflow (step-brief before each task).

## State
- Done: S2-O00 (f070825, router drops cmds received after kill), S2-O07 (689d1e9 healthchecks + watchdog), S2-U10 (4a6fc00 Live Trading/Debug presets), S2-B01 (507ab77 order caps, reject feedback, touch margin, reconcile-mismatch halt), S2-T03 research half (8d1f4d1, 7ac7cca, 0493829 research/s2_microprice/REPORT.md).
- Running: docker stack up. ETH bot (8080) HALTED by clock-drift kill at 13:05Z (see Next 1); BTC bot halted:false.
- Branch/commit: develop @ 507ab77, nothing pushed this sprint (CI on develop not yet seen green).

## Decisions
- T-03: keep `quoting.fair_value: mid` default; add `microprice` option; `ofi_alpha_bps` fitted 0.10 (default 0 until A/B), clip ofi_norm ±3, hard cap |shift| 0.5 bps, warm-up 30 s. Exact formulas in REPORT.md "Definitions".
- Baseline before strategy work: adverse_share ETH 24h = 220 % (dashboard tile), S1 note 2.4x ETH / 2.6x BTC.
- B01 reject rate 15 min: before 0.89 % -> after 0.15 % combined.

## Next
1. Fix clock-drift false kill: one venue (Coinbase) briefly reported offset ~3.3e6 ms (stale exchange ts, likely snapshot/heartbeat time after reconnect) while Binance was -860 ms; the ETH bot tripped at 1692665 ms. Make the estimator robust (ignore per-venue outliers / use the median of venues / ignore non-live message types), TDD in bot_core monitors, then clear-kill the ETH bot (dev creds in CLAUDE.md) and confirm both halted:false.
2. S2-T03 engine part (backend-dev agent): fair_value mid|microprice + OFI shift per REPORT.md, config keys, unit tests, then paper A/B >= 4 h; record adverse_share + markout_5s in STATE. Then S2-T02 toxicity spread (same flow).
3. QA (owner request): cargo test/clippy, dashboard tsc/lint/build, browser click-through of every page (Live Trading/Debug, Analytics, Microstructure, P&L, Replay, Health, Audit, Config, pause/resume, kill tile) with the built-in browser; fix the quote-age bug (Live Quotes shows 50-72 s ages for POSTED quotes). Then S2-R review (opus), push develop, PR develop -> main, report in Russian with adverse_share before/after.

## Open questions
- none. Owner items unchanged: Telegram token, rotate PIN/password + drop MM_DEV_INSECURE, Dependabot PRs #2-#4.

## Traps
- `git push` was blocked by the auto-mode classifier earlier; owner has now approved push + PR in chat - if blocked again, ask the owner to allow it.
- Subagents cannot Write report files sometimes; save their text yourself.
- Reconcile mismatch counter must be keyed by disagreement kind too (venue-only vs router-only).
- Parallel agents share one git index: `git commit -- <paths>`; new files need `git add` first.
- Kaspersky os error 5: run cargo in docker rust:1-bookworm with volumes mm-cargo-reg + mm-t, CARGO_TARGET_DIR=/t, SQLX_OFFLINE=true.

## Verify
- `docker compose ps` (bot, bot-btc, dashboard healthy; watchdog up)
- `curl -s localhost:8080/api/health` and `curl -s localhost:8081/api/health`
- `git log --oneline -8`
