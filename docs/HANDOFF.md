# Handoff
status: active
date: 2026-11-23
from-chat-tokens: 153000

## Goal
MM bot (Rust paper market maker + Next.js terminal) is paper-ready v0.2.0. Pipeline done; next work is whatever the user picks from docs/PROPOSALS.md. Paper only, never live; no push/tag without the user's yes.

## State
- Done: full pipeline (build, review r1+r2, QA, docs, release-prep, repo-polish); release-prep audit dispositioned (03a83d7: cargo audit 21 vulns, restore drill passed, Lighthouse /login 88/96/75); docs/PROPOSALS.md (3f89d5f); build summary in coding-brain/knowledge/output/2026-11-23-marketmaking-build.md.
- Running: Docker stack on 127.0.0.1, bot :8080 + bot-btc :8081 halted:false, dashboard :3300.
- Branch/commit: v0.2.0 released (main a8871f2, tag + GitHub release, PR #1 merged); develop = working branch, tree clean. Repo private, MIT, default branch main. Dependabot PRs #2-#4 open, untouched.

## Decisions
- state-audit still flags missing brief/build, brief/qa, brief/docs lines from earlier chats - left as is (not faked retroactively).
- PROPOSALS top order: F-01 Telegram alerts, F-02 paper fill realism, B-01 order-path pack, U-01 empty states, U-02 mobile Live, O-01+O-05 pin toolchain + cargo update.

## Next
1. Ask the user which PROPOSALS block to start (default suggestion: O-05 `cargo update` for 21 RustSec advisories, then F-01 Telegram alerts); add chosen items as H-tasks in docs/plan.md.
2. Run `/dev-team` on the chosen tasks (step-brief per task, log `brief/<step>` in STATE immediately).
3. Remind the user of their yes-items: rotate PIN/password + drop MM_DEV_INSECURE, R-09 waiver or H-B23, 14-day paper clock, risk limits signature, Dependabot PRs #2-#4 (cargo group overlaps O-05).

## Open questions
- Which proposals to build, and the user yes-items listed in Next 3. Feature flow: branch from develop, PR into develop; release PR develop -> main (do not enable delete-branch-on-merge, it would delete develop).

## Traps
- Kaspersky may lock fresh test exes (os error 5): Docker fallback rust:1-bookworm (rustc 1.100, 2 extra clippy lints; host 1.96 is reference).
- Never run `cargo fmt --all` (rewrites ~55 files).
- Git Bash rewrites `/tmp/...` in docker args unless MSYS_NO_PATHCONV=1; PowerShell `>` corrupts pg_dump output.

## Verify
- `cargo test --workspace` (377) and `cargo clippy --workspace --all-targets -- -D warnings`
- `curl -s localhost:8080/api/health` and `:8081` -> halted:false
- `node E:/Main/Dev/coding-brain/scripts/state-audit.mjs --project .`
