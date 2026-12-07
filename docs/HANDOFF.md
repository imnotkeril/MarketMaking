# Handoff
status: consumed
date: 2026-12-07
from-chat-tokens: 340000

## Goal
Phase F2: manual PAPER trading terminal v1 (`/terminal`), side session of coordinator local_ba861a1b. Build F2 tasks in dependency order from docs/plan.md `## Phase F2`; owner approves scope along the way.

## State
- Done: F2-00 plan, F2-01 paper Execution engine, F2-02 account/risk/store, F2-03 `terminal` service :8086 (REST+msgpack WS), F2-04 `/terminal` page (ladder, tape, account, orders, hotkeys), browser-verified on :3300.
- Running: compose stack; `platform` is recording the F1 24 h acceptance run (until ~2026-12-08 02:00 UTC); `terminal` and `dashboard` containers healthy.
- Branch/commit: develop @ 76d0a96, tree clean (this note committed after).

## Decisions
- Terminal is its own service/container (`terminal`, 127.0.0.1:8086) so trading changes never restart the recorder.
- Browser talks to :8086 directly (`NEXT_PUBLIC_TM_API_URL`, default http://localhost:8086); JWT from dashboard login + trade token (PIN, 4 h, sessionStorage).
- Paper rows from the F2-04 browser check were left in tm_* (owner account, day P&L -0.08 USDT).

## Next
1. F2-05: add klines endpoint on the terminal service (dashboard_api/src/terminal.rs, Binance USD-M public REST) + lightweight-charts candle panel next to the ladder in dashboard/app/terminal/page.tsx, linked to the selected symbol; own fills/orders as markers. Run cargo test/clippy in docker + dashboard tsc/lint/build, rebuild `terminal` and `dashboard` only.
2. Small fix: control-strip message stays "BUY ... market: pending" after the ack; update it on tm_exec (dashboard/lib/tmApi.ts).
3. F2-V01 QA of slice A (paper flows, risk lock, restart restore), then report to coordinator with commits first + Russian summary.

## Open questions
- none (owner approves along the way; scope summary already posted).

## Traps
- Do NOT rebuild/restart/stop `platform` or `timescaledb` until F1-V01 is ticked in docs/plan.md. Another session runs F1-V01/F1-08 in this folder from ~02:00 UTC Dec 8: `git add <paths>` only, re-read plan/STATE before editing.
- Paper only: never `execution.mode: live`, never exchange keys, never live order calls. Never open GridBot config.yaml, `Полезное/` credential files or ФЕРМА.xlsx.
- Cargo runs in docker: `MSYS_NO_PATHCONV=1 docker run --rm -v "$(pwd):/src" -v mm-cargo-reg:/usr/local/cargo/registry -v mm-target:/src/target -w /src -e SQLX_OFFLINE=true rust:1-bookworm bash -c 'rustup component add clippy && cargo clippy --workspace --all-targets -- -D warnings'` (pedantic deny: doc_markdown, too_many_arguments, map_unwrap_or).
- Dashboard tsconfig target is old: spreading Map iterators fails tsc, use Array.from.
- serializers.rs <-> dashboard/types/index.ts Tm* DTOs must stay in sync.

## Verify
- `git log --oneline -6` shows 76d0a96 F2-04 on top of cc9d3c8/ac986f2/a7e26c5/97b466f
- `docker compose ps` -> terminal, dashboard, platform healthy
- `cd dashboard && npx tsc --noEmit && npx next lint`
