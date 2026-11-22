# Handoff
status: consumed
date: 2026-11-22
from-chat-tokens: 160000

## Goal
Bring the MM bot (Rust paper market maker + Next.js terminal) to "paper-ready" through the coding-brain workflow: finish hardening (H-B11), then router finance/trading-live steps 6-9 (review, qa, docs, release-prep) and repo-polish. Paper only, never live.

## State
- Done this chat: H-U1 (user decisions, MM_BOT_V2.md 8.2 skew text fixed), H-V2 partial (ETH pass, BTC was halted), H-B8 drawdown in WS + tile (4973ddb), H-B12 halt state shown on dashboard (f117998).
- Running: full Docker stack; bot (ETH) trading; bot-btc HALTED by daily-loss kill (old $200 limit, loss ~$958 from restored fills) - expected until H-B11; dashboard http://localhost:3300 (admin / PIN 000000).
- Branch/commit: develop, tree clean after this note's commit; origin still @ 136f4f0 (no push since).

## Decisions
- Limits: user picked "Умеренные" - all as % of capital $10k per pair (quote 5%, max position 50%, daily loss 3%, drawdown 20%), converted to base units by live mid; pairs stay BTC+ETH. Spec in plan.md task H-B11.
- Skew: code per 5.4 is correct; user said "делай как правильно" so MM_BOT_V2.md 8.2 was corrected.
- Kill/restart test on paper bots: user said yes.
- H-B12 accepted despite the agent not opening the brief's skill files (logged in STATE); H-R1 must review H-B12 too.

## Next
1. Run `/dev-team`, then `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --task H-B11` and dispatch backend-dev (sonnet) with the brief; rebuild bot + bot-btc + dashboard; BTC must trade without a kill for 3 min.
2. Re-run H-V2 for BTC (qa-tester), then H-V1 remainder kill/restart (yes given), recording whether kill persists across restart (it does not: G2).
3. H-R1 adversarial review (reviewer, opus) of order path + risk layer incl. H-B8/H-B12 code → docs/REVIEW.md; then H-Q1 → H-D1 → H-P1 → H-G1.

## Open questions
- none for now; every push / PR / merge needs its own user yes.

## Traps
- Kaspersky Free flags fresh `target/debug/deps/bot_core-*.exe` (VHO:Trojan.Win64.Convagent.gen, heuristic) and locks it: host `cargo test` gives "Permission denied (os error 5)". User was advised to exclude `target/`; fallback: run tests in a `rust:1-bookworm` container with `CARGO_TARGET_DIR=/t`, `MSYS_NO_PATHCONV=1`.
- After restart a bot restores today's fills, so a daily-loss breach re-kills it within ~0.5 s; manual kills are not persisted.
- Pause state is still browser-local (only halt comes from the bot).
- Built-in browser pane is hidden: use scratchpad Playwright scripts (shot.py / hb8.py pattern), login admin / PIN 000000.
- PowerShell `git commit -F -` does not pipe; write the message to a file.

## Verify
- `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` (or the container fallback)
- `docker compose ps` shows bot and bot-btc Up; `curl -s localhost:3300` returns 200
- `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --task H-B11` prints a brief with no MISSING
