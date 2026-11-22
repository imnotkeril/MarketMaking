# Handoff
status: consumed
date: 2026-11-23
from-chat-tokens: 357000

## Goal
Finish the MM bot (Rust paper market maker + Next.js terminal) as "paper-ready v0.2.0" via the coding-brain workflow (router finance/trading-live), then write design + feature proposals for the user (docs/PROPOSALS.md). Paper only, never live; no push without the user's yes. The user is asleep and asked to continue to completion.

## State
- Done: hardening H-B0..H-B24, H-F1..H-F9, H-S1, H-S2; review r1 + r2 + verification (P0=P1=0); QA H-Q1 (paper-ready CONDITIONAL, 377 tests) + audit dispositioned; docs H-D1; release-prep H-P1 v0.2.0 (837dfc2).
- H-G1 repo-polish done locally (7c4f44d): repo-audit 36 pass / 8 warn / 4 FAIL, all 4 FAIL need the user (LICENSE, GitHub topics, delete-branch-on-merge, social preview). Fix README test badge 364 -> 377; new .github/workflows/ci.yml never ran (may need a DB for cargo test).
- Release-prep audit done: docs/audit/release-prep-audit.md, verdict FIX (shadow), Disposition table empty.
- Running: Docker stack on 127.0.0.1, bot + bot-btc halted:false, dashboard :3300.
- Uncommitted: crates/dashboard_api/src/lib.rs whitespace-only cargo-fmt diff - LEFT FOR THE USER (agent revert refused by auto-mode classifier; do not work around).

## Decisions
- Release-prep audit dispositions to apply: A-01 run cargo audit via Docker (rust image + cargo install cargo-audit inside the container) and record; A-02 exercise a restore: pg_dump the DB and restore into a throwaway database/container, never touch the live volume; A-03 Lighthouse on localhost:3300 (or n/a with reason) in RELEASE.md; A-04 = user item (lib.rs); A-05 fix CHANGELOG (CONDITIONAL, 377 tests, archive tables now in migration 012).
- P2/P3 backlog (H-B23, R-09, R-24..R-41, S-03..S-10, D-03..D-13, release gaps G-1..G-9) = user decides.

## Next
1. `/dev-team`; fill docs/audit/release-prep-audit.md Disposition, dispatch devops (sonnet) for A-01/A-02/A-03/A-05 into docs/RELEASE.md + CHANGELOG.md, commit.
2. Write docs/PROPOSALS.md (user asked: design improvements + features/functionality, prioritised, effort estimates, no code) from docs/review/design-r2.md, REVIEW backlog, RELEASE gaps, screenshots; can use design-reviewer + an analyst agent for ideas.
3. Finish: `node E:/Main/Dev/coding-brain/scripts/state-audit.mjs --project .` fix problems; build summary to E:/Main/Dev/coding-brain/knowledge/output/2026-11-23-marketmaking-build.md; final Russian report to the user listing their yes-items (lib.rs revert, PIN/password rotation + drop MM_DEV_INSECURE, tag v0.2.0, push develop, P2 backlog, 14-day paper clock, risk limits signature).

## Open questions
- All user items listed in Next 3.

## Traps
- Kaspersky may lock fresh bot_core test exes (os error 5): Docker fallback rust:1-bookworm (now rustc 1.100 - new clippy lints there; host rustc 1.96 is the reference).
- Do not run `cargo fmt --all`: repo is not fmt-clean, it rewrites ~55 files.
- rtk mangles grep -c on pipes; agents cannot read .env (classifier); parallel agents must not both edit STATE/plan.

## Verify
- `cargo test --workspace` (288+8+39+6+36 = 377) and `cargo clippy --workspace --all-targets -- -D warnings`
- `curl -s localhost:8080/api/health` and `:8081` halted:false
- `node E:/Main/Dev/coding-brain/scripts/repo-audit.mjs --project .`
