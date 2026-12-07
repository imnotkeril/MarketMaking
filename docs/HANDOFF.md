# Handoff
status: consumed
date: 2026-12-07
from-chat-tokens: 210000

## Goal
Phase F2: manual PAPER trading terminal (`/terminal`), side session of coordinator local_ba861a1b. Owner approved the full F2 scope (docs/plan.md `## Phase F2`) and wants autonomous progress; report in Russian.

## State
- Done on develop: F2-00..F2-11 + F2-V01. Slice B (order flow) is complete: deep book (F2-06), densities/icebergs + session VAP (F2-07, fd7529a), indicators + /api/tm/footprint,/profile (F2-08, 3ee9f60), footprint UI with CVD/OI/profile (F2-09, 2714cc5), tape filters (F2-10, 3773718), cluster search (F2-11, d628953).
- Next unchecked: F2-12 (linked charts + saved layouts, server-side `tm_layouts`, `tm_symbol_settings`), F2-13 (position calculator + chart tool, `dashboard/lib/positionMath.ts` with tests), F2-14 (lock screen + day stats), F2-15 (journal, `tm_journal`, `/terminal/journal`), F2-V02 (phase exit QA + reviewer + security-reviewer on the order path / trade token).
- Running: compose stack; `platform` records the F1 24 h acceptance run until ~2026-12-08 02:00 UTC; `terminal` + `dashboard` rebuilt at d628953.

## Decisions
- Indicators live in `bot_core::platform::indicators` (Decimal, deterministic): footprint/cvd/profile/density/iceberg/cluster_search. Terminal glue in `terminal/flow.rs`: `PrintRing` (live prints + OI per watched symbol, 6 h) joined with recorded `pf_trades` / `pf_oi`; API fns injected into `TmApiDeps` (`footprint`, `profile`, `clusters`) like `klines`. `bin/terminal.rs` builds deps in `api_deps()`.
- Book task (`terminal/book.rs`) now gets a `DepthHandle { shared: BookShared {step, flow: FlowCfg}, prints, tasks }`; it publishes `tm_density` (2 Hz) and `tm_iceberg`. Watch body carries `density: {mode, big, huge, ice_mult, ice_min}`; defaults median 20x/60x (live tail check: 5x was ~30 % of rows), iceberg min 0 = big threshold.
- Tape aggregation/filter/speed are client-side pure fns in `dashboard/lib/tape.ts`, tested by `node dashboard/lib/tape.test.mjs` (Node strips TS types; no JS test runner in the dashboard). No `terminal/tape.rs`. Use the same pattern for `positionMath.ts` tests (F2-13).
- Density thresholds, tape filters, footprint options are in localStorage for now; F2-12 is meant to move per-symbol settings server-side (`tm_symbol_settings`).
- Right column of /terminal has tabs chart | footprint; footprint view shows ClusterSearch under it. F2-12 replaces this with the grid workspace.

## Next
1. Run `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --task F2-12` (then F2-13, F2-14, F2-15, F2-V02), build each, check, tick plan, STATE line, local commit (`git add <paths>` only).
2. F2-12 needs a migration for `tm_layouts` / `tm_symbol_settings` (plan says "migration 022 tables": add a NEW migration file instead of editing 022 if 022 is already applied; check `_sqlx_migrations`), layout routes in `crates/dashboard_api/src/terminal.rs` via injected store fns or `TmCommand`s.
3. Report to coordinator (local_ba861a1b) after each: commit first + Russian summary. Past ~250k tokens write a new handoff and stop.

## Open questions
- none.

## Traps
- Do NOT rebuild/restart/stop `platform` or `timescaledb` until F1-V01 is ticked in docs/plan.md (another session runs F1-V01/F1-08 here from ~02:00 UTC Dec 8; re-read plan/STATE before editing them).
- Paper only: never `execution.mode: live`, never exchange keys, never live order calls. Never open GridBot config.yaml, `Полезное/` credential files or ФЕРМА.xlsx.
- Cargo runs in docker: `MSYS_NO_PATHCONV=1 docker run --rm -v "$(pwd):/src" -v mm-cargo-reg:/usr/local/cargo/registry -v mm-target:/src/target -w /src -e SQLX_OFFLINE=true rust:1-bookworm bash -c 'rustup component add clippy && cargo clippy --workspace --all-targets -- -D warnings'` (pedantic deny: too_many_lines/arguments(7), sort_by_key, is_multiple_of, Duration::from_mins, doc backticks).
- Bash `grep` goes through an rtk wrapper and can hang on big trees (one call hung > 2 min): use the Grep tool or targeted files.
- Dev login for smoke: `POST localhost:8080/api/login {"password":"admin"}` -> JWT (1 h); the dashboard redirects to /login when it expires (dev password admin). WS probe script pattern: Node 24 global WebSocket + `@msgpack/msgpack` via createRequire on dashboard/package.json, Host header `localhost:8086`.
- Browser pane is narrow: resize_window 1700x1000 to see the terminal layout, reset to desktop after.
- serializers.rs <-> dashboard/types/index.ts Tm* DTOs must stay in sync. Dashboard tsconfig target is old: Array.from / forEach for Map iterators.
- BTC prices in this environment are ~48k; pf_trades side is lowercase `buy`/`sell`, venue `binance_usdm`, recording only ~8 h deep so far (cluster search days=1 sees ~84 5m bars).

## Verify
- `git log --oneline -3` shows d628953 (F2-11) under this note's commit
- `docker compose ps` -> terminal, dashboard, platform healthy
- `curl -s localhost:8086/api/health` -> paper_only true
