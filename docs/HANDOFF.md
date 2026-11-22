# Handoff
status: active
date: 2026-11-23
from-chat-tokens: 325000

## Goal
Bring the MM bot (Rust paper market maker + Next.js terminal) to "paper-ready" through the coding-brain workflow (router finance/trading-live). Review step is DONE (P0 = P1 = 0). Remaining: qa, docs, release-prep, repo-polish. Paper only, never live.

## State
- Done: hardening H-B0..H-B22, H-F1..H-F9, H-S1, H-S2, H-U1, H-V1, H-V2; review round 1 + round 2 (3 reviewers) + verification (docs/REVIEW.md, docs/review/*.md).
- Running: full Docker stack, ports on 127.0.0.1 only; bot (ETH) and bot-btc halted:false; dashboard http://localhost:3300 (admin / PIN 000000; infra passwords + new JWT_SECRET in local .env, MM_DEV_INSECURE=1).
- In flight when this note was written: H-Q1 qa-tester agent (writes docs/QA.md); check `git log` for its commit before redoing it.
- Branch/commit: develop; origin still @ 136f4f0 (no push since).

## Decisions
- P2/P3 backlog (R-09, R-24..R-41, S-03..S-10, D-03..D-13) waits for the user; not required for paper-ready.
- User keeps admin / PIN 000000 for now; R-37 = user rotates them, then removes MM_DEV_INSECURE from .env.
- Release step (live rollout) is NOT reached: project ends "paper-ready"; push/PR/merge need the user's explicit yes.

## Next
1. Run `/dev-team`; if H-Q1 is not committed, `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --task H-Q1` and dispatch qa-tester (sonnet) with it.
2. H-D1 docs (tech-writer): README, docs/ARCHITECTURE.md/SPEC.md key names updated (old *_eth keys), credentials section (JWT/PIN/hash), runbook for kill/clear-kill.
3. H-P1 release-prep (devops) → H-G1 repo-polish (local only), then state-audit.mjs + build summary to coding-brain knowledge/output; ask the user about push and the P2 backlog.

## Open questions
- User: rotate PIN/password (R-37)? which P2s to do? push develop to origin?

## Traps
- Kaspersky may lock fresh bot_core test exes (os error 5): Docker fallback rust:1-bookworm, CARGO_TARGET_DIR=/t, MSYS_NO_PATHCONV=1.
- rtk mangles grep -c on pipes; use Edit tool for Rust edits.
- Parallel agents must not both edit STATE/plan: orchestrator does bookkeeping.
- .env values cannot be read by agents (auto-mode classifier): edit write-only, verify via `docker compose config`.
- First day after H-B21 deploy counts daily loss from the deploy time, not midnight.

## Verify
- `cargo test --workspace` (281 / 39 / 36) and `cargo clippy --workspace --all-targets -- -D warnings`
- `docker compose ps` shows 127.0.0.1 ports; `curl -s localhost:8080/api/health` halted:false
- `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --task H-D1` prints a brief with no MISSING
