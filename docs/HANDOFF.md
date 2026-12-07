# Handoff
status: consumed
date: 2026-12-07
from-chat-tokens: 200000

## Goal
Phase F2: manual PAPER trading terminal (`/terminal`), side session of coordinator local_ba861a1b. Slice A done and accepted; slice B in progress (docs/plan.md `## Phase F2`, `### Slice B`). Owner approves scope along the way.

## State
- Done: F2-00..F2-05, F2-V01, F2-06 (deep local book: `connectors/binance_depth.rs` + `terminal/book.rs`, `tm_depth` frames, ladder uses them).
- Started, NOT wired, NOT committed: `crates/bot_core/src/platform/indicators/mod.rs` (F2-08 base: `Print`, `trait Indicator`, `bucket`, `value_area` + 2 tests). `platform/mod.rs` has no `pub mod indicators;` yet, so it does not compile in.
- Running: compose stack; `platform` records the F1 24 h acceptance run (until ~2026-12-08 02:00 UTC); `terminal` + `dashboard` rebuilt for F2-06.
- Branch/commit: develop, F2-06 commit, this note committed after.

## Decisions
- Deep book is display-only: paper fills still use the depth20 `tm_book` stream. Book task publishes straight to the WS broadcast (not through the engine loop); engine only spawns/aborts it on watch/idle drop.
- Ladder steps are now 1/5/10/50 (server aggregates; `POST /api/tm/watch {symbol, step}`); UI falls back to top-20 `tm_book` when `tm_depth` is unsynced or at another step.
- Binance REST depth snapshot can be OLDER than the WS stream (seen live): sync reports `Gap` and refetches; live test refetches too.
- F2-08 design (planned): `indicators/{footprint,cvd,profile}.rs` on `Print` (Decimal); footprint bars time/tick/range, cells bid x ask at a price step, diagonal imbalance (ask(p) vs bid(p-step), ratio 1.5, min diff, stacked >= 3), POC + VA 70 % via `value_area`; CVD from bars with optional UTC-day reset; profile over a range. Backfill from `pf_trades` (venue `binance_usdm`, side lowercase `buy`/`sell`, ~175k BTC rows/h -> cap the window, ~2 h default) + engine live ring of prints (new `TmCommand::Prints`), joined at the first live ts. API via an injected fn in `TmApiDeps` like `klines`; bin/terminal.rs run() is at the 100-line clippy limit: move deps construction into a helper.

## Next
1. Run `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --task F2-08`, wire `pub mod indicators;`, build F2-08 per the design above (known-answer tests: POC, VA bounds, imbalance + stacked flags, CVD sign), API `/api/tm/footprint`, `/api/tm/profile`, DTOs synced serializers.rs <-> types/index.ts.
2. Then F2-07 (densities/icebergs on top of `terminal/book.rs` rows), F2-09 footprint UI, F2-10 tape filters.
3. Report each to coordinator: commit first + Russian summary. Past ~250k tokens write a new handoff and stop.

## Open questions
- none.

## Traps
- Do NOT rebuild/restart/stop `platform` or `timescaledb` until F1-V01 is ticked in docs/plan.md. Another session runs F1-V01/F1-08 in this folder from ~02:00 UTC Dec 8: `git add <paths>` only, re-read plan/STATE before editing.
- Paper only: never `execution.mode: live`, never exchange keys, never live order calls. Never open GridBot config.yaml, `Полезное/` credential files or ФЕРМА.xlsx.
- Cargo runs in docker: `MSYS_NO_PATHCONV=1 docker run --rm -v "$(pwd):/src" -v mm-cargo-reg:/usr/local/cargo/registry -v mm-target:/src/target -w /src -e SQLX_OFFLINE=true rust:1-bookworm bash -c 'rustup component add clippy && cargo clippy --workspace --all-targets -- -D warnings'` (pedantic deny incl. too_many_lines, type_complexity, Duration::from_secs(60) -> from_mins).
- Live depth smoke: `cargo test -p bot_core --lib live_local_book_matches_rest_snapshot -- --ignored --nocapture` (passed 3/3: 199-200 of 200 levels identical).
- Bash `grep` goes through an rtk wrapper and can hang: use the Grep tool. The auto-mode classifier sometimes fails a Bash call: retry once, or use Edit/Write.
- Order status right after POST is `pending` (50 ms latency): poll `/api/tm/orders` before asserting.
- serializers.rs <-> dashboard/types/index.ts Tm* DTOs must stay in sync. Dashboard tsconfig target is old: use Array.from / forEach for Map iterators.
- The red "TRADING HALTED daily_loss_pct" banner belongs to the MM bot, not the terminal.

## Verify
- `git log --oneline -3` shows the F2-06 commit under this note's commit
- `docker compose ps` -> terminal, dashboard, platform healthy
- `curl -s localhost:8086/api/health` -> paper_only true
