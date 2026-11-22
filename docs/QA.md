# QA report - MM Bot (trading-live router step 7, paper)

Date: 2026-11-22 19:54-20:18 UTC (live part; 2026-11-23 local) · Build: `f5cefa9` (develop) + new `crates/bot_core/tests/order_path_fault_injection.rs` · Env: local Docker stack, PAPER only, no live keys, no live venue calls · Author: qa-tester
Task: H-Q1. No product code was changed.

**Verdict: GREEN for "paper-ready" - scope-limited, see section 8.** 0 failed / 0 skipped tests, 0 open tier-A issues, all drills passed. This is NOT evidence for a live stage: the 14-day Stage-1 soak (G6), the backtest-live parity report (G11) and the venue-side gates (G4, G7) are not done and are not claimed. One open P2 (R-09) was reproduced again, with live numbers (section 6); it is tier B (lost quotes, no exposure), not tier A.

## 1. Risk map

| Area (order path) | Tier | Gate | Tests (unit file:line, integration) | Result |
|---|---|---|---|---|
| Pre-trade limits: position, resting exposure, reduce-only, collar, post-only cross, stale/venue health, kill flag | A | G1 | `risk/limits.rs` 252-525 (24), `risk/manager.rs` 798-1069 (adv_three_venue 943, adv_mid_jump 976/988, **property 1009**), router `adv_*` 833/859/920/941 + new property test | 364/364 pass |
| Cancels never gated | A | G1/G2 | `manager.rs:853`, `router.rs:859,881`, `engine.rs:847`, new stale-feed + disconnect tests | pass |
| Kill switch: triggers, persistence, supervisor lifecycle, fail-closed | A | G2 | `supervisor.rs` 556-713 (10), `kill_switch.rs` 241-400 (14), `dashboard_api/halt.rs` 319-459 (14), new all-venues-down + clock-drift tests, live drills A | pass |
| Idempotent orders / order event log | A | G3, G10 | `router.rs` 592-707 (CREATED before venue call, dup id, ACK/REJECT/CANCEL), `paper.rs:640`, new resend-after-restart test, soak consistency check | pass |
| Reconciliation, restore, restart | A | G5 | `reconciler.rs` 215-270, `restore.rs` 178-314, `supervisor.rs:568,661`, new orphan-crash + restore-across-midnight tests, live drill B | pass |
| Clock offset / drift halt | A | G8 | `market_data/clock.rs` 121-196 (9), `supervisor.rs:698`, new drift test, live offset log | pass |
| Stale feed / disconnect | A | G7-lite | `orderbook_store.rs` 140-158, `engine.rs` 546-596, `router.rs` 721, new stale-feed + single-venue-disconnect tests | pass |
| Paper venue fill model | B | G11 | `paper.rs` 617-877 (13) | pass |
| Quoting engine / skew / sizing | B | - | `quoting/*` 39 tests | pass |
| Control-plane auth (JWT, PIN, Origin/Host) | A | G9 | `auth.rs` 113-136, `dashboard_api/lib.rs` 276-326; live: wrong PIN rejected on clear-kill | pass |
| Dashboard | C | - | `tsc --noEmit`, `next lint`, `npm run build` (no UI change in H-Q1) | pass |
| Live venue clients, rate limits (429/418), signing | A (future) | G4, G7 | unit tests only (`shared_core/venues/live/*`); never exercised against a venue | **not tested** (paper stage) |

## 2. Commands run

All on the host (Kaspersky did not block the test binaries this time).

| Command | Result | Counts |
|---|---|---|
| `cargo build --workspace` | exit 0 | - |
| `cargo clippy --workspace --all-targets -- -D warnings` | exit 0 | 0 warnings |
| `cargo test --workspace` | exit 0 | bot_core lib **281** + integration `order_path_fault_injection` **8** + dashboard_api **39** + shared_core **36** = **364 passed, 0 failed, 0 ignored** (bin/doc targets 0 tests) |
| `cd dashboard && npx tsc --noEmit` / `npx next lint` | exit 0 / "No ESLint warnings or errors" | - |
| `cd dashboard && npm run build` | exit 0 | - |

Test output tail (`cargo test --workspace`):
```
bot_core lib                      test result: ok. 281 passed; 0 failed; 0 ignored
tests\order_path_fault_injection  test result: ok. 8 passed; 0 failed; 0 ignored   (4.7 s)
dashboard_api                     test result: ok. 39 passed; 0 failed; 0 ignored
shared_core                       test result: ok. 36 passed; 0 failed; 0 ignored
```
Before this task: 281 + 39 + 36 = 356. New: +8.

Flake check of the new suite (compiled binary, wall-clock tests): 20 sequential runs 20/20 pass; 18 runs 3-way parallel (CPU contention) 18/18 pass; the final `cargo test --workspace` above is green. (Before the harness fix `start_feeds_after_boot`, 1 of 5 full-workspace runs and about 1 of 4 loop runs failed in `wait_quoting`: that was R-09, see section 7, not a product regression.)

Test DB rule: the unit/integration tests use in-memory stores only (no database, `MemoryKillStore`, `RecSink`). The soak queried the dev DB read-only (`SELECT`); the drills wrote only through the bots' own kill/clear-kill paths (user-approved). Paid or live APIs: none called.

## 3. Tier-A inventory (what already existed, file:line)

Existing before H-Q1 (all pass):
- Resting-exposure property test: `crates/bot_core/src/risk/manager.rs:1009` `property_random_three_venue_interleavings_never_exceed_the_limit` (40 seeds x 400 steps), with `adv_three_venue_bids_cannot_fill_past_the_limit:943`, `adv_mid_jump_still_places_the_reducing_side:976`, `adv_over_limit_after_fills_still_places_the_reducing_side:988`, `cancelled_or_filled_orders_free_their_room:957`.
- Limits boundaries: `limits.rs:268` exact limit passes, `:294` collar exact/one tick beyond, `:307` post-only cross, `:354/:365/:374` reduce-only incl. flip, `:507` check priority.
- Router end to end: `router.rs:833` `adv_three_venue_bids_stop_at_the_position_limit`, `:859` stale venue cancel-all still cancels, `:881` stale->fresh never two bids, `:920` off-market rejected, `:929` order exactly at collar passes, `:941` post-only cross rejected, `:996` fill after kill still forwarded and persisted.
- G3/G10: `router.rs:627` CREATED before venue call and ACK after, `:644` no venue call when CREATED cannot be persisted, `:592` CREATED timeout -> not sent, `:654` duplicate client id -> one venue call, `:671/:697/:707` REJECT/CANCEL events, `:684` reject-alert throttle; `paper.rs:640` venue rejects a reused id.
- Supervisor / kill (R-20..R-24): `supervisor.rs:556` persisted kill -> nothing spawned, `:568` unknown order -> halt before first quote, `:590` kill row + flat venues, `:622` flag + cancel within 200 ms with a hung store, `:645` exactly one respawn, `:661` resume reconcile re-halts, `:683` stale commands not handed to the new router, `:698` automatic trigger persisted, `:713` persist retry + CRITICAL alert. `halt.rs:345` kill -> rebuild -> same reason/time, `:371/:378` store missing/unreadable -> start HALTED, `:443/:459` clear-kill failure keeps halt. `kill_switch.rs:308-:346` cancel-until-flat passes/backoff/stuck venue, `:366-:376` all-venues-down tracker.
- Reconcile/restore: `reconciler.rs:224` unknown order halts, `:240` known order passes, `restore.rs:251-:314` split at midnight, full position across midnight, carry-over out of the daily window, stored day start; `manager.rs:631-:771` restart mid-day keeps daily PnL/drawdown, day rollover.
- Clock: `clock.rs:139/:150` breach when local clock far ahead/behind, `:159/:176` latency spike and old backlog ignored, `:167` one odd venue cannot decide.
- Attack tests: `adv_*` in router/manager/engine (names above); mutation scoreboard in `docs/review/verify-r2.md` (M25-M28, M37 killed).

Added by H-Q1: `crates/bot_core/tests/order_path_fault_injection.rs` (8 integration tests). Real `QuotingEngine` + `Router` + `RiskManager` + `Supervisor` + 3 `PaperVenueClient`s; only the market-data feed, kill store and event sink are in-memory fakes.

| # | Test | Fault / property | Asserts |
|---|---|---|---|
| 1 | `should_cancel_everything_and_stay_silent_when_the_feed_goes_stale_then_recover` | feed silent, connection "up" (stale) | all 6 resting orders cancelled; 0 new CREATED for 3x stale window; no kill; on recovery exactly 1 bid + 1 ask per venue |
| 2 | `should_pull_only_the_disconnected_venue_and_keep_quoting_the_others` | one venue disconnects | Kraken flat and not re-quoted; Binance/Coinbase keep 2 orders each |
| 3 | `should_kill_flatten_and_persist_when_all_venues_are_down_but_not_when_only_some_are` | all venues down > N s (R-13) | 2 of 3 down: no kill; 3 of 3: killed, venues flat, row `all_venues_down...`, a queued Place never reaches a venue, no respawn |
| 4 | `should_halt_on_clock_drift_but_not_on_the_known_docker_offset_and_resume_after_clear_kill` | clock skew (G8) | -9 s (known Docker offset) does not halt; +45 s halts, flat, persisted `clock drift`, no orders while halted; clear-kill -> reconcile -> respawn -> quoting again, row removed |
| 5 | `should_halt_on_orphan_orders_after_a_crash_then_flatten_and_resume_only_after_clear_kill` | crash with orders resting, restart mid-order (G5) | restarted process spawns nothing, halts "reconciliation", sends 0 orders, supervisor flattens orphans, only clear-kill respawns |
| 6 | `should_leave_exactly_one_order_at_the_venue_when_a_client_order_id_is_resent_after_a_restart` | duplicate/retry after restart (G3) | exactly one order at venue; second send is a REJECT "duplicate client_order_id" |
| 7 | `should_refuse_to_add_and_allow_reducing_when_restored_inventory_spans_midnight` | restore across UTC midnight (R-10) | restored net 2.5 = limit; buy refused (`max_position_pct` REJECT), reducing sell rests |
| 8 | `property_filled_position_never_exceeds_the_limit_and_venue_orders_equal_intended_orders` | random 3-venue order flow, real fills through the paper matcher, random cancel-alls; 10 seeds x 250 steps (buy-heavy, sell-heavy, balanced) | after every step \|net filled\| <= 2.5 (limit); every venue order was ACKed by the router with the same side/price/size; no client id ACKed twice; ACK implies CREATED; non-vacuous: >200 fills, max \|net\| >= 2.0, >= 1 `max_position_pct` reject |

Red-green evidence (mutations applied to a scratch copy, not the repo; each reverted):

| Mutation | Defect re-introduced | Killed by |
|---|---|---|
| M1 | router gates `CancelAllVenue` on a stale venue (R-03) | tests 1, 2 |
| M2 | position check ignores resting orders (R-01) | test 8 |
| M3 | startup reconcile always clean (G5) | test 5 |
| M4 | restore forgets carry-over (R-10) | test 7 |
| M5 | paper venue accepts a reused client id (G3) | test 6 |
| M6 | all-venues-down threshold x1000 | test 3 |
| M7 | supervisor skips its own kill persist | **survived**: redundant by design (`trip_kill` persists first); the supervisor-only path is covered by `supervisor.rs:590` (M27) |

## 4. Fault-injection coverage vs the router list

| Fault | Where | Result |
|---|---|---|
| stale feed | tests 1, 2 + `engine.rs:563`, `router.rs:859` | covered |
| disconnect (one venue / all venues) | tests 2, 3 | covered |
| clock skew | test 4 + live offset log | covered |
| restart mid-order | tests 5, 6 + drills | covered |
| restore across midnight | test 7 + `restore.rs` + live restore (ETH `carryover_fills=6`) | covered |
| duplicate events | tests 6, `paper.rs:640` | covered (client id); duplicate fills not tested |
| timeouts / 5xx / 429 / 418 / out-of-order venue events | - | **N/A on paper** (the paper client cannot time out); G4/G7 gate live |
| DB outage (kill store unreadable/hung) | `supervisor.rs:622,713`, `halt.rs:371-378` | unit only; not drilled live (would stop persistence on both bots; not approved) |

## 5. Recovery drills (live, paper stack)

Times UTC, 2026-11-22. Login via `POST /api/login`, kill/clear-kill via `/api/control/{kill,clear-kill}` with Bearer JWT + PIN (no Origin header).

**Drill A - ETH (port 8080): kill -> restart -> still halted -> clear-kill -> trades: PASS**

| Time | Step | Evidence |
|---|---|---|
| 20:12:14 | baseline | health Running/halted:false; DB ETH 8349 fills, net -0.05837 |
| 20:12:14 | `kill` | `{"ok":true,"mode":"Killed"}`; 3 s later health `halted:true`, reason "manual kill (dashboard)"; `kill_state` row written; 0 new CREATED in the next 3 s |
| 20:12:18 | `docker compose restart bot` | log: "starting HALTED: persisted kill is active (clear-kill to resume)" |
| 20:12:32 | health after restart | `halted:true`, same reason and `halted_at` 20:12:14.756 (kill NOT lost; closes the H-V1 finding B4) |
| 20:12:15-20:13:38 | halted window (83 s) | 0 order_events and 0 fills for ETH; BTC unaffected (684 events/60 s) |
| 20:13:48 | clear-kill with wrong PIN | `{"ok":false,"message":"Incorrect PIN"}`, still halted |
| 20:13:48 | clear-kill PIN 000000 | `{"ok":true,"mode":"Running","message":"Kill cleared - trading resuming"}`; `kill_state` rows 0 |
| 20:14:08 | 20 s after clear | ETH CREATED 138 = ACK 138, CANCEL 70, 4 fills; health Running/halted:false |

**Drill B - BTC (port 8081): restart mid-trading -> state restored: PASS**

| Time | Step | Evidence |
|---|---|---|
| 20:14:16 | before | 48 ACKs in the last 10 s; DB BTC 4185 fills, net -0.0023806 |
| 20:14:16 | `docker compose restart bot-btc` | log: "restored persisted fills ... carryover_fills=0 todays_fills=4185" |
| 20:14:34 | after | health Running/halted:false; DB BTC 4185 fills, net -0.0023806 (identical); 0 `kill_state` rows |
| 20:14:16-20:15:05 | 49 s after restart | CREATED 240 = ACK 238 + REJECT 2 (stale-data, see R-09), CANCEL 149, 15 fills |

Restore across midnight on the real DB: ETH restart log `restored persisted fills ... carryover_fills=6` (inventory from earlier UTC days restored, R-10 closed).

Not drilled live: clock-skew halt (compose does not pass `MM_MAX_CLOCK_DRIFT_MS`; lowering it needs a compose change outside this task). The live monitor measured -9.25 s (Docker VM) and, after the 20:12 restart, ~0 ms (VM clock re-synced), limit 30 s: no halt. Halt path itself is covered by test 4.

End state: both bots `Running`, `halted:false`, `kill_state` empty, both trading (re-verified 20:17 UTC: both Running, halted:false, 0 kill_state rows, fills flowing).

## 6. Paper soak (both bots, one window, no interference)

Window 19:54:54 - 20:11:46 UTC = 16 min 52 s, 17 samples (one per ~60 s) of `/api/health` + `docker stats` + DB counts. Drills ran after the window.

| Metric | ETH/USDT (bot) | BTC/USDT (bot-btc) |
|---|---|---|
| health every sample | 17/17 Running, halted:false | 17/17 Running, halted:false |
| spurious kills / `kill_state` rows | 0 / 0 | 0 / 0 |
| fills | 13 (8 BUY 0.204, 5 SELL 0.204) | 9 (all SELL, 0.0063 BTC) |
| order_events CREATED / ACK / REJECT / CANCEL | 4518 / 4489 / 29 / 3082 | 2914 / 2884 / 30 / 2474 |
| consistency | CREATED = ACK + REJECT exactly; 0 duplicate CREATED ids; 0 ACK without CREATED | same (2914 = 2884 + 30) |
| REJECT reasons | 29 x "Stale market data: last update ~5xx ms ago" (Kraken 25, Coinbase 4); max 6 per minute, no burst | 30 x same (Kraken 29, Coinbase 1) |
| CPU (docker stats) | 1.1-3.0 % | 1.1-3.3 % |
| memory | 74.1 -> 76.4 MiB | 29.6 -> 31.1 MiB (small drift, ~+3 % / +5 % in 17 min; too short to call a leak) |

Fill activity in the window was low (market quiet; earlier windows saw 100+ BTC fills in 10 min), so the soak shows stability and bookkeeping consistency more than throughput.

**Parity note (G11) - read this before reading any PnL.** Paper fills have NO queue position and no market impact: a resting bid fills as soon as any sell print trades at or below its price, whatever the real queue ahead of it would be. Paper fill rate and PnL are therefore optimistic, by an unmeasured amount. There is no backtest and no live venue comparison, so no parity figure exists; none of the PnL, fill counts or fill-rate numbers in this report or on the dashboard may be used as evidence of a profitable strategy or as a basis for sizing a live stage. G11 (parity report) is open until a stage-1 run is compared with a backtest.

## 7. Bugs / findings

| # | Severity | Repro | Status | Regression test |
|---|---|---|---|---|
| R-09 (existing, re-confirmed) | P2, tier B | The router can handle a Place before it has seen that venue's book (select picks the command first, or the router subscribed after the first book): REJECT "Stale market data: last update 18446744073709551615 ms ago"; the engine already marked the quote as resting and does not re-send until the market moves or the 30 s quote life ends. Reproduced in the test harness (every integration test was flaky under load until the feed was started after the router was subscribed) and live: 59 stale rejects in the 17-min soak (~0.8 % of orders) and 2 of 240 after the BTC restart. No exposure risk (a missing quote, never an extra order; the engine always cancels before posting). | **open** (backlog P2). Proposed: H-B23 (BE, sonnet, owns `routing/router.rs`, `quoting/engine.rs`): router returns per-order outcome (ack/reject) to the engine; engine clears the side on reject and re-posts next cycle; also seed the router book store at spawn. check: test "router started after the first book, engine quote rejected -> re-posted within one cycle". | none yet (workaround in harness: `start_feeds_after_boot`) |
| N-1 | P3 | `spawn_clock_monitor` and `spawn_health_sampler` (the wiring of drift / all-down triggers) live in `main.rs` (binary) and have no automated test; only the building blocks and the supervisor are tested. Live: clock monitor ran, no halt. | open (proposal H-B24: move both into the library and test them) | - |
| N-2 | info | Live clock offset changed from -9.2 s to ~0 ms between 19:22 and 20:12 (Docker VM clock re-synced). Staleness uses receive time, so unaffected. | no action | - |

No test failed. Nothing else found. Review round-2 backlog (R-24..R-41, S-03..S-08, D-03..D-13) was not re-opened.

## 8. Not tested / residual risk

- **Stage-1 duration**: the router asks for a soak >= stage-1 (default 14 days, multiple regimes). Done here: 16 min 52 s plus the day of history in the DB. A 14-day paper run and G6 sign-off are still open before any live stage.
- G11 parity report (no backtest exists); fill model optimistic (section 6).
- G4 unknown outcomes, G7 rate limits / reconnect jitter, venue-side kill (cancel-on-disconnect), signed requests: live code exists but was never run against a venue; no testnet run (needs the user's request and testnet keys).
- DB outage drill, Redis outage, Docker/host power loss, disk full: not drilled live.
- Live clock-drift halt not drilled (compose has no env pass-through); `main.rs` monitor wiring untested by automation (N-1).
- Load / many pairs; 3 venues, 2 pairs only.
- Dev credentials (admin/admin, PIN 000000, `MM_DEV_INSECURE=1`) still active (REVIEW R-37: user to rotate).
- Browser E2E not re-run in H-Q1 (no UI change since the H-F9 / H-F8 Playwright passes).
- Tier-A branch coverage was not measured (no `cargo llvm-cov` in the toolchain); the tier-A claim rests on the inventory and the mutation table, not on a percentage.

## 9. Gate evidence summary (paper scope)

| Gate | Evidence in this report |
|---|---|
| G1 risk layer | tests above incl. property tests (unit + e2e), M2 killed |
| G2 kill switch | auto (daily loss / drawdown / all-down / drift), manual (PIN API), persistence across restart (drill A), clear-kill with PIN; CLI/file flag and venue-side path not present (paper) |
| G3 idempotent orders | tests 6, `router.rs:627-654`; venue dedupe (paper); real-venue retry rules N/A |
| G4 unknown outcomes | N/A (paper) |
| G5 reconciliation | tests 5, 7, drills A/B |
| G7 exchange constraints | N/A (paper) |
| G8 time | test 4, live offset log |
| G9 secrets | no keys in this stack; control-plane guards tested (`lib.rs:276-326`) |
| G10 monitoring | order_events 100 % consistent over the soak; alert-route test to an external channel not run here |
| G11 parity | OPEN (note in section 6) |
