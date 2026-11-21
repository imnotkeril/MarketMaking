# STATE — MM Bot

Append-only progress log. One line per completed step: `- [x] <phase>/<task id> <what> — <check evidence>`. Next work = first item below "Next".
On a rate-limit cut or new session: read this file, then `docs/plan.md` (section "Hardening sprint"), continue with "Next".

## Log
- [x] pre-brain build (June 2026): Rust engine + paper venue + dashboard_api + Next.js dashboard, 8 pages (see `STATUS.md` history)
- [x] adopt (2026-11-20): coding-brain adoption — router finance/trading-live (+ webapp/dashboard). Baseline: `cargo build` OK (3 unused-import warnings), `cargo test` 180 passed / 0 failed, `cargo clippy -D` FAIL (14 errors in shared_core tests), dashboard `tsc` 0 errors, `next lint` 0/0.

- [x] H-B0 kill halts trading without exiting, SIGTERM, compose ports (dashboard :3300, tsdb :5434), pushed to private GitHub imnotkeril/MarketMaking — commit 0c28ec9
- [x] live-run findings (2026-11-20): login redirect loop (per-hook auth state), all panels empty, signals persisted ~30 rows/s, unbounded 24h raw history, ETH/BTC history mixed in shared DB, backfill truncated by next push, grid not full width — tasks H-* in plan

- [x] H-B1..B6 backend (2026-11-22): per-symbol isolation (mig 007), signals 1 Hz, JWT + time_bucket downsampled history, pnl_snapshots + /api/history/pnl (mig 008), restore today's fills on restart, aggregator fixes (unique-second series, trimmed payloads, quote ages, sysinfo CPU/RSS, gap events), clippy -D clean — commit 4a5b2d1; cargo build/test/clippy green; curl 401 without token verified
- [x] H-F1..F3 frontend (2026-11-22): shared authStore (login loop fixed), connection badge, trade accumulation, merged/deduped backfill with Bearer, shared external sockets, EmptyState, full-width grid — commit 9b6597b; tsc/lint/build green; browser: login stays on Live, LIVE badge, pair switch OK

## Next
- [ ] H-F4 Print Chart canvas rebuild to ref-1; H-F5 visual pass to ref-2 + default layout proportions (Print wide top; heatmap/histogram/tape row; data panels), remove hardcoded fallbacks (FillsFeed avg 0.13); fix pairStore hydration (#418/#423/#425: apply saved pair after mount)
- [ ] H-F6 secondary pages real data/empty states; H-V1 browser QA (re-check ETH tick/orderbook after both rebuilds); root README; push
