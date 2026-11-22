# STATE — MM Bot

Append-only progress log. One line per completed step: `- [x] <phase>/<task id> <what> — <check evidence>`. Next work = first item below "Next".
On a rate-limit cut or new session: run `/dev-team` (router finance/trading-live), read this file, then `docs/plan.md` (sections "Hardening sprint" and "Workflow close-out"), run `step-brief.mjs --task <id>` and continue with "Next".

## Log
- [x] pre-brain build (June 2026): Rust engine + paper venue + dashboard_api + Next.js dashboard, 8 pages (see `STATUS.md` history)
- [x] adopt (2026-11-20): coding-brain adoption — router finance/trading-live (+ webapp/dashboard). Baseline: `cargo build` OK (3 unused-import warnings), `cargo test` 180 passed / 0 failed, `cargo clippy -D` FAIL (14 errors in shared_core tests), dashboard `tsc` 0 errors, `next lint` 0/0.

- [x] H-B0 kill halts trading without exiting, SIGTERM, compose ports (dashboard :3300, tsdb :5434), pushed to private GitHub imnotkeril/MarketMaking — commit 0c28ec9
- [x] live-run findings (2026-11-20): login redirect loop (per-hook auth state), all panels empty, signals persisted ~30 rows/s, unbounded 24h raw history, ETH/BTC history mixed in shared DB, backfill truncated by next push, grid not full width — tasks H-* in plan

- [x] H-B1..B6 backend (2026-11-22): per-symbol isolation (mig 007), signals 1 Hz, JWT + time_bucket downsampled history, pnl_snapshots + /api/history/pnl (mig 008), restore today's fills on restart, aggregator fixes (unique-second series, trimmed payloads, quote ages, sysinfo CPU/RSS, gap events), clippy -D clean — commit 4a5b2d1; cargo build/test/clippy green; curl 401 without token verified
- [x] H-F1..F3 frontend (2026-11-22): shared authStore (login loop fixed), connection badge, trade accumulation, merged/deduped backfill with Bearer, shared external sockets, EmptyState, full-width grid — commit 9b6597b; tsc/lint/build green; browser: login stays on Live, LIVE badge, pair switch OK

- [x] H-F4 Print Chart (2026-11-22): canvas bubble chart per ref-1 — ms time axis on server clock, USD-notional bubbles, fill triangles, 30 s quote lines, ±1σ band, BOT labels, tooltip, zoom — commit 78f969e; tsc/lint green; browser: live ETH bubbles/quotes/tooltip OK
- [x] H-F5 visual pass (2026-11-22): navy palette + salmon title tabs + tabular nums, ref layout (Print full width top), Inventory/Regime/Quotes/P&L as ref-2 blocks, limits from /api/config, no FillsFeed/Regime/Inventory fallbacks, Tape USD tiers + real aggressor, pairStore hydration fix — commit da2436d; tsc/lint green; headless: BTC saved pair loads with no hydration errors
- [x] H-F6 secondary pages (2026-11-22): Replay/Config used unauthenticated fetches (401) → shared JWT clients; fill-derived charts show "no paper fills yet"; recharts width(-1) warnings gone — commit eb7867b; `npm run build` green
- [~] H-V1 QA (2026-11-22): Docker prod build, headless Chrome (scratchpad shot.mjs): Live populated ≤10 s at 1440/1600/1920, pair isolation OK, 0 console errors on 9 routes; kill/restart checks NOT run (need user's yes); found zero paper fills → H-B7; root README + docs/screenshots/live-1600.png

- [x] H-B7 zero fills (2026-11-22): root cause = quoting engine never placed orders (only Quote msgs + cancels); now places post-only bid/ask with passive requote rule, fills clear the side — commit 242704c; cargo build/test (197)/clippy -D green; bots rebuilt: 6 ETH paper fills within ~5 s (was 0 ever)
- [x] H-B7b steady-state fills (2026-11-22): after H-B7 only startup sweeps filled (1 order in a whole run). Root causes: Coinbase trade side is the maker side (verified live, parser used it as aggressor) + plan_requote re-centred on every regime size change. Fixed both; 198 tests / clippy -D green; rebuilt bots: ETH ask swept and filled 0.455 within 40 s
- [x] H-B9 spurious risk kills (2026-11-22): zero-capital drawdown (ETH killed at drawdown=8.24 with $0.04 loss) + mid=0 equity on startup cancels (BTC killed at boot, "daily loss" $1303). Fixed: `risk.capital_usd` 10000 equity base + last-known-mid marking; bots ran 3 min without a kill
- [x] H-B10 skew sign (2026-11-22): code followed SPEC §8.2 (contradicts §5.4) → short pushed quotes down, asks 16-19 bps under the market, runaway selling to the position limit. Fixed to §5.4 + never-cross-the-touch clamp; 202 tests / clippy -D green. SPEC §8.2 text is wrong (user's ТЗ, not edited)
- note: docker VM clock ~8 s behind exchange timestamps (kill logged 09:35:14, fill exchange-ts 09:35:22); quoting stale check uses exchange ts → age clamps to 0

- [x] process gap (2026-11-22): H-B7b/H-B9/H-B10 were done outside the workflow (no debug router, no step-brief, no reviewer, capital default chosen without the user). Recorded in coding-brain known-traps.md (commit d0ffd06, local); plan.md got "Workflow close-out" tasks with owner/owns/model/uses/check. develop pushed to origin @ 136f4f0 (user yes)

- [x] H-U1 partial (2026-11-22): (2) skew - user: "делай как правильно чтобы работало" → §5.4 kept (long → quotes down, short → up), MM_BOT_V2.md §8.2 text + §14 test name corrected; (3) kill/restart test - user: "Да, запускай"; (1) limits - user: "поч такие рамки жоские везде, это все баланситься должно и не ток бтф эфир" → open: limits must scale with capital/price and work for any pair (proposal H-B11 pending user OK)
- [x] H-U1 done (2026-11-22): limits - user picked "Умеренные": capital $10k per pair, quote 5% ($500/side), max position 50% ($5k), daily loss 3% ($300), drawdown 20%, all as % of capital converted by live price; pairs - user: "Пока только BTC+ETH" → task H-B11 added to plan

- [~] H-V2 PARTIAL (2026-11-22): ETH PASS (psql 10 min: BUY 1401 / SELL 921; dashboard Fills Feed/P&L/Print Chart triangles/Inventory net -0.013 ETH all live; screenshot docs/screenshots/live-fills-eth-1600.png). BTC FAIL: 0 fills in last 10 min (last 09:50:35 UTC); bot-btc risk manager tripped kill switch at 09:50:27 (daily_loss 332 > max 200 on old limits, 'restart to resume') yet dashboard shows RUNNING / KILL SWITCH OFF / DAILY LOSS 455%, position -1.543 BTC ($93k) frozen; screenshot docs/screenshots/live-fills-btc-1600.png shows only stale fills. Needs fix task (BTC limits via H-B11 + kill state in WS)

- [x] H-B8 drawdown_pct (fraction of peak equity) in position WS message + Inventory tile — 160+34+10 tests green incl. 2 new, clippy clean, tsc/lint/build ok; live ETH tile shows "MAX DRAWDOWN 0.60% / 20%"

- [x] H-B12 dashboard shows risk-triggered halt — root cause: header/Kill tile read local uiStore.mode, set only by this browser's control POST, never by the bot; fix: HaltState (reason, time) in dashboard_api, halted/halt_reason/halted_at on position WS msg + /api/health, TopBar HALTED + reason badge, Inventory tile ON + alert line; cargo test 163+15+34 green (run in rust:1 container: host bot_core test exe is blocked 'Permission denied', build+clippy fine), clippy -D clean, tsc/lint/build ok; live: bot-btc re-tripped after restart (loss 957.94 > 200.00), header HALTED + reason, ETH RUNNING (docs/screenshots/halted-btc-1600.png). Observation: kill is NOT persisted, it re-trips from restored fills; 'daily loss 455%' = -pnl.net/limit, arithmetic matches backend, wrong only because of limit values (H-B11)

- note H-B12 (2026-11-22): agent did NOT open the brief's skill files (systematic-debugging, TDD, verification, rules/tests) - process deviation, accepted because checks are green and live-verified; H-R1 must review H-B12 code too. Host `cargo test` failed with "Permission denied (os error 5)" on bot_core test exe: cause = Kaspersky Free quarantining fresh bot_core-*.exe (VHO:Trojan.Win64.Convagent.gen, heuristic false positive); tests ran in rust:1-bookworm container (bot_core 163 / dashboard_api 15 / shared_core 34 pass). User advised to exclude target/ in Kaspersky. Open follow-ups: kill not persisted across restart (G2), pause state still browser-local.

- [x] H-B11 capital-relative pair-agnostic limits - config: risk.capital_usd 10000 + quoting.quote_notional_pct 0.05, risk.max_position_pct 0.50, risk.daily_loss_pct 0.03, risk.max_drawdown_pct 0.20; old ETH-named keys rejected with a clear config error; quote size + max position derived from live mid each cycle (no quote without a mid); *_eth renamed *_base in quoting/risk; /api/config appends derived USD + base block, Inventory & Risk shows both; halt reason "daily_loss_pct: loss X > limit 300.00 (3% of 10000)". Evidence: cargo test 181+18+34 green (rust:1 container, host exe blocked), clippy -D clean, tsc/lint/build ok; live: BTC mid 60806 -> quote 0.00822 BTC / max 0.0822 BTC ($500/$5000), ETH mid 1711 -> 0.292 / 2.92 ETH, ETH ran 3m50s with no kill; bot-btc re-killed on restart from restored fills: "daily_loss_pct: loss 753.54 > limit 300.00 (3% of 10000)" (correct, awaiting user decision on today BTC paper history)

- [x] H-B11 follow-up BTC history (2026-11-22): user chose "Перенести в архив" → 3276 BTC/USDT fills of 2026-11-22 moved to new table fills_archive (archived_at, archive_reason), bot-btc restarted clean — 3.5 min later /api/health halted:false Running, fills BUY 21 / SELL 96 in 4 min, no breach/kill lines

- [x] H-V2 (2026-11-22): BTC re-run PASS after H-B11 + archive — psql 10 min BTC BUY 36/SELL 96, ETH 43/43; header RUNNING, Inventory ±0.0822 BTC ($5,000), drawdown 0.00%/20%; docs/screenshots/live-fills-btc-1600.png
- [x] H-V1 (2026-11-22): restart keeps state PASS (ETH 5478 fills, +0.1681 ETH, realized -$60.89 restored); manual kill PASS (HALTED + "manual kill (dashboard)", fills flat 60 s, 0 orders after kill, killed-eth-1600.png); kill does NOT persist across restart (G2 fact); console only favicon 404 — docs/QA-H-V1.md; observations → H-F7

- [x] H-R1 (2026-11-22, reviewer opus): docs/REVIEW.md — P0 0 / P1 6 / P2 9 / P3 4; gates FAIL G1 G2 G3 G5 G8(partial) G10(partial), PASS G9; R-01 (limits.rs ignores resting orders) and R-03 (router.rs:168 gates cancels) verified by orchestrator; 5 P1 reproduced by scratch tests; tasks H-B13..H-B19 added to plan. Security/design reviewers of the review step not yet run.

## Next (in plan.md order; step-brief before each)
- [ ] H-B13 H-B14 H-B15 P1 fixes (resting exposure + reduce-only, ungated cancels, price collar)
- [ ] H-B16 persistent kill + auto triggers (P1)
- [ ] H-B17..H-B19 (P2, user decides)
- [ ] H-F7 dashboard QA observations (fills feed sides, BTC pnl curve, header notional, 5000 cap)
- [ ] then H-Q1 qa → H-D1 docs → H-P1 release-prep (paper-ready) → H-G1 repo-polish
