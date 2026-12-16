# MM Bot — Build Plan (MVP / Paper Trading)

## QUEUE (2026-12-12) - the only task order; read this first
Top to bottom; one session writes product code at a time. Code does not wait for trading tests: while a replay, recording or
measurement of one row runs, the next row whose `depends:` are met starts. Only a real code or data dependency blocks. The task text, `owns` and
checks stay in the phase sections below; their own "Order" lines are superseded by this table. A new idea gets a row here, never
a side branch. If a row conflicts with a `depends:` in a task, the dependency wins: fix the row and say so in STATE.

| # | Step | Tasks, in order |
|---|---|---|
| 1 | Close the S3 recheck | S3-F4 |
| 2 | Parameter tuning on the running grid, then the hold-out | S3-B04 |
| 3 | One separate recorder for Binance spot: `bookTicker`, trades, deep book. Own process, no bot restart | LAT-02 + BIG-01 |
| 4 | Real latencies from Japan; repeat the S3-B04 finalists with them; S3 review | LAT-04, S3-R |
| 5 | Runtime: replay host, storage, live host | F3-04, F3-05, F3-06, F3-V01 |
| 6 | Risk, fees, failures, restore, stats; account size and fee tiers | F3-07, F3-08, F3-09, F3-10, F3-11, F3-12, F3-V02, BIG-02 |
| 7 | Port the current `mm`, parity with the old bot | F3-13, F3-14, F3-15, F3-16, F3-17, F3-V03, LAT-03 |
| 8 | Latency map: which conditions make speed pay | LAT-05 |
| 9 | Fast path | F3-28, F3-29, F3-30, F3-31 |
| 10 | Large account: own impact, `mm_pro` (on the fast path), latency map again on `mm_pro`, verdict | BIG-03, BIG-04, LAT-05 rerun, BIG-05 |
| 11 | Dashboard pages | F3-22, F3-23, F3-24 |
| 12 | Grid, CVD divergence, pairs | F3-18, F3-19, F3-20, F3-21 |
| 13 | Review, fixes, 24 h exit run, docs | F3-25, F3-26, F3-V04, F3-27 |
| 14 | Order client without enabling trading, Tokyo server, tuning | LAT-06, LAT-07, LAT-08, LAT-09 |
| 15 | F4 Lab: data kept, registry, validation kit, two engines, leaderboard page, first 7 hypotheses; next to BIG-04 | F4-01..F4-03 + F4-14 (now), F4-09, F4-04, F4-05, F4-10, F4-07 -> F4-08, F4-06, F4-11 + F4-12, F4-13 (after F3-26), F4-15 -> F4-16 -> F4-V01 -> F4-17; F4-18 when its data exists |

Added from the S3 review (2026-12-13, docs/review/s3-review.md): **S3-F5** = S3R-13, 15..19, 21..26, after F3-V03 (S3R-26, tests only, needs no wait) (changes the F3-01
hashes); **S3R-20** = compare the new paper model live with the backtest, after a paper restart; **F2-P2** = S-03, R-04, R-05, R-07..R-11,
in step 11; **S-04** (no subscription limit, a Binance IP ban would also stop the recorder) goes before step 11.

Found by F3-09 / F3-10 (2026-12-13), one task **F3-32** · BE · opus · tier A, after F3-15 is merged, before F3-V02 · owns runtime/{core,event,host}.rs:
(a) refusals per order: today one refused order refuses the whole step, reducing orders included; (b) instrument status as a core input: an
order in flight or resting can still fill in paper after a halt; (c) a step of the host wall clock can stop the instance clock for that long,
so no cancel or closing order lands meanwhile, which also delays the kill switch. check: one failing test first for each; `replay_determinism` green.

Found by S-04 (2026-12-14), one task **S-04b** (DONE 2026-12-14, a772841) · BE · opus · tier A, before step 11 · owns `platform/terminal/{backfill,flow}.rs`:
the aggTrades history walk of an unrecorded symbol costs up to 1200 of the venue's 2400 REST weight a minute (read in the code, not
measured), with no shared budget and no back-off. Do: one REST budget for the terminal, back-off on 429 / 418, reuse of a recent walk.
check: tests with a mock venue: two symbols at once stay inside the budget, 429 stops the walk until Retry-After.

Left by S-04b (2026-12-14), small, before step 11: **S-04c** (DONE 2026-12-14, 40c30f8) · FE + BE · (a) the dashboard reloads footprint and volume profile while
`source` ends in ` (partial)`, today a partial answer stays until the symbol changes; (b) depth snapshots and open-interest polls in
`platform/connectors` stop on 429 / 418 too. A common budget with recorder, platform and bots stays open. check: tsc + lint, mock venue test.

Found by the orchestrator (2026-12-14), **OPS-01** (DONE 2026-12-14, e7b081a, not deployed) · BE · opus · tier A, next free slot: after a PC restart the services start before the
database, give up after 4 attempts (~8 s) and run WITHOUT storage for good, still `healthy`. It cost ~9 h of md_* / pf_* / scr_* / arb_* / pm_*.
Do: `bot`, `platform`, `screener`, `arb_bot`, `pm_bot` keep retrying the database (or exit so Docker restarts them), health answers
unhealthy while storage is missing, an alert when the newest row is older than 5 min. A kill store that is unreachable at start still
means halted. check: start each binary with the database down, bring it up 60 s later: rows arrive without a restart.

Found by F3-11 (2026-12-14), one task **F3-33** · BE · opus · tier A, before F3-V02, can run with F3-32 in one session: (a) `mm` and `cvd_div`
drop remembered order ids that are not open in `on_start` (else silent for good after a crash, as `probe` was), the doc of `Strategy::restore` says so;
(b) start state in `capture::Header`, so a capture of a restored run replays to the same digest (`v01_check.sh`); (c) an instance killed while it
holds a position stays blocked with it after a restart: decide and document the way out; (d) `pairs` / `grid` must not put an older price history
over the warmed-up one. check: a failing restart test first for each.

Left by OPS-01 (2026-12-14), small: **OPS-02** (DONE 2026-12-14, a900811) · BE + FE · (a) `bin/terminal.rs` has the same give-up code and would run without persistence;
(b) `TopBar.tsx` ignores a non-200 health answer, so a paused bot can show RUNNING; (c) `main.rs`: a failed load of the fills after connecting
starts the bot from zero position. After S-04c. check: a failing test first for (a) and (c), the page against a mock API for (b).

Found by F3-12 (2026-12-14), first point of the F3-32 session (call it F3-32 (0)): the live captures probe-a-g1 and probe-a-g4 no longer replay to
their live digest, with or without F3-12 (g4: 14663dcc47137b13, live cf419f09aeede1cf). Find the commit and say whether the change is intended
(then captures are evidence only with the build that wrote them, written down and checked by `v01_check.sh`) or a defect.

Found by F3-17 (2026-12-14), **F3-34** · BE · opus · tier A, after the F3-17 report, before F3-V03 · position cap of `mm`: the platform gate caps each
venue at `max_position_usd` (5,000), the old bot caps only the net position over the venues. Up to -28 % resting orders on ETH, -19 % on BTC in windows with
refusals; the runs without a refusal agree within 0.21 %. Decide from the F3-17 report: a separate net cap of the instance, or the difference stays and is documented.
A larger gross exposure than today is the owner's decision.

**F3-33 (f) (2026-12-14):** the live mm sees stale books about 45 times as often as the old bots (4629 against 99 warnings an hour, same threshold): find the cause by measuring, fix it, say whether replay is affected. Before F3-V03.

**OPS-03 (2026-12-14):** `tm_events` + `tm_orders` grew by about 236 MB in the first 4 h of strategy-host (about 1 million orders a day from mm-eth + mm-btc) and have no retention. Propose compression / retention; anything that deletes rows needs the owner's yes. Before F3-V04.

**F3-34, direction (2026-12-14, after the F3-17 report):** keep the cap per venue (the old bot reached 114,407 USD gross on a 10,000 USD deposit); the `mm` core must know the cap and stop quoting the side that would exceed it, with sizes cut to the room left, so that no refusal and no reject backoff (up to 30 s) happens. Closing orders always pass. Then repeat the L3 gate; orders that the cap itself removes must be shown apart from a fault of the port. A looser cap = the owner's decision. After F3-32/33, before F3-V03.

**OPS-04 (2026-12-14):** the watchdog does not check `strategy-host` and `terminal` (health and stored rows). Add both with a test, before F3-V02.

F3-33 (g), with (c): a single Coinbase print with an old venue time (15 to 43 minutes, 3 times in 3.5 h on 2026-12-14) raises the `late` alarm. Dropping the print is right and the books are held back for `stale_ms` only; the alarm should wait until the lateness lasts (several prints in a row, or late data over some seconds), otherwise the owner learns to ignore it.

**F3-34 DONE (2026-12-14):** merged; parameter `venue_room` of `mm`, default on; orders BTC -3.1 %, ETH -3.2 % against the limit of 5 %, refusals 0.

**F3-22 DONE (2026-12-14):** merged. Moved to the F3-33 (c) session, same files: the side `mm` leaves out for lack of room becomes visible as `no_room` in its snapshot (F3-22-handover-2.md, point 2). `start` acts at the next start of the host; a start inside the running process is not planned yet.

**PUB-01 (owner, 2026-12-15), right after F3 ends (F3-V04, F3-27):** full polish of the GitHub repository to a current, presentable version (skill `repo-polish`). Scope: README, docs, diagrams and texts match the code; new screenshots from the running app incl. `/strategies`, with data worth showing; folder structure and root files (STATUS.md, MM_BOT_V2.md, LIVE_TRADING.md, python/, scripts/, agent files in docs/) kept, moved or dropped, with a reason each; dead code; CHANGELOG, release, topics, social preview 1280x640 at `docs/img/social-preview.png`. The numbers must be honest: paper only, the market maker loses money after fees.
Before it can be public: scan the whole git history for secrets, personal data and owner-only notes, and report. The repository is PRIVATE today; making it public is the owner's decision at that moment.
Then add it as the fifth card of the profile README `imnotkeril/imnotkeril` (same layout: picture, two lines, links; no live demo, so "Screenshots" like APEX). Asked for by the owner 2026-12-15; only after the repository is public, otherwise link and picture are broken. Pinning has no API: the owner does it by hand.

**F4 planning (owner's ok, 2026-12-15):** after F3-21, split F4 Lab into tasks (docs/platform/ROADMAP.md, BLUEPRINT.md section 5), then run it next to BIG-04.
Done 2026-12-15 as section "Phase F4" (row 15). Starts before F3 closes: everything except F4-13, which waits for F3-26. F4 writes no Rust
before F3-26 and touches no file of F3-25 / F3-26 / F3-V04 / F3-27 except `dashboard_api/src/lib.rs` (one route line, F4-07) and `NavBar.tsx`
(one link, F4-08), merged by the orchestrator. Heavy replay sweeps (F4-12) never run during F3-V04 or a LAT measurement.

**Code before tests (owner, 2026-12-15).** Finish the functionality first: F3-28..F3-31 fast path, BIG-04, F4 code, then F3-25 review, F3-26 fixes, F3-27 docs, then PUB-01. The run-based checks (F3-V02, F3-V03, F3-V04, LAT-02/05 measurements) keep running in the background, started rarely and cheaply (sonnet, short reports); code tasks never wait for them, so a `depends:` on a V or LAT check is soft. They do not block PUB-01. Host gross cap set out of the way (1,000,000) for paper testing of many strategies.

**Speed is never dropped (owner, 2026-12-12).** A test that shows no gain only covers the conditions it tested. LAT-05 therefore
reports where speed pays and where it does not, and is run again when strategy, fees, venue or order size change. It decides the
order of work, not whether the work exists. Money steps (server, keys) still need the owner's yes each time.

Waiting for the owner, blocks nothing: Q1 (risk limits, before F3-V04), Q2 (ETH bot, before F3-V03),
Q3 (old containers), F-01 Telegram, SEC-1, push and PR of S3, AWS account, test keys.
Old unchecked lines in STATE (H-D1 / H-P1 / H-G1, "owner picks direction", F2-V02 leftovers): triaged in step 4 with S3-R, each
gets a row here or a line under "Not doing".

> Dependency-ordered, layer-tagged task breakdown for orchestrator dispatch.
> Layers: **[INFRA] [DB] [BACKEND] [FRONTEND] [TEST] [DOCS]**.
> Each task: `id · [LAYER] · what · depends-on · acceptance`. Priority: **P0** = MVP-critical,
> **P1** = MVP but non-blocking polish, **P2** = nice-to-have / phase-2 seam.
> Refs are to `MM_BOT_V2.md` §N and `docs/SPEC.md`.
>
> **Parallelism:** after Wave 0, the FRONTEND track (T-30…T-42) runs fully in parallel with the
> BACKEND track (T-10…T-29) because the frontend builds against the mock WS generator (T-31) and
> the frozen §10.1 message contract (T-30). They converge at T-42 (live WS integration).

---

## Wave 0 — Foundation [INFRA] [DB]

| id | layer | task | depends-on | acceptance | prio |
|---|---|---|---|---|---|
| T-01 | INFRA | Git repo init; `Cargo.toml` workspace (members: shared_core, bot_core, dashboard_api); `rust-toolchain.toml` pin 1.96 stable-msvc; `.gitignore` | — | `cargo build` succeeds on empty crates | P0 |
| T-02 | INFRA | `docker-compose.yml`: timescaledb (pg16), redis 7, prometheus, grafana. Dev profile brings up only tsdb+redis on Win11 Docker Desktop | T-01 | `docker compose up timescaledb redis` healthy; psql + redis-cli connect | P0 |
| T-03 | INFRA | `.env.example` + `config/config.yaml` skeleton (paper latencies/fees §2.4/2.5, risk limits §8, venue pairs); `config.rs` loader+validation (`config` crate) | T-01 | bot reads config, rejects invalid with clear error (ConfigError) | P0 |
| T-04 | DB | sqlx migrations: §6.3 tables (fills, quotes_sent, signals, daily_pnl) as hypertables | T-02 | `sqlx migrate run` creates all 4 hypertables | P0 |
| T-05 | DB | Migrations for MVP additions: `alerts`, `venue_health` hypertables (ARCHITECTURE §4) | T-04 | tables + indexes exist | P0 |
| T-06 | INFRA | CI skeleton (GitHub Actions): fmt, clippy `-D warnings` (R-08/09), `cargo build`, unit `cargo test`, `cargo sqlx prepare --check` (ADR-007), `cargo audit` (S-09) | T-01 | CI green on scaffold; SQLX_OFFLINE build passes without DB | P0 |
| T-07 | INFRA | `prometheus.yml` scrape config targeting bot `/metrics`; grafana service (empty) | T-02 | prometheus target shows UP once bot exposes metrics | P1 |

---

## Wave 1A — Backend: shared_core foundation [BACKEND] [TEST]

| id | layer | task | depends-on | acceptance | prio |
|---|---|---|---|---|---|
| T-10 | BACKEND | `shared_core/types/`: all §6.1 types (Side, Venue, Regime, Trade, Level, Orderbook, Fill, Quote, RegimeState, PositionState, PnLState, SignalState) + `OrderCmd`/`OpenOrder`. serde derive, rust_decimal for money (R-04) | T-01 | types compile; serde+msgpack round-trip test passes | P0 |
| T-11 | BACKEND | `shared_core/types/`: `BotError` (§6.2, thiserror) | T-10 | compiles | P0 |
| T-12 | BACKEND | `shared_core/math/`: rolling stats, decimal helpers, stats (realized vol, log returns) | T-10 | unit tests for rolling window + vol | P0 |
| T-13 | BACKEND | `shared_core/venues/`: `VenueClient` trait (§7.1) + `Venue` plumbing | T-10,T-11 | trait compiles with async_trait | P0 |
| T-14 | BACKEND | `shared_core/venues/paper.rs`: **`PaperVenueClient`** (SPEC §2) — internal resting book, order lifecycle CREATED→SENT→ACK→FILLED/PART/CANCELLED, fill model §2.3, sim latency §2.4 (tokio sleep), maker fees §2.5; subscribes to orderbook/trade broadcasts | T-13,T-12 | unit tests: resting bid fills on Sell-print ≤ bid price; partial fill reduces remaining_size; cancel-before-ACK no fill; fee math §2.5 | P0 |

## Wave 1B — Backend: engine pipeline [BACKEND] [TEST]
*(linear data dependency: each consumes prior stage's channel)*

| id | layer | task | depends-on | acceptance | prio |
|---|---|---|---|---|---|
| T-15 | BACKEND | `bot_core/bus.rs`: `Bus` with all channels per ARCHITECTURE §3 (broadcast + mpsc + kill_switch atomic + mode_state) | T-10 | Bus::new builds; capacities as specified | P0 |
| T-16 | BACKEND | `market_data/`: 3 public-WS feeds (tokio-tungstenite, Binance/Coinbase/Kraken ETH-USDC), L2 aggregator (price-level merge §5.1), orderbook_store, tape_store, stale detection (>500ms), reconnect backoff 1→60s + REST snapshot resync (§5.1,§7.3) | T-15,T-13 | feeds connect; aggregated book published; killing a feed → backoff + DEGRADED | P0 |
| T-17 | BACKEND | `signals/`: CumDelta, OFI, Momentum, VolAccel, LargePrint (§5.2); publishes `SignalState` per tick | T-16,T-12 | unit: balanced book → OFI≈0; ranges ∈[-1,1]; coverage ≥95% (§14.3) | P0 |
| T-18 | BACKEND | `regime/`: `trait Classifier` + `RuleClassifier` (§5.3 thresholds) + `features.rs`; `GmmClassifier` behind `ml` feature with fallback-on-missing-model (ADR-006, SPEC §4) | T-17 | rules output RANGING/TRENDING/CHAOTIC+confidence; `--features ml` no model → falls back, logs warn, no panic; coverage ≥90% | P0 |
| T-19 | BACKEND | `quoting/`: spread, skew (§5.4/§8.2 inventory skew + Avellaneda ref §18), sizer, engine 500ms cycle; pause on stale data | T-18,T-16 | unit: short position moves ask down (§14.2); requote every 500ms; coverage ≥90% | P0 |
| T-20 | BACKEND | `risk/`: position tracker, pnl (§5.6 FIFO realized + unrealized + spread capture + adverse selection), limits (§8.1 six checks), kill_switch (§8.3) | T-19,T-14 | all 6 pre-trade checks block on breach; check <1μs (bench); kill cancels all <1s; coverage **100%** | P0 |
| T-21 | BACKEND | `routing/`: router (latency-aware Binance→Coinbase→Kraken, post-only, per-venue rate buckets §7.2, venue pause >200ms p50) + reconciler (5s orphan detection) against PaperVenueClient instances | T-20,T-14 | order flows Quoting→Risk→Router→PaperVenueClient; reconciler detects orphan; coverage ≥80% | P0 |
| T-22 | BACKEND | `persistence/`: db.rs (sqlx pool), redis.rs, repositories (fills/quotes/signals/alerts/venue_health), buffered 100ms batch writer + never-drop fill path (ADR-005), force-flush on shutdown | T-21,T-04,T-05 | fills/quotes/signals persisted; survive restart (SPEC §5.6); batch flush ≤100ms | P0 |
| T-23 | BACKEND | HealthMonitor task: component status grid data (§9 Page6.1), venue latency/update-rate → `health_tx` + venue_health table | T-22,T-16 | health snapshot every 5s; status reflects venue up/down | P0 |
| T-24 | BACKEND | `main.rs`: wire startup sequence (§16.2), spawn all tasks on multi-thread runtime, ctrl-c/SIGTERM graceful shutdown (§16.3), prometheus `/metrics` exposition | T-22,T-23 | cold start ≤5s; clean shutdown cancels orders + flushes | P0 |

## Wave 1C — Backend: dashboard_api [BACKEND] [TEST]

| id | layer | task | depends-on | acceptance | prio |
|---|---|---|---|---|---|
| T-25 | BACKEND | `dashboard_api` as **lib crate**; `serve(bus_handle, cfg)` spawns Axum on shared runtime (ADR-002) | T-15 | server starts as task inside bot_core | P0 |
| T-26 | BACKEND | `auth.rs`: `POST /api/login` (argon2 verify AUTH_PASSWORD → JWT HS256 1h), JWT middleware on all routes, PIN check helper (ADR-008, SPEC §3) | T-25 | valid pw→JWT; bad/expired JWT→401 | P0 |
| T-27 | BACKEND | `ws_handler.rs` + `serializers.rs`: WS upgrade (JWT via `?token=`), per-client task draining broadcasts, per-stream cadence gating (§10.1), rmp-serde encode at edge (ADR-004) | T-26,T-25 | client receives all 10 msg types at correct cadence; msgpack frames decode in JS | P0 |
| T-28 | BACKEND | `rest_handlers.rs`: read-only REST (current pnl/position/health/config snapshot, historical fills/signals for panels) + control endpoints `pause`/`unpause`/`kill` (PIN-gated, §3) | T-26,T-20 | kill endpoint w/ correct PIN cancels all + sets kill_switch; wrong PIN rejected, no state change | P0 |
| T-29 | TEST | Integration tests (`--features integration`): login→JWT→WS handshake; kill flow E2E; persistence round-trip vs TimescaleDB service container | T-28,T-22 | green in CI integration job | P1 |

---

## Wave 1-FE — Frontend (parallel with Wave 1A–1C) [FRONTEND]

| id | layer | task | depends-on | acceptance | prio |
|---|---|---|---|---|---|
| T-30 | FRONTEND | **Freeze WS contract**: `types/index.ts` — all §10.1 `WsMessage` union + data shapes + REST DTOs. Single source of truth for mock + real backend | T-01 | TS types compile; mirror §6.1/§10.1 | P0 |
| T-31 | FRONTEND | `lib/mockWsServer.ts`: in-browser generator emitting §10.1 messages on real cadences (random-walk book/trades, periodic fills/regime/health), msgpack-encoded (ADR-009) | T-30 | mock emits all 10 msg types; decodable | P0 |
| T-32 | FRONTEND | Next.js 14 App Router scaffold + Tailwind; design system §12 (colors, JetBrains Mono/Inter, panel anatomy) as tokens/globals | T-01 | `next build` ok; tokens applied | P0 |
| T-33 | FRONTEND | Layout: global top bar (§9.1: status dot+paper-mode badge, regime, uptime, fills, net PnL, position%, PAUSE/KILL) + nav (§9.2, 8 entries) | T-32,T-30 | top bar + nav render on all routes | P0 |
| T-34 | FRONTEND | `ui/` primitives: KpiCard, StatusDot, ProgressBar, Badge, ConfirmModal (PIN entry for PAUSE/KILL) | T-32 | components render; ConfirmModal collects PIN | P0 |
| T-35 | FRONTEND | Zustand stores (8, ARCHITECTURE §5.2) with bounded ring buffers + push actions | T-30 | stores compile; bounded growth | P0 |
| T-36 | FRONTEND | `useWebSocket` + `useMsgpack` + ref-buffer/rAF batching (ARCHITECTURE §5.3), `mock|live` env switch, reconnect, JWT-query handshake | T-31,T-35 | mock data flows into stores; canvas panels update via rAF, no per-tick React render | P0 |
| T-37 | FRONTEND | Login page + JWT storage + route guard (redirect on missing/expired) | T-32 | unauth→login; token persisted | P0 |
| T-38 | FRONTEND | Live panels group A (charts): 1.1 PrintChart, 1.2 CumDelta, 1.4 OrderbookHeatmap, 1.9 PhaseSpace 2D/3D, 1.11 Signals sparklines (libs per §11.2 / ARCHITECTURE §5.1) | T-36,T-34 | all render off mock data; interactivity per §9 | P0 |
| T-39 | FRONTEND | Live panels group B (data/tables): 1.3 Histogram, 1.5 Tape, 1.6 P&L+equity, 1.7 Inventory&Risk, 1.8 LiveQuotes, 1.10 Regime, 1.12 OrderbookAgg, 1.13 PerExchangeStats, 1.14 FillsFeed, 1.15 AlertLog | T-36,T-34 | all 10 render off mock data | P0 |
| T-40 | FRONTEND | Page 1 assembly: 3-col react-grid-layout, draggable/resizable (§9 Page1) | T-38,T-39 | Page 1 = 15 panels, draggable | P0 |
| T-41 | FRONTEND | Page 6 System Health: 6.1 status grid, 6.2 latency history, 6.3 data quality, 6.4 resource, 6.5 error rate | T-36,T-34 | 5 panels render off mock health | P0 |
| T-42 | FRONTEND | Stub Pages 2,3,4,5,7,8: "Coming soon" placeholders in nav (SPEC §6) | T-33 | routes render, no error | P0 |
| T-FE-INT | FRONTEND | **Convergence**: flip `NEXT_PUBLIC_WS_MODE=live`, point at real dashboard_api; verify all panels off live backend | T-27,T-40,T-41 | Page 1 + Page 6 live over real WS; lag ≤250ms | P0 |

---

## Wave 2 — Verification & Docs [TEST] [DOCS]

| id | layer | task | depends-on | acceptance | prio |
|---|---|---|---|---|---|
| T-43 | TEST | Coverage gates §14.3 (risk 100/signals 95/quoting 90/regime 90/routing 80/overall 85) wired into CI (`cargo llvm-cov`) | T-21 | CI fails under target | P0 |
| T-44 | TEST | criterion benchmarks: signal compute p99 ≤1ms, risk check <1μs (§17) | T-20 | benches assert thresholds | P1 |
| T-45 | TEST | E2E paper-trading scenario: feeds→signal→regime→quote→paper-fill→pnl→persist→dashboard; daily-loss/drawdown auto-kill (SPEC §5.4) | T-FE-INT,T-29 | full pipeline acceptance §5 passes | P0 |
| T-46 | TEST | NFR measurement harness: quote refresh p99 ≤500ms, dashboard lag ≤250ms, cold start ≤5s (§17/SPEC §5.7) | T-45 | metrics within targets | P1 |
| T-47 | DOCS | `README.md` (setup on Win11, docker dev profile, run native, env vars) + `/llms.txt` for dashboard_api REST+WS (mandatory) | T-28 | README reproduces a running stack; llms.txt lists all endpoints | P0 |
| T-48 | DOCS | Paper-trading simplifications doc (no queue position, optimistic fills §2.3) surfaced in Page 1 description text + config comments | T-14 | simplifications visible to user, not mistaken for realism | P1 |

---

## Summary
- **Waves:** 0 (foundation) → 1A/1B/1C (backend, mostly serial within) ∥ 1-FE (frontend, parallel) → 2 (test/docs).
- **Tasks:** 48 total — 7 INFRA, 4 DB (incl. 2 in Wave0), 20 BACKEND, 14 FRONTEND, 6 TEST, 2 DOCS (counts overlap where a task spans build+test).
- **Parallelizable now:** entire frontend track (T-30→T-42) runs against mock WS the moment the §10.1 contract is frozen (T-30) — user sees the full dashboard animating before any engine code exists.
- **Critical path:** T-01→T-10→T-13→T-14→T-15→T-16→T-17→T-18→T-19→T-20→T-21→T-22→T-25→T-27→T-FE-INT→T-45.
- **MVP boundary:** all P0 = MVP. P1 = ships in MVP but won't block the "done" definition. Pages 2/3/4/5/7/8 are stubs (T-42) only.

---

## Hardening sprint (2026-11) — "make it work, fast, complete, and look like the reference"

Source of findings: live run of the full compose stack on 2026-11-20 + code read. Reference look: `docs/reference/ref-1-trade-flow.jpg`, `docs/reference/ref-2-panels.jpg`.
Owner key: BE = backend-dev (Rust, `crates/`, `migrations/`), FE = frontend-dev (`dashboard/`). Checks: BE = `cargo build --workspace && cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings`; FE = `npx tsc --noEmit && npx next lint && npm run build` in `dashboard/`.

### Backend
- [x] H-B0 · BE · Kill switch halts trading but keeps the process (data/API/persistence) alive; SIGTERM handling; quoted `.env` values; compose ports configurable — commit 0c28ec9
- [x] H-B1 · BE · Multi-pair data isolation: migration adds `symbol TEXT` to fills/quotes_sent/signals/alerts/venue_health (+ `(symbol, ts DESC)` index); writer stores `cfg.trading.symbol`; history endpoints filter by it. (Both bot instances share one DB — ETH and BTC history were mixed.)
- [x] H-B2 · BE · Signals persisted at 1 Hz (latest per second), not on every orderbook update (~30 rows/s).
- [x] H-B3 · BE · History endpoints: require JWT (`Authorization: Bearer`), server-side downsampling (`time_bucket`/`date_bin`, ≤ ~3000 points per request, `max_points` param), fills capped (newest 5000), alerts capped (500). Add `/api/history/equity` (net PnL per bucket derived from fills or a pnl snapshot table) if cheap. `/api/config` also behind JWT.
- [x] H-B4 · BE · Restore state on restart: replay today's (UTC) persisted fills for this symbol through the risk/PnL accounting at startup so position, realized PnL, fees and fill counters survive restarts; aggregator `fills_today`/fees per venue seeded too.
- [x] H-B5 · BE · Aggregator correctness: series points unique per second (overwrite same-second point, LWC needs strictly increasing time); quote age = time since quote placed; real process CPU/RSS via `sysinfo` (or /proc) + `resource_history` ring (1h); `gap_events_1h` counted from health samples (stale→connected transitions); WS payload trimmed (do not resend full 1200-pt cum-delta series every 250 ms — send last N=240 or incremental).
- [x] H-B6 · BE · Clippy clean with `-D warnings` (pedantic deny) across workspace incl. tests; remove unused imports.

### Frontend
- [x] H-F1 · FE · Auth: shared zustand `authStore` (single source of truth, hydrated once from localStorage). Fixes the `/` ↔ `/login` redirect loop and WS never connecting after login. Token expiry → auto logout; WS/REST 401 → logout. Username field not required (backend ignores it).
- [x] H-F2 · FE · WS + stores: connection status indicator in TopBar (LIVE / RECONNECTING / OFFLINE + last-message age); tick buffer accumulates trades between frames (no loss); backfill must not be truncated by the next live push (raise caps, ring buffers, no 20k-element copies per message); history fetch sends Bearer token and refetches on pair switch/reconnect; stale/empty states per panel ("waiting for data…" instead of a blank box).
- [x] H-F3 · FE · Layout: WidgetGrid fills container width (no empty right band at 1600 px); default layout matches reference proportions (Print Chart wide on top, heatmap + histogram + tape row, data panels below).
- [x] H-F4 · FE · Print Chart rebuilt as a canvas bubble chart matching ref-1: sub-second time axis, bubbles at trade price (size ∝ log notional, green buy / red sell), our fills as triangles, past bid/ask quote lines (30 s), ±1σ vol band, right-axis BOT BID / MID / BOT ASK labels, hover tooltip, 1m/3m/5m/10m zoom, large-print threshold in USD notional.
- [x] H-F5 · FE · Visual pass to ref-2: panel title "tabs" (filled label), navy-black palette, tabular mono numbers, colored values; P&L, Inventory & Risk, Live Quotes, Market Regime, Signals, Orderbook Aggregated, Per-Exchange, Fills, Alerts laid out like the reference blocks. Tape large-print tiers in USD notional.
- [x] H-F6 · FE · Secondary pages (Analytics, Microstructure, P&L, Replay, Health, Audit, Config) render real data or explicit empty states, no console errors; external WS (Binance/Bybit/OKX) connections stable (no reconnect storms on re-render).

### Verify
- [x] H-V1 · QA · Full stack in Docker: login → all Live panels populated within 10 s; pair switch ETH↔BTC shows only that pair's history; restart bot keeps PnL/fills; kill keeps dashboard alive; no console errors; screenshots at 1440/1600/1920.
  - 2026-11-22 run (Docker, prod build): PASS login → Live panels populated ≤10 s at 1440/1600/1920 (Fills Feed shows its empty state: no fills exist); PASS pair isolation (BTC load shows only BTC prices/sizes/history); PASS no console errors/warnings on all 9 routes. OPEN: restart-keeps-PnL/fills and kill-keeps-dashboard-alive not run (acting on the running bots needs the user's yes; restore cannot be shown with 0 fills).
- [x] H-B7 · BE · Paper bot produced zero fills. Root cause: the quoting engine never sent OrderCmd::Place (only Quote messages + cancels), so the paper venue had no resting orders. Fixed: engine places post-only bid/ask via the router with a passive requote rule (plan_requote, `quoting.requote_threshold_bps` 1, `max_quote_life_ms` 30000); fills clear the filled side — commit 242704c; 6 ETH fills within ~5 s of restart.
- [x] H-B7b · BE · Steady-state fills were still ~0 after H-B7 (only startup sweeps). Root causes: (1) Coinbase `market_trades.side` is the maker side (verified live: BUY prints at best bid, SELL at best ask) but was used as the aggressor, so Coinbase prints could never reach our quotes; (2) `plan_requote` re-centred both sides on every size change, and regime flips change `size_mult` every ~10 s, resetting the passive side. Fixed: Coinbase side mapped maker→aggressor; a size change re-sends at the passive prices. 198 tests, clippy -D green.
- [x] H-B9 · BE · Risk kill fired spuriously once fills flowed. (1) DrawdownTracker started at equity 0 (no capital): equity +$0.1 then −$0.05 → drawdown 150% → KILL (seen: drawdown=8.24, daily_loss=$0.04). (2) `check_order` marked inventory at mid=0 when the venue book was not yet known (startup cancels): restored long 0.02175 BTC → "daily loss" $1303 → KILL at boot. Fixed: `risk.capital_usd` (default 10000) is the equity base; inventory is marked at the last known mid (else avg_entry) when mid is unknown. 2 regression tests.
- [x] H-B10 · BE · Inventory skew had the wrong sign (code followed SPEC §8.2, which contradicts §5.4): short moved both quotes DOWN, so asks sat 16-19 bps below the market, every buy print filled them, the short grew (612 SELL / 0 BUY in 10 min, both bots ran to the position limit). Fixed to §5.4 (`bid/ask = mid ∓ half − skew`, Avellaneda-Stoikov direction) and post-only quotes are clamped to never cross the touch (join best bid/ask). 202 tests, clippy -D green.
- [x] H-V2 · QA · Dashboard shows the now-flowing fills for ETH and BTC: Fills Feed rows, P&L moves, Print Chart fill triangles, Inventory net ≠ 0; headless screenshot at 1600 to docs/screenshots/.
  owner: qa-tester · model: sonnet · owns: docs/screenshots/
  uses: [skill:verification-before-completion]
  check: psql `select symbol, side, count(*) from fills where ts > now() - interval '10 minutes' group by 1,2` shows BUY+SELL both pairs; screenshot shows them in the panels
- [x] H-B8 · BE+FE · Publish current drawdown (fraction of peak equity) in the position WS message so Inventory & Risk can show utilisation instead of the configured limit only.
  owner: backend-dev then frontend-dev · model: sonnet
  owns: crates/bot_core/src/main.rs (spawn_risk_publisher), crates/bot_core/src/risk/manager.rs, crates/shared_core/src/types/fill.rs (PositionState), crates/dashboard_api/src/serializers.rs, dashboard/types/index.ts, dashboard/components/panels/InventoryRisk.tsx
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: BE + FE checks; WS contract serializers.rs ↔ types/index.ts in sync; tile shows drawdown / max_drawdown_pct

- [x] H-B11 · BE+FE · Capital-relative, pair-agnostic limits (user decision H-U1, "Умеренные"): config takes `risk.capital_usd` 10000 per pair and fractions `quoting.quote_notional_pct` 0.05, `risk.max_position_pct` 0.50, `risk.daily_loss_pct` 0.03, `risk.max_drawdown_pct` 0.20; the bot converts to base units from the live mid (quote size and max position recomputed each cycle; no quoting until a mid exists). Remove ETH-named fields (`quote_size_eth`, `max_position_eth`, `daily_loss_limit_usd`) with a clear config error if old keys are present; /api/config and dashboard limits show both USD and base units. Pairs stay BTC+ETH (user: "Пока только BTC+ETH"), but nothing in config/risk/quoting may be ETH-specific.
  owner: backend-dev then frontend-dev · model: sonnet · depends: H-B8
  owns: config/config.yaml, crates/bot_core/src/config.rs, crates/bot_core/src/main.rs, crates/bot_core/src/quoting/**, crates/bot_core/src/risk/**, crates/bot_core/src/restore.rs, crates/bot_core/src/routing/router.rs (tests), crates/dashboard_api/src/** (config endpoint), dashboard/lib/configApi.ts, dashboard/components/panels/InventoryRisk.tsx
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings; dashboard tsc/lint/build; rebuilt bots: BTC quote ≈ $500 notional (~0.005 BTC), max position ≈ $5k, ETH the same in USD; both bots trade without kills for 3 min

- [x] H-B12 · BE+FE · Dashboard must show a risk-triggered halt. Found in H-V2: bot-btc tripped the kill switch at 09:50:27 UTC (`daily_loss_limit_usd = 332`, log "kill switch active: trading halted"), yet the header shows RUNNING / KILL SWITCH OFF and "daily loss limit 455%". Publish the real halted state (reason, time) from the bot and render it (header status, kill badge, Inventory & Risk).
  owner: backend-dev then frontend-dev · model: sonnet · depends: H-B8
  owns: crates/bot_core/src/main.rs (risk/status publishers), crates/bot_core/src/risk/**, crates/dashboard_api/src/** (status relay, serializers.rs), dashboard/types/index.ts, dashboard/components/** (header status, kill badge, InventoryRisk.tsx), dashboard/stores/**
  uses: [skill:systematic-debugging, skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; dashboard tsc/lint/build; WS contract in sync; with a halted bot the dashboard shows HALTED + reason (verify on bot-btc before its restart, headless screenshot)

- [x] H-F7 · FE(+BE) · QA observations from H-V1/H-V2 (docs/QA-H-V1.md): (1) BTC Fills Feed shows only SELL rows though DB has BUYs; (2) BTC P&L "today" curve dips to ~-$1600 from pnl_snapshots written before the fills archive (archive the 2026-11-22 BTC pnl_snapshots rows too, or start the curve after the archive); (3) header position notional uses a stale price (ETH header $351 vs panel $287); (4) header FILLS and Fills Feed cap at 5000 while DB has more.
  owner: frontend-dev (backend-dev for counts/snapshots) · model: sonnet
  owns: dashboard/components/**, dashboard/stores/**, crates/dashboard_api/src/** (fills count / history endpoints)
  uses: [skill:systematic-debugging, skill:verification-before-completion, rule:tests]
  check: dashboard tsc/lint/build; cargo test/clippy if BE touched; headless 1600 screenshots both pairs show BUY+SELL rows, header notional = panel notional, FILLS = DB count

- [x] H-B13 · BE · Pre-trade exposure counts resting orders and allows reduce-only (R-01, R-02; G1). Risk layer tracks open orders per side across venues (approved Places minus cancels/fills); reject a Place if abs(net + open_same_side + order) > max_position_base(mid); always allow an order that reduces abs(net). Property test: random interleavings of 3-venue quotes and fills never exceed the limit; test: over the limit (fills or mid jump) the reducing side is placed.
  owner: backend-dev · model: sonnet · depends: H-R1
  owns: crates/bot_core/src/risk/**, crates/bot_core/src/routing/router.rs
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings; new tests adv_three_venue_* and adv_mid_jump_* inverted and green

- [x] H-B14 · BE · Cancels are never gated by pre-trade checks (R-03). Cancel / CancelAllVenue skip position, loss, stale, venue-health and kill checks in RiskManager::check_order; engine re-posts after a stale period only after a CancelAllVenue for that venue.
  owner: backend-dev · model: sonnet · depends: H-R1
  owns: crates/bot_core/src/risk/manager.rs, crates/bot_core/src/risk/limits.rs, crates/bot_core/src/routing/router.rs, crates/bot_core/src/quoting/engine.rs
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; test: venue book 600 ms old, CancelAllVenue leaves 0 open orders; test: stale -> fresh never leaves 2 bids on one venue

- [x] H-B15 · BE · Price collar and post-only cross protection (R-04, R-05; G1). Pre-trade collar abs(price-mid)/mid <= risk.price_collar_bps (config, conservative default, validated) and post-only cross reject (buy >= best_ask, sell <= best_bid) in the router's check with the venue book; engine clamps the final planned bid/ask (incl. held sides) to the touch; paper venue rejects crossing post-only orders.
  owner: backend-dev · model: sonnet · depends: H-R1
  owns: crates/bot_core/src/risk/**, crates/bot_core/src/routing/router.rs, crates/bot_core/src/quoting/engine.rs, crates/bot_core/src/config.rs, config/config.yaml, crates/shared_core/src/venues/paper.rs
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; tests: held bid after a gap is never above best ask; Place at 3000 with book 1999/2001 rejected; order exactly at the collar passes

- [x] H-B16 · BE · Persistent kill switch and automatic triggers (R-06, R-13; G2). On any kill write {reason, at} to a durable store (DB row or file on a volume) before cancel-all; at startup load it before spawning quoting/router and stay Killed until a PIN-gated clear-kill control action; add kill on all venues Down > N s. Watcher repeats cancel_all until every venue reports 0 open orders (R-12).
  owner: backend-dev · model: sonnet · depends: H-R1
  owns: crates/bot_core/src/main.rs, crates/bot_core/src/bus.rs, crates/bot_core/src/risk/kill_switch.rs, crates/dashboard_api/src/rest_handlers.rs, crates/dashboard_api/src/halt.rs, migrations/**
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; test: kill -> restart -> still halted with the same reason; qa drill: docker restart of a killed bot stays HALTED on the dashboard

- [x] H-B17 · BE · Reconciliation and restore beyond today (R-10; G5). Restore position (net, lots) across UTC days, separate from the daily P&L window; startup reconcile local open orders/position vs venue client before the first quote; mismatch -> halt + alert.
  owner: backend-dev · model: sonnet · depends: H-B16
  owns: crates/bot_core/src/restore.rs, crates/bot_core/src/routing/reconciler.rs, crates/bot_core/src/main.rs, crates/bot_core/src/persistence/**
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; test: fills before and after midnight restore the full position; injected mismatch halts

- [x] H-B18 · BE · Client order ids and order event log (R-11, R-15; G3, G10). place_limit_order takes the client_order_id; router persists CREATED before send and ACK/REJECT(reason)/CANCEL after; rejects visible on the dashboard alerts.
  owner: backend-dev · model: sonnet · depends: H-R1
  owns: crates/shared_core/src/venues/**, crates/bot_core/src/routing/router.rs, crates/bot_core/src/persistence/**, migrations/**
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; test: every Place has a CREATED row before the venue call; duplicate client id rejected

- [x] H-B19 · BE · Clock offset and day rollover (R-14, R-07, R-08, R-17; G8). Measure local vs exchange offset (median of event time vs receive time), log at start, publish as metric, halt above threshold; UTC-midnight reset of day-start equity and daily P&L in both RiskManagers; publisher ignores mids older than stale_threshold_ms; signal windows use receive time.
  owner: backend-dev · model: sonnet · depends: H-B16
  owns: crates/bot_core/src/main.rs, crates/bot_core/src/risk/**, crates/bot_core/src/market_data/**, crates/bot_core/src/signals/**
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; drift-injection test halts; test: loss on day 1 does not count on day 2; dead venue mid not in the mark
```

- [x] H-F8 · FE · Dashboard clear-kill control (follow-up of H-B16): when halted, TopBar shows "Clear kill" behind the PIN modal → POST /api/control/clear-kill; errors (wrong PIN, store down) shown.
  owner: frontend-dev · model: sonnet · depends: H-B16
  owns: dashboard/components/layout/TopBar.tsx, dashboard/components/**/PinModal*, dashboard/lib/**, dashboard/stores/uiStore.ts
  uses: [skill:verification-before-completion]
  check: dashboard tsc/lint/build; headless drill on ETH: kill → HALTED → Clear kill with PIN → RUNNING

- [x] H-S1 · BE+DevOps · Lock down the control plane (S-01, S-04; G9). Replace CorsLayer::permissive() with an origin allowlist from config (dashboard origins), methods GET/POST, headers Authorization/Content-Type; reject non-allowlisted Host (DNS rebinding) and non-allowlisted Origin on POST and /ws; boot rejects weak/dev JWT_SECRET (<32 bytes or known literal) and trivial CONTROL_PIN unless MM_DEV_INSECURE=1 (never with execution.mode=live); move JWT_SECRET/CONTROL_PIN/AUTH_PASSWORD_HASH out of docker-compose.yml into the git-ignored .env; user rotates local dev values.
  owner: backend-dev · model: sonnet · depends: -
  owns: crates/dashboard_api/src/lib.rs, crates/dashboard_api/src/ws_handler.rs, crates/dashboard_api/src/rest_handlers.rs, crates/bot_core/src/config.rs, config/config.yaml, docker-compose.yml, .env.example
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:auth, rule:api, rule:tests]
  check: cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings; tests: preflight from Origin http://evil.example gets no Access-Control-Allow-Origin; POST /api/control/kill with Origin evil -> 403; /ws with bad Origin -> 403; Host: evil.example -> 403; boot with JWT_SECRET="short" or the dev literal fails; `curl -H "Origin: http://evil.example" -i -X OPTIONS localhost:8080/api/login` shows no ACAO header; grep docker-compose.yml for JWT_SECRET/CONTROL_PIN literals = 0

- [x] H-S2 · DevOps · Loopback-only ports and no default infra creds (S-02; trap "publish DB ports on loopback only").
  owner: devops · model: haiku · depends: -
  owns: docker-compose.yml, .env.example, README.md
  uses: [skill:verification-before-completion]
  check: docker compose config shows every published port as host_ip 127.0.0.1 (or removed for timescaledb/redis/prometheus); POSTGRES_PASSWORD and GRAFANA_PASSWORD use ${VAR:?...}; redis has requirepass or is removed; after `docker compose up -d`, `docker compose ps` shows 127.0.0.1:... only; bot still healthy (`curl localhost:8080/api/health`)

- [x] H-F9 · FE · Design review r2 P1 (docs/review/design-r2.md): D-01 TopBar never clips PAUSE, KILL, Clear kill, Net PnL or position at 375/768/1440/1600 (wrap or compact layout); D-02 ConfirmModal focus trap, focus return to opener, inert background, Esc closes; plus D-05 P&L waterfall sign check (Adverse Sel. +$81.15 green while Net -$81.22 — find root cause, fix if a bug).
  owner: frontend-dev · model: sonnet
  owns: dashboard/components/layout/TopBar.tsx, dashboard/components/layout/AppShell.tsx, dashboard/components/ui/ConfirmModal.tsx, dashboard/components/**/Waterfall* (or the P&L attribution panel), crates/dashboard_api/src/** only if D-05 is a backend sign bug
  uses: [skill:systematic-debugging, skill:verification-before-completion]
  check: dashboard tsc/lint/build; headless screenshots of TopBar at 375/768/1440/1600 show all controls; keyboard: Tab stays inside the PIN modal, Esc closes, focus returns to the opener; D-05 root cause stated with evidence

- [x] H-B20 · BE · Kill path never waits on the DB and never drops fills (R-20, R-21; G2). Raise the flag and start cancel-until-flat immediately; persist concurrently with a 2 s timeout + retry + CRITICAL alert; keep venue fill forwarding alive while killed (only command handling stops); reconciler exits via select on kill; pool acquire_timeout ~2 s; CREATED insert under a short timeout (fail = not sent); ACK/CANCEL events off the hot path.
  owner: backend-dev · model: opus · depends: -
  owns: crates/bot_core/src/main.rs, crates/bot_core/src/routing/router.rs, crates/bot_core/src/routing/reconciler.rs, crates/bot_core/src/persistence/db.rs, crates/bot_core/src/persistence/order_events.rs, crates/dashboard_api/src/halt.rs
  uses: [skill:test-driven-development, skill:systematic-debugging, skill:verification-before-completion, rule:tests]
  check: cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings; red-first tests: fill after kill reaches fill_persist_tx; KillStore with a 30 s save -> flag + first cancel pass < 200 ms

- [x] H-B21 · BE · Persist and restore risk baselines (R-22; G1). Day-start equity (at the UTC rollover) and equity peak per symbol stored (risk_state row or last pnl_snapshot before midnight) and restored on restart and on clear-kill resume, instead of the carry's cost basis.
  owner: backend-dev · model: sonnet · depends: -
  owns: crates/bot_core/src/restore.rs, crates/bot_core/src/risk/manager.rs, crates/bot_core/src/persistence/**, migrations/**, crates/bot_core/src/main.rs
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; the two adv_r2_restart_* tests (correctness-r2.md) inverted and red before the fix; restart mid-day keeps the same daily P&L and drawdown as a continuous run

- [x] H-B22 · BE · Supervisor into the lib with tests (R-23, R-24; G2, G5). Move Supervisor/TradingTasks/trip_kill to bot_core::supervisor with injected KillStore, clients and task factory; drain order_cmd_rx before respawn; tests: persisted kill -> no trading task; kill -> row written + venues flat; clear-kill -> exactly one router/engine/reconciler; resume reconcile mismatch -> halted; drift / all-down trigger -> persisted halt; queued pre-kill Place not sent after respawn.
  owner: backend-dev · model: opus · depends: H-B20
  owns: crates/bot_core/src/supervisor.rs (new), crates/bot_core/src/lib.rs, crates/bot_core/src/main.rs, crates/bot_core/src/bus.rs
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; mutations M25-M28 (correctness-r2.md) now killed

- [x] H-B23 (done in S2-B01; verified 2026-12-12: engine reject tests a_rejected_side_is_cleared_and_reposted_next_cycle + backoff, router place-reject publish tests, order_path_fault_injection 8/8 incl. start_feeds_after_boot) · BE · (P2; R-09 from QA) Router returns per-order ack/reject to the engine; engine clears a rejected side and re-posts next cycle; router book store seeded at spawn.
  owner: backend-dev · model: sonnet · owns: crates/bot_core/src/routing/router.rs, crates/bot_core/src/quoting/engine.rs
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D; test: router starts after first book, engine quote rejected, re-posted within one cycle
- [x] H-B24 · BE · (P3, user decides; QA N-1) Move clock-drift and all-venues-down monitors from main.rs into the library with tests.
  owner: backend-dev · model: sonnet · owns: crates/bot_core/src/main.rs, crates/bot_core/src/supervisor.rs, crates/bot_core/src/market_data/clock.rs
  uses: [skill:test-driven-development, rule:tests]
  check: cargo test/clippy -D; mutation: disabling either monitor fails a test

## Workflow close-out (router finance/trading-live steps 6-9, then repo-polish)
Run in order; `node E:/Main/Dev/coding-brain/scripts/step-brief.mjs --project . --task <id>` before each. Paper only: the release step (live rollout, G6) is NOT reached; the project ends "paper-ready".

- [x] H-U1 · USER · Decisions the user signs in chat (agents propose, never decide; router absolute rule 6):
  (1) risk limits table per pair: `risk.capital_usd` 10000 (proposed in H-B9), daily loss 200 USD, max drawdown 20%, max position 2.0 base units — NOTE the BTC bot shares config/config.yaml, so it runs 2.0 BTC max (~$120k) and 0.65 BTC base quote size against $10k capital; propose per-pair values;
  (2) inventory skew sign: SPEC §8.2 text contradicts §5.4; §5.4 implemented (H-B10) — confirm, and allow correcting §8.2 in docs/SPEC.md;
  (3) yes for the H-V1 kill/restart test on the running bots.
  owner: orchestrator (asks) · check: user's answers quoted in docs/STATE.md
- [x] H-R1 · REVIEW · Router step 6, adversarial review of the order path and risk layer after H-B7..H-B10: try to produce a double-send, a crossing/off-market quote, a position over limit, a trade while halted, a missed or spurious kill. Check G1 (price collar vs mark is missing; only a touch clamp exists), G2 (kill persists across restart?), G8 (Docker clock ~8 s behind exchange; stale check uses exchange ts).
  owner: reviewer · model: opus · owns: docs/REVIEW.md
  uses: [skill:verification-before-completion]
  check: docs/REVIEW.md per-gate pass/fail with file:line; every fail becomes a new H-task here
- [x] H-Q1 · QA · Router step 7 on paper: tier-A tests on the order path, fault injection (stale feed, disconnect, clock skew, restart mid-order), property test "position never exceeds limit", paper soak with a parity note (paper fills are optimistic: no queue position), recovery drills (kill, restart, restore).
  owner: qa-tester · model: sonnet · owns: docs/QA.md, crates/**/tests
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: docs/QA.md counts pasted, verdict GREEN only with zero open tier-A issues
- [x] H-D1 · DOCS · Router step 8: docs/RUNBOOK.md (start/stop, kill switch paths, halted-state recovery, restart restore, what the bot does unattended) + root README re-verified by running every documented command in a clean clone + paper simplifications visible (T-48) + CHANGELOG.
  owner: tech-writer · model: sonnet · owns: README.md, docs/RUNBOOK.md, CHANGELOG.md
  uses: [skill:verification-before-completion]
  check: each documented command's output pasted; runbook dry-run on paper
- [x] H-P1 · DEVOPS · Router step 9 release-prep, paper-ready only: gitleaks scan (G9), `.env.example` complete, docs/ROLLOUT.md stage ledger (stage 1 paper; no live stage), kill-switch dry-run on paper, alert route test, version bump.
  owner: devops · model: sonnet · owns: docs/RELEASE.md, docs/ROLLOUT.md
  uses: [skill:ship-local, skill:verification-before-completion]
  check: checklist ticked with evidence; gitleaks clean
- [x] H-G1 · DEVOPS · GitHub polish (process/release.md step 7; repo already on GitHub) via routers/tasks/repo-polish.md: audit → polish → audit. Every push / PR / merge / release / repo-settings change needs its own user yes.
  owner: devops + tech-writer · model: sonnet · owns: README.md, docs/img/, community files, CHANGELOG.md
  uses: [skill:repo-polish, skill:verification-before-completion]
  check: `node E:/Main/Dev/coding-brain/scripts/repo-audit.mjs --project .` 0 FAIL

## Sprint S1 (2026-11-23) - measure first (docs/PROPOSALS.md section 7)
Chosen by the orchestrator: the owner was away and asked agents to proceed; order follows PROPOSALS section 7. F-01/O-07 (Telegram) left out: needs the owner's bot token. U-10 and B-01 next sprint.

- [x] S1-O05 · DEVOPS · `cargo update` for the semver-compatible RustSec fixes (quinn-proto, quinn-udp, rustls, rustls-webpki, url, webpki-roots, tokio, anyhow, event-listener, crossbeam-epoch); `cargo tree -i` for pyo3/rsa/rkyv/libsqlite3-sys and disable unused sqlx/optional features if that removes them; record before/after `cargo audit` in docs/RELEASE.md G-2.
  owner: devops · model: sonnet · owns: Cargo.lock, Cargo.toml (features only), crates/*/Cargo.toml (features only), docs/RELEASE.md
  uses: [skill:verification-before-completion]
  check: cargo audit (docker) vuln count lower, cargo test --workspace + clippy -D green on host 1.96
- [x] S1-B05 · BE · Per-fill realized P&L (B-05): `fill.pnl = Some(realized_delta)` from the position tracker before persist/broadcast; restore keeps real `mid_at_fill`; idempotent backfill SQL/script recomputing `fills.pnl` FIFO per symbol for existing rows (run on the live DB only after a pg_dump).
  owner: backend-dev · model: sonnet · depends: S1-O05
  owns: crates/bot_core/src/routing/**, crates/bot_core/src/risk/**, crates/bot_core/src/restore.rs, crates/bot_core/src/persistence/**, crates/shared_core/src/venues/paper.rs, scripts/backfill_fill_pnl.sql
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: failing test first (fill persisted with pnl None) then green; cargo test/clippy -D; live: new fills have non-null pnl, Analytics win rate non-zero
- [x] S1-F05 · BE+FE · Markouts and attribution (F-05): carry `mid_at_quote` on orders/fills; background job writes `fill_markouts` (+1/5/30/60 s from aggregated mid); attribution edge / adverse (markout 5 s - edge) / inventory / fees; REST + WS fields (serializers.rs <-> types/index.ts in sync); P&L waterfall uses it; markout curve panel on Microstructure; adverse-share KPI vs 10 % goal.
  owner: backend-dev then frontend-dev · model: sonnet · depends: S1-B05
  owns: migrations/2026*013*, crates/bot_core/src/**(markout module), crates/dashboard_api/src/**, dashboard/components/pnl/**, dashboard/components/microstructure/**, dashboard/types/index.ts
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: unit tests for markout math and attribution sum == net; cargo test/clippy; tsc/lint/build; screenshots pnl + microstructure 1440
- [x] S1-O08 · DEVOPS · Data lifecycle (O-08): Timescale compression (1 day) + retention (order_events 30 d, signals 30 d, alerts 90 d, fills kept) as an idempotent migration; skip zero-order CANCEL rows (R-32); daily pg_dump -Fc backup service/script keeping 7 + RUNBOOK lines.
  owner: devops · model: sonnet · depends: S1-F05
  owns: migrations/2026*014*, docker-compose.yml (backup service), scripts/backup*, docs/RUNBOOK.md, crates/bot_core/src/routing/router.rs (R-32 only)
  uses: [skill:verification-before-completion]
  check: migration applied twice no error; timescaledb_information.jobs shows policies; backup file produced and listed; cargo test green
- [x] S1-F13 · BE · Market-data recorder (F-13): trades + top-20 book snapshot per venue every 250 ms into hypertables with compression/retention (30 d); batched writer off the trading path; measure MB/hour and record in ARCHITECTURE.
  owner: backend-dev · model: sonnet · depends: S1-O08
  owns: migrations/2026*015*, crates/bot_core/src/persistence/**, crates/bot_core/src/market_data/** (tap only), crates/bot_core/src/main.rs (spawn), docs/ARCHITECTURE.md
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: writer unit test (batching, back-pressure drops not blocks); live: rows grow for 3 venues; quote cycle unaffected
- [x] S1-U08 · FE · Halted/paused state UX (U-08) + empty/warm-up states (U-01): red HALTED dot, full-width banner (reason, UTC time, Clear kill), PAUSE/KILL disabled while killed, quoting panels greyed; amber PAUSED banner with Resume; KPI "-" with "needs >= N fills" below sample; Print Chart/heatmap warm-up label.
  owner: frontend-dev · model: sonnet · depends: -
  owns: dashboard/components/layout/**, dashboard/components/ui/EmptyState.tsx, dashboard/components/analytics/**, dashboard/components/charts/** (warm-up label only), dashboard/lib/format.ts
  uses: [skill:verification-before-completion]
  check: tsc/lint/build; screenshots 1440 + 375 of running, paused and halted (real kill drill on the ETH paper bot, then clear-kill, both halted:false after) in docs/review/shots/s1-*.png
- [x] S1-G2 · FE · README visuals refresh (owner: earlier shots were taken too early and the banner looked generated): retake docs/img/*.png at 1600x900 after the bots have run >= 5 min and each page stayed open >= 180 s; banner and social preview built from a real crop of the running Live page (not generated art); README image references unchanged or updated.
  owner: frontend-dev · model: sonnet · depends: S1-F05
  owns: docs/img/**, README.md (images section only)
  uses: [skill:verification-before-completion]
  check: every PNG viewed: filled charts, no cropped panels; README renders the new images
- [x] S1-R1 · BE+FE · Fix sprint S1 review findings (docs/review/s1-review.md): S1R-01 persist an arrival sequence on fills and order restore + backfill by it; S1R-02 attribution aggregates in SQL (no LIMIT truncation); S1R-03 order_events prune by index-backed batched deletes, keep_days from measured rate; S1R-04 restore spread capture with venue mid; S1R-07 no reference mid -> markout not booked as adverse; S1R-05 pause dialog text; S1R-06 TopBar ignores stale health response after pair switch.
  owner: backend-dev · model: sonnet · depends: S1-F13
  owns: migrations/2026*016*, crates/bot_core/src/restore.rs, crates/bot_core/src/routing/fill_pnl.rs, crates/bot_core/src/persistence/**, crates/dashboard_api/src/markouts.rs, crates/shared_core/src/math/attribution.rs, scripts/backfill_fill_pnl.sql, dashboard/components/layout/TopBar.tsx, dashboard/components/ui/ConfirmModal.tsx (text only)
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: failing tests first per finding; cargo test/clippy -D; tsc/lint; live: restart bot, sum(fills.pnl today) == risk realized

## Sprint S2 (2026-11-23) - safety + attack adverse selection (decided, execute in order; no owner questions needed)
Decided by the orchestrator in the S1 chat (owner asked for a ready plan, not a menu). Rationale: S1 measured adverse share ~2.4x vs the 0.10 goal, so strategy work (T-03, T-02) is the point of S2; B-01 and O-07 are cheap safety that must land before any strategy change; U-10 makes the new numbers visible. F-01 Telegram waits for the owner's token (do it as soon as TELEGRAM_BOT_TOKEN / TELEGRAM_CHAT_ID appear in .env). Commit locally after each task; push + PR develop -> main at sprint end (owner standing yes); merge + tag only with a fresh yes.

- [x] S2-O00 · DEVOPS · Restore the baseline: Docker stack was down at the end of S1 (`docker compose ps` empty) and CI run 45125872347 on main (push of 9033e37) failed. Start the stack (`docker compose up -d`), confirm both healths halted:false, read the failed CI log (`gh run view 45125872347 --log-failed`), fix the cause on develop (likely the flaky order_path_fault_injection test: make it condition-based instead of sleep-based), confirm CI green on develop.
  owner: devops · model: sonnet
  owns: .github/workflows/ci.yml, crates/bot_core/tests/order_path_fault_injection.rs, docker-compose.yml (only if needed)
  uses: [skill:systematic-debugging, skill:verification-before-completion]
  check: both /api/health halted:false; the failing test passes 20/20 under `cargo test --workspace`; CI green on develop
- [x] S2-B01 · BE · Order-path pack (PROPOSALS B-01): per-order max notional, max open orders per venue and total, order-rate throttle below venue limits (R-26); router ack/reject back to the engine so a rejected side is cleared and re-posted next cycle (R-09 / H-B23); verify respawned router drops pre-kill commands (R-24); price on the venue's own touch with one tick of margin (R-25); reconciler compares venue open orders with tracked exposure and halts on mismatch (R-29). New config keys validated in config.rs with conservative defaults.
  owner: backend-dev · model: sonnet · depends: S2-O00
  owns: crates/bot_core/src/risk/**, crates/bot_core/src/routing/**, crates/bot_core/src/quoting/engine.rs, crates/bot_core/src/config.rs, config/config.yaml
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: failing test first per item (cap exceeded rejected, throttle, reject clears side, venue-touch price, reconcile mismatch halts); cargo test/clippy -D; live 15 min: reject rate not higher than before, both bots halted:false
- [x] S2-O07 · DEVOPS · Heartbeat / watchdog (PROPOSALS O-07, no token needed): Docker `healthcheck` on bot, bot-btc, dashboard using /api/health; `restart: unless-stopped` kept; a small watchdog compose service that writes a CRITICAL alert row when a bot's health is unreachable > 3 min, with a pluggable notifier (log-only now, Telegram once F-01 exists).
  owner: devops · model: sonnet · depends: S2-O00
  owns: docker-compose.yml, scripts/watchdog*, docs/RUNBOOK.md
  uses: [skill:verification-before-completion]
  check: `docker compose ps` shows healthy; stop bot-btc 4 min -> alert row in alerts table and on the dashboard; start it again, both halted:false
- [x] S2-T03 · QUANT+BE · Fair value = microprice (PROPOSALS T-03): size-weighted touch of the lead venue (Binance) instead of plain mid, optional OFI alpha term (bps per unit OFI) fitted offline on md_trades/md_book (S1-F13 data); config `quoting.fair_value: mid | microprice` (default mid until the A/B), `quoting.ofi_alpha_bps`.
  owner: quant-research (fit) then backend-dev (engine) · model: sonnet · depends: S2-B01
  owns: crates/bot_core/src/quoting/**, crates/bot_core/src/config.rs, config/config.yaml, research/s2_microprice/**
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: unit tests microprice math + config; research/s2_microprice/REPORT.md with IC of microprice vs mid on next 1 s/5 s mid change; paper A/B >= 4 h (ETH microprice vs BTC mid, or alternating 2 h windows); adverse_share and markout_5s from /api/history/attribution recorded in STATE
- [x] S2-T02 · BE · (done, NOT adopted after 2 paper A/Bs - see STATE) Toxicity-adaptive spread (PROPOSALS T-02): widen both sides by a factor from an EWMA of 5 s markouts (fill_markouts), VPIN over volume buckets and the large-print flag; widen or pull the hit side when |OFI| and momentum exceed a threshold. Bounded config, default off; enable on paper after tests.
  owner: backend-dev · model: sonnet · depends: S2-T03
  owns: crates/bot_core/src/quoting/**, crates/bot_core/src/signals/**, crates/bot_core/src/markout/**, crates/bot_core/src/config.rs, config/config.yaml
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: unit tests (factor bounds, asymmetric widen, pull timer); paper >= 4 h with T-02 on: adverse_share and net bps vs S2-T03 baseline in STATE
- [x] S2-U10 · FE · Live first screen like ref-2 (PROPOSALS U-10): row 1 = P&L tile (realized / unrealized / fees / net + sparkline) | Inventory & Risk (net, % max, skew, daily-loss and drawdown usage, kill tile) | Live Quotes (bid/mid/ask, spread bps, quote age, POSTED/PULLED/STALE per venue) + adverse-share KPI; row 2 = Print Chart (40 % height) + Orderbook aggregated; row 3 = Fills, Alerts, Per-exchange. Current grid kept as a "Debug" preset. Fix S1 follow-up: BOT bid/ask lines hidden while PAUSED.
  owner: frontend-dev · model: sonnet · depends: S2-O00
  owns: dashboard/app/page.tsx, dashboard/components/**, dashboard/stores/layoutStore.ts
  uses: [skill:verification-before-completion]
  check: tsc/lint/build; screenshots 1600x900 + 375 with bots up >= 5 min and page open >= 180 s, compared with docs/reference/ref-2-panels.jpg; docs/review/shots/s2-*.png
- [x] S2-R · REVIEW · Sprint S2 review (reviewer opus; design-reviewer for U-10): order-path changes adversarially (caps, throttle, reconcile halt), strategy changes cannot widen risk (skew/spread bounds), A/B numbers honest. Fix P0/P1, then push develop + PR to main and report adverse_share before/after to the owner in Russian.
  owner: reviewer · model: opus · depends: all S2 tasks
  owns: docs/review/s2-review.md
  check: P0 = P1 = 0; PR open with CI green

## Sprint S3 (2026-11-27) - beat adverse selection, then a research loop that takes minutes, not hours

Why: after S2 the bot is stable on paper but loses ~1-1.5 bps per fill. Edge at the fill is ~+2 bps, the 5 s markout ~-3 bps (adverse selection), worst on the slower venues (5 s markout net of fees, 48 h: Binance -1.2, Coinbase -2.4..-3.2, Kraken -4.2..-4.8 bps). Parameter knobs (microprice, toxicity widening, venue offsets, inventory age) moved results by <= 0.5 bps, inside the instance noise. Two structural causes are visible in the code:
1. Quotes are recomputed only on a 500 ms timer (`quoting.cycle_interval_ms`, `quoting/engine.rs` run loop); book updates are only stored. A quote stays stale for up to 500 ms after the market moves.
2. Coinbase and Kraken are quoted around their own (lagging) books, not around Binance, which usually moves first.

Order: wave A is the fast live wins, each measured on the multi-variant stand (`docker-compose.ab.yml`). Wave B is the research loop (backtest) and runs alongside wave A. Wave C needs B.

A/B rule for this sprint (from the S2 lesson): judge a variant against the A/A copy of the control on the same symbol, not against the control itself. Run >= 6 h on both ETH and BTC. Adopt only if the gain beats the A/A gap and has the same sign on both symbols. Record fills, net bps, adverse bps and markout_5s per variant in STATE.

### Wave 0 - close S2
- [x] S3-O00 · OWNER+DEVOPS · Owner merges PR #7 (develop -> main). Read the A/A run (`bash scripts/ab_variants.sh report 2026-11-27T06:30:00Z 2026-11-27T12:30:00Z`) and record the noise floor (|C - control| per symbol) in STATE. That number is the bar for every S3 A/B.
  owner: devops · model: haiku
  check: STATE has the A/A gap per symbol; PR #7 merged (owner)

### Wave A - attack adverse selection live (paper)
- [x] S3-E01 · (not adopted: A/B = noise, see STATE) BE · Event-driven requote. On every book update of a venue, re-run `quote_venue` for that venue when the desired bid/ask moved >= `requote_threshold_bps` from what rests. Keep the timer as the fallback, for refresh, max life and stale checks. Guard: `quoting.min_requote_ms` per venue (default 100), and stay under the existing order-rate cap (45 orders / 10 s per venue). Never exceed it; log and skip when the budget is spent. Config `quoting.event_driven: bool` (default false until the A/B).
  owner: backend-dev · model: sonnet · depends: S3-O00
  owns: crates/bot_core/src/quoting/engine.rs, crates/bot_core/src/config.rs, config/config.yaml, docker-compose.ab.yml
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: unit tests: a book move triggers a requote; min_requote_ms is respected; the order budget is never exceeded; no requote when nothing moved. Clippy and tests pass. A/B on the stand (variant = event_driven on) vs A/A >= 6 h: markout_5s and net bps per symbol; order rate per venue stays below the cap.
- [x] S3-E02 · (not adopted: backtest +0.29 ETH / +0.15 BTC at best, under bar; research/s3_backtest/E02_E03.md) BE · Lead-move side pull (T-04 part 1). When the Binance mid moves >= `pull_move_bps` within `pull_window_ms`, cancel at once the side on Coinbase and Kraken that the move runs into: asks on an up-move, bids on a down-move. Hold it until that venue's mid has caught up to within `pull_catchup_bps` of Binance, or for `pull_max_ms`. The other side keeps quoting. This is an instant pull, not continuous widening (S2-T02 showed widening kills fills). Default off. Also a Binance-only variant: pull its own side on a large-print / OFI spike.
  owner: backend-dev · model: sonnet · depends: S3-E01
  owns: crates/bot_core/src/quoting/**, crates/bot_core/src/config.rs, config/config.yaml
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: unit tests: an up-move pulls the asks on lagging venues, the side is restored on catch-up or after max_ms, and Binance is unaffected. A/B vs A/A >= 6 h: Coinbase and Kraken markout_5s improve and the fill count stays >= 70 % of A/A.
- [x] S3-E03 · (not adopted: backtest +0.11 ETH / +0.08 BTC; research/s3_backtest/E02_E03.md) BE · Lead-venue fair value (T-04 part 2). Quote Coinbase and Kraken around `binance_mid + basis(venue)`, where basis is an EWMA (`basis_halflife_s`) of venue_mid - binance_mid while both books are fresh. Fall back to the venue's own mid when Binance is stale. Spread, skew and size are unchanged. Config `quoting.lead_fair_value: bool`, default off.
  owner: backend-dev · model: sonnet · depends: S3-E01
  owns: crates/bot_core/src/quoting/fair_value.rs, crates/bot_core/src/quoting/engine.rs, crates/bot_core/src/config.rs, config/config.yaml
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: unit tests: basis EWMA, the fallback on a stale lead, Binance quotes unchanged. A/B vs A/A (and E02 + E03 together) >= 6 h on both symbols.

### Wave B - research loop (backtest), alongside wave A
- [x] S3-B01 · QUANT+BE · Backtest engine (F-15). Replay `md_book` and `md_trades` (recorded since 2026-11-23, gaps where the host was down) through the same `QuotingEngine`, risk layer and paper fill matcher in simulated time. Needs a clock abstraction: the engine calls `Utc::now()` ~28 times in `quoting/engine.rs`; inject a `Clock` and keep the live behaviour identical. Binary `bot_core --bin backtest --from --to --config` writes fills and markouts to a scratch DB or CSV, plus the same attribution table as `ab_attribution.sh`. Skip data gaps: no fills across a gap.
  owner: backend-dev (engine/clock) + quant-research (replay, report) · model: opus (clock refactor touches the live path)
  owns: crates/bot_core/src/clock.rs, crates/bot_core/src/bin/backtest.rs, crates/bot_core/src/quoting/engine.rs, crates/shared_core/src/venues/paper.rs, research/s3_backtest/**
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: Parity: replay 2026-11-26 10:00-16:00Z with the control config; fills count and net bps within +-15 % / +-0.3 bps of the live control (bot, bot-btc). One 6 h replay runs in < 5 min. Live tests unchanged and green; clippy clean.
- [x] S3-B02 (delivered as S4-H01 "honest paper = S3-B02": paper.rs FillModel::Queue + 5 queue unit tests, backtest optimistic vs opt_queue vs honest lines in research/s4_honest_paper/REPORT.md; queue fills ETH -77 % count, explained there) · BE · Queue-aware paper fills (F-02). Our order joins the back of the queue at its price level. It fills only after the traded volume at that price exceeds the queue ahead (book size at post time) plus our size. Report both lines, optimistic (today) and queue-aware, in paper and backtest.
  owner: backend-dev · model: sonnet · depends: S3-B01
  owns: crates/shared_core/src/venues/paper.rs, crates/bot_core/src/bin/backtest.rs
  check: unit tests for queue depletion and partial fills; backtest shows both P&L lines; the queue-aware fill count is lower and explained.
- [x] S3-B03 (2026-12-12: 540 runs opt+honest x 8 windows + live E01 window; research/s3_backtest/REPORT.md "S3-B03"; optimistic all +0.33/+0.29, honest = noise, live vs backtest E01 gap 0.38 bps on one window -> gate only on multi-window means; wave A stays off) · QUANT · Wave A in the backtest. Replay E01, E02 and E03 (alone and together) on all recorded days and compare with the live A/B results. Agreement validates the backtest as the gate for later work.
  owner: quant-research · model: sonnet · depends: S3-B01, S3-E01..E03
  owns: research/s3_backtest/**
  check: research/s3_backtest/REPORT.md: per config net, adverse and markout_5s by symbol and venue, and the live vs backtest delta.

### Wave C - models and tuning (needs the backtest)
- [x] S3-T01 · (2026-12-12: not adopted; 480 runs, honest: as_g005 +2.12 ETH / +0.60 BTC bps but +33 % dollar loss and one-window driven; research/s3_as/REPORT.md) · QUANT+BE · Avellaneda-Stoikov quoting (T-01) as `quoting.model: as`; `linear_skew` stays the default. Sigma comes from realised vol, k is fitted per venue from fills, tau is fixed (60 s); clamp to [min, max] spread. Uses or removes the dead `risk_aversion_gamma` knob.
  owner: quant-research (fit) + backend-dev · model: sonnet · depends: S3-B01
  owns: crates/bot_core/src/quoting/**, crates/bot_core/src/config.rs, config/config.yaml, research/s3_as/**
  check: unit tests for the reservation price and half-spread; backtest on all days vs the best wave-A config; live A/B vs A/A only if the backtest wins.
- [~] S3-B04 · (2026-12-12: tuning and hold-out done, nothing adopted, research/s3_tuning/REPORT.md; open: live A/B >= 6 h, needs a bot restart = owner) · (first grid stopped at 315/1536 runs and discarded, see S3-F1..F4; rerun after them, >= 3 replicates per cell unless S3-F1 makes runs identical) · QUANT · Parameter tuning (F-14). Grid or Bayesian search over base spread, max skew, size, requote threshold, quote life and the wave-A knobs. Objective: queue-aware net P&L with a drawdown penalty. Walk-forward folds plus a hold-out day; report the deflated Sharpe for the number of trials.
  owner: quant-research · model: sonnet · depends: S3-B02, S3-B03
  owns: research/s3_tuning/**
  check: REPORT.md with the chosen params, hold-out result and deflated Sharpe; the chosen set A/B'd live vs A/A >= 6 h before it becomes the default.

### Wave F - fixes from the S3 review (docs/review/s3-review.md; before S3-B04 is rerun)
- [x] S3-F1 · BE · S3R-02 deterministic backtest: router on the injected clock, `biased` selects or a seeded RNG in the replay.
  owner: backend-dev · model: opus · owns: crates/bot_core/src/{routing/router.rs,quoting/engine.rs,bin/backtest.rs}
  check: test "two honest replays give identical fills"; the 2026-11-26 03-05Z ETH run twice = same fills.csv (without fill_id)
- [x] S3-F2 · BE · S3R-01 + S3R-12: backtest-only switch so the daily-loss limit does not end a replay; `halted_at` always in
  summary + CSV; orders cancelled on a kill; inventory marked at window end. Live risk behaviour unchanged.
  owner: backend-dev · model: sonnet · depends: S3-F1 · owns: crates/bot_core/src/bin/backtest.rs
  check: a run that loses more than $300 keeps quoting with the switch and reports `halted_at` without it
- [x] S3-F3 · BE · S3R-03 + S3R-04 + S3R-07: latency charged once and venues independent; unknown queue depth is its own state;
  duplicate and old prints dropped; pull budget S3R-05 / S3R-06.
  owner: backend-dev · model: opus · depends: S3-F1 · owns: crates/shared_core/src/venues/paper.rs,
  crates/bot_core/src/{routing/router.rs,quoting/engine.rs,market_data/coinbase.rs}
  check: reviewer probes as tests (80 + 80 ms: both old quotes gone and both new resting by ~160 ms; order below the shown book
  is not filled at-price while its queue is unknown; a repeated trade id fills nothing)
- [x] S3-F4 · QUANT · S3R-08..11, 14: tune.py / grid_agg.py (sort by arrival, report dropped and halted runs, net bps and paired
  statistics, hold-out = days after 2026-12-07 shown for the chosen config only); rerun the honest baseline, correct the claims
  in research/s3_backtest/REPORT.md and research/s4_honest_paper/REPORT.md.
  owner: quant-research · model: sonnet · depends: S3-F2, S3-F3 · owns: research/{s3_tuning,s3_backtest,s4_honest_paper}/**
  check: replicate sd printed next to every delta; corrected reports

### Wave R
- [x] S3-R · REVIEW · Sprint S3 review (reviewer opus). Check adversarially:
  - the event-driven path: order budget, no requote storm on a reconnect burst;
  - the pull logic cannot leave both sides pulled forever;
  - the clock refactor keeps live behaviour;
  - the A/B and backtest numbers are honest.

  Fix P0/P1, push develop and open a PR to main.
  owner: reviewer · model: opus · depends: all S3 tasks
  owns: docs/review/s3-review.md
  check: P0 = P1 = 0; PR open with CI green

Owner-only alongside S3: F-01 Telegram (TELEGRAM_BOT_TOKEN / TELEGRAM_CHAT_ID in .env), SEC-1 (rotate PIN/password, drop MM_DEV_INSECURE). Live trading stays out of scope (gates G0-G11).

## Sprint S4 (2026-12-06) - platform modules (docs/VISION.md, research/mm_research/SUMMARY.md)

Why: research says touch-quoting majors at retail fees does not pay and our paper is optimistic. The owner's goal is skill, not profit: grow the system into a multi-market trading + microstructure analytics platform. Six modules, in order; each ends with a `research/<module>/REPORT.md`, its check, a STATE line, a local commit and a push of `develop`. Paper only: no keys, wallets, orders or accounts anywhere.

- [x] S4-H01 · (backtest done: honest ETH -16.0 / BTC -15.0 bps per fill vs optimistic -1.8 / -1.4, fees dominate; live 3.6 h: honest ETH -14.6 / BTC -16.6 vs optimistic -3.1 / -1.2 bps per fill, in REPORT; eth-o/btc-o stopped) BE+QUANT · Honest paper (= S3-B02). Real retail maker/taker fees per venue (public fee pages; Binance zero-maker eligibility), queue-aware fills (join the back of the displayed queue; move up on trades / cancels ahead; hftbacktest risk-averse model), configurable order and market-data latency. Keep the old model as `MM_PAPER_PROFILE=optimistic`. Re-run the backtest baseline (5 windows x 3 warmups x ETH/BTC) both ways; live paper: honest controls vs optimistic variants `eth-o` / `btc-o`.
  owns: crates/shared_core/src/venues/paper.rs, crates/bot_core/src/{config.rs,main.rs,bin/backtest.rs}, config/config.yaml, docker-compose.ab.yml, research/s4_honest_paper/**
  check: unit tests (queue depletion, trade-through, cancels ahead, arrival post-only reject, overrides); clippy pedantic clean; backtest grid both lines in REPORT.md
- [x] S4-S01 · (OOS IC: Binance own book imb ~0.24 @1 s, Coinbase/Kraken only the Binance lead ~0.3-0.35; capture 0.1-0.56 bps << 7.5+ bps fee; research/s4_signals/REPORT.md) QUANT+FE · Signal analytics: `research/s4_signals/signal_ic.py` (IC, rank IC, R^2 in/out of sample, hit rate, capture vs move size; 0.5/1/5/30 s; per venue and symbol; OFI, cum delta, large prints, microprice, imbalance, Binance lead) + `research_results` table, `GET /api/research/{kind}`, dashboard Research page.
  owns: research/s4_signals/**, research/common/**, migrations/*_research_results.*, crates/dashboard_api/src/{research.rs,serializers.rs,lib.rs}, dashboard/types/index.ts, dashboard/app/research/**, dashboard/components/research/**
  check: OOS table for every venue x symbol; endpoint test; dashboard tsc + lint + build; page shows the table
- [x] S4-L01 · (Gate 3.5 h: spreads 28-46 bps, edge 11-23 bps eaten by 10-29 bps 5 s markout; pre-fee XTEN/ELIZAOS negative, MEME +17; at 10 bps fee only MEME touch +6.6 bps ($9.5); majors -1.3..-1.8 pre-fee; research/s4_longtail/REPORT.md) BE+QUANT · Long-tail venue MM: public-data connector for one tier-2 exchange (MEXC or Gate.io, public WS only), paper MM with wider spreads on 2-3 illiquid / new coins, recorded data, markouts and honest P&L vs majors.
  check: connector tests; recorded data; REPORT.md comparison table
- [x] S4-A01 · (retail taker 57-130 bps vs gaps 0.3-1.2 bps -> no executable cross arb; zero-fee Binance<->Kraken $30-70/h upper bound; funding carry 1-3.5 % net APR; research/s4_arbitrage/REPORT.md) QUANT · Arbitrage module (separate from MM quoting): cross-exchange spot gaps net of taker fees + latency; spot-perp funding / basis carry from public Binance / Bybit / OKX data. Opportunity frequency and size after costs.
  check: REPORT.md with frequency / size tables; dashboard section
- [x] S4-P01 · (3.1 h, 10 rewarded markets: 0-52 prints / 3 h, fills rare, rewards $4-18/day per $600 quote pair on $500-1000/day pools, adverse selection not visible, jump risk unmeasured; research/s4_polymarket/REPORT.md) QUANT · Polymarket paper MM on public CLOB data with liquidity-rewards accounting (current official rules). No wallet, no orders.
  check: REPORT.md: simulated fills, inventory, rewards vs adverse selection
- [x] S4-D01 · (Uniswap v3 ETH/USDC 5 bps 166 d: LVR matches sigma^2/8, fees/LVR ~4 at every width with constant snapshot liquidity (upper bound, JIT missing); Hyperliquid 3.1 h: touch -1.5..-2.1 bps pre-fee on BTC/ETH/HYPE, -5..-8 on NEAR/WIF, net -3..-9 at 1.5 bps maker; research/s4_dex/REPORT.md) QUANT · DEX: (a) Uniswap v3 LP simulator on historical pool data (fees vs LVR), (b) Hyperliquid order-book paper MM on public WS.
  check: REPORT.md for both
- [x] S4-R · docs/S4_SUMMARY.md: what each module taught, numbers, next ideas.

## Sprint S5 (2026-12-06) - Polymarket rewards maker in the platform (docs/S4_SUMMARY.md idea 1)

Why: S4-P01 found the only positive line - Polymarket liquidity rewards ($4-18/day per ~$600 two-sided quote, fills rare,
jump risk unmeasured). S5 moves that Python replay into the Rust platform as a live paper bot with its own terminal page.
**Paper only**: public REST/WS data, no wallet, keys, signing, orders or on-chain calls; the bot has no order-entry code.

Design (ADR-S5, docs/ARCHITECTURE.md section 10): a separate binary `pm_bot` (module tree `crates/bot_core/src/polymarket/`)
running as compose service `pm-bot` on :8082, beside the untouched `bot` / `bot-btc`. It serves its own read-only API + WS
(`dashboard_api::polymarket`, same JWT secret, so the :8080 login token works). Schema = migration 018, applied by
`pm_bot` idempotently via raw SQL (not the sqlx migrator) so the running bots' binaries never see an unknown migration;
their next rebuild applies the same file through the migrator (IF NOT EXISTS everywhere).

- [x] S5-C01 (connector: REST rewards listing + /book, market WS with PING/backoff/resubscribe, YES-unified book, NO prints mirrored; tests on recorded frames) · BE · Public connector: `polymarket/{types,book,connector}.rs`. Gamma/CLOB REST (`/rewards/markets/multi`
  paged: reward rate, min size, max spread, end date, tokens; `/book`: tick, min order size), CLOB market WS (subscribe
  both tokens, PING 10 s, backoff reconnect, resubscribe on a new market set). YES-unified book from the YES token's
  `book` / `price_change`; NO-token `last_trade_price` mapped onto YES (price 1 - q, opposite taker side) - the S4 bug.
  owner: backend-dev · model: opus · tier B
  owns: crates/bot_core/src/polymarket/{mod,types,book,connector}.rs, crates/bot_core/src/lib.rs
  uses: [rule:tests]
  check: `cargo test -p bot_core polymarket::` (event parsing fixtures from the S4 recording, NO mapping, book deltas)
- [x] S5-V01 (queue-aware paper quotes, fills <= print, latency; rewards score/qmin/share/accrual + minute sampler; S4 Python numbers pinned in a test) · BE · Paper venue + rewards: `polymarket/{paper,rewards}.rs`. Queue-aware fills as `paper.rs` honest
  (back of displayed size, prints at our price eat the queue, cancels ahead shrink it, a print through fills, fills <=
  print size), placement latency, maker fee 0. Official scoring: S = ((v - s) / v)^2 x size within v of the size-cut
  adjusted mid, Q_min = max(min(Q1,Q2), max/3) if mid in [0.10, 0.90] else min; one sample per minute at a random
  second; accrual = pool/day x our share / 1440 per sample (crowd = displayed book as one maker -> lower bound).
  owner: backend-dev · model: opus · tier A (money path) · depends: S5-C01
  owns: crates/bot_core/src/polymarket/{paper,rewards}.rs
  check: `cargo test -p bot_core polymarket::` (queue depletion, trade-through, cancels ahead, fill <= print, latency,
  score / qmin / adj mid vs hand-computed values, the S4 Python numbers on one fixture)
- [x] S5-Q01 (targets in band / on tick / not crossing, worst-case cap per side, jump / burst / stale / band / resolution guards with cooldown, selector filters + pool x est. share ranking) · BE+QUANT · Strategy, risk, selector: `polymarket/{strategy,selector}.rs`. Two-sided quotes d cents from
  the adjusted mid inside the reward band (d < v, tick-rounded, never crossing), size = k x min size; inventory cap by
  worst case (long YES loses q x p if it resolves NO, long NO loses q x (1 - p)): the side that grows exposure stops
  past `max_worst_loss_usd`; jump guard: pull both sides for a cooldown on a mid move > `jump_c` within `jump_window_s`,
  on a print burst (> N prints or > X shares in W s), on a stale book, outside the mid band, and from `resolve_buffer_h`
  before the end date. Selector: score = pool $/day x estimated share at our quote vs the live crowd (from `/book`),
  filters (2 outcomes, mid band, end date, max |1d change|), top N, reselect every 6 h keeping markets with inventory.
  owner: backend-dev · model: opus · tier A · depends: S5-V01
  owns: crates/bot_core/src/polymarket/{strategy,selector}.rs
  check: `cargo test -p bot_core polymarket::` (each guard trigger + cooldown expiry, worst-case cap per side, quotes
  inside the band / on tick / not crossing, selector ranking + filters)
- [x] S5-D01 (migration 018: pm_markets + 7 hypertables, applied twice on the dev DB without error; batched writer; pm_bot applies it via raw SQL) · DB · Storage: `migrations/20260101000018_polymarket.{up,down}.sql` - `pm_markets` (plain, upsert),
  hypertables `pm_book` (top 10 per 10 s), `pm_prints`, `pm_quotes` (on change), `pm_fills`, `pm_rewards` (per sample),
  `pm_risk_events`, `pm_pnl` (per minute per market); 1-day chunks, retention 30 days. `polymarket/store.rs` batch writer.
  owner: backend-dev · model: sonnet · tier A (migration) · depends: S5-C01
  owns: migrations/20260101000018_polymarket.*, crates/bot_core/src/polymarket/store.rs
  check: migration applies twice on the dev DB without error (idempotent); writer test-compiles; rows appear in S5-A01 run
- [x] S5-A01 (pm_bot binary + engine, read-only API/WS on :8082 behind the same Host/Origin guard + JWT, compose service pm-bot; live: 2635 rewarded markets listed, 37 scored, 8 quoted, /api/pm/state 200 with JWT / 401 without; bot and bot-btc untouched) · BE · Engine, binary, API + WS: `polymarket/engine.rs`, `bin/pm_bot.rs`, `config/polymarket.yaml`,
  `dashboard_api/src/polymarket.rs` (`/api/health`, `/api/pm/state`, `/api/pm/fills`, `/api/pm/rewards`, `/api/pm/events`,
  `/api/pm/pnl`, `/ws` msgpack `pm_state` 1 Hz + `pm_fill` / `pm_event` on change; Host/Origin guard + JWT), DTOs in
  `serializers.rs` <-> `dashboard/types/index.ts`, compose service `pm-bot` (:8082), Dockerfile builds both binaries.
  owner: backend-dev · model: opus · tier A · depends: S5-Q01, S5-D01
  owns: crates/bot_core/src/polymarket/engine.rs, crates/bot_core/src/bin/pm_bot.rs, crates/bot_core/Cargo.toml,
  config/polymarket.yaml, crates/dashboard_api/src/{polymarket.rs,lib.rs,serializers.rs}, dashboard/types/index.ts,
  docker-compose.yml, Dockerfile.bot
  check: `cargo build/test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`; `pm-bot` healthy,
  `curl :8082/api/pm/state` with a JWT lists markets with live books and quotes; bot / bot-btc untouched (same uptime)
- [x] S5-F01 (page /polymarket: summary KPIs, markets table, book ladder with our quotes + reward band, inventory/worst case, rewards vs trade P&L chart, fills, risk events, selector; NavBar entry; tsc/lint/build green, verified in browser on :3300) · FE · Dashboard page `/polymarket` (terminal style, WidgetGrid panels with salmon title tabs): markets
  (selector score, pool, share, $/day, state), book ladder + our quotes for the selected market, inventory per outcome
  with worst-case loss, fills, rewards accrued vs trade P&L (cumulative chart), risk / jump events. NavBar entry.
  owner: frontend-dev · model: sonnet · tier C · depends: S5-A01
  owns: dashboard/app/polymarket/**, dashboard/components/polymarket/**, dashboard/lib/pmApi.ts,
  dashboard/components/layout/NavBar.tsx, dashboard/lib/pairs.ts
  check: `cd dashboard && npx tsc --noEmit && npx next lint && npm run build`; page verified in the browser on :3300
- [x] S5-R01 (run 20261206T073643Z, 3.03 h: rewards $9.33 vs trade P&L -$0.16, net +$9.17 (~$74/day on ~$780 quoted), 3 fills, peak worst case $10, 5 jump pulls; report.py + REPORT.md) · QUANT · Paper run >= 3 h and report `research/s5_polymarket/REPORT.md`: rewards $ vs trade P&L vs
  inventory risk (worst case, marked), per market; guard triggers; comparison with the S4 replay; limits.
  owner: quant-research · model: sonnet · depends: S5-F01
  owns: research/s5_polymarket/**
  check: REPORT.md tables from the DB; STATE line; plan ticked

## Sprint S6 screener (2026-12-06) - where is market making worth it (docs/S4_SUMMARY.md next idea 2)

Goal: a daily and rolling-intraday per-coin table for tier-2 venues (Gate.io, MEXC) with Binance as the baseline:
median spread, depth at 10 / 50 bps, volume, trade count, volatility, 5 s / 30 s markout of simulated passive touch
fills (S4-L01 rules), the venue's maker fee and the net bps per fill; coins ranked by measured
`edge + markout - fee`, not by quoted spread. New-listing flag / age. PUBLIC REST ONLY: no keys, accounts or orders.
Follows ADR-S5's pattern (separate binary + `dashboard_api` module + dashboard page): ADR-S6 = ARCHITECTURE section 11.
Branch `claude/s6-screener-*` (parallel to S5 on develop and S6-ARB); migration 019, host port 8084.

- [x] S6-SCR-P01 · ARCH · ADR-S6 (ARCHITECTURE section 11) + this plan section.
  owner: architect · model: opus · tier B · depends: none · uses: none
  owns: docs/ARCHITECTURE.md (section 11), docs/plan.md (this section)
  check: `grep -q "ADR-S6" docs/ARCHITECTURE.md`
- [x] S6-SCR-M01 · QUANT · Metrics core `screener/metrics.rs` (pure): spread / depth within x bps / realized vol from a
  book series; touch fill simulation with the S4-L01 rules (order at the touch, back of the displayed queue, re-join on a
  new touch price, prints at our price eat the queue first, prints through fill us, fills capped at the quote size);
  edge vs mid, markout at 5 s / 30 s, net = edge + markout - fee, notional-weighted sums so windows aggregate exactly.
  owner: quant-research · model: opus · tier A (the ranking number) · depends: P01 · uses: none
  owns: crates/bot_core/src/screener/{mod.rs,metrics.rs}
  check: `cargo test -p bot_core screener::metrics` (hand-computed fixtures: queue eat, through fill, cap, markout sign
  for both sides, net, depth bands, vol, horizon past window end dropped)
- [x] S6-SCR-V01 · BE · Venue adapters `screener/venues.rs`: Gate / MEXC / Binance public REST (tickers, symbols +
  listing time, depth 50, trades since last id, server time), universe filter (USDT, tradable, no stables / leveraged
  tokens, 24 h volume floor, top-N), per-symbol maker fee where the venue publishes it (Gate `fee`, MEXC
  `makerCommission`), else the config value.
  owner: backend-dev · model: sonnet · tier B · depends: P01 · uses: none
  owns: crates/bot_core/src/screener/venues.rs
  check: `cargo test -p bot_core screener::venues` (fixture JSON per venue: parse, side mapping, dedupe, filters)
- [x] S6-SCR-D01 · DB · Migration `20260101000019_screener` (`scr_coins` plain, `scr_samples` hypertable 1-day chunks
  90-day retention, `scr_daily` plain), idempotent like 018; `screener/store.rs` (schema, coin upsert, sample insert,
  daily rollup job = one INSERT .. SELECT .. ON CONFLICT for today and yesterday, last-sampled map for the scheduler).
  owner: backend-dev · model: sonnet · tier A (migration) · depends: M01 · uses: none
  owns: migrations/20260101000019_screener.*, crates/bot_core/src/screener/store.rs
  check: migration applies twice on a scratch TimescaleDB without error; `cargo test -p bot_core screener::store`
- [x] S6-SCR-C01 · BE · Collector + binary: `screener/collector.rs` (per venue: universe refresh 30 min, clock offset,
  listing-age lookups, scheduler = new listings first then least recently sampled, K concurrent slots, each samples a
  coin for W minutes polling depth 1 s / trades 2 s, then metrics -> `scr_samples`), `bin/screener.rs`,
  `config/screener.yaml`, compose service `screener` (127.0.0.1:8084), Dockerfile builds it. Bounded load: K and poll
  intervals per venue in config, request weight well under each venue's public limit.
  owner: backend-dev · model: opus · tier B · depends: V01, D01 · uses: none
  owns: crates/bot_core/src/screener/collector.rs, crates/bot_core/src/bin/screener.rs, crates/bot_core/src/lib.rs,
  config/screener.yaml, docker-compose.yml, Dockerfile.bot
  check: `cargo build --workspace`; `cargo test -p bot_core screener::collector` (scheduler priority)
- [x] S6-SCR-A01 · BE · API `dashboard_api/src/screener.rs` on :8084 (Host/Origin guard + JWT as ADR-S5):
  `/api/health`, `/api/scr/status`, `/api/scr/ranking?window=1h|6h|24h|day&date=`, `/api/scr/coin?venue=&symbol=&hours=`,
  `/api/scr/listings?days=`; DTOs `Scr*` in `serializers.rs` <-> `dashboard/types/index.ts`.
  owner: backend-dev · model: sonnet · tier B · depends: D01 · uses: none
  owns: crates/dashboard_api/src/{screener.rs,lib.rs,serializers.rs}, dashboard/types/index.ts
  check: `cargo test -p dashboard_api screener` (JWT, health, empty without DB, foreign host 403)
- [x] S6-SCR-F01 · FE · Page `/screener` (WidgetGrid, salmon-tab panels): status strip, ranked table with filters
  (venue, window, max age, min 24 h volume, min fills; sortable; net coloured), drill-down for the selected coin
  (spread / edge / markout / net over time + daily rows), new listings panel, venue summary. NavBar entry.
  owner: frontend-dev · model: sonnet · tier C · depends: A01 · uses: none
  owns: dashboard/app/screener/**, dashboard/components/screener/**, dashboard/lib/scrApi.ts,
  dashboard/components/layout/NavBar.tsx
  check: `cd dashboard && npx tsc --noEmit && npx next lint && npm run build`; page verified in the browser
- [x] S6-SCR-R01 (first 1.7 h: 154 windows / 152 coins, findings in docs/S6_SCREENER.md; push left to the main session) · QUANT · Live run on real public data (scratch DB, own compose project, main stack untouched),
  page verified with collected rows; first findings in `docs/S6_SCREENER.md` (top / bottom coins per venue, fee effect,
  spread vs markout), limits; workspace build / test / clippy and dashboard checks green; push the branch.
  owner: quant-research · model: sonnet · depends: C01, A01, F01 · uses: none
  owns: docs/S6_SCREENER.md, docs/STATE.md
  check: `cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`; `/api/scr/ranking` non-empty

## Sprint S6-ARB (2026-12-06) - live arbitrage monitor in the platform (S4-A01 "next ideas")

Why: S4-A01 priced arbitrage offline on recorded books (cross gaps 0.3-1.2 bps vs 57-130 bps retail taker round trip,
zero-fee Kraken lag $30-70/h upper bound, funding carry 1-3.5 % net APR). S6-ARB makes it a live, honest monitor:
what is the gap right now, at a size we choose, after both taker fees and a latency haircut, and what would a paper
taker actually have made `latency_ms` later. **Paper / public data only**: public WS books + public REST funding,
no keys, no accounts, no orders; the binary has no order-entry code.

Design (ADR-S6-ARB, docs/ARCHITECTURE.md section 12): a separate binary `arb_bot` (module tree
`crates/bot_core/src/arb/`) on :8083, same pattern as `pm_bot`. It reuses the bot's Binance / Coinbase / Kraken book
connectors (one `Bus` per symbol, since `Orderbook` carries no symbol). Evaluation every 250 ms on the latest books
(stale > 2 s excluded). Read-only API + msgpack WS in `dashboard_api::arbitrage` (same JWT secret). Schema = migration
**020** (`20260101000020_arbitrage`; 019 is left to the parallel S6 screener), applied by `arb_bot` idempotently via
raw SQL like 018. Fees = lowest retail taker tier per venue (`config/arbitrage.yaml`, same numbers as S4).

- [x] S6-ARB-M01 (13 tests: depth walk, cross edge, haircut, triangle both ways + thin leg, carry, episodes, EWMA) · BE+QUANT · Math core `arb/{math,stats}.rs`: depth walk (VWAP for a USD size, partial fill when the
  book is thinner), cross-exchange edge per (symbol, buy venue, sell venue): raw top-of-book gap, VWAP gross at size,
  minus both taker fees and a latency haircut (fixed bps + z x sigma of the two mids over `latency_ms`, EWMA), zero-fee
  what-if; triangular cycle on one venue (USDT>BTC>ETH>USDT and reverse) with depth and 3 taker fees; funding APR /
  basis / net carry APR (round trip amortised over a holding horizon, capital = 1 + 1/leverage); route stats
  (time-in-positive share, episodes, net-bps histogram, $/h upper bound = first-tick net x executable notional per
  episode / hours, as `cross_exchange.py`).
  owner: backend-dev · model: opus · tier A (edge math)
  owns: crates/bot_core/src/arb/{mod,math,stats}.rs, crates/bot_core/src/lib.rs
  check: `cargo test -p bot_core arb::` (hand-computed fee/edge, depth walk, triangular, carry, haircut, episodes)
- [x] S6-ARB-E01 (engine + arb_bot + funding poller + would-trade log + migration 020 + compose project mm-arb; live: 10/10 books fresh, 20 routes, 9 perps, would-trades resolving) · BE · Engine + binary: `arb/{engine,funding,store}.rs`, `bin/arb_bot.rs`, `config/arbitrage.yaml`,
  migration 020 (`arb_route_minute`, `arb_would_trades`, `arb_funding` hypertables, 30-day retention). Funding poller
  (Binance premiumIndex + fundingRate history, Bybit tickers + history, OKX funding-rate / mark / index + history; 30 s,
  history hourly). Paper would-trade log: net > threshold (retail fees) or zero-fee gross > threshold opens a
  hypothetical IOC pair at the signal; its outcome = the same size re-priced on the books `latency_ms` later.
  owner: backend-dev · model: opus · tier A · depends: S6-ARB-M01
  owns: crates/bot_core/src/arb/{engine,funding,store}.rs, crates/bot_core/src/bin/arb_bot.rs, config/arbitrage.yaml,
  migrations/20260101000020_arbitrage.*, Dockerfile.bot
  check: `cargo build/test --workspace`, clippy -D clean; schema idempotency test
- [x] S6-ARB-A01 (router tests JWT/host/WS tag, DTOs synced) · BE · API `dashboard_api/src/arbitrage.rs` (:8083): `/api/health`, `/api/arb/state`,
  `/api/arb/trades`, `/api/arb/funding_history`, `/api/arb/basis_history`, `/ws` msgpack `arb_state` 1 Hz + `arb_trade`;
  Host/Origin guard + JWT. DTOs `Arb*` in `serializers.rs` <-> `dashboard/types/index.ts`.
  owner: backend-dev · model: sonnet · tier B · depends: S6-ARB-E01
  owns: crates/dashboard_api/src/{arbitrage.rs,lib.rs,serializers.rs}, dashboard/types/index.ts
  check: router tests (JWT 401/200, foreign host 403, WS tag); `cargo test --workspace`
- [x] S6-ARB-F01 (tsc/lint/build green, browser-verified live) · FE · Page `/arbitrage` (WidgetGrid, salmon title tabs): summary KPIs, gap heatmap venue x venue per
  symbol (net / gross / zero-fee toggle), route table (time-in-positive, episodes, $/h, histogram), live opportunity
  feed, funding / basis table + funding history chart, triangular cycles, would-trade log with outcomes. NavBar entry.
  owner: frontend-dev · model: sonnet · tier B · depends: S6-ARB-A01
  owns: dashboard/app/arbitrage/page.tsx, dashboard/components/arbitrage/*, dashboard/lib/arbApi.ts,
  dashboard/components/layout/NavBar.tsx
  check: `npx tsc --noEmit && npx next lint && npm run build`
- [x] S6-ARB-V01 (findings in research/s6_arbitrage/NOTES.md) · QA · Live run in a separate compose project (`mm-arb`: scratch TimescaleDB + `arb-bot` on :8083;
  the main stack untouched), dashboard dev server from this worktree, page verified in the browser with live data;
  findings -> STATE + `research/s6_arbitrage/NOTES.md`.
  owner: qa-tester · model: sonnet · depends: S6-ARB-F01
  check: screenshot of /arbitrage with live books, funding rows and would-trade outcomes

## Phase F0 (2026-12-07) - platform blueprint (docs/platform/)
- [x] F0-inv inventory of owner's code, specs and archive -> docs/platform/inventory/
- [x] F0-BP BLUEPRINT.md: layers, ADR-P1..P9 (MarketData/Execution split + Instrument, sync Strategy plugin + hosts, Rust/Python boundary, fee model as data, risk as host service, catalog + DQ gate, terminal via ManualTrader, lab, process model), failure modes, absorption plan, phase plan F1-F5, open owner questions
- [x] F0-STR STRATEGIES.md catalog (MM, grid, order flow, arb/carry, stat-arb, directional, options, ML; evidence, form, phase) + docs/platform/knowledge/ (9 notes)
- [x] F0-FEES FEES.md: 15 venues retail / best tier / MM program, sources dated 2026-12-07, config shape, gaps
- [x] F0-DECK roadmap slides 18-22 appended to the presentation artifact
- [x] F0-OK owner approved blueprint + F1 scope as proposed (2026-12-07: perps Binance USD-M + Bybit + OKX, spot Gate + MEXC; full books ~20 instruments, BBO for the rest; fee tiers retail + 2 VIP + MM program what-if; CScalp hotkeys; bot/bot-btc run until F3)

## Phase F1 (2026-12-07) - data + venues (docs/platform/BLUEPRINT.md ADR-P1, P4, P6)

Why: every later phase (terminal, plugins, lab) needs perps data (books, trades, funding, mark, OI, liquidations) from
more than one venue, a catalog of instruments by liquidity, and fees as data. F1 also answers the open MM question:
where does passive quoting pay once fee tiers (retail, VIP, MM program) are applied.
Scope (owner, 2026-12-07): perps Binance USD-M, Bybit linear, OKX swap; spot Gate, MEXC; full books for ~20 instruments
(T1 + selected T2), BBO for the rest of the catalog; matrix tiers retail + 2 VIP + MM program (what-if).
Process: new binary `platform` (BLUEPRINT ADR-P9) on 127.0.0.1:8085, own compose service; existing containers untouched.
Schema = migration 021, applied idempotently by the binary (pattern of 018-020). Paper / public data only: no keys.

- [x] F1-00 (code + test done; NOT deployed: ships with the next bot + dashboard rebuild) · BE+FE · Daily-loss gauge basis. Finding (2026-12-07): the risk engine is right (equity incl. fees vs
  day-start equity; ETH bot halted 2026-12-06 22:23 UTC at loss 303.84 > 300); the Live page gauge divides the RUN net
  P&L (`pnl.net`) by the daily limit, so it showed 110 % while the daily window was under the limit. Fix: publish
  `daily_pnl` (risk manager window) in `PnLState` and use it in `InventoryRisk.tsx`. Deploy with the next bot rebuild.
  owner: backend-dev · model: sonnet · tier B
  owns: crates/shared_core/src/types/fill.rs, crates/bot_core/src/risk/{manager,pnl}.rs, crates/dashboard_api/src/serializers.rs, dashboard/types/index.ts, dashboard/components/panels/InventoryRisk.tsx
  check: unit test daily_pnl in snapshot; tsc/lint/build
- [x] F1-01 (10 tests, clippy -D clean) · BE · Market types + trait in `shared_core::market`: `VenueId` (string id), `InstrumentId`, `Kind`
  (Spot/Perp/Future/Option/Binary), `Instrument` (tick, lot, min notional, contract size, quote/settle ccy, funding
  interval, status), events `MdEvent` = Book (snapshot/top-N) | Bbo | Trade (aggressor side, venue trade id) | Funding
  (rate, next time, predicted) | Mark (mark, index) | OpenInterest | Liquidation, all with exchange ts + local ts;
  `trait MarketData` (instruments, server_time, subscribe(set of streams) -> event receiver, supported streams).
  owner: backend-dev · model: opus · tier A
  owns: crates/shared_core/src/market/*, crates/shared_core/src/lib.rs
  check: `cargo test -p shared_core market::` (serde round trip, id parsing, Decimal fields)
- [x] F1-02 (8 tests, clippy -D clean; loader in bot_core::platform::fees since shared_core stays parser-free) · BE · Fee model `shared_core::fees`: yaml schedules per venue (tiers, groups, per-symbol overrides,
  `binary_pq` fee fn), lookup `(venue, instrument, tier) -> maker/taker bps`, retail tier always resolvable;
  `config/fees/{binance_spot,binance_usdm,bybit_linear,okx_swap,gate_spot,mexc_spot,hyperliquid,polymarket,kalshi}.yaml`
  from docs/platform/FEES.md with `checked` + `source`.
  owner: backend-dev · model: sonnet · tier A (money)
  owns: crates/shared_core/src/fees/*, config/fees/*
  check: tests: every yaml loads, group/override precedence, rebate sign, Kalshi/Polymarket fee at p=0.5 hand-computed
- [x] F1-03 · BE · Perp connectors implementing `MarketData`: Binance USD-M (`@depth20@100ms`, `@aggTrade`,
  `@markPrice@1s` -> mark + funding, `@forceOrder`, OI REST poll 30 s, `@bookTicker` for BBO), Bybit linear
  (`orderbook.50`, `publicTrade`, `tickers` -> funding/mark/OI, `allLiquidation`), OKX swap (`books5`/`bbo-tbt`,
  `trades`, `funding-rate`, `mark-price`, `open-interest`, `liquidation-orders`). Reconnect with backoff, exchange
  clock offset from `/time` per venue, stale detection. Instruments from exchangeInfo/instruments endpoints.
  owner: backend-dev · model: opus · tier A
  owns: crates/bot_core/src/platform/connectors/{mod,binance_usdm,bybit,okx,clock}.rs
  check: parser tests on recorded fixture messages per stream; live smoke (ignored test / binary flag) rows > 0 per stream
- [x] F1-04 · BE · Spot connectors Gate + MEXC under the same trait (REST polling book 1 s + trades by id, as the
  screener; Gate WS optional), instruments with per-symbol maker fee where published.
  owner: backend-dev · model: sonnet · tier B · depends: F1-01
  owns: crates/bot_core/src/platform/connectors/{gate,mexc}.rs
  check: parser tests; live smoke
- [x] F1-05 (8 tests + live refresh 6158 rows / 5 venues) · BE · Catalog task: refresh 30 min from all connectors -> `platform_instruments` (24 h volume, median
  spread, depth at 10/50 bps, OI, liquidity class T1/T2/T3 by config thresholds, `record_mode` full | bbo | off;
  full = config list of ~20, default: BTC, ETH, SOL, XRP, DOGE perps on all 3 venues + 5 T2 perps on Binance).
  owner: backend-dev · model: sonnet · tier B · depends: F1-03, F1-04
  owns: crates/bot_core/src/platform/catalog.rs, config/platform.yaml
  check: unit tests on classification; catalog rows after one refresh
- [x] F1-06 · BE · Recorder + migration 021 (`platform_instruments`, hypertables `pf_book` (top-20 snapshots, 1 s
  cadence per instrument), `pf_bbo`, `pf_trades`, `pf_funding`, `pf_mark`, `pf_oi`, `pf_liquidations`, `pf_gaps`,
  `pf_clock`; retention 30 d raw books, compression), batched writer, DQ: gap rows on reconnect/sequence gap, clock
  offset rows, per-stream rows/min metric; idempotent schema test.
  owner: backend-dev · model: opus · tier A · depends: F1-03
  owns: crates/bot_core/src/platform/{recorder,dq}.rs, migrations/20260101000021_platform.*
  check: schema idempotency test; `cargo test --workspace`; clippy -D clean
- [x] F1-07 (recording since 2026-12-07 01:53 UTC) · BE+FE · Binary `platform` + compose service `platform` (127.0.0.1:8085) + API (`/api/health`,
  `/api/pf/catalog`, `/api/pf/streams` (venue x stream matrix: rows/min, last event age, clock offset, gaps),
  `/api/pf/fees`, WS msgpack `pf_state` 1 Hz) + page `/data` (catalog table with class/record mode, stream health
  matrix, funding/OI/liquidations panels, fee tiers table). DTOs `Pf*` synced serializers.rs <-> types/index.ts.
  owner: backend-dev + frontend-dev · model: sonnet · tier B · depends: F1-05, F1-06, F1-02
  owns: crates/bot_core/src/bin/platform.rs, crates/dashboard_api/src/platform.rs, Dockerfile.bot, docker-compose.yml,
  dashboard/app/data/*, dashboard/components/data/*, dashboard/lib/pfApi.ts, NavBar
  check: router tests; tsc/lint/build; page verified in the browser with live data
- [x] F1-08 (no venue/class/tier net positive; research/f1_fee_matrix/REPORT.md) · QUANT · MM fee-tier matrix: replay the S4-L01/screener queue model (touch quoting, back of queue,
  markout 5 s / 30 s) over recorded `pf_book` + `pf_trades` (and existing screener samples for T3) per venue x
  liquidity class x fee tier (retail, VIP-a, VIP-b, MM program) -> net bps per fill, fills/h, $/day at $q; report
  `research/f1_fee_matrix/REPORT.md` + dashboard research card.
  owner: quant-research · model: opus · depends: F1-06 (>= 24 h of data)
  check: hand-checked fills on one window; retail column reproduces S4/screener numbers within noise
- [x] F1-V01 (rows > 0 on every subscribed stream; window only 13.9 h of 24, host was off; docs/platform/F1-V01.md) · QA · 24 h live run: every (venue, stream) rows > 0, gap/clock report, catalog sane, page screenshot;
  findings -> STATE.
  owner: qa-tester · model: sonnet · depends: F1-07
  check: SQL counts per stream per venue; screenshot of /data

## Phase F2 (2026-12-07) - manual trading terminal v1, paper only (BLUEPRINT ADR-P1 Execution, ADR-P2 ManualTrader, ADR-P5, ADR-P7)

Why: the manual order-flow terminal is the owner's original goal (docs/platform/inventory/archive.md B, C1-C8, top ten).
Exit (ROADMAP): the owner trades paper by hand in it for a session; every fill is in the journal and in P&L with fees.
Scope status: APPROVED by the owner 2026-12-07: full Phase F2 scope as written (F2-06..F2-15, F2-V02) and the F2-00 decisions.

Decisions (F2-00, recorded in BLUEPRINT ADR-P7 addendum):
- **Own binary + service `terminal` on 127.0.0.1:8086**, not inside `platform`. Reason: the recorder is the long-running
  data asset (24 h acceptance run now, and later runs); terminal iterations must redeploy without restarting it. The
  terminal opens its own public WS for the symbols on screen through the F1 connectors (`MarketData` trait) and reads
  history from `pf_trades` / `pf_book` (recorded instruments) and public REST klines. ADR-P9 "one binary" is relaxed
  here; the StrategyHost of F3 will host `ManualTrader` in the same process as other plugins.
- **One paper engine**: `trait Execution` + `PaperExecution` (ADR-P1) in `bot_core::platform::exec`, generic over
  `MdEvent`s, used by the terminal now and by the F3 host later. No live `Execution` impl exists; no keys anywhere.
- **Order path = tier A**: risk gate before order entry; idempotent client ids persisted before the ack; every intent
  passes the RiskGate (daily loss lock incl. fees, max position, leverage cap, price collar, order rate).
- **Session unlock**: dashboard JWT + PIN once per terminal session -> short-lived terminal token (scope `trade`,
  4 h); every order command carries it plus an idempotency key. All other pages stay read-only (ADR-008).
- Venue order for the terminal: Binance USD-M perps first (owner's market), Bybit / OKX selectable once the ladder works
  (same connectors; deep book is Binance-only in v1).
- Hotkeys default = CScalp map (BLUEPRINT open question 3): A/S limit at best bid/ask, T/Y market buy/sell, R reverse,
  D close, Space cancel all, V stop at cursor, 1-5 size presets, +/- ladder step; remappable later (F2-12).

- [x] F2-00 · PLAN · Scope, decisions above, BLUEPRINT ADR-P7 addendum.
  owner: architect · model: opus · check: plan committed, owner approves or cuts along the way

### Slice A - MVP: trade BTC by hand on paper (ladder + tape + chart + orders + loss lock)
- [x] F2-01 (14 + 4 tests, clippy -D clean; trait is sync + clock-explicit per ADR-P2) · BE · `Execution` trait + `PaperExecution`: `OrderRequest { client_id, instrument, side, qty, kind: Limit{px}
  | Market | StopMarket{trigger}, tif: Gtc | Ioc | PostOnly, reduce_only }`, `ExecEvent` (Ack, Reject{reason},
  PartialFill, Fill, Cancelled, Triggered); fill model: limit rests at the back of the displayed queue, prints at our
  price eat the queue ahead first, trade-through fills, post-only rejects when crossing; market walks the current book
  (top-N, partial when the book is thinner), stops trigger on last trade and become market; reduce-only clamps to the
  position; fees from `config/fees` (tier per account, retail default) maker/taker per fill; latency config; positions
  (avg entry, realized/unrealized vs mark, fees, funding accrual hook) per instrument.
  owner: backend-dev · model: opus · tier A (order path)
  owns: crates/shared_core/src/market/exec.rs, crates/bot_core/src/platform/exec/*
  check: unit tests per fill rule (queue ahead, trade-through, post-only reject, market walk + partial, stop trigger,
  reduce-only clamp, fee sign maker/taker, avg price on add/reduce/flip); clippy -D clean
- [x] F2-02 (9 tests + DB test on scratch Postgres; clippy -D clean) · BE · `ManualTrader` account + `RiskGate` + persistence: account (deposit, default 10 000 USDT paper, fee
  tier), RiskGate (daily loss lock default 5 % of day-start equity incl. fees and funding -> lock until next UTC day,
  optional profit lock, max position notional, leverage caps 5x alts / 20x BTC-ETH, price collar vs mid, order rate,
  kill), migration 022 (`tm_accounts`, `tm_orders`, `tm_fills`, `tm_risk_days`, `tm_events`), client ids persisted before
  the ack, restore open orders/positions on restart without duplicates.
  owner: backend-dev · model: opus · tier A · depends: F2-01
  owns: crates/bot_core/src/platform/terminal/{account,risk,store}.rs, migrations/20260101000022_terminal.*
  check: tests: lock triggers at the limit incl. fees and blocks new intents (reduce-only/close still allowed), resets at
  UTC day, leverage cap, collar, restore idempotency; schema idempotency test
- [x] F2-03 (5 router + 2 engine tests; workspace tests green; container healthy; live smoke: market fill 5 bps taker, replay idempotent, close reduce-only, rows in tm_*; platform untouched) · BE · Binary `terminal` + API + WS + compose service (127.0.0.1:8086): subscribe on demand (symbol picked
  in the UI -> Book + Trades + Mark + Funding + OI streams via the F1 connector; idle symbols dropped after 5 min),
  REST `/api/health`, `/api/tm/{instruments,account,orders,fills,positions,klines}`, `POST /api/tm/unlock` (JWT + PIN ->
  trade token), `POST /api/tm/order`, `/cancel`, `/cancel_all`, `/close`, `/reverse` (trade token + idempotency key);
  WS msgpack topics per symbol: `tm_book` (<= 20 Hz), `tm_trades` (50 ms batches), `tm_account` (on change + 1 Hz),
  `tm_exec` events. DTOs `Tm*` synced serializers.rs <-> types/index.ts.
  owner: backend-dev · model: sonnet · tier A (order entry) · depends: F2-02
  owns: crates/bot_core/src/bin/terminal.rs, crates/bot_core/src/platform/terminal/{feed,mod}.rs,
  crates/dashboard_api/src/terminal.rs, serializers.rs (Tm*), docker-compose.yml (terminal service)
  check: router tests (401 without JWT, 403 order without trade token, idempotent replay returns the same order);
  `cargo test --workspace`; clippy -D clean; container healthy; `platform` container NOT restarted
- [x] F2-04 · FE · `/terminal` page v1: canvas DOM ladder (price rows at tick step, bid/ask sizes, best bid/ask, spread,
  own orders and stops on rows, position entry line + live PnL), click-to-trade (left = buy limit, right = sell limit,
  shift = stop), hotkeys (CScalp map, focus-safe), size presets 1-5 (coin or USDT), order panel, position/PnL bar with
  fees, open orders list, tape panel (buy/sell colors, size column), unlock dialog (PIN), lock banner when the daily loss
  lock is on, symbol picker (catalog perps). Read-only rule of ADR-008 kept for every other page.
  owner: frontend-dev · model: sonnet · tier A (order entry UI) · depends: F2-03
  owns: dashboard/app/terminal/*, dashboard/components/terminal/*, dashboard/lib/tmApi.ts, dashboard/stores/terminalStore.ts, NavBar
  check: tsc/lint/build; browser: unlock, buy limit by click, market by hotkey, cancel all, fill shows in position and
  fills list with fee; lock banner after a forced loss in a test account
- [x] F2-05 (klines parse + API tests; browser: history + live bar, fill markers, entry line) · FE+BE · Linked candle chart v1 next to the ladder: lightweight-charts, M1 default, history from public REST
  klines through the terminal API, live bar from trades, own fills + entry/SL/TP lines overlay, symbol linked to the ladder.
  owner: frontend-dev · model: sonnet · tier B · depends: F2-04
  owns: dashboard/components/terminal/Chart*.tsx, crates/bot_core/src/platform/terminal/klines.rs
  check: tsc/lint/build; chart shows history + live bar; a paper fill appears as a marker
- [x] F2-V01 (PASS, docs/QA.md ## F2; condensed agent session, owner session moves to F2-V02) · QA · Slice A acceptance: owner (or QA on the owner's behalf) runs a 30-min paper session on BTCUSDT:
  limit/market/stop/cancel/reverse/close by hotkeys, fills vs tape plausibility (no fill without a print at or through
  the price), fees match the retail tier, loss lock fires on a test account, restart restores orders without duplicates.
  owner: qa-tester · model: sonnet · depends: F2-05
  check: QA note in docs/QA.md (F2 section) with screenshots; findings -> STATE

### Slice B - order flow (the reason the owner uses ATAS/CScalp)
- [x] F2-06 (7 unit + 3 parser tests, live smoke 3/3: 199-200 of 200 levels == REST) · BE · Deep local book for Binance USD-M: REST snapshot (`/fapi/v1/depth?limit=1000`) + `@depth@100ms` diffs
  with `U/u/pu` continuity, resync + `Gap` on break; ladder aggregation steps (1x/5x/10x/50x tick) server-side;
  per-row resting-order age; book frames delta-encoded to the UI (<= 20 Hz).
  owner: backend-dev · model: opus · tier B · depends: F2-03
  owns: crates/bot_core/src/platform/connectors/binance_depth.rs, crates/bot_core/src/platform/terminal/book.rs
  check: parser + continuity tests on recorded fixtures (gap -> resync); live smoke: local book == REST snapshot within 1 s
- [x] F2-07 (2 density + 2 iceberg tests; live BTC: tm_density 2 Hz, tm_iceberg events, ladder big/huge + T touches + ICE; ETH thresholds k x median) · BE+FE · Densities and icebergs on the ladder: big/huge thresholds per symbol (auto = k x median level size or
  x avg 5-min traded volume, manual override), colors + optional sound, density age and touch count; iceberg suspect =
  prints at a price exceed the displayed size there and the level refills (min size, multiplier); horizontal
  volume-at-price histogram on the ladder (session).
  owner: backend-dev + frontend-dev · model: opus · tier B · depends: F2-06
  owns: crates/bot_core/src/platform/indicators/{density,iceberg}.rs, dashboard/components/terminal/Ladder*.tsx
  check: unit tests on synthetic books/prints (refill = iceberg, plain fill != iceberg); browser shows markers on BTC/ETH
- [x] F2-08 (9 indicator + 3 flow + 1 router tests; live: 1 h BTC 141k prints -> 61 bars in 0.6 s, cells sum = bar volume) · BE · Shared indicators (ADR-P2 `Indicator`, deterministic): footprint bars (time/tick/range bars; bid x ask
  per price at a price step, delta, volume, POC, value area 70 %, imbalances ratio 150 % + min diff + stacked >= 3),
  CVD (per bar + cumulative, session reset option), volume profile (session / custom range, POC, VA); backfill from
  `pf_trades` for recorded instruments, live from the trades stream.
  owner: backend-dev · model: opus · tier B · depends: F2-03
  owns: crates/bot_core/src/platform/indicators/{footprint,cvd,profile,mod}.rs, terminal API `/api/tm/footprint`, `/profile`
  check: known-answer tests on hand-built prints (POC, VA bounds, imbalance and stacked flags, CVD sign by aggressor)
- [x] F2-09 (browser BTC 1m: 61 bars, cells == bar volume on all bars via API, CVD + OI panes, profile) · FE · Footprint chart (canvas): cells bid x ask / delta / volume modes, POC + VA marks, imbalance highlight,
  per-bar delta and volume rows, CVD pane + OI pane under it, volume profile on the right; linked to the ladder symbol.
  owner: frontend-dev · model: sonnet · tier B · depends: F2-08
  owns: dashboard/components/terminal/{Footprint,Cvd,Oi,Profile}*.tsx
  check: tsc/lint/build; browser on BTCUSDT M1: cells sum to bar volume (spot-check vs API), CVD moves with the tape
- [x] F2-10 (3 node tests on dashboard/lib/tape.ts; browser min 10k USDT: 131 rows, 0 non-liq below the min, 42 aggregated rows; aggregation is client-side, no tape.rs needed) · BE+FE · Tape filters: min size (coin / USDT), aggregation of same-ms same-side prints, big-print highlight,
  tape speed (prints/s and USDT/s with a short sparkline), liquidation prints in the tape (perps).
  owner: frontend-dev · model: sonnet · tier B · depends: F2-04
  owns: dashboard/components/terminal/Tape*.tsx, crates/bot_core/src/platform/terminal/tape.rs
  check: tsc/lint/build; unit test on aggregation; browser filter hides prints under the threshold
- [x] F2-11 (2 known-answer percentile tests + router test; live 5m/1d top 20 %: 17/84 bars listed and marked on the footprint) · BE+FE · Cluster search: bars whose volume / delta is in the top X % (1/5/10/20) of the last N days for the
  symbol (from `pf_trades`, recorded instruments), by candle direction and time of day; marks on the footprint and a list.
  owner: backend-dev + frontend-dev · model: sonnet · tier B · depends: F2-08, F2-09
  owns: crates/bot_core/src/platform/indicators/cluster_search.rs, terminal API `/api/tm/clusters`, dashboard/components/terminal/ClusterSearch*.tsx
  check: known-answer percentile test; browser marks match the list

### Slice C - workspace and discipline
- [x] F2-12 (router test + 6 node tests on lib/workspace.ts; live: tm_layouts/tm_symbol_settings rows, red group retargets 3 charts + ladder/tape/footprint, layout + intervals survive reload and a fresh browser) · FE+BE · Linked M1/M5/H1 charts + saved layouts: grid workspace (ladder, tape, footprint, 1-6 charts),
  color link groups (changing the symbol in one widget retargets its group), named layouts and per-symbol settings
  (ladder step, thresholds, size presets, hotkey map) stored server-side (`tm_layouts`, `tm_symbol_settings`).
  owner: frontend-dev · model: sonnet · tier B · depends: F2-05, F2-09
  owns: dashboard/components/terminal/Workspace*.tsx, crates/dashboard_api/src/terminal.rs (layout routes), migration 022 tables
  check: tsc/lint/build; layout survives reload and a second browser; link group retargets 3 widgets
- [x] F2-13 (4 node tests on lib/positionMath.ts, hand-computed incl. fees + lot rounding; browser ETH: 6.038 = 99.99 / 16.558, use size -> strip, SL line drag resizes, pick on chart) · FE · Position calculator + position tool: deposit, risk %, entry, SL, TP -> size (coin / USDT / contracts
  rounded to lot), loss at SL incl. taker fees, gain at TP, RR, leverage needed; "use size" fills the order panel;
  drag tool on the chart draws entry/SL/TP with the same math.
  owner: frontend-dev · model: sonnet · tier B · depends: F2-05
  owns: dashboard/components/terminal/{PositionCalc,PositionTool}*.tsx, dashboard/lib/positionMath.ts
  check: unit tests on positionMath (hand-computed cases incl. fees and lot rounding); tsc/lint/build
- [x] F2-14 (3 journal round-trip tests + router; scratch qa_lock14: lock fired at -1.01/-1.00, day_stats net -1.178 == daily_pnl; owner strip 9 trades net -0.94 == P&L; lock-screen browser check on a test account moved to F2-V02, see STATE) · FE+BE · Daily discipline UI: lock screen when the loss lock fires (reason, time to unlock, no override from
  the UI), optional profit lock, daily stats strip (P&L incl. fees, trades, win rate, max DD, % of the limit used).
  owner: frontend-dev · model: sonnet · tier A (risk display) · depends: F2-04
  owns: dashboard/components/terminal/{LockScreen,DayStats}*.tsx
  check: tsc/lint/build; browser on a test account: lock screen appears at the limit and order buttons are disabled
- [x] F2-15 (journal.rs round-trip tests incl. partial exits + flip, excursions test, router test; 3 node tests lib/journal.ts; browser: 9 owner trips, MAE/MFE from pf_trades, note saved -> R -0.19 + setup review) · FE+BE · Trade journal: round trips built from fills (entry/exit, size, P&L gross / fees / net, R multiple,
  duration, MAE/MFE from trades), tags by setup (density bounce, breakout, false breakout, CVD divergence, other), notes
  + emotion log (IF/THEN, "what could I do better"), chart snapshot link, weekly review (stats by setup / hour / weekday),
  CSV export; page `/terminal/journal`.
  owner: backend-dev + frontend-dev · model: sonnet · tier B · depends: F2-02, F2-04
  owns: crates/bot_core/src/platform/terminal/journal.rs, migration 022 `tm_journal`, dashboard/app/terminal/journal/*
  check: unit test round-trip building (partial exits, flip); tsc/lint/build; browser shows the session's trades
- [x] F2-V02 (QA + reviews 2026-12-07; closed 2026-12-12: owner paper session done, lock screen seen in a browser on scratch account qa_lock, docs/QA.md) · QA · Phase exit: owner trades a paper session using ladder + footprint + linked charts; every fill in the
  journal and in P&L; review (reviewer + security-reviewer on the order path and trade token).
  owner: qa-tester + reviewer · model: opus · depends: all F2
  check: QA note + review findings closed; screenshots in docs/screenshots/terminal/

Later (not F2): liquidity heatmap and resting-order history (C5), density/activity screeners (C7), price/level/density
alerts (C9), drawing objects per symbol, tick/range/seconds bars beyond the footprint, cross-venue book aggregation,
Bybit/OKX deep books.

## Phase F3 (2026-12-12) - strategy runtime (docs/platform/BLUEPRINT.md section 5)

Why: a new bot today means a new binary with its own connectors, store, risk and API. F3 gives one `Strategy` trait, one
live host and one replay host over the same paper engine, so a bot is one Rust module plus a params file.
Goal = architecture and skill, not profit: every MM variant loses ~14 bps per fill under honest paper
(research/s3_backtest, research/s3_as), and no task below is gated on P&L.
Exit (BLUEPRINT): MM, grid, CVD divergence and pairs run in paper in one host; MM parity report vs the old `bot`.
**PAPER ONLY**: the only `Execution` is `PaperExecution`; no keys, no live code path; gates G0-G11 stay closed.

What exists (read in code 2026-12-12):
- Reusable as is: `MarketData` connectors (5 venues), sync clock-explicit `Execution` + `PaperExecution`, `Account` +
  `RiskGate` + `tm_*` store (write-ahead client ids, restore, UTC-day loss lock), indicators (CVD, footprint, density).
- MM = `QuotingEngine`: decision logic is almost pure, but wired to the async `Bus` (tokio timers, `run_mode().await`,
  `order_cmd_tx`, `Uuid::new_v4` ids). Risk sits outside it in `Router` + `RiskManager`; regime comes from a task in `main.rs`.
- `bin/backtest.rs` replays only that engine, only `md_book` / `md_trades`, with the older `PaperVenueClient`.

Where the blueprint and the code differ (the plan follows the code):
1. MM is **spot on Binance + Coinbase + Kraken**; the platform has no `MarketData` connector for any of them and no fee
   yaml for Coinbase / Kraken -> F3-14.
2. "Backtest = live paper on old data, by construction" holds for the code, not for the data: `pf_book` is sampled to 1 s
   (live 100 ms), only 20 perps have book + trades, `pf_mark` / `pf_funding` / `pf_oi` have no `ts_local`, `pf_gaps` is empty
   across host downtime. Byte-exact replay therefore needs a capture of the host's own inputs -> F3-04.
3. Two paper engines with different fill rules: a print through our price fills the WHOLE order in `PaperVenueClient`, but at
   most the print size in `PaperExecution`. Closed-loop MM results will differ for that reason alone -> F3-17 isolates it.
4. `PaperExecution` has one latency and one fee-tier name for all venues, and scans all retained orders per event -> F3-08.
5. `RiskGate` has no order-notional, open-order, drawdown or two-sided collar check (`RiskManager` has all of them) -> F3-07.
   The ADR-P5 "mandatory stop on every position" for `ManualTrader` was never built; out of scope here, listed under Later.
6. Removing the `bot` containers would also stop `md_*` recording, the `signals` table, the dashboard login (:8080) and the
   Live page. Parity alone does not make them removable -> owner question Q3.
7. `md_book`, `md_trades` and `signals` have **30-day retention**: the oldest S3 window (2026-11-23) is dropped around
   **2026-12-23** -> F3-01 goes first.

Decisions:
- **Own binary + service `strategy_host` on 127.0.0.1:8087**, as F2 did for `terminal`. Rejected: inside `platform`
  (ADR-P9), every strategy deploy would restart the recorder. Proposed addendum in ADR-P9.
- **One synchronous `InstanceCore` per instance, two thin hosts.** The core owns strategy, gate and paper engine and consumes
  an ordered list of inputs (market event, tick, operator command, storage refusal). Live and replay differ only in who feeds
  it. Rejected: async strategies on a paused tokio runtime (today's backtest), order then depends on the scheduler.
- **Runtime clock** = receive time + measured venue offset, never moving backwards. Rejected: raw `ts_local` (host drifts ~57
  ms/h and jumps) and raw exchange time (loses arrival order). Staleness uses the host's monotonic receive clock (known trap).
- **Two kinds of replay.** Capture file (exact inputs, bounded, on demand) proves live == replay byte for byte; `pf_*` /
  `md_*` history is for research. Rejected: recording full-rate books for everything (already ~9-10 GB/day).
- **Deterministic ids** `<instance>-<generation>-<seq>`, generation + 1 per start and persisted first (G3). Rejected: UUIDs.
- **One paper sub-account per instance**, stored in the existing `tm_*` tables with account `st:<instance>`; only
  instance-level data gets new tables (migration 023). Rejected: a second `st_orders` / `st_fills` set with the same code.
  Known simplification: instances do not compete with each other for the same printed volume.
- **`ManualTrader` stays in `terminal`** but shares the generalised gate and account. Rejected: moving it, the trading UI
  would restart with every strategy deploy.
- **Plugins are modules** in `bot_core::platform::strategies` + static registry. Rejected for now: a `strategies` crate, it
  needs indicators and runtime split out of `bot_core` first. Plugins own their indicator objects (same types as the terminal).
- **Wrap MM, do not rewrite it**: extract a sync `QuotingCore`; the old `bot` keeps its async shell over the same core.
- **Daily loss = lock until next UTC midnight** (as `Account`); drawdown = kill until cleared by PIN. The old bot's daily loss
  is a persisted kill. At about -$225 per 6 h (S3, ETH) the $300 limit trips roughly every 8 h, so "running" in exit checks
  includes "locked by its own daily limit and resumed next UTC day".

MM parity = four levels, each with its own tolerance (never P&L on one window):
| Level | Compared | Tolerance |
|---|---|---|
| L1 refactor | old `backtest` before / after `QuotingCore` (8 windows x ETH/BTC, warmup 30) | fills identical except random ids |
| L2 decisions | order commands of old engine vs plugin on the same events with the same scripted fills (open loop) | >= 99.9 % identical (cycle, venue, side, price, size); every mismatch listed with its cause |
| L3 closed loop | old `backtest` vs `replay`, honest profile, mean of 8 windows x 3 warmups per pair | orders +-5 %, fills and notional +-10 %, venue share +-5 pp, edge +-0.3 bps, 5 s markout +-0.5 bps; net bps shown with its standard error, not gated |
| L4 live | `mm-eth` / `mm-btc` vs `bot` / `bot-btc`, >= 3 windows of up to 6 h, both sides not halted | orders/h +-10 %, fills +-20 %, edge +-0.5 bps |

An L3 miss is acceptable only if replaying the OLD command stream through `PaperExecution` shows the same gap (then it is the
fill model, not the port). Tolerances are fixed now; changing one after seeing results needs a line in the report saying so.

Rules for every task:
- A test filter that matches 0 tests is a FAIL (`cargo test` exits 0 on it). Host test binaries may be quarantined by the AV:
  run the same command in `rust:1-bookworm` with volume `mm-target` (known trap).
- Never rebuild volume `mm-t2` or start heavy replays while an S3 sweep runs (`docker ps`).
- Deploy with `docker compose up -d --build --no-deps strategy-host` (or `dashboard`) only. A bare `up --build` would recreate
  `platform`, `bot` and `bot-btc`. Prove it: `docker inspect -f '{{.State.StartedAt}}'` of those three is unchanged.
- TDD on tier A. Parallel groups `[P gN]` have disjoint `owns`. Agents in a group do not tick or edit STATE; the orchestrator does.

Owner questions (nothing is blocked from starting; defaults apply until answered):
- **Q1 paper risk limits** (your decision per gate G1). Default per instance: deposit $10,000, max position $5,000 (pairs: per
  leg), max order $1,000 (CVD and pairs: $5,000), daily loss 3 %, max drawdown 20 % -> kill; whole host: gross exposure
  $40,000, daily loss $1,500 -> stop all. Needed before F3-V04.
- **Q2 parity on ETH**: was `bot` (ETH) ever resumed after its 2026-12-06 halt? If not, resuming needs your PIN. Default: agents
  never enter the PIN for `bot`; L4 then covers BTC only and the report says so. Needed before F3-V03.
- **Q3 old containers after parity**: default = `bot` / `bot-btc` keep running through all of F3; retirement becomes its own task
  after the `md_*` recorder, login and Live page have a new home.

- [x] F3-00 · PLAN · This section + proposed addenda in BLUEPRINT ADR-P1, P2, P3, P5, P9.
  owner: architect · model: opus · depends: -
  owns: docs/plan.md (this section), docs/platform/BLUEPRINT.md
  uses: router finance/trading-live, docs/platform/BLUEPRINT.md
  check: `grep -c "Addendum (F3-00" docs/platform/BLUEPRINT.md` prints 5

### Slice A - walking skeleton: trait + host + one trivial plugin, live paper and replay
- [x] F3-01 [P g1] · QUANT · Freeze the parity data before retention drops it. Copy `md_book`, `md_trades`, `signals` for the 8
  windows of `research/s3_backtest/windows.txt` (each from 60 min before `from`, both symbols) into plain tables in schema
  `golden` (no hypertable, no retention), measuring size first; `backtest` reads them through `search_path` in `--db-url`, no
  code change. Record the L1 baseline from the current `develop` commit: normalised hash of `fills.csv` (without `fill_id`) per run.
  **Deadline 2026-12-22.** The data freeze can start now (the S3-B04 sweep was stopped). The hash baseline needs S3-F1: the honest
  backtest is not deterministic today (S3R-02), so L1 "identical fills" cannot be checked before it. Take it after S3-F3.
  **Status 2026-12-12: data freeze DONE** (`freeze.sh verify`: 48 of 48 table windows equal to the source). Hash baseline DONE the same day:
  16 runs recorded at commit cfdeeba, a second run gives the same 16 hashes.
  owner: quant-research · model: sonnet · tier B · depends: F3-00, end of the S3-B04 sweep
  owns: research/f3_parity/{freeze.sql,freeze.sh,baseline.sh,baseline_hashes.txt,README.md}
  uses: stack:postgres, stack:docker-compose, research/s3_backtest/REPORT.md
  check: `bash research/f3_parity/baseline.sh verify` (row counts golden == source per window; a second run gives the same 16 hashes)
- [x] F3-02 [P g1] · BE · The contract. `trait Strategy { meta, subscriptions, on_start, on_event, on_stop, snapshot, restore }`,
  sync. `Event` = Market(MdEvent) | Exec(ExecEvent) | Refused{client_id, reason} | Timer(id) | Stale / Fresh(instrument) |
  Locked / Unlocked. `Ctx`: `now()`, book / mark / position / open orders / equity / instrument metadata, `submit` (returns the
  deterministic client id), `cancel`, `cancel_all`, `set_timer`, `metric`, `log`; no I/O, no wall clock. `StrategyMeta` (name,
  category, version, params JSON schema), `InstanceCfg` (id, strategy, params, instruments, deposit, fee tier per venue,
  limits, latency, warmup), static registry. Creates EMPTY stub files for every later module of `runtime/` and `strategies/`,
  already declared and registered as "not implemented", so no later task edits a `mod.rs` or the registry.
  owner: backend-dev · model: opus · tier A · depends: F3-00
  owns: crates/bot_core/src/platform/mod.rs, crates/bot_core/src/platform/runtime/{mod,strategy,ctx,event,config}.rs (+ stubs),
  crates/bot_core/src/platform/strategies/{mod,registry}.rs (+ stubs)
  uses: skill:test-driven-development, stack:rust, rule:tests, BLUEPRINT ADR-P2
  check: `cargo test -p bot_core --lib platform::runtime && cargo clippy --workspace --all-targets -- -D warnings` (ids are
  deterministic; bad params rejected with the field name; a grep test fails on `Utc::now|Instant::now|new_v4|thread_rng` in `strategies/`)
- [x] F3-03 · BE · `InstanceCore`: one `step(input)` = advance clock -> paper engine -> exec events to the strategy -> strategy
  event -> intents -> existing `RiskGate` / `Account` -> results queued as events, until the queue is empty (bounded, else the
  instance stops). Intents come back to the host BEFORE execution so it can persist them first. Due timers fire in (time, id)
  order. Panics are caught and stop only this instance. Warmup mode feeds events with intents muted. Every input, intent,
  refusal and fill goes to a decision log with a running digest. Plus the trivial plugin `probe`: every N s one post-only buy at
  the best bid, cancel after M s, close at market when filled.
  owner: backend-dev · model: opus · tier A (order path) · depends: F3-02
  owns: crates/bot_core/src/platform/runtime/{core,testkit}.rs, crates/bot_core/src/platform/strategies/probe.rs
  uses: skill:test-driven-development, stack:rust, rule:tests
  check: `cargo test -p bot_core --lib platform::runtime::core && cargo test -p bot_core --lib platform::strategies::probe` (incl.
  a test that the gate is the only way to `Execution::submit`, and that an event loop between plugin and engine is cut)
- [x] F3-04 [P g2] · BE · `ReplayHost` + binary `replay --instance <yaml> (--capture <file> | --from --to [--warmup-mins N])
  --out <dir> [--source pf | md]` (`md` stays a stub until F3-14). Capture format: length-prefixed msgpack of core inputs, header with instance config + git sha, size and time
  cap. `pf_*` source: chunked read-only loader, runtime clock from `ts_local` + `pf_clock` (tables without `ts_local` use `ts`),
  total order (time, stream, venue, symbol, seq / trade id), holes detected from timestamps (> 5 s without rows) -> Stale +
  cancel, never bridged. Outputs `fills.csv`, `decisions.log`, `summary.json` with the digest. Commit one small BTCUSDT fixture.
  owner: backend-dev · model: opus · tier A · depends: F3-03
  owns: crates/bot_core/src/platform/runtime/{replay,source_pf,capture}.rs, crates/bot_core/src/bin/replay.rs,
  crates/bot_core/tests/replay_determinism.rs, crates/bot_core/tests/fixtures/f3/*
  uses: skill:test-driven-development, stack:rust, stack:postgres, docs/platform/F1-V01.md
  check: `cargo test -p bot_core --test replay_determinism` (two replays of the fixture: identical digest and byte-identical
  `fills.csv`; shuffled equal-time input rows: same digest; a 60 s hole: no resting order and no fill across it)
- [x] F3-05 [P g2] · DB · Migration 023, idempotent, applied raw by the binary (pattern 018-022): `st_instances` (config, params hash,
  lifecycle candidate | paper | retired, desired state, generation, kill state + reason), `st_snapshots` (latest strategy JSON),
  `st_events`, `st_equity` (1/min), `st_markouts`, `st_host` (global kill). Store: bump generation, batched write-ahead of one
  step's intents in one transaction, read / write of all tables; orders, fills, positions, risk days reuse `terminal::store`.
  owner: backend-dev · model: sonnet · tier A (data) · depends: F3-03
  owns: migrations/20260101000023_strategies.{up,down}.sql, crates/bot_core/src/platform/runtime/store.rs
  uses: skill:test-driven-development, stack:postgres, rule:tests
  check: `ST_TEST_DATABASE_URL=<scratch db> cargo test -p bot_core --lib platform::runtime::store -- --include-ignored` (schema applied
  twice; a reused client id is refused; `terminal` accounts untouched)
- [x] F3-06 · BE · Live `StrategyHost` + binary `strategy_host` + compose service `strategy-host` (127.0.0.1:8087). One subscription
  per venue shared by all instances, one task per instance with a bounded queue (overflow = that instance goes Stale and
  resyncs; market data is never silently dropped), ticks, write-ahead before execution, fills stored in one transaction,
  optional capture, connectors built by one factory function (F3-14 adds the spot venues there), `/api/health` + read-only `GET /api/st/instances` (JWT). Config `config/strategies.yaml` (host) +
  one file per instance in `config/strategies/`. Refuses to start on any execution mode other than paper.
  owner: backend-dev · model: opus · tier A · depends: F3-04, F3-05
  owns: crates/bot_core/src/platform/runtime/host.rs, crates/bot_core/src/bin/strategy_host.rs, crates/dashboard_api/src/{strategies,lib}.rs,
  crates/bot_core/src/platform/connectors/mod.rs,
  config/strategies.yaml, config/strategies/probe*.yaml, docker-compose.yml, Dockerfile.bot
  uses: skill:test-driven-development, stack:rust, stack:docker-compose, rule:api, module:error-monitoring#build
  check: `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && docker compose config -q` (router test 401
  without JWT; test "non-paper mode refuses to start")
- [x] F3-V01 · QA · Slice A acceptance: two `probe` instances with identical params run >= 1 h on BTCUSDT perp. A/A: both have the
  same fills. Capture of that hour replayed: digest equals the live digest. Every order has a `tm_orders` row created before its
  first event. `platform`, `bot`, `bot-btc` start times unchanged.
  owner: qa-tester · model: sonnet · depends: F3-06
  owns: docs/QA.md (new section F3), research/f3_parity/v01_check.sh
  uses: module:error-monitoring#qa, stack:docker-compose
  check: `bash research/f3_parity/v01_check.sh` exits 0 (A/A, live digest == replay digest, write-ahead order, container start times)

### Slice B - risk, kill, failures, restore (before any real plugin trades)
- [x] F3-07 [P g3] · BE · Generalise risk (ADR-P5). Move `RiskGate` + `Account` to `platform::account`, `terminal` re-exports them and
  its behaviour does not change (its tests pass unedited). New optional limits, off for the terminal: max order notional, max
  open orders per venue / total, orders per window, two-sided collar (bps from reference), instrument whitelist, max drawdown
  -> kill. Position check keeps counting resting orders. Every refusal has a stable code the strategy receives.
  owner: backend-dev · model: opus · tier A (risk) · depends: F3-V01
  owns: crates/bot_core/src/platform/account/*, crates/bot_core/src/platform/mod.rs, crates/bot_core/src/platform/terminal/{account,risk,mod}.rs,
  crates/bot_core/src/platform/runtime/core.rs
  uses: skill:test-driven-development, rule:tests, BLUEPRINT ADR-P5
  check: `cargo test -p bot_core --lib platform::account && cargo test -p bot_core --lib platform::terminal` (each limit: below, exactly
  at, above; randomised sequence of 10,000 orders never exceeds position or order caps)
- [x] F3-08 [P g3] · BE · `PaperExecution` for several venues: latency per venue (order, cancel, market-data delay added as in
  S4-H01), fee tier per venue, halted instrument refuses new orders but allows cancel / reduce, O(open orders) work per event.
  Additive builders only, so `terminal` and existing tests compile unchanged. Document the rules that differ from `PaperVenueClient`.
  owner: backend-dev · model: opus · tier A (money) · depends: F3-V01
  owns: crates/bot_core/src/platform/exec/*
  uses: skill:test-driven-development, rule:tests, research/s4_honest_paper/REPORT.md
  check: `cargo test -p bot_core --lib platform::exec` (existing tests unedited + per-venue latency and fee cases + a 100k-event run
  with 2,000 retained orders inside a fixed time budget)
- [x] F3-09 · BE · Host-level risk: gross exposure and daily loss over all instances, checked before each opening intent;
  per-instance and global kill: cancel opening orders, then flatten or hold per instance config. Three ways in: automatic
  breach, API with PIN (F3-22), kill file checked every second (works with the API down). Kill persists across restarts until
  cleared. Kills, locks and panics write one row to `st_events` and to `alerts` (symbol = instance id), no repeats per episode, and
  call an optional notify command from the environment (same contract as `WATCHDOG_NOTIFY_CMD`, off by default).
  owner: backend-dev · model: opus · tier A (kill switch) · depends: F3-07
  owns: crates/bot_core/src/platform/runtime/{portfolio,kill,host}.rs, config/strategies.yaml
  uses: skill:test-driven-development, module:notifications#build, router trading-live G1 + G2
  check: `cargo test -p bot_core --lib platform::runtime::portfolio && cargo test -p bot_core --lib platform::runtime::kill` (killed
  instance cannot re-submit on the next tick; still killed after restart; one alert per episode)
- [x] F3-10 · BE · Failure modes (BLUEPRINT table): staleness watchdog on the monotonic clock -> Stale + cancel -> Fresh only after a
  new book; `Gap` handling; panic -> instance stopped, event row, flatten / hold; DQ gate at start (unknown or too large clock
  offset, no rows in the warmup window, instrument not trading -> refuse with reason); database down -> no new orders, cancels
  still work; slow instance does not delay others. Fault-injection harness with a fake venue and a fake store.
  owner: backend-dev · model: opus · tier A · depends: F3-08, F3-09
  owns: crates/bot_core/src/platform/runtime/{health,host}.rs, crates/bot_core/tests/strategy_host_faults.rs
  uses: skill:test-driven-development, rule:tests, BLUEPRINT failure-mode table
  check: `cargo test -p bot_core --test strategy_host_faults` (one test per row of the failure table below)
- [x] F3-11 · BE · (also fix, found by F3-V01: `tm_risk_days.start_equity` stays from the first start after a same-day restart) Restore: on start load positions, open orders, risk day, kill state and the last snapshot; run the warmup from
  `pf_*` history with intents muted; then `restore(snapshot)`; reconcile local state against stored fills (mismatch -> instance
  stays stopped + alert, no silent repair); only then trade, with a new generation. Snapshot saved every 10 s and on stop.
  owner: backend-dev · model: opus · tier A · depends: F3-10
  owns: crates/bot_core/src/platform/runtime/{restore,store,host}.rs, crates/bot_core/tests/strategy_restore.rs
  uses: skill:test-driven-development, stack:postgres, router trading-live G3 + G5
  check: `ST_TEST_DATABASE_URL=<scratch db> cargo test -p bot_core --test strategy_restore -- --include-ignored` (stop after the
  write-ahead, after the fill, and during warmup: one order per client id, position == sum of fills, no order sent in warmup)
- [x] F3-12 · BE · Stats shared by live and replay: equity curve, P&L split (spread capture, inventory, fees, funding; the sum
  must equal equity change), markouts 5 / 30 s per passive fill, **two fee results: chosen tier and retail tier** (ADR-P4),
  fills / orders / refusals per hour, max drawdown. Host writes `st_equity` + `st_markouts`; `replay` puts them in `summary.json`.
  owner: backend-dev · model: sonnet · tier A (P&L) · depends: F3-11
  owns: crates/bot_core/src/platform/runtime/{stats,host}.rs, crates/bot_core/src/bin/replay.rs
  uses: skill:test-driven-development, rule:tests, BLUEPRINT ADR-P4
  check: `cargo test -p bot_core --lib platform::runtime::stats` (hand-computed case with a flip, a funding payment and a rebate;
  components sum to the equity change exactly)
- [ ] F3-V02 · QA · Slice B drills on the running service with `probe`: kill by breach (tiny limit), by kill file, restart while
  killed, restart with an open order and a position, database stopped for 60 s using a scratch database (never the main one).
  Build gate for the slice.
  owner: qa-tester · model: sonnet · depends: F3-12
  owns: docs/QA.md (section F3), research/f3_parity/v02_drills.sh
  uses: module:notifications#qa, module:error-monitoring#qa
  check: `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && bash research/f3_parity/v02_drills.sh`

Failure table covered by F3-10 / F3-11:
| Failure | Response |
|---|---|
| Socket down or book older than `stale_ms` | Stale event, opening intents refused, resting orders cancelled; Fresh after a new book |
| Sequence gap, hole in history | same as stale; replay never fills across it |
| Clock offset unknown or above limit | instance does not start; if running, opening intents refused |
| Strategy panic or event loop | that instance stops, flatten or hold, others continue |
| Restart mid-order | same client ids, new generation, reconcile before trading |
| Database unavailable | new orders refused, cancels allowed, resume after a successful write |
| Instrument halted | opening orders refused, reduce and cancel allowed |
| Funding time while holding a perp | accrued from the last predicted rate; no rate seen -> flagged, not guessed |
| One leg of a pair filled | plugin timeout: complete at market or unwind (F3-20) |

### Slice C - market making port and parity (F3-13 can start right after F3-01)
- [x] F3-13 [P g4] · BE · Extract a synchronous `QuotingCore` from `QuotingEngine`: inputs (book, trade, regime, position, fill,
  reject, cycle, run mode) + `now` in, ordered commands / quotes / alerts out, order ids from an injected generator. The async
  `QuotingEngine` becomes a shell with the same public API. No behaviour change; nothing is deployed (`bot` / `bot-btc` untouched).
  owner: backend-dev · model: opus · tier A · depends: F3-01
  owns: crates/bot_core/src/quoting/{engine,core,mod}.rs
  uses: skill:test-driven-development, stack:rust, research/f3_parity/README.md
  check: `cargo test -p bot_core --lib quoting && bash research/f3_parity/baseline.sh check` (existing engine tests unedited; L1: all
  16 hashes equal to F3-01)
- [x] F3-14 [P g4] · BE · Spot feeds for the port: `MarketData` adapter over the existing Binance / Coinbase / Kraken spot
  connectors (private bus) -> `MdEvent` with venues `binance_spot`, `coinbase_spot`, `kraken_spot`; tick / lot / min notional from
  public endpoints; fee yamls `coinbase_spot` (25 bps maker) and `kraken_spot` (40 bps) with source and date, Binance uses
  the existing `retail_bnb` (7.5). Replay source for `md_book` / `md_trades` / `signals` (same arrival rules as
  `backtest.rs`, incl. late Coinbase trades), reading `golden` or `public`.
  owner: backend-dev · model: sonnet · tier A · depends: F3-V01
  owns: crates/bot_core/src/platform/connectors/{mod,legacy_spot}.rs, crates/bot_core/src/platform/runtime/source_md.rs,
  config/fees/{coinbase_spot,kraken_spot}.yaml, config/fees/README.md
  uses: skill:test-driven-development, mcp:context7, known-traps (trade side per venue, snapshot trades)
  check: `cargo test -p bot_core --lib platform::connectors::legacy_spot && cargo test -p bot_core --lib platform::runtime::source_md &&
  cargo test -p bot_core --lib platform::fees` (aggressor side per venue; book + trade counts of one window == `backtest` counts)
- [x] F3-15 · BE · Plugin `mm`: `QuotingCore` + signal engine + regime classifier + debouncer inside the plugin, 500 ms timer,
  `CancelAllVenue` -> cancel per instrument, `Place` -> post-only limit floored to the real lot, refusals -> the engine's reject
  backoff, limits equal to `config.yaml` `risk` (F3-07). Regime source: computed live, recorded in `md_*` replay. Instances
  `mm-eth`, `mm-btc`.
  owner: backend-dev · model: opus · tier A · depends: F3-07, F3-08, F3-13, F3-14
  owns: crates/bot_core/src/platform/strategies/mm/*, config/strategies/mm-*.yaml
  uses: skill:test-driven-development, rule:tests, crates/bot_core/src/supervisor.rs (`build_quoting_engine`)
  check: `cargo test -p bot_core --lib platform::strategies::mm` (incl. params built from `config.yaml` equal the live engine settings)
- [x] F3-16 · QUANT · L2 decision parity: `mm_parity` feeds the same golden events and the same scripted fills to the old async
  engine and to the plugin, logs both command streams (before lot rounding) and diffs them; mismatches are grouped by cause.
  The effect of lot rounding is reported separately.
  owner: quant-research · model: opus · tier A · depends: F3-15
  owns: crates/bot_core/src/bin/mm_parity.rs, research/f3_parity/decision.sh
  uses: skill:test-driven-development, docs/plan.md F3 parity table
  check: `bash research/f3_parity/decision.sh` exits 0 only if >= 99.9 % match on all 8 windows x 2 pairs and no mismatch is unexplained
- [x] F3-17 (2026-12-14: the first gate failed on orders, passed after F3-34) · QUANT · L3 closed loop: 8 windows x 3 warmups x 2 pairs, honest profile, old `backtest` vs `replay`; plus the old
  command stream through `PaperExecution` to separate the fill model from the port. Report with tolerance table, standard
  errors, verdict per level.
  owner: quant-research · model: opus · tier A · depends: F3-12, F3-16
  owns: research/f3_parity/{closed_loop.sh,agg.py,REPORT.md}
  uses: stack:python, stack:pytest, research/s3_backtest/REPORT.md, research/s3_as/REPORT.md
  check: `bash research/f3_parity/closed_loop.sh && python research/f3_parity/agg.py --gate` (exit 0 = inside L3 tolerances, or every miss
  is matched by the fill-model control)
- [~] F3-V03 · QA · L4 live parity: `mm-eth` + `mm-btc` run next to `bot` + `bot-btc`; same UTC windows, only while both sides are not
  halted or locked. Adds section "L4 live" to the report. The old containers are only read, never restarted.
  owner: qa-tester · model: sonnet · depends: F3-11, F3-17 · Q2 for ETH
  owns: research/f3_parity/{live.sql,live.sh,REPORT.md}
  uses: stack:postgres, scripts/ab_attribution.sh
  check: `bash research/f3_parity/live.sh --gate` (>= 3 windows per compared pair, inside L4 tolerances, halted time excluded and printed)

### Slice D - three plugins (parallel, one file each; `probe` stays as the smoke test)
All three: Binance USD-M perps, retail tier, parameters fixed in the config before the first replay, snapshot + restore,
test "same fixture twice = same digest" and test "truncating the future does not change past decisions".
- [x] F3-18 [P g5] · BE · Plugin `grid` (GR-1 / GR-2, logic from GridBot `core/grid.py`; its `config.yaml` is never opened): uniform or
  log levels around a centre, a fill re-arms the opposite level, rebuild on range exit / inactivity / volatility change, inventory
  cap, trend stop -> flatten. Refuses params with spacing below 2 x maker fee. Instance `grid-sol` (SOLUSDT).
  owner: backend-dev · model: sonnet · tier A · depends: F3-07, F3-08
  owns: crates/bot_core/src/platform/strategies/grid.rs, config/strategies/grid-*.yaml
  uses: skill:test-driven-development, docs/platform/knowledge/grid.md, docs/platform/inventory/code-projects.md 3.6
  check: `cargo test -p bot_core --lib platform::strategies::grid` (levels known-answer; a trend never exceeds the cap; partial fill re-arms
  only the filled size; restore does not duplicate levels)
- [x] F3-19 [P g5] · BE · Plugin `cvd_div` (OF-1, owner setup archive.md D8) on range bars + `Cvd` from `platform::indicators`:
  second approach to an extreme while CVD is beyond its own value at that extreme -> fade; entry on the next event, stop beyond the
  extreme, break-even after fees, take profit 1/3 at +0.3 %, 1/3 at 3R, rest trailed. Uses CVD change between the two extremes, not
  a z-score of the running total. "10-range" is ambiguous in the source: bar range is a parameter in bps, default 5. Instance `cvd-btc`.
  owner: backend-dev · model: opus · tier A · depends: F3-07, F3-08
  owns: crates/bot_core/src/platform/strategies/cvd_div.rs, config/strategies/cvd-*.yaml
  uses: skill:test-driven-development, docs/platform/knowledge/order-flow.md, docs/platform/inventory/archive.md D8
  check: `cargo test -p bot_core --lib platform::strategies::cvd_div` (synthetic long, mirrored short, no signal without divergence, stop
  always present after entry, thirds sum to the position after lot rounding)
- [x] F3-20 [P g5] · BE · Plugin `pairs` (SA-1), two perp legs: 1 min closes from trades, hedge ratio (OLS) and half-life on a
  trailing window that ends before the signal bar, z-score entry / exit / stop with separate exit level (bug F6), time stop, entry
  only if expected edge > 4 x (taker fee + slippage) + funding over the half-life. Leg control: second leg within a timeout, else
  unwind; legs sized by hedge ratio and lot. Static hedge only, Kalman is F4. Instance `pairs-eth-btc`.
  owner: backend-dev · model: opus · tier A · depends: F3-07, F3-08
  owns: crates/bot_core/src/platform/strategies/pairs.rs, config/strategies/pairs-*.yaml
  uses: skill:test-driven-development, docs/platform/knowledge/stat-arb.md, docs/platform/inventory/code-projects.md 3.1
  check: `cargo test -p bot_core --lib platform::strategies::pairs` (OLS + half-life known-answer; no look-ahead; one leg refused or partly
  filled -> flat within the timeout; funding booked on both legs; no flapping around the exit level)
- [x] F3-21 (2026-12-15) · QUANT · Replay each plugin over the recorded `pf_*` days (holes excluded and listed) with the committed params: fills,
  P&L split, chosen and retail tier, drawdown, markouts, number of parameter sets tried (1 unless stated), grid vs buy-and-hold.
  States plainly that 1 s books limit fill realism. No tuning, no profit gate; hypotheses go to F4.
  owner: quant-research · model: sonnet · tier B · depends: F3-12, F3-18, F3-19, F3-20
  owns: research/f3_plugins/*
  uses: stack:python, router finance/_family (integrity checklist), docs/platform/knowledge/validation.md
  check: `bash research/f3_plugins/run.sh && python research/f3_plugins/check.py` (digests reproduce on a second run; per plugin P&L split
  sums to equity change; 5 fills per plugin have a print or book level at their price)

### Slice E - API and Strategies page
- [x] F3-22 (2026-12-14) · BE · API of `strategy_host`: `GET /api/st/{strategies,instances}`, `/api/st/instances/{id}/{equity,fills,orders,events}`, WS
  `st_state` 1 Hz; `POST /api/st/instances/{id}/{start,stop,kill,clear_kill}`, `/api/st/{kill_all,clear_kill_all}`, lifecycle change
  (candidate | paper | retired, no live value). Reads need the JWT; kill and stop need only the JWT (safe direction); start,
  clear and lifecycle need the PIN with the process-wide wrong-PIN limit. Params are read-only (change = file + restart). `St*`
  DTOs synced serializers.rs <-> types/index.ts.
  owner: backend-dev · model: sonnet · tier A (control) · depends: F3-12
  owns: crates/dashboard_api/src/{strategies,serializers}.rs, dashboard/types/index.ts, crates/bot_core/src/platform/runtime/host.rs,
  crates/bot_core/src/bin/strategy_host.rs
  uses: skill:test-driven-development, rule:api, rule:auth, docs/reviews/F2-V02-security.md
  check: `cargo test -p dashboard_api strategies && cargo test --workspace && cd dashboard && npx tsc --noEmit` (401 without JWT, 403 / 429
  on wrong PIN, trade token refused, repeated kill is a no-op)
- [x] F3-23 (2026-12-15) · FE · Page `/strategies`: table of instances (state, lock / kill reason, uptime, position, equity, day P&L vs limit,
  P&L chosen tier and retail tier, fills/h, data health), host exposure vs limits, kill one / kill all / start with
  confirm + PIN, empty / stale / host-down states, "PAPER" label and the research disclaimer.
  owner: frontend-dev · model: sonnet · tier A (risk display) · depends: F3-22
  owns: dashboard/app/strategies/page.tsx, dashboard/components/strategies/list/*, dashboard/lib/{stApi.ts,stFormat.ts,stFormat.test.mjs},
  dashboard/components/layout/NavBar.tsx
  uses: rule:frontend, stack:nextjs, stack:zustand, existing pattern `/data` + `pfApi.ts`
  check: `cd dashboard && node lib/stFormat.test.mjs && npx tsc --noEmit && npx next lint && npm run build`
- [x] F3-24 (2026-12-15) · FE · Instance page `/strategies/[id]`: equity curve with drawdown, P&L split, price chart with fills, markouts, open
  orders, events, params, and the plugin's `snapshot()` (generic key-value view; small custom views for grid levels, pair
  z-score, CVD extremes, MM quotes).
  owner: frontend-dev · model: sonnet · tier C · depends: F3-23
  owns: dashboard/app/strategies/[id]/page.tsx, dashboard/components/strategies/detail/*
  uses: rule:frontend, stack:lightweight-charts, stack:recharts
  check: `cd dashboard && npx tsc --noEmit && npx next lint && npm run build`

### Slice G - fast path in paper (stage 1 of docs/LATENCY_PLAN.md; after V03, does not block the phase exit)
Starts only after MM parity is proven: the ported `mm` keeps its 500 ms timer and 100 ms book, the fast path is a separate
instance. Paper only, no keys: the real order client is LAT-06. Built whatever LAT-05 shows (owner, 2026-12-12).
- [x] F3-28 (2026-12-15) · BE · Binance spot `bookTicker` as a fast `Bbo` stream next to the depth book, ordered by update id so an older depth
  batch never overwrites a newer touch. Other plugins see no change unless they subscribe.
  owner: backend-dev · model: sonnet · tier A · depends: F3-V03, LAT-05
  owns: crates/bot_core/src/platform/connectors/{mod,legacy_spot}.rs
  uses: skill:test-driven-development, docs/LATENCY_PLAN.md
  check: `cargo test -p bot_core --lib platform::connectors::legacy_spot` (recorded streams: the touch never goes back in update id)
- [x] F3-29 (2026-12-15) · BE · Paper cancel-replace: one command and one unit of the order budget per side, not atomic (the cancel can succeed while
  the new order fails), exposure counts both orders until confirmed. Same semantics as `order.cancelReplace`.
  owner: backend-dev · model: opus · tier A · depends: F3-08, F3-V03
  owns: crates/bot_core/src/platform/exec/*, crates/bot_core/src/platform/runtime/core.rs
  uses: skill:test-driven-development, rule:tests
  check: `cargo test -p bot_core --lib platform::exec` (all four cancel / place outcomes; existing tests unedited)
- [x] F3-30 (2026-12-15) · BE · Write-ahead journal: intents are appended to a local file before execution and stored in the database in the
  background, instead of waiting ~5 ms per disk flush. An unwritable or full journal refuses new orders, cancels still work. Start
  reconciles journal, database and open orders. Changes guarantee G3, so it needs its own review.
  owner: backend-dev · model: opus · tier A · depends: F3-11, F3-V03
  owns: crates/bot_core/src/platform/runtime/{journal,store,host,restore}.rs, crates/bot_core/tests/strategy_journal.rs
  uses: skill:test-driven-development, router trading-live G3 + G5
  check: `cargo test -p bot_core --test strategy_journal` (killed between append and execution, and before the database write: one order
  per client id after restart)
- [x] F3-31 (2026-12-15) · BE+QUANT · Instances `mm-eth-fast`, `mm-btc-fast`: quote on `Bbo` events, timer as fallback, pacing from the order budget
  (venue limit 200,000 orders per day = ~1 two-sided requote per second), cancels never need budget. Host exports p50 / p99 of
  receive -> decision -> send. A/B against `mm-*` for >= 6 h.
  owner: backend-dev + quant-research · model: opus · tier A · depends: F3-28, F3-29, F3-30
  owns: crates/bot_core/src/platform/strategies/mm/*, config/strategies/mm-*-fast.yaml, research/latency/ab/*
  uses: skill:test-driven-development, scripts/ab_attribution.sh
  check: plugin tests + L2 parity of the unchanged `mm-*`; no requote storm on reconnect; report with latency per segment and net bps
  against the A/A noise floor

### Slice F - review, exit run, docs
- [x] F3-25 · REVIEW · Adversarial review + security review of the F3 diff: any path around the gate, double order after restart,
  trading while killed / stale / warming up, position above limit via resting orders or partial fills, hidden wall clock or map
  order in a strategy, look-ahead in plugins and replay, P&L sums, honesty of the parity report, PIN / JWT scope, any live path.
  G1-G11 table: pass / not applicable in paper, with file:line.
  owner: reviewer + security-reviewer · model: opus · depends: F3-V03, F3-21, F3-24
  owns: docs/reviews/F3-review.md, docs/reviews/F3-security.md
  uses: router trading-live (gates), router finance/_family (integrity checklist)
  check: `grep -c "^| G" docs/reviews/F3-review.md` prints 11 and both files list every finding with severity and file:line
- [x] F3-26 · BE+FE · Fix all P0 / P1 with a failing test first; P2 fixed or listed as deferred with a reason. Single writer. If a fix
  touches `quoting`, `exec`, `account` or `runtime/core`, rerun L1, L2 and the determinism test.
  owner: backend-dev · model: opus · tier A · depends: F3-25
  owns: files named in the findings, docs/reviews/F3-*.md (status column)
  uses: skill:test-driven-development, routers/tasks/debug.md
  check: `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && bash research/f3_parity/decision.sh && cd dashboard
  && npx tsc --noEmit && npx next lint && npm run build`
- [ ] F3-V04 · QA · Phase exit on the fixed build: `mm-eth`, `mm-btc`, `grid-sol`, `cvd-btc`, `pairs-eth-btc` run >= 24 h of host uptime in
  one process; each is running or locked by its own daily limit; one restart and one kill / clear drill during the run; stored
  position == sum of fills; a captured hour per plugin replays to the live digest; `/strategies` checked in a browser with
  screenshots. An instance with few or no signals passes if its decision log shows evaluations.
  owner: qa-tester · model: sonnet · depends: F3-26 · Q1
  owns: docs/QA.md (section F3), docs/screenshots/strategies/*, research/f3_parity/v04_exit.sh
  uses: module:notifications#qa, module:error-monitoring#qa, mcp:playwright
  check: `bash research/f3_parity/v04_exit.sh` exits 0 (uptime, states, reconciliation, digests, untouched containers)
- [~] F3-27 · DOCS · RUNBOOK (start / stop, the kill paths, clearing a kill, reconcile mismatch, adding a plugin in five steps),
  ARCHITECTURE (runtime, tables, clock rule), README, STRATEGIES evidence column, BLUEPRINT addenda proposed -> accepted if
  the owner agreed. Phase build gate.
  owner: tech-writer · model: sonnet · depends: F3-V04
  owns: docs/{RUNBOOK,ARCHITECTURE}.md, README.md, CHANGELOG.md, docs/platform/{STRATEGIES,BLUEPRINT}.md
  uses: router trading-live (docs row), process/docs.md
  check: `cargo test --workspace && cd dashboard && npm run build && cd .. && test -z "$(grep -L strategy-host docs/RUNBOOK.md docs/ARCHITECTURE.md README.md)"`

Order: F3-00 -> g1 (01, 02) -> 03 -> g2 (04, 05) -> 06 -> V01 -> g3 (07, 08) with g4 (13, 14) -> 09 -> 10 -> 11 -> 12 -> V02. F3-15
after 07 + 08 + 13 + 14, then 16 -> 17 -> V03. g5 (18, 19, 20) after 07 + 08, next to 09-12. F3-21 after 12 + g5. 22 -> 23 -> 24
after 12. Then 25 -> 26 -> V04 -> 27. `host.rs` is edited only by 06, 09, 10, 11, 12, 22 and `runtime/core.rs` by 03, 07: both
sequential. `docs/QA.md` by V01, V02, V04: sequential. F3-13 and F3-14 share no file with g3 or with each other.

| Exit item | Tasks |
|---|---|
| `Strategy` trait, `StrategyHost`, `ReplayHost` | F3-02, 03, 04, 06; V01 |
| RiskGate generalised, kill, failure modes, restore | F3-07, 08, 09, 10, 11; V02 |
| MM port + parity report vs old `bot` | F3-01, 13, 14, 15, 16, 17; V03 |
| grid, CVD divergence, pairs | F3-18, 19, 20, 21 |
| 4 plugins running in paper, visible in the dashboard | F3-12, 22, 23, 24; V04 |

Later (not F3): retiring `bot` / `bot-btc` (Q3), `pm_bot` and `arb_bot` as plugins (F5), mandatory stop for `ManualTrader`,
FOK / StopLimit / amend, Kalman hedge and hypothesis registry (F4), funding carry plugin AR-3, shared liquidity between
instances, retention for `pf_trades` / `pf_mark` (they grow without limit).

## Phase F4 (2026-12-15) - Lab (docs/platform/BLUEPRINT.md ADR-P8 and section 5)

Why: F3-21 tested grid, cvd_div and pairs once each on 65.7 h and could say neither "edge" nor "no edge"; `mm` loses about 3 % a
day after fees. Each new idea so far was one run with no record of how many variants were looked at. F4 gives one disciplined
loop: write the hypothesis down first, run it over recorded data, judge it only on out-of-sample windows, and count every variant
tried, so a good number on the board means what it says.
Exit (BLUEPRINT): a leaderboard with honest stats for >= 5 hypotheses. "Honest" = every number on the board is from forward
windows only, carries its trial count, bootstrap CI, deflated Sharpe, PBO (where a grid was tried), BH q across the board, the
smallest effect the sample could show, retail and chosen fee tier, and was recomputed from the database by F4-V01. Not gated on
any hypothesis being positive; "no evidence" for all of them is a valid exit.
**PAPER ONLY**: research over recorded data; no keys, no live venue calls, no `execution.mode: live`. Public REST market data
(klines) is fine.

What exists (read 2026-12-15):
- `replay --instance FILE --from --to --source pf|md` runs any registered plugin over `pf_*` / `md_*` and writes summary, fills,
  equity; byte-equal on a second run (F3-21). It takes the params from the instance file, so a parameter grid needs no Rust change.
- `research/f3_plugins/{run.sh,check.py}`: segments, P&L split, markouts 5 / 30 / 300 s from the recorded mid, hourly standard
  error. The lab grows out of this, not out of the owner's old validation code (GQ `strategy_validation`, BacktestJP bootstrap).
- `research/common/mmdb.py` (DB from `.env`, `research_results`); host Python has numpy, pandas, scipy, pytest, pyarrow.
- Indicators in Rust (`platform/indicators`: cvd, footprint, density, iceberg, cluster_search, profile) are used by the terminal and
  plugins; the Python lab needs its own copies for event studies, checked against the Rust ones in F4-13.
- Live host API (F3-22): equity, fills (role, fee), orders (reason, trigger) and events are paged; markouts only at 5 and 30 s; no
  prices. So the lab computes its own markouts (5 / 30 / 300 s) from `pf_book`, and a forward check of a live instance needs `pf_*`
  for prices, not the host API.
- Reusable outside the repo (read, port, do not import): mfv validation kit (purged walk-forward, moving-block bootstrap, delta-CI,
  causality perturbation test), Backtester condition interface (trigger, success, horizon; success subset of trigger), SAP screener
  statistics (BH-FDR, EG, half-life, net-edge cost model). BacktestJP: only the ideas "capped grid" and "trade resampling".

Data that exists (F4-01 verifies every line from the database and the meta files):
| Source | What | Since | Kept | Use in F4 |
|---|---|---|---|---|
| `pf_book` | top 20 levels, **1 s** snapshots, 20 perps (10 Binance USD-M: BTC ETH SOL XRP DOGE LINK AVAX ADA LTC SUI; 5 Bybit; 5 OKX) | 2026-12-07 01:49Z; 65.7 h usable to 12-15 00:00Z (holes in research/f3_plugins/REPORT.md) | **30 days rolling**: 12-07 rows go about 2027-01-06 | book at entry, replay |
| `pf_bbo` | best bid / ask, up to 15 per venue | same | 30 days rolling | spread filter |
| `pf_trades` | every print with aggressor, the same 20 perps | same | no retention | bars, CVD, footprint, levels, tape |
| `pf_mark`, `pf_funding`, `pf_oi`, liquidations | mark, funding, OI, forced orders; no `ts_local` on mark / funding / OI | same | no retention | funding cost, OI / liquidation filters |
| `md_book`, `md_trades` | spot BTC, ETH on Binance, Coinbase, Kraken, 20 levels, 250 ms | 2026-11-23; empty 12-13 17:51Z - 12-14 03:02Z | 30 days rolling (oldest go about 12-23); schema `golden` keeps the 8 S3 windows | MM hypotheses (BIG, not here) |
| LAT-02 files (`research/latency/record/data`) | spot BTCUSDT, ETHUSDT: `bookTicker`, every trade, `depth@100ms` diffs + 5000-level snapshots, receive time | 2026-12-12 09:04Z; holes 12-12 (power loss) and 12-13 17:51-21:30Z | files, no retention, stops at 90 GB | **the only deep book with order age**: density on spot BTC / ETH |
| Binance public klines (REST) | 1 m .. 1 d bars | years | - | level map (H1 / H4 / D1 levels the owner draws) |

What the 1 s top-20 books of `pf_*` rule out (each hypothesis file states which of these it is exposed to):
1. **Queue position.** No order-level data, 1 s, 20 levels: a resting order cannot be placed in a queue. Passive fills count only
   when price trades **through** the limit, size capped by the printed volume; the run reports the share of fills that would
   change under a touch rule.
2. **Taker price in fast markets.** The book can be up to 1 s old (F3-21: cvd stops -2.24 bps). Taker fills take the worse of the
   book walk and the first prints of their side at or after signal + latency.
3. **Densities further out.** 20 levels of BTC / ETH perps span a few bps; a density 0.1-0.5 % away (archive D1, D2) is invisible.
   Density hypotheses run on LAT-02 (spot BTC / ETH) now and on the perps deep book of F4-14 once it has >= 14 days.
4. **Sub-second book events.** Eaten vs pulled density, iceberg refills, spoofing, order age under 1 s: not distinguishable.
   Tape signals are fine (every print is kept).
5. **Quoting / MM on perps and any latency question below 1 s**: out (MM on spot stays with `md_*`, LAT-02 and BIG).

Power, said now so the board is read right: with 3-5 weeks of data a strategy needs a large per-trade edge to clear a deflated
Sharpe of 0.95. Most rows will say "no evidence", which means the sample is too short, not that the idea is dead. Each row shows
the smallest effect its sample could detect (80 % power, 5 %).

Decisions:
- **Two engines, one cost model** (ADR-P8). Kind `plugin`: an existing Rust plugin with a parameter grid, run through `replay`
  (fills, latency, gate exactly as in paper). Kind `event`: a Python event study (Backtester pattern) over `pf_*` / LAT-02 with
  trigger at t, action at the first print after t + latency, stop / target / time exit, rules 1 and 2 above, fees from
  `config/fees/*.yaml`, funding from `pf_funding`. Rejected: a Rust plugin per owner setup first (slow to iterate, and F3-25 / F3-26
  review the F3 diff now). F4-13 ports one setup to Rust and compares the engines, so the event engine cannot quietly be optimistic.
- **Pre-registration is enforced by the database**, not by discipline: a hypothesis row (statement, data spec, parameter grid,
  objective, exposure to rules 1-5) is frozen by a trigger once its first run exists; a change is a new version in the same family.
  Runs are append-only, including failed and aborted ones.
- **True number of trials** = distinct parameter sets ever run in a hypothesis family (failed runs included); the global count
  = all of them across the board. DSR uses the family count and the variance of the Sharpe ratios of those trials; the board shows
  both counts. Re-running the same parameters on the same data is not a new trial; a new data window with the same parameters is not
  either.
- **Walk-forward**: folds by UTC day over the usable segments, purge = max(feature window - 1, horizon), embargo 1 h, parameters
  chosen on the train part by the objective written in the hypothesis, stats from test parts only. A hypothesis registered at time T
  also gets a "forward since registration" column from data recorded after T: the only window nobody could have looked at.
- **Verdict rule, fixed now** (changing it later needs a line in the F4 report): `evidence` = OOS net bps at retail tier with block
  bootstrap 95 % CI above 0, DSR >= 0.95, PBO <= 0.2 (if a grid was tried), BH q <= 0.10 across the board, >= 30 OOS trades and
  engine parity passed (event kind); `negative` = CI entirely below 0; otherwise `no evidence`.
- **Storage**: tables `lab_hypotheses`, `lab_runs`, `lab_results` in the main TimescaleDB (one migration, number = next free at merge);
  applied by `strategy_host` at its next deploy, scratch database until then. Raw run outputs stay as files under
  `research/lab/out/` (git-ignored), referenced by path and digest.
- **Dashboard**: page `/lab` (+ `/lab/[id]`), read-only REST `GET /api/lab/*` in `dashboard_api`. Lab DTOs live in `lab.rs` and
  `dashboard/types/lab.ts`; they are REST only, not part of the WS contract in `serializers.rs`.
- Location: `research/lab/` (Python package `lab`), CLI `python -m lab {new,list,run,eval,board}`.

First hypotheses (registered together in F4-09 before any engine touches data; each <= 12 parameter sets):
| ID | Setup | Kind | Data | Exposed to |
|---|---|---|---|---|
| H01 | Density bounce (OF-2, archive D1): limit entries 0.1-0.2 % before a large, old density, stop behind it, exit if it is eaten | event | v1 LAT-02 spot BTC / ETH; v2 perps deep book (F4-14) | 1, 4 |
| H02 | Breakout after 1-3 h consolidation at a cascaded level (OF-3, D2): taker on tape acceleration through the level, stop 0.2-0.3 % (0.08-0.10 % BTC / ETH), maker exit at the target | event | `pf_trades`, `pf_book`, klines, 10 Binance perps | 2, 3 (density variant only on LAT-02 / F4-14) |
| H03 | Absorption (OF-5, D7): large aggressive volume at a price with no move and the passive side holding -> fade | event | `pf_trades`, `pf_book` | 1, 2, 4 |
| H04 | False breakout (OF-4, D4): stab beyond a level on above-average cluster volume, bar closes back inside -> fade to the other side, >= 3R | event | `pf_trades`, klines | 2 |
| H05 | Grid, wider spacing (F3-21 idea 1): `spacing_bps` {30, 50, 80} x `trend_stop_bps` {250, 400}, SOL + 2 more perps | plugin | `pf_*` | 1 |
| H06 | cvd_div, only larger moves (idea 3): `bounce_bps` {20, 40} x `tp1_bps` {30, 60}, BTC + ETH | plugin | `pf_*` | 2 |
| H07 | pairs, exit level (idea 5): `entry_z` {2, 2.5} x `exit_z` {0, 0.5}, ETH-BTC | plugin | `pf_*` | 2 |

Rules for every task:
- A test filter that matches 0 tests is a FAIL (cargo and pytest). Python tests: `python -m pytest research/lab/tests/<file>`.
- Every feature and signal gets the causality test (perturb rows after t, everything up to t unchanged); every statistic gets a
  known-answer test and a "null must have variance" test (BLUEPRINT F1).
- The live database is read-only for F4, except: the lab migration (applied by a `strategy_host` deploy) and inserts into `lab_*`.
- `replay` runs in the image `f332-rust:1.96` with its own target volume (named in the brief), `-j 3`, `--memory 6g`; never during
  F3-V04 or a LAT measurement; D: below 25 GB free stops runs.
- Parallel groups `[P gN]` have disjoint `owns`; each task owns its own test file under `research/lab/tests/`.

Owner questions (defaults apply until answered; nothing waits):
- **Q-F4-1 keep the 1 s books longer**: `pf_book` / `pf_bbo` drop the 12-07 rows about 2027-01-06. Default proposal: raise their
  retention to 180 days (F4-01 measures the compressed size per day first, expected about 0.1 GB a day). If no: F4-01 copies them into
  a compressed archive schema instead. Needed before 2027-01-05.
- **Q-F4-2 deep book for perps (F4-14)**: separate recorder, files on D:, `depth@100ms` + snapshots for SOL, XRP, DOGE, LINK, SUI
  (Binance USD-M), cap 60 GB, no database, no restart of anything. Default proposal: yes, start now; it is the only way to test
  density setups on the alts you trade.
- **Q-F4-3 your setups as written**: F4-09 turns archive D1, D2, D4, D7 into parameter grids from the values written there. Default
  proposal: you read the four hypothesis files (one screen each) within a day of F4-09; registration freezes them, later changes are
  new versions and count as new trials.
- **Q-F4-4 fee tier of the verdict**: default proposal: retail (what you pay today); VIP / MM-program tiers shown beside, never
  used for the verdict.
- **Q-F4-5 verdict thresholds** (above): default proposal: as written; changing them after the first evaluation is not allowed.

- [x] F4-00 · PLAN · This section, QUEUE row 15.
  owner: architect · model: opus · depends: F3-21
  owns: docs/plan.md (this section and row 15)
  uses: docs/platform/{ROADMAP,BLUEPRINT,STRATEGIES}.md, docs/platform/inventory/*.md, research/f3_plugins/REPORT.md
  check: `grep -c "^- \[ \] F4-" docs/plan.md` prints 19

### Slice A - data, registry, statistics (start now, before F3 closes)
- [x] F4-01 [P g1] · QUANT · Data inventory and keeping it: verify the data table above from the database (`pf_*` rows per instrument
  per hour, holes from timestamps, since `pf_gaps` is empty across downtime) and from the LAT-02 meta files; measure compressed size
  per day of `pf_book` / `pf_bbo`; with Q-F4-1 yes raise their retention, else copy into schema `lab_archive` (compressed, no
  retention). Python data layer: usable segments (book gap > 16 s = hole, as F3-21), 1 s / 1 m bars and prints from `pf_trades`,
  book at t, LAT-02 reader (rebuild depth from snapshot + diffs), klines cache from Binance public REST. Median price span of 20
  levels per instrument, in bps (says where rule 3 bites).
  owner: quant-research · model: sonnet · tier B · depends: - · deadline 2027-01-05 for the retention part
  owns: research/lab/data/*, research/lab/DATA.md, research/lab/tests/test_data.py
  uses: stack:python, research/latency/record/README.md, docs/platform/F1-V01.md, research/f3_plugins/check.py
  check: `python -m pytest research/lab/tests/test_data.py` (segments of F3-21 reproduced exactly; LAT-02 rebuilt book = `bookTicker`
  on a sampled hour; no bar uses a print after its close) and `DATA.md` lists rows, holes and size per source
- [x] F4-02 [P g1] · BE+QUANT · Hypothesis registry: migration `lab_hypotheses` (id, family, version, statement, data spec, grid,
  objective, exposure, created_at, spec hash), `lab_runs` (hypothesis, params hash, params, fold, window, engine, build commit,
  config hash, digest, status incl. failed / aborted, metrics json, output path), `lab_results` (latest evaluation per hypothesis);
  trigger: hypothesis frozen once a run exists, runs append-only; view of trial counts per family and global. Python `lab.registry`
  + CLI `new` / `list` from `research/lab/hypotheses/*.yaml`; package skeleton (`__init__`, `__main__`, `conftest`, empty
  `engine/__init__.py`, `features/__init__.py`); `__main__` dispatches `python -m lab <cmd>` to module `lab.<cmd>`, so later tasks add a
  module and never edit `__main__`.
  owner: backend-dev · model: opus · tier A (trial count is what makes the stats honest) · depends: -
  owns: migrations/<next>_lab.{up,down}.sql, research/lab/{__init__,__main__,registry,new,list}.py, research/lab/{engine,features}/__init__.py,
  research/lab/tests/{conftest,test_registry}.py
  uses: skill:test-driven-development, docs/platform/BLUEPRINT.md ADR-P8
  check: `python -m pytest research/lab/tests/test_registry.py` on a scratch TimescaleDB (UPDATE of a frozen hypothesis refused; DELETE
  of a run refused; same params twice = 1 trial; a failed run counts; down + up works)
- [x] F4-03 [P g1] · QUANT · Validation kit, ported from mfv + SAP, new where noted: purged walk-forward splitter with embargo,
  moving-block bootstrap (block length by Politis-White) with **null-centred** p-values, delta-CI between two hypotheses, BH-FDR,
  deflated Sharpe (new: Bailey & Lopez de Prado 2014, per-period Sharpe, skew, raw kurtosis, trial count and trial-Sharpe variance as
  inputs), PBO via CSCV (new: Bailey et al. 2015), minimum detectable effect at 80 % power, causality test helper.
  owner: quant-research · model: opus · tier A · depends: -
  owns: research/lab/validation/*, research/lab/tests/test_validation.py
  uses: stack:python, docs/platform/knowledge/validation.md, mfv `models/bootstrap.py` + `experiments/compare_variants.py`, SAP `screener.py`
  check: `python -m pytest research/lab/tests/test_validation.py` (DSR equals the paper's worked example; PBO of pure noise in [0.4, 0.6],
  of one strong column < 0.05; bootstrap 95 % CI covers the true mean of AR(1) samples in 93-97 % of 1000 draws; BH matches
  `statsmodels.multipletests`; no train index within the purge of a test index; null bootstrap has variance > 0)
- [ ] F4-14 [P g1] · DATA · Perps deep-book recorder (Q-F4-2): copy of the LAT-02 recorder pattern for 5 Binance USD-M perps
  (`depth@100ms` diffs, hourly REST snapshot, trades), files on D:, no database, cap 60 GB and the 25 GB free-disk stop, own
  container `mm-record-perps`. Nothing else restarts.
  owner: backend-dev · model: sonnet · tier B · depends: - (Q-F4-2)
  owns: research/lab/record/*
  uses: research/latency/record/{recorder.py,check.py,README.md}
  check: `python research/lab/record/check.py` after 24 h: 0 unexplained depth `U`/`u` gaps, rebuilt top of book = recorded best
  price on a sampled hour, size per day noted; `docker inspect` StartedAt of `platform`, `bot`, `bot-btc`, `mm-record-recorder-1` unchanged

### Slice B - engines and evaluation
- [x] F4-09 · QUANT · Register H01-H07 (table above) as `research/lab/hypotheses/H0*.yaml`: statement, data spec, grid (<= 12 sets),
  objective for parameter choice, horizon, entry / exit rules in plain numbers taken from archive D1, D2, D4, D7 and F3-21, exposure to
  rules 1-5, kill criteria. Registered with `python -m lab new` **before** F4-04 / F4-05 run on data. Owner reads them (Q-F4-3).
  owner: quant-research · model: opus · tier A · depends: F4-02
  owns: research/lab/hypotheses/*
  uses: docs/platform/inventory/archive.md D1 D2 D4 D7 D8, docs/platform/STRATEGIES.md section 3, research/f3_plugins/REPORT.md
  check: `python -m lab list` shows 7 hypotheses, each `created_at` earlier than any `lab_runs` row (empty at that moment)
- [x] F4-04 [P g2] · QUANT · Event engine: hypothesis interface (trigger series, entry, stop / target / time exit; success subset of
  trigger), action at the first print after t + latency, taker price = worse of book walk and prints (rule 2), passive fill only on
  trade-through with size capped by prints (rule 1), retail and chosen fee tier from `config/fees`, funding from `pf_funding`,
  markouts 5 / 30 / 300 s, per-trade and per-hour returns; writes `lab_runs`.
  owner: quant-research · model: opus · tier A (fill honesty) · depends: F4-01, F4-02
  owns: research/lab/engine/event.py, research/lab/run.py (dispatch by kind), research/lab/tests/test_event_engine.py
  uses: stack:python, Backtester `conditions/base_condition.py` (pattern), research/f3_plugins/check.py
  check: `python -m pytest research/lab/tests/test_event_engine.py` (known-answer trade on a synthetic tape incl. a stop gapped through;
  truncating the future leaves past trades identical; a limit touched but not traded through stays unfilled; fees match the yaml)
- [x] F4-05 [P g2] · QUANT · Replay runner: for a `plugin` hypothesis, one instance file per parameter set from the committed base
  config, `replay --source pf` per fold window in `f332-rust:1.96`, parse summary / fills / equity, markouts from `pf_book`, hourly
  P&L; one `lab_runs` row per (params, fold) with build commit and digest; a sampled run done twice must give the same digest.
  owner: quant-research · model: sonnet · tier B · depends: F4-01, F4-02
  owns: research/lab/engine/replay_runner.py, research/lab/tests/test_replay_runner.py
  uses: research/f3_plugins/run.sh, crates/bot_core/src/bin/replay.rs (header), docs/WORKER.md (build rules)
  check: `python -m pytest research/lab/tests/test_replay_runner.py` (generated instance differs from the base only in the grid keys;
  F3-21 grid-sol segment A reproduces its digest; a failed replay is stored as a failed run)
- [x] F4-10 [P g2] · QUANT · Setup features in Python: level map (swing highs / lows from klines, round numbers, touch count),
  consolidation (range width vs NATR over 1-3 h), density score (size / average 5 min volume, age, touches; LAT-02 and F4-14 books),
  absorption (aggressive volume at a price >= k x average with the price held and the passive side refilled), false breakout (stab
  beyond a level on above-average cluster volume, close back inside), tape acceleration. Same definitions as the Rust indicators
  where those exist (`platform/indicators`), differences listed.
  owner: quant-research · model: opus · tier A (look-ahead) · depends: F4-01
  owns: research/lab/features/* (except `__init__.py`), research/lab/tests/test_features.py
  uses: docs/platform/inventory/archive.md D1 D2 D4 D7, crates/bot_core/src/platform/indicators/{density,footprint,cvd}.rs (read)
  check: `python -m pytest research/lab/tests/test_features.py` (causality test per feature; synthetic known answers: a level touched
  3 times, a density that ages and is eaten, an absorption bar, a stab-and-close)
- [x] F4-06 · QUANT · Evaluation: `python -m lab eval H`: folds, parameter choice on train, OOS stats on test only, block-bootstrap
  CI of net bps and Sharpe, DSR with the family trial count, PBO over the grid, BH q across all evaluated hypotheses, minimum
  detectable effect, forward-since-registration window, retail vs chosen tier, capacity (share of printed volume), verdict by the
  fixed rule; writes `lab_results`. `python -m lab board` prints the leaderboard as markdown.
  owner: quant-research · model: opus · tier A · depends: F4-03, F4-04, F4-05
  owns: research/lab/{eval,board}.py, research/lab/tests/test_evaluate.py
  uses: research/lab/validation/*, docs/platform/BLUEPRINT.md ADR-P8
  check: `python -m pytest research/lab/tests/test_evaluate.py` (a synthetic edge is found, pure noise gets `no evidence` in >= 95 % of
  seeds, a test-fold row never reaches parameter choice, adding trials lowers DSR, eval twice = same numbers)

### Slice C - leaderboard page (can start once F4-02's schema is merged)
- [x] F4-07 · BE · `GET /api/lab/{hypotheses,leaderboard}`, `/api/lab/hypotheses/{id}` (spec, runs, folds, OOS equity, sample trades),
  JWT read only, paged; DTOs in `lab.rs` + `dashboard/types/lab.ts` (REST, not the WS contract).
  owner: backend-dev · model: sonnet · tier B · depends: F4-02
  owns: crates/dashboard_api/src/lab.rs, crates/dashboard_api/src/lib.rs (route line only), dashboard/types/lab.ts,
  crates/dashboard_api/tests/lab_api.rs
  uses: rule:api, rule:auth, crates/dashboard_api/src/strategies.rs (pattern)
  check: `cargo test -p dashboard_api --test lab_api && cargo clippy --workspace --all-targets -- -D warnings` (401 without JWT, frozen
  hypothesis visible with its trial counts, empty board = empty list, not 500)
- [x] F4-08 · FE · Page `/lab`: leaderboard (hypothesis, kind, data window, trials family / global, OOS trades, net bps retail and
  chosen with CI, Sharpe, DSR, PBO, q, smallest detectable effect, forward since registration, engine parity, verdict badge) sorted by
  verdict then DSR; `/lab/[id]`: statement, grid, exposure to rules 1-5, folds, OOS equity, trades sample; research disclaimer and
  the power sentence; empty / stale / API-down states.
  owner: frontend-dev · model: sonnet · tier B · depends: F4-07
  owns: dashboard/app/lab/**, dashboard/components/lab/*, dashboard/lib/{labApi.ts,labFormat.ts,labFormat.test.mjs},
  dashboard/components/layout/NavBar.tsx (one link)
  uses: rule:frontend, stack:nextjs, stack:recharts, existing pattern `/strategies` + `stApi.ts`
  check: `cd dashboard && node lib/labFormat.test.mjs && npx tsc --noEmit && npx next lint && npm run build`; mock screenshots 1440 / 768

### Slice D - first hypotheses on the board
- [ ] F4-11 [P g3] · QUANT · Run and evaluate H01 v1, H02, H03, H04 through the event engine; short report per hypothesis (trades,
  verdict, what rule 1-5 exposure did to the result). No new parameter sets beyond the registered grid; an idea for a change is a new
  hypothesis version, written down, not run here.
  owner: quant-research · model: sonnet · tier B · depends: F4-04, F4-06, F4-09, F4-10
  owns: research/lab/results/event/*
  uses: research/lab/DATA.md
  check: `python -m lab board` lists H01-H04 with all columns filled; `lab_runs` trial counts equal the registered grid sizes
- [x] F4-12 (2026-12-16) [P g3] · QUANT · Run and evaluate H05, H06, H07 through the replay runner (one target volume, `-j 3`, not during
  F3-V04 or LAT runs); same report form.
  owner: quant-research · model: sonnet · tier B · depends: F4-05, F4-06, F4-09
  owns: research/lab/results/replay/*
  uses: research/f3_plugins/REPORT.md (baseline numbers)
  check: `python -m lab board` lists H05-H07; the F3-21 parameter set inside each grid reproduces the F3-21 P&L on the same segments
- [ ] F4-13 · BE+QUANT · Engine parity: H04 (false breakout, taker in, maker / stop out) as Rust plugin `fbo`, replayed over the same
  windows as F4-11; compare trade by trade with the event engine. Tolerance fixed now: >= 95 % of entries matched within 1 s, entry
  price within 2 bps on matched trades, total net within one standard error; worse in the event engine than in replay is allowed, better
  is a fail. Fail = event results marked "parity failed" on the board and F4-04 fixed.
  owner: backend-dev + quant-research · model: opus · tier A (new plugin) · depends: F3-26, F4-04, F4-10, F4-11
  owns: crates/bot_core/src/platform/strategies/{fbo,registry,mod}.rs, config/strategies/fbo-*.yaml, research/lab/parity/*
  uses: skill:test-driven-development, crates/bot_core/src/platform/strategies/cvd_div.rs (pattern)
  check: `cargo test -p bot_core --lib platform::strategies::fbo && cargo clippy --workspace --all-targets -- -D warnings &&
  python research/lab/parity/compare.py` exits 0
- [ ] F4-18 · QUANT · H01 v2 on the perps deep book once F4-14 has >= 14 days (registered as a new version in F4-09's family, its
  trials added).
  owner: quant-research · model: sonnet · tier B · depends: F4-11, F4-14 (+14 days)
  owns: research/lab/results/event/H01v2/*
  uses: research/lab/DATA.md
  check: `python -m lab board` shows H01 v2 with the family trial count including v1

### Slice E - review, exit, docs
- [ ] F4-15 · REVIEW · Adversarial review of the lab: look-ahead in features and engines, leakage across folds (purge, embargo, train
  data in parameter choice), trial count honesty (any run path that skips `lab_runs`), bootstrap / DSR / PBO correctness against the
  known answers, fill rules 1-2, fee and funding sums, API auth.
  owner: reviewer · model: opus · depends: F4-06, F4-08, F4-11, F4-12
  owns: docs/reviews/F4-review.md
  uses: router finance/_family (integrity checklist), docs/platform/knowledge/validation.md
  check: every finding has severity and file:line
- [ ] F4-16 · QUANT+BE · Fix all P0 / P1 with a failing test first; rerun eval of every hypothesis touched (same trials, no new sets).
  owner: quant-research · model: opus · tier A · depends: F4-15
  owns: files named in the findings, docs/reviews/F4-review.md (status column)
  uses: skill:test-driven-development
  check: `python -m pytest research/lab/tests && cargo test -p dashboard_api --test lab_api`
- [ ] F4-V01 · QA · Phase exit: >= 5 hypotheses on `/lab` with every column filled; numbers recomputed from `lab_runs` by an independent
  script equal the board; every hypothesis `created_at` < its first run; family trial counts = distinct params in `lab_runs`; page
  checked in a browser with screenshots (board, one detail page, empty state).
  owner: qa-tester · model: sonnet · depends: F4-16 (F4-13 for event-kind rows to show parity)
  owns: docs/QA.md (section F4), docs/screenshots/lab/*, research/lab/v01_exit.py
  uses: mcp:playwright
  check: `python research/lab/v01_exit.py` exits 0
- [ ] F4-17 · DOCS · RUNBOOK "add a hypothesis in five steps", `knowledge/validation.md` (rules as built), STRATEGIES evidence column
  from the board, BLUEPRINT ADR-P8 addendum (as built), README lab line.
  owner: tech-writer · model: sonnet · depends: F4-V01
  owns: docs/RUNBOOK.md (lab section), docs/platform/{STRATEGIES,BLUEPRINT}.md, docs/platform/knowledge/validation.md, README.md (one line)
  uses: process/docs.md
  check: `python -m pytest research/lab/tests && cd dashboard && npm run build`

Order: g1 (F4-01, 02, 03, 14) now -> F4-09 after 02 -> g2 (04, 05, 10) after 01 + 02; F4-07 after 02, then 08 -> F4-06 after 03 + 04 +
05 -> g3 (11, 12) after 06 + 09 (+ 10 for 11) -> F4-13 after F3-26 + 11 -> 15 -> 16 -> V01 -> 17. F4-18 runs when its data exists and
does not block the exit. Before F3 closes everything except F4-13 can run; F4-17 waits for F3-27 (same RUNBOOK / STRATEGIES / BLUEPRINT
files). Shared files: `research/lab/tests/conftest.py` only by 02; `lib.rs` and `NavBar.tsx` one line each (07, 08), merged by the
orchestrator after any F3-26 change there. F4-13 edits `strategies/{registry,mod}.rs`, which BIG-04 (`mm_pro`) may also edit: F4-13
starts after BIG-04 is merged, or the orchestrator merges the two one-line registrations by hand. F4-05 calls `lab.run` of F4-04 only through
the kind dispatch, so it can be written before F4-04 is merged.

| Exit item | Tasks |
|---|---|
| hypothesis registry with the true number of trials | F4-02, 09 |
| validation kit: purged WF, block bootstrap, DSR, PBO, BH | F4-03, 06 |
| hypotheses run over recorded data (event engine and `replay`) | F4-01, 04, 05, 10, 13, 14 |
| leaderboard page | F4-07, 08 |
| >= 5 hypotheses with honest stats, recomputed | F4-11, 12, 15, 16; V01 |

Later (not F4): promoting an `evidence` hypothesis to a paper instance (lifecycle `candidate`, needs its own plugin task); replay warm
start across holes (F3-21 idea 6, a `replay` change); Kalman hedge for pairs (SA-2); seasonality / TSMOM / cross-sectional (DI-1, 2, 5)
as further hypotheses; ML meta-labeling over the owner setups (ML-1); `pf_trades` / `pf_mark` retention.

## Phase BIG (2026-12-12) - large account: size, fee tiers, better quoting (owner request)
Why: everything so far assumes a $10k deposit, ~$500 orders and the retail fee. A large account gets better fees but moves the
market and needs depth, queue and hedge logic. Known before we start: F1-08 found no venue / class / fee tier net positive for
plain touch quoting (research/f1_fee_matrix/REPORT.md), and the current `mm` loses ~1-2 bps per fill before fees, so a rebate
alone (0.2-1 bps, docs/platform/FEES.md) does not fix it. Paper only. Every report shows the chosen tier AND the retail tier.
- [ ] BIG-01 · BE · Deep book recording, first because it cannot be recorded afterwards. Today `md_book` keeps 20 levels, while
  ~90 % of our Binance orders rest deeper (S3-F3). Superseded 2026-12-12: done inside the separate LAT-02 recorder, so
  `bot` and `bot-btc` are NOT restarted. Original text: raise `recorder.depth` to 100 (the Binance feed publishes 200), measure rows/day, size/day after compression, dropped rows and bps covered per venue and pair. If 100 levels
  cover < 15 bps, add price-bucketed depth beyond them. Needs a restart of `bot` and `bot-btc`: only with the owner's yes, and
  after the S3 hold-out window h12 ends (2026-12-12 13:00Z).
  owner: backend-dev · model: sonnet · owns: config/config.yaml (recorder), crates/bot_core/src/persistence/recorder.rs
  check: 1 h live: 100 levels stored for ETH and BTC on Binance, 0 dropped rows, projected 30-day size fits the free disk;
  share of `mm` orders with unknown queue on that hour, before / after
  state 2026-12-12: hour 09:07-10:07Z passed live, 100 levels, 0 gaps, 19 GB / 30 d vs 166 GB free. OPEN: the last part. `mm` has
  not quoted since 2026-12-07 14:41Z, so only a proxy exists (old quote distances vs that hour's books): unknown queue
  20 levels 84 / 76 % (BTC / ETH), 100 levels 65 / 26 %, 1000 levels 0 %. The paper model does not read the recorder files yet.
- [x] BIG-02 · BE · Fee and size scenarios in the replay: deposit $10k / $100k / $1M x tier retail / VIP / MM program per venue
  (FEES.md is the source), limits scaled with the deposit. The volume or maker share each tier requires is checked against the
  volume the run really makes; a tier it would not earn is marked "not reachable".
  owner: backend-dev · model: sonnet · depends: F3-04
  check: hand-computed fee and rebate for one fill per tier; one table, 3 deposits x 3 tiers, with reachability
- [ ] BIG-03 · QUANT · Own impact and capacity: our displayed size and our fills change the market. Estimate the mid response to
  large prints and to large resting levels from recorded data, add it to the paper fill model as an option (off = today's
  numbers), then draw net bps and $/day against order size per venue and pair.
  owner: quant-research · model: opus · depends: BIG-01 (>= 7 days of data), BIG-02
  check: option off gives the same 16 hashes of `baseline.sh verify`; capacity curve with its error band; size where net = 0
- [x] BIG-04 (2026-12-15) · QUANT+BE · `mm_pro` plugin on the F3 runtime: ladder of several levels, queue-aware keep / cancel (do not give up a
  good place), size and skew from book imbalance and microprice, side pull on toxic flow, hedge of residual inventory on perps
  (2 bps maker / 5 bps taker retail). Each part is switchable and measured on its own.
  owner: quant-research + backend-dev · model: opus · depends: F3-15 (mm plugin), BIG-02
  check: each part vs `mm` on the same windows, delta with replicate sd; hold-out read for the chosen set only
- [ ] BIG-05 · QUANT · Verdict: is there a deposit x tier x venue where `mm_pro` is net positive after impact? If yes, the smallest
  such account and what must be applied for; if no, say so and stop the line.
  owner: quant-research · model: opus · depends: BIG-03, BIG-04
  check: research/big_account/REPORT.md with hold-out result and deflated Sharpe

Order: BIG-01 now, next to S3 / F3. BIG-02 after F3-04, BIG-04 after F3-15, BIG-03 when 7 days of deep books exist, BIG-05 last.

## Phase LAT (2026-12-12) - latency: from hundreds of ms to single-digit ms on Binance (owner request)
Why and all numbers: docs/LATENCY_PLAN.md. The owner's PC is ~4 ms (p50) from the Binance WebSocket API, while the bot waits 250 ms on
average for its timer. Benefit for P&L is not shown (S3-E01 = noise), so LAT-05 maps where it pays. Stage 0 runs next to S3 / F3 and touches no
file they own; stage 1 is F3 Slice G; stages 2-3 come after F3. Paper only; items marked OWNER need the owner's yes.

### Stage 0 - measure (now, in parallel)
- [x] LAT-01 · OWNER · Sync the Windows clock (about 1.7 s behind Binance on 2026-12-12).
  check: offset below 20 ms against Binance `serverTime`
  done 2026-12-12 ~09:04Z: +2..+3 ms (RTT 7-10 ms), w32time Running / Automatic. Containers use the WSL clock, not this one.
- [ ] LAT-02 · BE · Record raw spot `bookTicker` + trades for BTCUSDT and ETHUSDT with receive time, as a separate process writing
  compressed files; running bots are not restarted and the main database is not used. At least 3 full days.
  owner: backend-dev · model: sonnet · owns: research/latency/record/**
  check: 3 days without unexplained gaps in update ids; reconnects listed; size per day and free disk noted
  state 2026-12-12: recording since 09:03:59Z (research/latency/record, README there); run the check not before
  2026-12-15 09:04Z: `python research/latency/record/check.py`
- [x] LAT-03 · BE · `criterion` benches of parse, book update, quote decision and risk check; results = baseline.
  owner: backend-dev · model: sonnet · depends: F3-13 (the pure `QuotingCore`) · owns: crates/bot_core/benches/**, bench entries in Cargo.toml
  check: `cargo bench -p bot_core` runs; p50 / p99 written to docs/LATENCY_PLAN.md
- [x] LAT-04 · QUANT · Latencies measured from Japan (Binance ~2-5 ms one way, Coinbase ~95, Kraken ~125) as a named profile passed by
  override. The committed EU values stay, otherwise the parity hashes change.
  owner: quant-research · model: sonnet · owns: research/latency/profiles/**
  check: `bash research/f3_parity/baseline.sh verify` still OK; one window run with both profiles
- [ ] LAT-05 · QUANT · **Latency map**: replay LAT-02 data at 250 / 50 / 10 / 5 / 2 ms total latency; net bps per fill and 5 s markout vs latency.
  Split by volatility, spread, distance from the touch, order size and fee tier, not only the average. Mark = 250 -> 10 ms gains more
  than 0.3 bps on both pairs; below it nothing is dropped, the report names the untested conditions. Rerun on `mm_pro` (QUEUE 10).
  owner: quant-research · model: opus · depends: LAT-02, LAT-04, F3-04, F3-15 · owns: research/latency/gate/**
  check: research/latency/gate/REPORT.md with replicate sd next to every delta and the verdict

### After F3 - order client, stage 2 (AWS Tokyo), stage 3 (tuning)
- [x] LAT-06 · BE · Binance WebSocket API order client: Ed25519 logon, place / cancel / cancel-replace by order id, user stream by signature,
  pipelined. Fixes a defect: the present live client gets fills through `POST /api/v3/userDataStream`, which answers 410 Gone. Built
  and tested against a mock server behind the `live` feature; no run mode enables it.
  owner: backend-dev · model: opus · tier A · depends: F3-V04, F3-29
  owns: crates/shared_core/src/venues/live/binance*.rs
  check: mock-server tests: reconnect, lost ack, duplicate, 429, all replace outcomes; Spot Testnet run only after OWNER gives a test key
- [ ] LAT-07 · OWNER+DEVOPS · AWS account with a billing alarm; one `t3.micro` per Tokyo zone for an hour, same probe as at home.
  depends: LAT-05 report, F3-31 · check: p50 / p99 per zone id; go only if p99 is at least 2x better than home; machines deleted
- [ ] LAT-08 · OWNER+DEVOPS · Trading process and journal alone on a server (from ~$80 a month), database and dashboard at home over a
  private tunnel, no public ports, kill switch without the dashboard.
  depends: LAT-07 = go · check: tunnel cut does not stop or slow it; clock error < 1 ms; 72 h paper soak next to home
- [ ] LAT-09 · BE · Tuning, only of the largest measured segment: release profile, single-thread hot path, integer ticks, SBE feed, FIX.
  SBE and FIX need an API key (OWNER).
  depends: LAT-08, LAT-03 · check: each change kept only if it wins at p99; before / after in docs/LATENCY_PLAN.md

Order: LAT-01, 02, 04 now; 03 after F3-13; 05 after F3-15; Slice G after V03; 06 after V04; then 07 -> 08 -> 09.
