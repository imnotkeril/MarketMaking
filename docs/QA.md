# QA report - MM Bot (trading-live router step 7, paper)

Date: 2026-11-22 19:54-20:18 UTC (live part; 2026-11-23 local) · Build: `f5cefa9` (develop) + new `crates/bot_core/tests/order_path_fault_injection.rs` · Env: local Docker stack, PAPER only, no live keys, no live venue calls · Author: qa-tester
Task: H-Q1. No product code was changed.

**Verdict (revised after the QA audit, `docs/audit/qa-audit.md`): all executed tests are green (370 passed, 0 failed, 0 skipped, 0 ignored; drills passed), but the verdict is "paper-ready, CONDITIONAL" and not an unconditional GREEN, because two items are open (see section 12):**
- **A-01 (tier A, in progress, see H-B24):** the monitor wiring (`spawn_clock_monitor`, `spawn_health_sampler`) that feeds the clock-drift and all-venues-down kill triggers is not covered by an automated test; H-B24 (another agent) is adding those tests. Until it lands and is re-run, the tier-A kill-trigger claim is limited to the building blocks and the supervisor.
- **A-02 (R-09, tier B):** open P2, **waiver pending user decision (H-B23 in backlog)**. The exit check forbids GREEN with anything open in tier A/B; this report does not claim that waiver.

This is NOT evidence for a live stage: the 14-day Stage-1 soak (G6), the backtest-live parity report (G11) and the venue-side gates (G4, G7) are not done and are not claimed. Several SPEC section 5 ACs are not verified (section 10, AC table). R-09 was reproduced again, with live numbers (section 6); it is tier B (lost quotes, no exposure; the no-exposure part is argued from the engine's cancel-before-post, not tested).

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
| Control-plane auth (JWT, PIN, Origin/Host) | A | G9 | `auth.rs` 113-136, `dashboard_api/lib.rs` 276-326; live: wrong PIN rejected on clear-kill. **Added for audit A-03** in `crates/dashboard_api/tests/control_auth.rs` (6 tests): missing / empty / scheme-only / malformed / wrong-scheme / lowercase-scheme / wrong-signature / expired (1 h and 5 min, past leeway) Bearer -> 401 on `POST /api/control/kill` (:110, flag, halt reason and mode unchanged) and `POST /api/control/clear-kill` (:125, a really killed bot stays halted; durable in-memory store, so a dropped check would clear it); token checked before PIN on kill/clear-kill/pause/unpause (:148); valid token control case (:161); `/ws` handshake over real loopback TCP: no / empty / malformed / wrong-signature / expired token -> 401, valid -> 101 (:217, :232) | pass (6/6) |
| Dashboard | C | - | `tsc --noEmit`, `next lint`, `npm run build` (no UI change in H-Q1) | pass |
| Live venue clients, rate limits (429/418), signing | A (future) | G4, G7 | unit tests only (`shared_core/venues/live/*`); never exercised against a venue | **not tested** (paper stage) |

## 2. Commands run

All on the host (Kaspersky did not block the test binaries this time).

| Command | Result | Counts |
|---|---|---|
| `cargo build --workspace` | exit 0 | - |
| `cargo clippy --workspace --all-targets -- -D warnings` | exit 0 | 0 warnings |
| `cargo test --workspace` (re-run for the audit fixes, 2026-11-23) | exit 0 | bot_core lib **281** + integration `order_path_fault_injection` **8** + dashboard_api lib **39** + dashboard_api integration `control_auth` **6** + shared_core **36** = **370 passed, 0 failed, 0 ignored** (bin/doc targets 0 tests). H-Q1 original run was 364 (without `control_auth`). Runtime of the whole suite (excl. compile): 0.59 + 4.71 + 1.15 + 0.01 + 0.07 = ~6.5 s |
| `cargo clippy --workspace --all-targets -- -D warnings` (same re-run) | exit 0 | 0 warnings |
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
| R-09 (existing, re-confirmed) | P2, tier B | The router can handle a Place before it has seen that venue's book (select picks the command first, or the router subscribed after the first book): REJECT "Stale market data: last update 18446744073709551615 ms ago"; the engine already marked the quote as resting and does not re-send until the market moves or the 30 s quote life ends. Reproduced in the test harness (every integration test was flaky under load until the feed was started after the router was subscribed) and live: 59 stale rejects in the 17-min soak (~0.8 % of orders) and 2 of 240 after the BTC restart. No exposure risk (a missing quote, never an extra order; the engine always cancels before posting). | **open** (backlog P2; **R-09 is tier B, waiver pending user decision (H-B23 in backlog)** - fix it or record the user's waiver; this report does not grant one). Proposed: H-B23 (BE, sonnet, owns `routing/router.rs`, `quoting/engine.rs`): router returns per-order outcome (ack/reject) to the engine; engine clears the side on reject and re-posts next cycle; also seed the router book store at spawn. check: test "router started after the first book, engine quote rejected -> re-posted within one cycle". | none yet (workaround in harness: `start_feeds_after_boot`) |
| N-1 | P3 | `spawn_clock_monitor` and `spawn_health_sampler` (the wiring of drift / all-down triggers) live in `main.rs` (binary) and have no automated test; only the building blocks and the supervisor are tested. Live: clock monitor ran, no halt. | **open, in progress, see H-B24** (another agent is moving both into the library and adding the wiring tests; re-run and update this row when it lands). Tier A per the risk map (kill triggers), so this blocks an unconditional GREEN | - |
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
- Browser E2E not re-run in H-Q1; earlier evidence is linked in section 11 (dashboard unchanged since 43b046d, checked with git).
- Tier-A branch coverage was not measured (`cargo llvm-cov` is not installed: `cargo llvm-cov --version` -> "no such command"; not installed on purpose); the tier-A claim rests on the inventory and the mutation table, not on a percentage.
- The `control_auth` tests were not mutation-checked against product code (QA does not edit product code); they assert 401 plus unchanged state, and a valid-token control case proves the harness reaches the handlers.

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

## 10. Acceptance criteria table (SPEC section 5) - added for audit A-04

Legend: **VERIFIED** = test or recorded live evidence directly shows the AC; **PARTIAL** = the part named is shown, the rest is not; **NOT VERIFIED** = no evidence in the repo (reason given). Test refs are `file:line` of the test fn. Dates/times UTC. Nothing here was re-walked in a browser for this audit pass (see section 11).

| AC | Status | Evidence / reason |
|---|---|---|
| **5.1** 3 venues connected simultaneously (book + trades) | PARTIAL | Live: soak (section 6) shows order flow and stale rejects naming Kraken and Coinbase plus Binance quotes on both bots, 17/17 samples Running; `docs/review/verify-r2.md` stack up. No test asserts "3 WS feeds connected"; pairs are ETH/USDT, BTC/USDT (not USDC). |
| 5.1 Aggregated L2 book correct, rendered <= 250 ms | PARTIAL | Merge logic: `market_data/aggregator.rs:133`, `:148`. Panel render shown in `docs/screenshots/live-1600.png` / QA-H-V1 Part A. The 250 ms latency was **not measured**. |
| 5.1 Reconnect: exponential backoff, DEGRADED/DOWN in Panel 6.1, REST re-sync | PARTIAL | Backoff: `market_data/mod.rs:108`, `:118`, live clients `shared_core/venues/live/binance.rs:490`, `coinbase.rs:475`, `kraken.rs:442`. Panel 6.1 DEGRADED/DOWN after killing a WS and REST snapshot re-sync on reconnect: **NOT VERIFIED** (no venue-connection kill drill in the paper stack). |
| 5.1 Stale > 500 ms: badges + quoting pauses for that venue | PARTIAL | Quoting pause/cancel: `market_data/orderbook_store.rs:148`, `quoting/engine.rs:563`, `routing/router.rs:859`, `crates/bot_core/tests/order_path_fault_injection.rs:344` (cancels all, silent for 3x the stale window, recovers). `STALE DATA` / `STALE WARNING` badges in Panels 1.1/1.8: **NOT VERIFIED** in a browser. |
| **5.2** 5 signals on every tick, Panel 1.11, ranges (OFI/Momentum in [-1,1]) | PARTIAL | Unit tests per signal in `signals/` (e.g. `vol_acceleration.rs:67`, `:74`, `large_print.rs:104-143`, `regime/features.rs:54-83` normalisation/clamp). The [-1,1] bound for OFI/Momentum and the Panel 1.11 render were not separately asserted or checked by QA: **NOT VERIFIED** for those two parts. |
| 5.2 Regime classifier RANGING/TRENDING/CHAOTIC + confidence, thresholds | PARTIAL | `regime/rules.rs:130`, `:139`, `:148`, `:155`, `:165`, `:173`, `:182` (rules, priority, exact threshold). Panel 1.10 render not checked by QA. |
| 5.2 `ml` feature without model file falls back to rules, no panic | NOT VERIFIED | Only the no-`ml` path is tested: `regime/mod.rs:90`. A build with `--features ml` and no model file was not run. |
| **5.3** Quote every 500 ms per venue, `base_spread x regime.spread_mult`, skew | PARTIAL | Spread/skew math: `quoting/spread.rs:29`, `quoting/skew.rs:57`, `quoting/engine.rs:490`, `:527`, `:615`, `:644`. The 500 ms cadence as a measurement and the Panel 1.8 display: not measured. |
| 5.3 Paper place resolves after simulated latency per venue (5/12/20 ms), Panel 1.13 | PARTIAL | `shared_core/venues/paper.rs:877` (p50 reflects configured latency). Panel 1.13 column not checked by QA. |
| 5.3 Resting bid/ask fills on opposite print, size = min(trade, remaining) | VERIFIED | `paper.rs:655` (bid), `:682` (ask), `:735` (no fill above bid), `:758` (other venue no fill); soak order events 100% consistent. Paper-fill optimism: see the parity note, section 6. |
| 5.3 Partial fills reduce `remaining_size`, stay resting | VERIFIED | `paper.rs:707` |
| 5.3 Fees per venue reflected in P&L "Fees Paid" | PARTIAL | Fee math: `paper.rs:811`, `:830`; the "Fees Paid" panel value was not checked against the DB by QA. |
| 5.3 Lifecycle CREATED->SENT->ACK->FILLED/CANCELLED observable | VERIFIED | `routing/router.rs:627`, `:644`, `:654`, `:671`, `:697`, `:707`; live soak 2026-11-22 19:54-20:11: CREATED = ACK + REJECT exactly on both bots, 0 duplicate CREATED, 0 ACK without CREATED (section 6). |
| **5.4** 6 pre-trade checks block; each < 1 us via benchmark | PARTIAL | Blocking: `risk/limits.rs` 252-525 (24 tests), `risk/manager.rs:1009` property test, `routing/router.rs:833-:941`. **The < 1 us benchmark does not exist** (no `benches/` directory): that part is NOT VERIFIED. |
| 5.4 Manual KILL (button + PIN) cancels all open paper orders on 3 venues in < 1 s, sets flag, top bar red within one WS tick | PARTIAL | Bound at unit level: `bot_core/src/supervisor.rs:622` (flag + first cancel pass within 200 ms with a hung kill store) and `dashboard_api/src/rest_handlers.rs:372` (kill handler answers within 200 ms and raises the flag with a hung store). Live drill A (2026-11-22 20:12:14 kill; health `halted:true` at the 3 s poll; 0 new CREATED/fills in the 83 s halted window) shows the end state at seconds resolution. **Caveat:** the "42-61 ms" live kill timing attributed to H-B20/H-B22 is **not written in STATE.md or any doc in the repo** (those STATE lines give a 20 ms supervisor poll and red/green test counts, no live timing), so it is not cited as evidence; if it was measured in an agent session it needs to be recorded. Header HALTED: QA-H-V1 B3c, screenshot `docs/screenshots/killed-eth-1600.png`; "within one WS tick" not measured. H-V1 drove the kill via REST (QA-H-V1 note 6); the UI path was exercised in the H-F8 headless drill (STATE). |
| 5.4 PAUSE (correct PIN) stops new quotes, keeps resting orders; wrong PIN rejected, no state change | PARTIAL | Wrong PIN, no state change: `crates/dashboard_api/tests/control_auth.rs:161` (kill with wrong PIN -> `ok:false` "Incorrect PIN", flag still down) and live drill A (wrong PIN on clear-kill, 20:13:48). PAUSE semantic (no new quotes, resting orders kept): **NOT VERIFIED** by a dedicated test or drill. |
| 5.4 Daily loss / max drawdown trigger kill-switch behaviour | VERIFIED | `risk/manager.rs:1069` (daily loss breach trips the kill switch), `risk/kill_switch.rs:241`, `:254`, `risk/limits.rs:462`, `:471`, `supervisor.rs:698` (automatic trigger persisted). |
| **5.5** Page 1: 15 panels render with live data, WS msgpack | PARTIAL | QA-H-V1 Part A checks 7 panels/tiles with live data (header, fills feed, P&L, print chart, inventory, max allowed, risk tiles); screenshots `docs/screenshots/live-*.png`, `docs/review/shots/live-*`. Not all 15 panels were individually checked; msgpack framing is covered by `dashboard_api/src/serializers.rs` tests and live (`ws_frames=265` in `docs/review/verify-r2.md`). |
| 5.5 Page 6: 5 panels, component status grid (bot, 3 venue WS, TimescaleDB, Redis, Dashboard API) | PARTIAL | Screenshots `docs/review/shots/health-{eth,btc}-{375,768,1440}.png` exist (design round 2); panel contents and the live status of every component were not verified by QA. |
| 5.5 Top bar: status dot, regime, uptime, fills, net PnL, position %, PAUSE/KILL + PIN modal | PARTIAL | QA-H-V1 Part A/B (header values equal DB: FILLS 132 = 36+96); `docs/review/verify-r2.md` D-01/D-02 closed (TopBar at 375/768/1440/1600, modal focus trap); STATE H-F8/H-F9. PAUSE flow not driven. |
| 5.5 Navigation; pages 2,3,4,5,7,8 placeholder without error | PARTIAL | These pages are implemented beyond "coming soon" (`docs/review/shots/{analytics,microstructure,pnl,replay,audit,config}-*`, 375/768/1440, design round 2); error-free rendering was not asserted by an automated test. Console: one pre-existing `404` (D-12, `verify-r2.md`). |
| 5.5 Login: password -> JWT, dashboard loads; expired/missing JWT -> login redirect; WS rejects missing/invalid Bearer | PARTIAL | Password -> JWT and UI login + WS: `verify-r2.md` ("UI login + WS: ws_frames=265, no 403/401 responses, console errors only the 404"); `auth.rs:113-136`. **WS rejects missing/invalid/expired token: VERIFIED**, `crates/dashboard_api/tests/control_auth.rs:217` (401 for no/empty/malformed/wrong-signature/expired) and `:232` (valid -> 101). Control routes: `:110`, `:125`, `:148`. **Redirect to login on expired/missing JWT in the browser: NOT VERIFIED** (no record in the repo). |
| **5.6** `docker-compose up` brings up timescaledb, redis, prometheus, grafana, bot, dashboard | PARTIAL | `docs/review/verify-r2.md` `docker compose ps`: bot, bot-btc, dashboard, grafana, prometheus, redis, timescaledb (healthy) all Up. "On a clean machine with nothing beyond `.env`" not tested (secrets are now required via `${VAR:?}`, STATE H-S2). |
| 5.6 Migrations create fills, quotes_sent, signals, daily_pnl as hypertables | PARTIAL | Migration files exist (`migrations/20260101000001_fills` ... `_000004_daily_pnl`, plus later ones) and the stack runs on them. "As hypertables" was not queried by QA: NOT VERIFIED. |
| 5.6 Fills/quotes/signals persisted, survive restart, visible after restart | PARTIAL | Fills: drill B (2026-11-22 20:14:16 restart; DB fills 4185 and net -0.0023806 identical before and after), QA-H-V1 B2 (5478 unchanged), position/PnL restored. Quotes and signals persistence across restart not separately checked. |
| 5.6 Prometheus scrapes bot metrics (target UP); Grafana reachable | NOT VERIFIED | Containers are Up (above); the Prometheus target state was not checked in this QA pass (STATE H-S2 notes Grafana answered 200 on 2026-11-23, which covers "reachable" only). |
| **5.7** Coverage targets (`risk/` 100%, `signals/` 95%, `quoting/` 90%, `regime/` 90%, `routing/` 80%, overall 85%) | NOT VERIFIED | Not measured: `cargo llvm-cov` is not installed (`cargo llvm-cov --version` -> "no such command") and no tool was installed for this task. The test inventory (section 3) and the mutation table stand in for tier A, not for these percentages. |
| 5.7 `cargo test` <= 30 s | VERIFIED | Run 2026-11-23: suite runtime ~6.5 s (0.59 + 4.71 + 1.15 + 0.01 + 0.07 s), compile time excluded. |
| 5.7 Cold start <= 5 s | NOT VERIFIED | Not measured. |
| 5.7 Signal compute p99 <= 1 ms | NOT VERIFIED | No benchmark or instrumentation run by QA. |
| 5.7 Quote cycle p99 <= 500 ms, order-placement latency instrumentation exists | PARTIAL | Instrumentation: `PaperVenueClient` latency p50 (`paper.rs:877`) exists; quote-cycle p99 not measured. |
| 5.7 Dashboard refresh lag <= 250 ms | NOT VERIFIED | Not measured. |

Totals: 32 rows. VERIFIED 5, PARTIAL 21, NOT VERIFIED 6. No row is marked verified without a test, drill or screenshot reference. The PARTIAL and NOT VERIFIED rows are why the verdict is scoped to "paper-ready, conditional" and is not an acceptance of the whole MVP.

## 11. Browser pass (evidence reused, not re-run) - added for audit A-05

No new browser run was done for the audit fixes (this task owns tests and docs only). The dashboard source is unchanged since the last browser passes: `git log --oneline 43b046d..HEAD -- dashboard` printed nothing on 2026-11-23, so no commit touches `dashboard/` after `43b046d` (the H-F9 commit). The production build was last run from that tree (`npm run build` exit 0, section 2).

| Evidence | What it covers | Result |
|---|---|---|
| `docs/QA-H-V1.md` (2026-11-22 10:50-10:57) | BTC and ETH live pages on the production stack: header/fills/P&L/print chart/inventory/max allowed/risk tiles vs DB; kill via REST, HALTED header with reason, restart, console errors on both pairs | PASS; console: only `404 /favicon.ico`, 0 JS errors, 0 failed API/WS requests (B5). Observations 1-4 were fixed later by H-F7 |
| STATE H-F8 / H-F9 | TopBar "Clear kill" + PIN modal headless drill on ETH (kill via UI -> HALTED, wrong PIN -> "Incorrect PIN", PIN -> RUNNING); TopBar wrap, modal focus trap (Playwright rects, keyboard trap) | PASS as recorded in STATE |
| `docs/review/design-r2.md` | 8 routes x 375/768/1440 (+1600 Live) x ETH/BTC = 54 screenshots in `docs/review/shots/`; P1 D-01 (KILL clipped) and D-02 (modal focus) found; P2 findings D-03..D-12 | screenshots only, no console capture |
| `docs/review/verify-r2.md` | Headless Chrome on the fixed build: UI login + WS `ws_frames=265`, no 401/403 responses, console errors `[404 (pre-existing D-12)]`; TopBar scrollWidth == viewport at 375/768/1440/1600 with 0 clipped items (Kill right edge 363/756/1428/1588); modal focus trap, inert background, Esc/Cancel focus return | PASS; D-01, D-02 CLOSED |
| Screenshots | `docs/screenshots/{live-1600,live-fills-eth-1600,live-fills-btc-1600,killed-eth-1600,halted-btc-1600,clear-kill-modal-eth}.png`; `docs/review/shots/*.png` (54 files) | present |

Gaps (stated, not hidden): no single browser run on the current production build covers every AC flow; the Kill-button UI click was only driven headless in H-F8 and not re-run since; expired-JWT redirect to login, the PAUSE flow, venue-down badges and the 250 ms render lag have no browser evidence (section 10). Open design P2 items (D-03..D-12) are not QA blockers but remain open.

## 12. Audit findings (docs/audit/qa-audit.md) - status

| Finding | Status | Where |
|---|---|---|
| A-01 monitor wiring untested | **in progress, see H-B24** (another agent); tier A; blocks an unconditional GREEN until the tests land and are re-run | section 7 (N-1), verdict |
| A-02 GREEN with open tier-B R-09 | **R-09 tier B, waiver pending user decision (H-B23 in backlog)**; verdict is conditional, no waiver assumed | section 7, verdict |
| A-03 missing/expired Bearer on control routes and `/ws` | **fixed**: `crates/dashboard_api/tests/control_auth.rs` (6 tests, all pass); no product bug found (every rejection was a 401 with state unchanged), so no FAIL or H-task is needed | section 1, section 2 |
| A-04 AC table | **done** (section 10); 5.7 coverage not measured (tool not installed), 5.4 benchmark missing | section 10 |
| A-05 browser pass | **evidence linked** (section 11); dashboard unchanged since 43b046d verified with git; not re-run | section 11 |

## F2 - manual paper terminal, slice A acceptance (F2-V01)

Date: 2026-12-07 06:57-07:04 UTC · Build: `368dd9c` (develop; terminal + dashboard images from F2-05) · Env: local compose
stack, PAPER only, Binance USD-M public data, no keys, no venue order calls · Author: QA on the owner's behalf (agent).
Scripts (not committed, scratch): API pass in Python (urllib) against `:8086`, SQL against TimescaleDB, browser pass in the
in-app browser at 1600x900 on `:3300/terminal`.

**Verdict: PASS for slice A on paper.** Every flow of the task passed; no product bug found. Two notes below are
model choices, not defects. The owner's own 30-min session is still open: this run was a condensed ~10-min agent
session (API + browser); the owner's hands-on session is part of the phase exit F2-V02.

### Flows (BTCUSDT, 0.002 BTC unless stated)

| # | Flow | How | Result |
|---|---|---|---|
| 1 | Auth gates | API without JWT; order with a bad trade token | 401; 403 |
| 2 | Unlock | browser PIN dialog -> "Paper trading unlocked · until 20:03"; API `/unlock` | PASS |
| 3 | Limit rests, cancel | API limit 3 % below -> `open` after the 50 ms latency; `/cancel` -> `cancelled` | PASS |
| 4 | Idempotency | same client id sent twice -> second answer `replayed: true`; one row in `tm_orders` | PASS |
| 5 | Post-only crossing | buy post-only 0.5 % through -> `rejected: post-only would cross` | PASS |
| 6 | Price collar | buy limit 3 % through -> `rejected: ... more than 100 bps through` | PASS |
| 7 | Market | API market buy -> taker fill 48075.7, fee 0.0480757 = 5.00 bps; hotkey **T** -> "filled 0.002 @ 48193.1" | PASS |
| 8 | Stop | API buy stop 4 bps above last rests, triggers on a print, fills 48087.0 (trigger 48087.2); a stop on the wrong side -> `rejected: stop would trigger immediately`; hotkey **V** at the cursor -> stop 48218.0 `open`, SL line on the chart | PASS |
| 9 | Cancel all | API `/cancel_all`; hotkey **Space** -> no open orders | PASS |
| 10 | Reverse | API `/reverse` 0.004 -> -0.004; hotkey **R** LONG 0.002 -> SHORT 0.002 | PASS |
| 11 | Close | API `/close` -> flat; hotkey **D** -> flat, "Closed: BTCUSDT" | PASS |
| 12 | Limit by hotkey | **A** -> buy limit at best bid 48223.0 `open`, then a maker fill (fee 2.00 bps) | PASS |
| 13 | Console | browser console errors during the pass | none |

### Fills vs tape plausibility (SQL, all 18 `tm_fills` of the owner account today)

For every fill: count `pf_trades` prints (recorder, `binance_usdm` BTCUSDT) in `[fill ts - 5 s, fill ts + 1 s]` that are
at or through the price for maker fills (buy: print px <= price; sell: print px >= price) or within 5 bps for taker
fills. **Every fill has >= 7 such prints (min 7, maker fill at 07:03:26; taker fills 49-306).** No fill without a print
at or through its price. Fees: every maker fill = 2.00 bps, every taker fill = 5.00 bps of notional = retail tier of
`config/fees/binance_usdm.yaml` (maker 2.0 / taker 5.0).

### Daily loss lock (scratch account)

Scratch `terminal` process via `docker compose run --no-deps` (same image, config copy with account `qa_lock`, deposit
20 USDT, port 8096; the `terminal`, `platform` and `timescaledb` services were not touched). Loop: market buy 0.006 +
close. P&L after each round trip: -0.27, -0.57, -0.83, -1.07 -> lock fired: `daily loss -1.06 reached the limit -1.00
(5.00%)`, until next UTC midnight. A new opening market order after that -> `trading locked: only orders that reduce
the position are allowed`. Unit tests of the lock (incl. fees, reduce-only allowed, UTC reset): re-run 2026-12-07
(`cargo test -p bot_core --lib platform::terminal`: 13 passed, 1 ignored = the scratch-Postgres store test). The scratch container was stopped and its `qa_lock` rows deleted from tm_* (40 rows), config copy removed.
Note: the lock is checked on account change, so the realized loss can overshoot the limit by one round trip (-1.07 vs
-1.00); a position that is still open is cut only by the trader (by design for v1, lock = no new risk).

### Restart restore

Three far limits (`qa-rst-0/1/2`, 5-6 % away) open -> `docker compose restart terminal` (terminal only) -> log
`terminal state restored positions=1 open_orders=3` -> `/account` lists the same three client ids, `open`, same prices;
re-sending one of those client ids -> `replayed: true`; `tm_orders` holds one row per client id (PK `(account,
client_id)`). Then cancelled. PASS.

### Notes (not defects)

- N-F2-1: orders resting outside the visible book (top 20 levels) get `queue_ahead = 0`, fresh or restored, and keep 0
  when price reaches them (the size there arrived after us). Optimistic but defensible; the deep book of F2-06 shows
  more levels, so this applies to fewer orders.
- N-F2-2: a stop fills as a market order after the 50 ms latency, so the fill can be a tick on either side of the
  trigger (48087.0 vs 48087.2 here).

Screenshots: `docs/screenshots/terminal/f2v01-a-limit-maker-fill.jpg` (A -> maker fill, LONG line),
`f2v01-b-reverse-short.jpg` (R -> SHORT), `f2v01-c-stop-at-cursor.jpg` (V -> stop + SL line, open orders),
`f2v01-d-flat-fills.jpg` (D -> flat, fills tab with maker/taker fees).
Paper rows from this pass stay in tm_* (owner account, day P&L about -0.9 USDT, fees only and small moves).

## F2 - phase exit (F2-V02), QA part (2026-12-07)

Scope: F2-12..F2-15 on the owner paper account (`terminal` :8086, dashboard :3300). The owner's own paper session is still open (see below).

### Every fill in the journal and in P&L (API + SQL)
| Check | Result |
|---|---|
| `tm_fills` rows, owner, today | 18 |
| Journal rows (`GET /api/tm/journal?days=7`) | 9 closed BTCUSDT round trips, 0 open, 20 fill references = 18 fills + 2 flip fills split across the closing and the opening trip (by design, fee pro-rata) |
| Sum of trip net | -0.9423 |
| `GET /api/tm/day_stats` net / trades | -0.94231428 / 9 |
| Account `daily_pnl` | -0.94231428 |

Verdict: every fill is in exactly one trip (flips in two halves), trip net == day stats net == daily P&L.

### Reviews
- Correctness: `docs/reviews/F2-V02-review.md` (1 P1, 11 P2). Security: `docs/reviews/F2-V02-security.md` (0 P0, 2 P1, 2 P2).
- Fixed: S-01 dashboard JWT check now requires `sub == "dashboard"` (a trade token is no longer a login; unit test); S-02 control endpoint checks the action before the PIN (unknown action 404 for any PIN; integration test) and shares a process-wide limit of 5 wrong PINs/min (429; unit test); R-01 hotkey remap kept the old binding (`""` now means unbound; only single printable keys bind, which also closes R-02; node test); R-03 lock countdown restarted on every account message; R-06 MAE/MFE range filtered on exchange time (now `ts_local`, with a widened `ts` bound for chunk pruning); R-12 a zero-net trip counted as a loss; snapshot URL `http://localhost.evil...` passed a prefix check (exact host now); CSV export did not neutralise a leading tab / CR (node test).
- Found in QA (screenshots, fresh browser): the control-strip Symbol field kept its first value when the trading symbol changed elsewhere (loaded layout, linked widget), and a blur would re-pick that stale symbol; it now follows the store. Fixed + re-shot.
- Deferred (P2, recorded, not blocking paper use): S-03 lock does not revoke issued trade tokens (4 h max); S-04 no cap on watched symbols; R-04 day stats DB read runs inside the engine loop; R-05 a 7-day / 50 000-fill window cut mid-position can create a phantom trip; R-07 journal runs up to 500 range queries in sequence; R-08..R-11 UI nits (use-size tracking without a calc widget, position lines on a new chart, layout save gaps, saved layout with a delisted symbol).
- Deploy note: S-01/S-02 live in `dashboard_api`, shared by the platform service; terminal + dashboard are rebuilt, the platform picks them up on its next rebuild (not restarted here: F1-V01 gate).

### Screenshots
`docs/screenshots/terminal/f2v02-a-workspace-linked.jpg`, `f2v02-b-journal.jpg`, `f2v02-c-journal-review.jpg` (headless Edge, 1700x1000).

### Closed 2026-12-12
- Owner paper session: the owner reports having traded the terminal on paper (chat, 2026-12-12) and is keeping it as is.
- Lock screen in a browser (F2-14 carry-over): scratch `terminal` (`docker compose run --no-deps`, account `qa_lock`,
  deposit 20 USDT, port 8096; `terminal`/`platform`/`timescaledb` untouched) driven by 4 market buy + close round trips
  of 0.006 BTCUSDT: net -0.20, -0.48, -0.76, -1.00 -> lock; the 5th opening order -> `trading locked: only orders that
  reduce the position are allowed`. Dashboard dev server (:3310, `NEXT_PUBLIC_TM_API_URL=http://localhost:8096`)
  `/terminal` shows the modal "Trading locked for the day": reason `daily loss -1.00 reached the limit -1.00 (5.00%)`,
  locked-at, unlock at the next UTC day, countdown, "no override here"; only Close position / Cancel all are offered;
  the day strip shows 100 % of the limit used. PASS. Screenshot `docs/screenshots/terminal/f2v02-d-lock-screen.jpg`.
  Cleanup: scratch container removed, `qa_lock` rows deleted from tm_* (39 rows + tm_accounts).

### Owner bug: workspace clipped, no scroll, "Layouts: terminal unreachable" (2026-12-07)
- Cause 1: the grid always squeezed 12 rows into the viewport, so widgets were cut inside their cells and there was nothing to scroll to; the calc widget I added in F2-13 testing overlapped the footprint (the 12 x 12 screen was full) and the account had shrunk to 2 rows.
- Cause 2: the terminal page could be scrolled sideways inside `main`, which clipped the first letters of every strip.
- Cause 3: the layout list is fetched once on page load; a single failure (terminal restarting during a rebuild, token not ready) fell back to the unsaved default with that banner.
- Fix: the workspace has its own vertical scroll area; rows are at least 60 px and layouts may grow below the first 12 rows (`MAX_ROWS` 36), so every panel is reachable; overlapping widgets are moved to a free spot on load (`unstack`) and new widgets go below a full screen; the page root clips sideways overflow (`overflow-clip`); layout list retried 1/2/4 s before the fallback; calc form capped at 360 px. Saved "Default" repaired (calc under the 3 small charts, account 4 rows). Node test for unstack/rows.
- Verified (headless Edge, fresh login): 1440x900, 1920x1080, 2000x1000: no sideways overflow (`main` scrollWidth == clientWidth), no layouts error, workspace scrolls to the full account + orders panel. Before: `docs/screenshots/terminal/f2v02-layout-before.webp`; after: `f2v02-layout-1440.jpg`, `f2v02-layout-1920.jpg`, `f2v02-layout-1920-scrolled.jpg`, `f2v02-layout-2000-scrolled.jpg`.
- Not changed: footprint column widths (each column is sized by its own bid x ask text).

## F3 - strategy platform, slice A acceptance (F3-V01)

Date: 2026-12-13 02:55-16:40 UTC · Image: `a813b13c47ac`, commit `dadfcd0` (F3-06) · Env: local compose stack, PAPER only,
Binance USD-M public data, no keys · Instances: `probe-a` and `probe-b`, equal except for the id, BTCUSDT perp, retail
fees, 50 ms order and cancel latency · Check: `bash research/f3_parity/v01_check.sh` (read-only, about 30 s).

**Verdict: PASS, exit 0.** No product bug found in what was tested; two observations below.

### Runs of the host

| Generation | From - to (UTC, 2026-12-13 unless stated) | End of the capture | End of the run |
|---|---|---|---|
| 1 | 12-12 22:23:02 - 02:56:52 | 65 min cap, 12-12 23:28:02 | `docker stop` |
| 2 | 02:56:57 - 03:13:03 | the stop itself | `docker stop` |
| 3 | 03:13:06 - still running | 65 min cap, 04:18:06 | - |

### Results

| Acceptance point | Evidence | Result |
|---|---|---|
| Capture replayed = live digest, at least 1 h | generation 1, 65 min: a `939c554243059076`, b `2e607fa3c70d7060`; generation 3, 65 min: a `e67d87aaabc5a2ba`, b `ebbea5c4031590bf`. Replay takes about 2 s | PASS |
| Replay = database (independent of the digest) | fills row by row (time, id, side, price, qty, role, fee) and number of orders, per instance: 195 fills / 226 orders (gen 1), 38 / 51 (gen 2), 155 / 205 (gen 3) | PASS |
| A/A: both instances get the same fills | all three generations, 18 h: 2904 fills, 3602 orders, 7353 events equal after removing the instance name | PASS |
| Write-ahead | 7206 orders with events: none without a `tm_orders` row, none with a row younger than its first event (shortest distance 50 ms), none still `pending` | PASS |
| Clean stop, done with an open order | exit code 0 within 3 s, order cancelled, 0 open orders left, `stop` row in `st_events`. Generation 2 was stopped inside its capture: digest in `st_events` = end of the capture = replay (a `117da539d770be56`, b `8281a192efda44ed`) | PASS |
| `platform`, `bot`, `bot-btc` not restarted | start times equal those noted before F3-06, 0 restarts | PASS |

Write-ahead: both times come from the runtime clock, so they alone do not prove the order of the two database writes. The
third count does: `terminal::store::record` only UPDATEs `tm_orders`, so a row inserted after its event was stored would
have missed that update.

### Negative controls (altered copies of the script or of a capture; nothing written to the database)

Fill price off by 0.1, one row of `probe-b` left out, row times moved by 60 ms, one order row hidden, another start time of
`platform`, 66 min wanted, order count off by one, stop digest of a run that went on after its capture: each fails in its own
line with exit 1. A capture with one price digit changed replays to another digest, a cut capture is refused.

### Observations

- O-F3-1 (for F3-11): a second start on the same UTC day begins with the deposit (10000) and flat positions, but
  `tm_risk_days.start_equity` keeps the value of the first run (9983.94): the upsert leaves it alone on conflict. A restore
  that reads this row would measure the daily loss from the wrong start. Reproduce: `docker stop` and `docker start` the
  service, compare `tm_risk_days` of `st:probe-a` with the `reset` event in `st_events`.
- O-F3-2 (cosmetic): the start warning "orders or positions of the last run closed" also appears when nothing was open; it is
  triggered by the accumulated fees of a flat position.

### Not covered

- Restore after a restart (F3-11), kill and database faults (F3-09, F3-10), a crash instead of a clean stop.
- Feed gaps: no stale or lag input occurred in the captured hours (`holes` = 0), so their live replay is covered by unit tests only.
- Funding: no position was open at a settlement.
- Captures replay only with the code that made them: after a rebuild of `strategy-host` set `MM_REPLAY_IMAGE` to the old image.
