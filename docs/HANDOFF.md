# Handoff
status: active
date: 2026-12-07
from-chat-tokens: 160000

## Goal
Phase F2: manual PAPER trading terminal (`/terminal`), side session of coordinator local_ba861a1b. Slice A done and accepted; continue slice B from F2-06 in dependency order (docs/plan.md `## Phase F2`). Owner approves scope along the way.

## State
- Done: F2-00..F2-05 and F2-V01 (slice A acceptance PASS, docs/QA.md `## F2`, screenshots docs/screenshots/terminal/f2v01-*.jpg).
- Running: compose stack; `platform` records the F1 24 h acceptance run (until ~2026-12-08 02:00 UTC); `terminal` restarted once in F2-V01 (healthy).
- Branch/commit: develop @ 125caea (this note committed after).

## Decisions
- F2-V01 was a condensed agent session; the owner's own 30-min hands-on session moves to F2-V02.
- Loss-lock live check uses a scratch terminal: `docker compose run --rm -d --no-deps --name tm-qa-lock -p 127.0.0.1:8096:8096 -e TM_CONFIG_PATH=config/<copy>.yaml terminal` with a config copy (account qa_lock, deposit 20, port 8096); delete its tm_* rows and the copy after.

## Next
1. Run `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --task F2-06` and build F2-06 (deep Binance USD-M book: REST snapshot + @depth@100ms diffs with U/u/pu continuity, resync + Gap, server-side aggregation steps, delta-encoded frames <= 20 Hz; fixture tests + live smoke local book == REST snapshot).
2. Then F2-08 (indicators, depends only on F2-03) or F2-07 (depends F2-06), F2-10; report each to coordinator: commit first + Russian summary.
3. Past ~250k tokens write a new handoff and stop.

## Open questions
- none.

## Traps
- Do NOT rebuild/restart/stop `platform` or `timescaledb` until F1-V01 is ticked in docs/plan.md. Another session runs F1-V01/F1-08 in this folder from ~02:00 UTC Dec 8: `git add <paths>` only, re-read plan/STATE before editing.
- Paper only: never `execution.mode: live`, never exchange keys, never live order calls. Never open GridBot config.yaml, `Полезное/` credential files or ФЕРМА.xlsx.
- Cargo runs in docker: `MSYS_NO_PATHCONV=1 docker run --rm -v "$(pwd):/src" -v mm-cargo-reg:/usr/local/cargo/registry -v mm-target:/src/target -w /src -e SQLX_OFFLINE=true rust:1-bookworm bash -c 'rustup component add clippy && cargo clippy --workspace --all-targets -- -D warnings'` (pedantic deny incl. too_many_lines: bin/terminal.rs run() is at the 100-line limit).
- Bash `grep` goes through an rtk wrapper and can hang: use the Grep tool.
- Order status right after POST is `pending` (50 ms latency): poll `/api/tm/orders` before asserting.
- serializers.rs <-> dashboard/types/index.ts Tm* DTOs must stay in sync. Dashboard tsconfig target is old: use Array.from for Map iterators.
- The red "TRADING HALTED daily_loss_pct" banner belongs to the MM bot, not the terminal.

## Verify
- `git log --oneline -3` shows 125caea F2-V01 under this note's commit
- `docker compose ps` -> terminal, dashboard, platform healthy
- `curl -s localhost:8086/api/health` -> paper_only true
