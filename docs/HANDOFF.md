# Handoff
status: consumed
date: 2026-11-22
from-chat-tokens: 300000

## Goal
Bring the MM bot (Rust paper market maker + Next.js terminal) through the coding-brain workflow to "paper-ready": finish the hardening sprint, then router finance/trading-live steps 6-9 (review, qa, docs, release-prep) and repo-polish. Paper only, never live.

## State
- Done: hardening sprint H-B0..H-B10 + H-F1..H-F6; bots trade two-sided on paper (fills flow, positions ~+0.2 both pairs, no spurious kills). The last three fixes (H-B7b, H-B9, H-B10) were done OUTSIDE the workflow (no debug router, step-brief, reviewer or user yes on the capital default) - that is why H-R1 and H-U1 exist.
- Running: full Docker stack, both bots Up on paper, dashboard http://localhost:3300 (admin / PIN 000000).
- Branch/commit: develop, tree clean; origin has develop @ 136f4f0 (user yes), later docs commits local. coding-brain repo: known-traps commit d0ffd06 local, not pushed.

## Decisions
- The rest of the work goes strictly through the workflow: `/dev-team` with router finance/trading-live, tasks from docs/plan.md "Workflow close-out", step-brief before each task, the owner agent and model named in the task block.
- Skew implemented per SPEC 5.4 (H-B10); 8.2 text is wrong but user-owned - H-U1 asks.
- `risk.capital_usd` 10000 is only a PROPOSAL until the user signs the limits table (H-U1).

## Next
1. Run `/dev-team` (it resumes from docs/STATE.md), then `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --task H-U1` and ask the user the H-U1 questions in one message (limits table per pair incl. the BTC-units problem, SPEC 8.2 vs 5.4, yes for the kill/restart test).
2. While waiting: H-V2 (qa-tester) then H-B8 (backend-dev → frontend-dev), each with its step-brief, check, plan tick, STATE line, local commit.
3. H-R1 adversarial review (agent reviewer, opus) of the order path and risk layer → docs/REVIEW.md; fails become new H-tasks; then H-V1 remainder → H-Q1 → H-D1 → H-P1 → H-G1 in plan order.

## Open questions
- H-U1: limits table per pair (BTC bot shares config/config.yaml: max position 2.0 BTC ≈ $120k and 0.65 BTC base quote vs $10k capital).
- H-U1: correct SPEC 8.2 skew text? yes for kill/restart test on running bots?
- Every further push / PR / merge / release needs its own user yes.

## Traps
- Do not work straight from this Next list without `/dev-team` + step-brief: that is exactly the trap this chat fell into (now in known-traps.md, Process).
- Paper fill model has no queue position: a bid at the touch fills on every sell print; do not read paper PnL as proof.
- Docker VM clock ~8 s behind exchange timestamps; stale check uses exchange ts (H-R1 checks G8).
- PowerShell `git commit -F -` with a here-string does not pipe; write the message to a scratch file.
- Built-in browser pane is hidden and crops screenshots: use a headless Chrome CDP script (login via POST /api/login, seed localStorage mm_bot_jwt / mm_bot_pair).
- Auto-mode blocks acting on running bots (kill API) without an explicit user yes.

## Verify
- `cargo test --workspace` (202 pass) and `cargo clippy --workspace --all-targets -- -D warnings`
- `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --task H-R1` prints a brief with no MISSING ids
- `docker compose ps` shows bot and bot-btc Up
