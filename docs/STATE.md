# STATE — MM Bot

Append-only progress log. One line per completed step: `- [x] <phase>/<task id> <what> — <check evidence>`. Next work = first item below "Next".
On a rate-limit cut or new session: read this file, then `docs/plan.md` (section "Hardening sprint"), continue with "Next".

## Log
- [x] pre-brain build (June 2026): Rust engine + paper venue + dashboard_api + Next.js dashboard, 8 pages (see `STATUS.md` history)
- [x] adopt (2026-11-20): coding-brain adoption — router finance/trading-live (+ webapp/dashboard). Baseline: `cargo build` OK (3 unused-import warnings), `cargo test` 180 passed / 0 failed, `cargo clippy -D` FAIL (14 errors in shared_core tests), dashboard `tsc` 0 errors, `next lint` 0/0.

- [x] H-B0 kill halts trading without exiting, SIGTERM, compose ports (dashboard :3300, tsdb :5434), pushed to private GitHub imnotkeril/MarketMaking — commit 0c28ec9
- [x] live-run findings (2026-11-20): login redirect loop (per-hook auth state), all panels empty, signals persisted ~30 rows/s, unbounded 24h raw history, ETH/BTC history mixed in shared DB, backfill truncated by next push, grid not full width — tasks H-* in plan

## Next
- [ ] hardening sprint — `docs/plan.md` § "Hardening sprint (2026-11)": first unchecked H-* task
