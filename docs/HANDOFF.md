# Handoff
status: consumed
date: 2026-12-07
from-chat-tokens: 185000

## Goal
Phase F2: manual PAPER trading terminal v1 (`/terminal`), side session of coordinator local_ba861a1b. Build F2 tasks in dependency order from docs/plan.md `## Phase F2`; owner approves scope along the way.

## State
- Done: F2-00..F2-04 and F2-05 (linked candle chart: `GET /api/tm/klines`, components/terminal/Chart.tsx, fill markers, entry/order lines; status line follows tm_exec). Browser-verified on :3300.
- Running: compose stack; `platform` records the F1 24 h acceptance run (until ~2026-12-08 02:00 UTC); `terminal` and `dashboard` rebuilt at F2-05 and healthy.
- Branch/commit: develop @ ac23941 (this note committed after).

## Decisions
- Klines are fetched by the terminal service (bot_core platform::terminal::klines, injected as `TmApiDeps.klines`), not by the browser: one origin, JWT-gated.
- Live bar is built client-side from `tm_trades` (liq prints skipped); history 500 bars.
- Paper rows from browser checks stay in tm_* (owner account, small fees only).

## Next
1. F2-V01 slice A QA (plan.md): paper session on BTCUSDT via browser + API: limit/market/stop/cancel/reverse/close by hotkeys; fills vs tape plausibility (SQL: no fill without a print at/through the price); fees = retail tier (5 bps taker); loss lock (unit tests + note: live lock needs a test account, e.g. a scratch terminal run with a tiny deposit); restart restore: rest far limits, `docker compose restart terminal` (terminal ONLY), confirm same client ids, no duplicates. Write docs/QA.md `## F2` section with screenshots in docs/screenshots/.
2. Report to coordinator: commits first + Russian summary.
3. Then slice B from F2-06 (deep book) if the owner wants to continue.

## Open questions
- none.

## Traps
- Do NOT rebuild/restart/stop `platform` or `timescaledb` until F1-V01 is ticked in docs/plan.md. Another session runs F1-V01/F1-08 in this folder from ~02:00 UTC Dec 8: `git add <paths>` only, re-read plan/STATE before editing.
- Paper only: never `execution.mode: live`, never exchange keys, never live order calls. Never open GridBot config.yaml, `Полезное/` credential files or ФЕРМА.xlsx.
- Cargo runs in docker: `MSYS_NO_PATHCONV=1 docker run --rm -v "$(pwd):/src" -v mm-cargo-reg:/usr/local/cargo/registry -v mm-target:/src/target -w /src -e SQLX_OFFLINE=true rust:1-bookworm bash -c 'rustup component add clippy && cargo clippy --workspace --all-targets -- -D warnings'` (pedantic deny incl. too_many_lines: bin/terminal.rs run() is at the 100-line limit).
- The red "TRADING HALTED daily_loss_pct" banner on the dashboard belongs to the MM bot, not the terminal.
- Dashboard tsconfig target is old: spreading Map iterators fails tsc, use Array.from.
- serializers.rs <-> dashboard/types/index.ts Tm* DTOs must stay in sync.

## Verify
- `git log --oneline -3` shows ac23941 F2-05 on top of 939dbff
- `docker compose ps` -> terminal, dashboard, platform healthy
- `curl -s localhost:8086/api/health` -> paper_only true
