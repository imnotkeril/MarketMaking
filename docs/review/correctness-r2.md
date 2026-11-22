## Correctness and quality - round 2 (adversarial order path, trading-live step 6)

Reviewer: `reviewer` (opus), read-only on product code. Scope `57b39b1..6b3c4c2`: H-B13 b34bfda, H-B14 aa808e9, H-B15 4e57387, H-B16 f0cb757, H-B17 3e847a2, H-B18 8b869b2, H-B19 86e3794 + 1c7da34, H-F8 ae1d599, H-F7 af2ba2b. Date 2026-11-23.
Method: code trace of every path to the venue, 5 throwaway attack tests and 36 guard mutations in a scratch clone (`D:\Temp\claude\501429a98ccbccb7\e49895be-ac9d-4896-857a-800878b78c66\scratchpad\mm-mut`, never in the repo), read-only `docker logs` of the running bots (no container changed).

### Summary

| Severity | Count | IDs |
|---|---|---|
| P0 | 0 | - |
| P1 | 4 | R-20, R-21, R-22, R-23 |
| P2 | 7 | R-24 .. R-30 (+ round-1 R-09 still open) |
| P3 | 6 | R-31 .. R-36 (+ round-1 R-16 partial, R-18, R-19 still open) |

Round 1: 14 of 19 CLOSED, 2 PARTIAL (R-12 -> R-20, R-16), 3 OPEN (R-09, R-18, R-19).

### Round-1 findings re-checked (original attack retried)

| id | status | evidence |
|---|---|---|
| R-01 | CLOSED | worst-case `net + open_same_side + order` (`crates/bot_core/src/risk/limits.rs:150`), exposure tracked on ACK / cancel / fill (`crates/bot_core/src/routing/router.rs:229,245,253,260`, `risk/manager.rs:192-227`). Attack (3 venues x 0.8 vs 2.0) now stops at the 3rd bid: `router.rs:733-756`; property test `manager.rs:777-834`. Mutations M04/M11/M12 killed. M07 (fill does not shrink resting exposure) survives: conservative direction, untested. |
| R-02 | CLOSED | `reduces` escape `limits.rs:155-156`; attacks over-limit-by-fills and mid-jump now place the reducing side (`manager.rs:744-761`). M03 killed. Edge: R-31. |
| R-03 | CLOSED | cancels return before any check (`manager.rs:314-316`), engine always cancels first (`quoting/engine.rs:395-401`). Stale-venue cancel test `router.rs:758-778`. M19 killed. |
| R-04 | CLOSED | final clamp on the sent pair `engine.rs:355-358`, held crossing side re-posted `engine.rs:347-354`. M16 killed; M17 (held re-post) survives -> R-28. |
| R-05 | CLOSED | collar `limits.rs:121-131`, post-only cross `limits.rs:133-148`, paper venue rejects crossing post-only `shared_core/src/venues/paper.rs:414-428`. Attack "bid 3000 vs 1999/2001" rejected (`router.rs:819-826`). M01/M02/M13/M29 killed. |
| R-06 | CLOSED | `kill_state` row, `load_initial` fail-closed (`dashboard_api/src/halt.rs:150-164`), read before trading spawns (`bot_core/src/main.rs:112-152`), clear-kill PIN-gated and store-first (`halt.rs:276-286`, `dashboard_api/src/rest_handlers.rs:195-277`). M31-M33 killed. The supervisor wiring itself has no test (R-23). |
| R-07 | CLOSED in-process | UTC rollover `manager.rs:146-154`, tests `manager.rs:492-549`, M09 killed. The restart path is wrong: R-22. |
| R-08 | CLOSED | `market_data/fresh_mids.rs:29-47`, publisher `main.rs:742-755`. M24 killed (Docker run). |
| R-09 | OPEN (P2) | engine still records both sides as resting on enqueue (`engine.rs:406-414`); a router/venue reject (e.g. the kraken post-only reject in R-25) leaves the engine believing the side rests until quote life (30 s) and the dashboard shows that fake quote. |
| R-10 | CLOSED for position | `restore.rs:38-57`, `manager.rs:243-248`; daily baseline wrong: R-22. |
| R-11 | CLOSED (paper) | id passed to every venue (`live/binance.rs:368`, `live/kraken.rs:337`, `live/coinbase.rs:317`), CREATED persisted before send (`router.rs:187-191,273-295`), unique index (`migrations/20260101000010_order_events.up.sql:22-23`). Live still needs restart-mid-flight resolution (G3 row). |
| R-12 | PARTIAL -> R-20 | repeated cancel-until-flat exists (`risk/kill_switch.rs:90-126`), but fills after the router exits are still dropped and the cancel now starts later. |
| R-13 | CLOSED | all-venues-down `kill_switch.rs:132-160`, wired `main.rs:912-918`, config validated `config.rs` (1..=3600). M22 killed. |
| R-14 | CLOSED (paper) | `market_data/clock.rs`, monitor `main.rs:802-853`; live log: offset -9044 ms measured and logged every 60 s. M23 killed (Docker run). Threshold note R-34. |
| R-15 | CLOSED (paper) | `persistence/order_events.rs`, router emits CREATED/ACK/REJECT/CANCEL. Replay of decisions still impossible (no decision inputs), see G10. |
| R-16 | PARTIAL (P3) | a kill raised inside the router's check (`manager.rs:349-351`) is still recorded GENERIC by the supervisor (`main.rs:614`) and refined only if the publisher sees the same breach; shutdown race: publisher passes the shutdown check at `main.rs:774` then sees the kill at `main.rs:787` and persists a GENERIC kill that survives the restart (microsecond window). |
| R-17 | CLOSED | receive-time windows `signals/cumulative_delta.rs:34-44`, `signals/large_print.rs:44`; snapshot trades skipped (`market_data/kraken.rs:157-158`, `coinbase.rs:141-144`). |
| R-18 | OPEN (P3) | publisher still marks a fill at `mids.aggregate(now).max(mid)` (`main.rs:751`). |
| R-19 | OPEN (P3) | `max_drawdown_pct = 0.0` still validates (`config.rs:480`); skew unclamped (`quoting/skew.rs:30-35`). |

### New findings

R-20 | P1 | crates/bot_core/src/routing/router.rs:109; crates/bot_core/src/main.rs:576-582,613-624 | Fills in the kill window are lost. On a kill the router (the ONLY consumer of venue fills, `router.rs:102-106,152-165`) exits at its next loop; the supervisor notices after <=100 ms, persists (DB round trip), then `TradingTasks::stop` waits up to 500 ms per task sequentially (the reconciler sleeps in `ticker.tick()` for 5 s, so it is always aborted at 500 ms) and only then cancels. Resting orders keep filling for >=0.6 s with nobody forwarding the fills to `fill_tx` / `fill_persist_tx`: position, P&L and the `fills` table silently miss them, and a restart restores the wrong position (live: venue position != bot position, and G5 does not compare positions). Before H-B16 the watcher cancelled within 100 ms, so this is a regression in cancel latency too. Proven: scratch test `adv_r2_fill_after_router_exit_is_never_forwarded_or_persisted` (venue emits the fill, bus and persistence get nothing). Fix: cancel-all first (in parallel with persist), and keep fill forwarding alive while killed (stop only command handling: router keeps its fill branch, or a separate fill-forwarder task owned by the supervisor); reconciler waits on `select!(tick, kill)`. Regression test: kill with a resting order, fill it before cancel, assert it reaches `fill_persist_tx`.

R-21 | P1 | crates/bot_core/src/main.rs:689-696,614-617,777-786; crates/dashboard_api/src/halt.rs:258-267; crates/bot_core/src/persistence/db.rs:33-35; crates/bot_core/src/routing/router.rs:278 | The kill and every order command wait on the database with sqlx's default 30 s acquire timeout (verified `sqlx-core-0.8.6/src/pool/options.rs:160`; no statement timeout). With TimescaleDB down or hung mid-run: the publisher's breach path persists twice before raising the flag (`main.rs:778-785` then `trip_kill` `main.rs:690-695`) = flag up to ~60 s after the breach; the supervisor persists again before cancelling (`main.rs:615`) = up to +30 s; meanwhile the router spends 30 s per Place on the CREATED insert and per cancel on the CANCEL event (`router.rs:261-264` awaits `emit_best_effort`), so stale quotes rest unmanaged. G2 requires a halt within N seconds; "durable first" turned into "cancel never before the DB answers". Fix: raise the in-memory flag and start cancel-until-flat immediately; persist concurrently with a bounded timeout (e.g. 2 s) plus retry and a CRITICAL alert on failure (startup fail-closed already covers a crash); pool `acquire_timeout` ~2 s; CREATED insert under a short timeout (failure = do not send, already fail-safe); ACK/CANCEL events through a non-blocking channel. Test with a `KillStore` whose `save` sleeps: flag and first cancel pass happen within 200 ms.

R-22 | P1 | crates/bot_core/src/risk/manager.rs:243-248; crates/bot_core/src/restore.rs:54-57; crates/bot_core/src/main.rs:503-516 | After a restart (and for the router after every clear-kill, `main.rs:656-674`) the daily-loss baseline is the carried inventory's COST, not its value at UTC midnight, so all unrealized P&L of earlier days is booked as "today". Proven (H-U1 limits, $300): carry long 2.5 bought @2000, midnight mark 1880, now 1870 -> real today -25, bot sees -325 and KILLS at boot (`adv_r2_restart_counts_carried_unrealized_loss_as_todays_loss`); carry long 2.5 bought @1800, yesterday close 2000, now 1870 -> real today -325 (> limit), bot sees +175 and keeps trading (`adv_r2_restart_hides_todays_loss_behind_carried_gain`) - the daily loss limit is widened by the carry's gain. The drawdown high-water mark is also reset to cost on restart. The existing test `restore.rs:269-288` only checks a mark equal to the entry price; mutation M10 (remove the baseline reset) survives. Fix: persist the risk baselines per symbol (day-start equity at the rollover and the equity peak, e.g. a `risk_state` row written at rollover / new peak, or derive day-start from the last `pnl_snapshots` row before midnight) and restore them; invert the two scratch tests as regression tests.

R-23 | P1 | crates/bot_core/src/main.rs:146-156,523-705,711-924 | The kill/resume wiring - started-halted gating, startup reconcile, supervisor persist -> stop -> cancel -> wait -> reload -> reconcile -> respawn, `trip_kill`, publisher breach, clock-drift and all-venues-down triggers - lives in the binary with ZERO tests (`mm_bot` test binary: 0 tests). Mutations that remove these guards all survive: M25 trade although a persisted kill is active, M26 resume without reconcile, M27 supervisor never persists the kill, M28 skip startup reconcile. G2 evidence ("each trigger halts within N seconds; restart stays halted") and G5 ("trade only after a clean startup reconcile") therefore have unit tests for the pieces only; R-20 and R-21 were found exactly in this untested code. H-B16 tests were written with the code (no red run), and this is the part they do not cover. Fix: move `Supervisor`, `TradingTasks`, `trip_kill` into `bot_core::supervisor` with injected `KillStore`, venue clients and task factory; tests: persisted kill -> no trading task spawned; kill -> store row written and venues flat within N ms; clear-kill -> exactly one router/engine/reconciler; reconcile mismatch on resume -> halted again; drift/all-down trigger -> persisted halt.

R-24 | P2 | crates/bot_core/src/bus.rs:79-103; crates/bot_core/src/main.rs:667-674 | The respawned router drains commands the dead engine queued before the kill (shared receiver keeps the queue). A Place decided on a book that may be hours old is sent after clear-kill and after the resume reconcile; it lives until the new engine's first CancelAllVenue for that venue (<=1 cycle) and only the 50 bps collar / cross check limit its price. Proven: `adv_r2_command_queued_before_kill_is_sent_after_respawn`. Fix: supervisor drains and discards `order_cmd_rx` (`try_recv` loop) after stopping the tasks and again right before respawn; test as above inverted.

R-25 | P2 | crates/bot_core/src/routing/router.rs:132-143,178-269; crates/bot_core/src/quoting/engine.rs:330-357; crates/shared_core/src/types/venue.rs:48 | Root cause of the post-only crosses (task item 4): the engine prices against its book at the tick (`engine.rs:232`) and clamps to JOIN the touch with zero margin (`engine.rs:332-333`, `clamp_to_touch` `engine.rs:171-175`); the router then handles the 9 commands of a cycle serially, awaiting simulated venue latency (`paper.rs:462,511`) and a DB insert per CREATED/ACK/CANCEL inline, and does not read `orderbook_rx` while awaiting, so its book (used for the H-B15 cross check, `router.rs:202-209`) is as old as its last select. Kraken is last in `Venue::ALL` with the highest latency (20 ms place/cancel): its sell reaches the venue ~150+ ms after the engine's snapshot. The paper venue's touch tracker is a separate task and current (`paper.rs:259-275`), so it - not the risk layer - sees the move. Live log 2026-11-22T15:19:29 `post-only Sell at 1711.6 would cross the book 1711.76/1711.89` (kraken; the ask was clamped >= the old best ask, the market moved up > 0.16 in that window); the same window explains the kraken pre-trade `Stale market data: last update 509ms ago` rejects (router got the Place ~10 ms after the engine judged the book fresh). Benign on its own (rejected, not filled) but combined with R-09 the engine then holds a side that does not exist. Fix: refresh the router book (drain `orderbook_rx` with `try_recv`) immediately before `check_order_with_book`; dispatch per venue concurrently (one task per venue) and take event writes off the hot path (R-21); feed venue/router rejects back to the engine (R-09).

R-26 | P2 | crates/bot_core/src/risk/limits.rs:110-205 | G1 checks still missing: max order size/notional per order, max open orders, order-rate throttle (below venue limits). Today order size is bounded only indirectly by the position limit. Required before any live stage; cheap to add now (config + validation + boundary tests).

R-27 | P2 | crates/dashboard_api/src/rest_handlers.rs:178-277 | The control endpoints (kill / clear-kill / pause) have no tests: M34 (PIN check removed), M35 (clear-kill allowed when not killed), M36 (manual kill never persisted) all survive. Fix: handler tests with `MemoryKillStore` and a test JWT: wrong PIN -> no state change; clear-kill when not killed -> refused; manual kill -> row written before the flag. (Pointer for security-reviewer: PIN brute-force throttling not checked here.)

R-28 | P2 | crates/bot_core/src/quoting/engine.rs:347-354,332-333; crates/bot_core/src/risk/manager.rs:222-227 | Guards that no test exercises: M17 (held crossing side re-post) survives - the test named for it, `held_quote_that_the_market_ran_through_without_requote_trigger_is_pulled` (`engine.rs:819-844`), takes the `plan_requote` re-centre path (desired 1998.35 is > half-spread below the held 1999.5) and its comment at `engine.rs:830-831` shows the author never got the "plan holds" case; M18 (desired bid not clamped) survives; M07 (fill does not reduce resting exposure) survives. Fix: test with a hold-band case (plan None) and held bid >= new best ask; test that a partial fill frees exactly the filled size of resting exposure.

R-29 | P2 | crates/bot_core/src/routing/reconciler.rs:91-143 | G5 periodic reconciliation is still alert-only on order age / remaining size: no comparison of venue open orders with the router's tracked exposure, no halt on mismatch, no position/balance compare (paper venues hold no position; live needs it). Fix: reconcile against the router's open-order set every N s, mismatch -> trip_kill with reason.

R-30 | P2 | crates/bot_core/src/routing/router.rs:235-239 | Any `place_limit_order` error is recorded as REJECT. For live a timeout/5xx means UNKNOWN (G4): the order may be resting. Harmless in paper; blocks live. Fix (before live): `PENDING_UNKNOWN` event + no new order on that venue until resolved by client-id status query.

R-31 | P3 | crates/bot_core/src/risk/limits.rs:155 | `reduces = |result| < |net|` lets an over-limit position flip past the opposite limit (net +2.9, sell 5.6 -> -2.7 vs max 2.5 passes; `adv_r2_reducing_order_can_flip_past_the_opposite_limit`). Unreachable with quote sizes <= max position. Fix: also require `result <= max` OR `sign(result) == sign(net)`.

R-32 | P3 | crates/bot_core/src/quoting/engine.rs:283-288,420-442; crates/bot_core/src/routing/router.rs:258-265 | While paused or a venue is stale the engine sends CancelAllVenue every 500 ms and the router writes a `CANCEL "cancel_all: 0 order(s)"` row each time (~2 rows/s per venue, plain table, no retention). Fix: skip the event when n == 0; retention policy.

R-33 | P3 | crates/shared_core/src/venues/paper.rs:430-439 | `used_client_ids` grows without bound (a new UUID per Place, all day). Fix: bounded set like the router's.

R-34 | P3 | crates/bot_core/src/main.rs:50; crates/bot_core/src/market_data/clock.rs:50-62 | In the live logs only Binance has enough samples (`venues=[(Binance, -9044)]` for 5 min), so the "median of venues" protection is not in effect and one venue's timestamp decides; 30 s threshold is fine for paper, far too loose for signed live requests (Binance rejects > 1 s ahead, recvWindow <= 5 s).

R-35 | P3 | crates/bot_core/src/routing/router.rs:217-220 | Place for a venue without a client returns after CREATED with no REJECT row (orphan CREATED in the log).

R-36 | P3 | crates/bot_core/src/quoting/engine.rs:304-308; crates/bot_core/src/routing/router.rs:196 | Staleness = "no book update for 500 ms": a quiet Kraken book is paused 23 times in 4 min of logs and orders are rejected as stale while the feed is healthy. Availability only. Fix: heartbeat/subscription-status based liveness, or a per-venue threshold.

Pointer (security-reviewer): `shared_core/src/venues/live/binance.rs:125` formats `reqwest::Error`, whose Display includes the full signed URL (`...&signature=...`); since H-B18 that text is stored in `order_events.reason` and broadcast as an alert (`router.rs:236-239`, `report_venue_error`). Live-only.

### Attack trace (router row 6)

- Double send: single queue, cancel-before-place always (`engine.rs:395-401`), router + DB + paper id dedupe (`router.rs:273-309`, migration 010, `paper.rs:430-439`; M14/M15/M30 killed). Only after a respawn: stale queued Place (R-24), live <= 1 cycle. Two routers never run at once (`main.rs:620-622` stops before `667`).
- Unbounded order: price bounded by collar, size only by position limit (R-26).
- Position over limit: blocked incl. resting orders (R-01 closed); escape hatch flip R-31; lost fills make the tracked position wrong (R-20).
- Trade while halted: router/engine exit on the flag; started-halted skips spawning (`main.rs:146-152`), but that gate is untested (M25, R-23); resting orders live >= 0.6 s after a kill (R-20) or up to ~90 s with the DB down (R-21).
- Trade before reconciliation: startup and resume reconcile before spawn (`main.rs:146-156,660-664`), untested (M26, M28); stale queue is replayed after it (R-24).
- Secret in a log: no key printed in reviewed code; signed URL pointer above.
- Collar vs stale mid: collar uses the target venue's mid and the stale check rejects books > 500 ms (`limits.rs:121-131,190-194`), so a stale mid cannot let an order through; no cross-venue sanity on a venue's own (possibly bad) mid.
- Day rollover vs drawdown peak: in-process rollover keeps the peak by design (`manager.rs:142-145`); restart/clear-kill resets both baselines (R-22).
- Clock monitor false halts: low-quantile + snapshot skip make latency spikes and history replays harmless (`clock.rs:88-93`, tests `clock.rs:158-184`); residual R-34.

### Gate table G0-G11 (paper scope)

| Gate | Verdict | Evidence / what live still needs |
|---|---|---|
| G0 Strategy evidence | N/A (paper) | No quant verdict in `docs/SPEC.md`; required before any live stage. |
| G1 Risk layer | PARTIAL (FAIL for live) | Present: position incl. resting + reduce-only `limits.rs:150-162`, collar `121-131`, post-only cross `133-148`, daily loss / drawdown `165-182` + halt `main.rs:767-786`, kill/stale/venue checks `185-202`, collar config validated. Missing: max order notional, max open orders, order-rate throttle (R-26); daily baseline wrong after restart (R-22). |
| G2 Kill switch | FAIL | (a) breach, all-venues-down `main.rs:912-918`, clock drift `842-846`, reconcile mismatch `153-156`; no lost-heartbeat trigger. (b) dashboard PIN kill / clear-kill only, no CLI or file flag. (c) venue-side N/A paper. Persists across restart: yes (`halt.rs:150-164`). Fails: fills lost in the kill window (R-20), kill blocked by DB timeouts (R-21), wiring untested (R-23). |
| G3 Idempotent orders | PASS (paper) / PARTIAL for live | client id generated, persisted CREATED before send, passed to venues, unique index. Live needs: CREATED-without-ACK resolution at startup (startup reconcile uses an empty known set, `main.rs:149`), status query by client id. |
| G4 Unknown outcomes | N/A (paper) | Router maps every venue error to REJECT (R-30); no `PENDING_UNKNOWN`. Must exist before live. |
| G5 Reconciliation | PARTIAL | Startup + resume open-order reconcile fail-closed (`reconciler.rs:34-55`). Periodic reconcile alert-only (R-29); no position/balance compare (live). |
| G6 Staged rollout | N/A (paper) | No `docs/ROLLOUT.md`. |
| G7 Exchange constraints | N/A (paper) | No REST in paper; rate-limit headers / 429-418 handling / jitter unverified, needed for live. |
| G8 Time | PASS (paper) | Offset measured, logged at start and every 60 s, halt above limit (`clock.rs`, `main.rs:802-853`); staleness on receive time. Live: threshold <= ~1 s and REST server-time sync (R-34). |
| G9 Secrets | PASS (paper scope) | No keys in repo; pointer: signed URL in error text (live). gitleaks hook still missing. |
| G10 Monitoring | PARTIAL | `order_events` log exists; decision inputs (book/mid at decision) not logged, so no replay; no heartbeat alert; CANCEL spam (R-32). |
| G11 Parity | N/A (paper) | No backtest; paper fills optimistic (known trap). |

### Test strength (H-B15/H-B16 written with code, no red run)

36 mutations of the guards in a scratch clone, each run against its crate's tests (`scratchpad/mutate.mjs`, results `scratchpad/mut.txt`, `mut2.txt`, `m2324.log`):

- KILLED (25): M01 collar, M02 risk cross, M03 reduce escape, M04 resting exposure, M05 kill check, M06 stale check, M08 loss -> kill, M09 rollover, M11/M12 exposure tracking, M13 touch to risk, M14 CREATED-before-send, M15 dup id, M16 final clamp, M19 cancel-before-place, M20 startup reconcile filter, M21 cancel-until-flat, M22 all-down reset, M23 drift both directions, M24 fresh mids, M29 paper cross, M30 paper dup id, M31/M32 fail-closed load, M33 clear-kill store-first.
- SURVIVED (11): M07 fill shrinks resting exposure, M10 carryover baseline reset, M17 held crossing re-post, M18 desired-bid touch clamp, M25 trade while started halted, M26 resume without reconcile, M27 supervisor never persists, M28 startup reconcile skipped, M34 control PIN check, M35 clear-kill when not killed, M36 manual kill not persisted.
- Untested guards = R-23 (main.rs wiring), R-27 (control endpoints), R-28 (engine/exposure), R-22 (baseline).

### Commands run (output tails)

```
$ cargo test --workspace            (host, repo HEAD 6b3c4c2)
bot_core       test result: ok. 251 passed; 0 failed
dashboard_api  test result: ok. 30 passed; 0 failed
shared_core    test result: ok. 36 passed; 0 failed
EXIT=0

$ cargo clippy --workspace --all-targets -- -D warnings
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.72s
EXIT=0

$ (scratch clone + 5 attack tests, NOT in repo) cargo test -p bot_core --lib adv_r2
test risk::manager::tests::adv_r2::adv_r2_reducing_order_can_flip_past_the_opposite_limit ... ok        (R-31)
test risk::manager::tests::adv_r2::adv_r2_restart_counts_carried_unrealized_loss_as_todays_loss ... ok  (R-22)
test risk::manager::tests::adv_r2::adv_r2_restart_hides_todays_loss_behind_carried_gain ... ok          (R-22)
test routing::router::tests::adv_r2::adv_r2_command_queued_before_kill_is_sent_after_respawn ... ok      (R-24)
test routing::router::tests::adv_r2::adv_r2_fill_after_router_exit_is_never_forwarded_or_persisted ... ok (R-20)
test result: ok. 5 passed; 0 failed     (each test asserts the defect; invert for the regression test)

$ MSYS_NO_PATHCONV=1 docker run --rm -v <scratch clone>:/w -e CARGO_TARGET_DIR=/t rust:1-bookworm ...
  (host test exe quarantined by Kaspersky, os error 5, for M23/M24)
M23 -> test market_data::clock::tests::should_breach_when_local_clock_is_far_behind ... FAILED
M24 -> 3 fresh_mids tests FAILED
BASE (clone incl. attack tests): 256 / 30 / 36 passed
```

ACs: this round is the router step-6 gate review (scope given by the orchestrator); SPEC ACs were not re-walked. Checked: 19/19 round-1 findings, 12/12 gates, 9/9 requested attacks.

### Proposed H-tasks (one per P1)

```
- [ ] H-B20 · BE · Kill path never waits on the DB and never drops fills (R-20, R-21; G2). Raise the flag and start cancel-until-flat immediately; persist concurrently with a 2 s timeout + retry + CRITICAL alert; keep venue fill forwarding alive while killed (only command handling stops); reconciler exits via select on kill; pool acquire_timeout ~2 s; CREATED insert under a short timeout (fail = not sent); ACK/CANCEL events off the hot path.
  owner: backend-dev · model: opus · depends: -
  owns: crates/bot_core/src/main.rs, crates/bot_core/src/routing/router.rs, crates/bot_core/src/routing/reconciler.rs, crates/bot_core/src/persistence/db.rs, crates/bot_core/src/persistence/order_events.rs, crates/dashboard_api/src/halt.rs
  uses: [skill:test-driven-development, skill:systematic-debugging, skill:verification-before-completion, rule:tests]
  check: cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings; red-first tests: fill after kill reaches fill_persist_tx; KillStore with a 30 s save -> flag + first cancel pass < 200 ms

- [ ] H-B21 · BE · Persist and restore risk baselines (R-22; G1). Day-start equity (at the UTC rollover) and equity peak per symbol stored (risk_state row or last pnl_snapshot before midnight) and restored on restart and on clear-kill resume, instead of the carry's cost basis.
  owner: backend-dev · model: sonnet · depends: -
  owns: crates/bot_core/src/restore.rs, crates/bot_core/src/risk/manager.rs, crates/bot_core/src/persistence/**, migrations/**, crates/bot_core/src/main.rs
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; the two adv_r2_restart_* tests (correctness-r2.md) inverted and red before the fix; restart mid-day keeps the same daily P&L and drawdown as a continuous run

- [ ] H-B22 · BE · Supervisor into the lib with tests (R-23, R-24; G2, G5). Move Supervisor/TradingTasks/trip_kill to bot_core::supervisor with injected KillStore, clients and task factory; drain order_cmd_rx before respawn; tests: persisted kill -> no trading task; kill -> row written + venues flat; clear-kill -> exactly one router/engine/reconciler; resume reconcile mismatch -> halted; drift / all-down trigger -> persisted halt; queued pre-kill Place not sent after respawn.
  owner: backend-dev · model: opus · depends: H-B20
  owns: crates/bot_core/src/supervisor.rs (new), crates/bot_core/src/lib.rs, crates/bot_core/src/main.rs, crates/bot_core/src/bus.rs
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; mutations M25-M28 (correctness-r2.md) now killed
```

P2 to log or fold: R-09 + R-25 (one task: router book refresh before check, per-venue dispatch, reject feedback to the engine), R-26 (G1 order caps/throttle), R-27 + R-28 (tests), R-29 (periodic reconcile), R-30 (live G4).

### Trap-worthy (copy to known-traps.md)

- **"Durable first" kill that awaits the DB**: persisting the kill before raising the flag / before cancel-all makes the halt wait for sqlx's 30 s acquire timeout (twice in a chain) when the DB is down. Raise the flag and cancel first, persist concurrently with a short timeout. (2026-11-23, MarketMaking R-21)
- **Stopping the router on a kill stops fill accounting**: if the router is the only consumer of venue fills, every fill between the kill and the last cancel is lost; keep fill forwarding alive while halted. (2026-11-23, R-20)
- **Restored inventory re-based at cost**: seeding carried positions and starting the daily window at their cost books all previous days' unrealized P&L as today's (spurious kill or a widened daily limit). Persist the midnight baseline. (2026-11-23, R-22)
- **A shared order-command receiver keeps the dead engine's queue**: a respawned consumer executes stale commands; drain it on respawn. (2026-11-23, R-24)
- **Tests named for a guard may not reach it**: mutate the guard and watch the test fail; here the "held crossing side" test passed without the guard. (2026-11-23, R-28)

Read: E:/Main/Dev/coding-brain/process/review.md, E:/Main/Dev/coding-brain/routers/projects/finance/_family.md, E:/Main/Dev/coding-brain/routers/projects/finance/trading-live.md, E:/Main/Dev/coding-brain/known-traps.md, E:/Main/Dev/coding-brain/skills/library/test-driven-development/SKILL.md, E:/Main/Dev/Rust/MarketMaking/CLAUDE.md, E:/Main/Dev/Rust/MarketMaking/docs/REVIEW.md, crates/bot_core/src/{main.rs, bus.rs, routing/router.rs, routing/reconciler.rs, risk/manager.rs, risk/limits.rs, risk/kill_switch.rs, quoting/engine.rs, quoting/skew.rs, restore.rs, persistence/order_events.rs, persistence/db.rs, market_data/clock.rs, market_data/fresh_mids.rs, market_data/kraken.rs}, crates/shared_core/src/venues/paper.rs, crates/dashboard_api/src/{halt.rs, rest_handlers.rs, history.rs}, migrations/20260101000010_order_events.up.sql
