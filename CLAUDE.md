# MM Bot — Market Making System

Rust market-making bot (paper trading by default) + Next.js trading-terminal dashboard. Spec (ТЗ): `MM_BOT_V2.md`.

- Router: finance/trading-live
- Secondary router: webapp/dashboard (the terminal UI)
- Modules: notifications, error-monitoring
- Stack: Rust 1.96 workspace (`shared_core`, `bot_core`, `dashboard_api`: tokio, axum, sqlx, rust_decimal), TimescaleDB, Redis, Next.js 14 App Router + zustand + lightweight-charts + recharts + d3, msgpack WS, Docker Compose
- Services: Binance / Coinbase / Kraken public market-data WS (no keys needed for paper)
- Spec: `docs/SPEC.md` · Architecture: `docs/ARCHITECTURE.md` · Plan: `docs/plan.md` · Progress: `docs/STATE.md` · Reference look: `docs/reference/*.jpg`

## Commands
- Full stack: `docker compose up -d --build` → dashboard `http://localhost:${MM_DASHBOARD_PORT:-3300}` (password `admin`, PIN `000000`, dev only)
- Rust: `cargo build --workspace`, `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` (pedantic is deny)
- Dashboard: `cd dashboard && npx tsc --noEmit && npx next lint && npm run build`
- Rebuild one service: `docker compose up -d --build --no-deps dashboard`

## Working rules
- Progress lives in `docs/STATE.md`. On session start, resume from its last unchecked step.
- Before each process step / plan task: `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --step <step>` / `--task <id>`.
- After each task: run its check → tick in `docs/plan.md` → one line in `docs/STATE.md` → local commit.
- **Paper only.** Never enable `execution.mode: live`, never add exchange keys, never run live venue calls. Live needs the user's explicit yes (trading-live gates G0–G11).
- WS message contract `crates/dashboard_api/src/serializers.rs` ↔ `dashboard/types/index.ts` must stay in sync.
