# Review - H-R1 adversarial order path / risk layer - 136f4f0..6524b6a (H-B7..H-B12, H-B11) - 2026-11-22

Reviewer: `reviewer` (opus), read-only. Scope: trading-live router step 6 - order path (quoting -> risk -> router -> paper venue), kill switch, restore, halt state. Commits covered: 242704c H-B7, 53803c4 H-B7b, 31c1c05 H-B9, 6be19e0 H-B10, 4973ddb H-B8, f117998 H-B12, f06ac54 H-B11. Security and design reviewers were not run for this step (orchestrator scope: adversarial correctness of the order path).

## Summary

| Severity | Count | IDs |
|---|---|---|
| P0 | 0 | - |
| P1 | 6 | R-01, R-02, R-03, R-04, R-05, R-06 |
| P2 | 9 | R-07 .. R-15 |
| P3 | 4 | R-16 .. R-19 |

Five attacks reproduced with throwaway unit tests in a scratch copy (not committed; source in "Evidence" below): position over limit through three venues, reducing order refused when over limit, held bid re-sent through the best ask, off-market price accepted end to end, cancel-all refused on a stale venue.

### Gate table (trading-live G0-G11)

| Gate | Verdict | Evidence |
|---|---|---|
| G0 Strategy evidence | N/A (paper) | No quant verdict in `docs/SPEC.md`; required before any live stage. |
| G1 Risk layer in code | **FAIL** | Only per-order position check against filled position (`crates/bot_core/src/risk/limits.rs:99-114`); open orders not counted (R-01); reducing orders refused when over limit (R-02); no price collar vs mark anywhere in `limits.rs:94-156` / `router.rs:152-171`, paper venue accepts any post-only price (`crates/shared_core/src/venues/paper.rs:361-426`) (R-05); the touch clamp (`crates/bot_core/src/quoting/engine.rs:321-322`) does not cover a held side (R-04); no max order notional, max open orders, gross exposure or order-rate checks. Present and correct: daily-loss / drawdown halt + cancel-all (`main.rs:577-599`, `main.rs:167-169`), exact-limit boundary test (`limits.rs:214-220`), config validation (`config.rs:441-475`). |
| G2 Kill switch | **FAIL** | (a) automatic only on daily loss / drawdown (`main.rs:590`, `risk/manager.rs:218-220`); no kill on all-venues-down, stale data, clock drift or lost heartbeat (R-13); (b) manual via dashboard PIN only (`dashboard_api/src/rest_handlers.rs:201-205`), no CLI/file flag; (c) venue-side N/A paper. Killed state does NOT persist: flag starts `false` every boot (`crates/bot_core/src/bus.rs:129`), main says "Clearing it requires a restart" (`main.rs:159`), and `restart: unless-stopped` (`docker-compose.yml:60`) clears a manual kill on any crash (R-06). |
| G3 Idempotent orders | **FAIL** (blocks live) | `client_order_id` generated (`quoting/engine.rs:364`) but dropped by the router: `place_limit_order(side, size, price, post_only)` (`routing/router.rs:180-181`); not persisted before send. No blind retries exist (good). (R-11) |
| G4 Unknown outcomes | N/A (paper) | Paper client cannot time out. Router maps every `Err` to an alert (`router.rs:185`, `router.rs:200-210`); no `PENDING_UNKNOWN` state. Must exist before live. |
| G5 Reconciliation | **FAIL** | Reconciler only alerts on order age / remaining size (`routing/reconciler.rs:79-110`); no local-vs-venue comparison, no halt on mismatch, trading starts without a clean reconcile. Restore loads only today's UTC fills (`restore.rs:73-81`), so inventory from a previous day disappears on restart (R-10). |
| G6 Staged rollout | N/A (paper) | Paper stage; no `docs/ROLLOUT.md` yet. |
| G7 Exchange constraints | N/A (paper) | No REST calls in paper. WS reconnect uses exponential backoff (`market_data/mod.rs:40-41`), no jitter found; check before live. |
| G8 Time | **FAIL** (partial) | Stale check is correct: book staleness uses local receive time (`market_data/binance.rs:110`, `coinbase.rs:189`, `kraken.rs:223`; router `market_data/orderbook_store.rs:32-36,75-88` with `router.rs:95,111`), so the ~8 s Docker drift does not disable it (the H-R1 brief's suspicion is not confirmed for books). But no local-vs-exchange offset is measured or logged, and no drift halt exists (R-14). Trade-tape windows mix exchange timestamps with local `now` (R-17). |
| G9 Secrets | PASS (paper scope) | Only `.env.example` tracked (`git ls-files`); no exchange keys. No gitleaks hook (needed before live). Pointer for security-reviewer: dev JWT secret / PIN literal in `docker-compose.yml:46-48`. |
| G10 Monitoring | **FAIL** (partial) | Alerts exist; but order decisions are not in an append-only event log: rejects are only `warn!` (`router.rs:169`), placements only `info!` (`router.rs:184`); no replay possible (R-15). |
| G11 Parity | N/A (paper) | No backtest exists; paper fills are optimistic (no queue position, known trap). |

## Findings

| id | sev | where | problem / fix | status | fix commit |
|---|---|---|---|---|---|
| R-01 | P1 | crates/bot_core/src/risk/limits.rs:105-107 | Position limit ignores resting orders. Each Place is checked as `abs(net_filled + this_order) <= max`, but the engine rests a bid on up to 3 venues and holds passive sides for up to 30 s. Proven: net 2.3, max 2.5 (H-U1 defaults, mid 2000), three 0.2 bids each pass, all fill -> net 2.9 = 116% of limit. Fix: risk layer tracks open orders per side (from router-approved Places minus cancels/fills) and checks `abs(net + open_same_side + order) <= max`; property test "position never exceeds limit" over random fill orders. | open | |
| R-02 | P1 | crates/bot_core/src/risk/limits.rs:105-113 | Over the limit, the reducing side is refused too, so the bot cannot work its way back. Proven: net 2.9 > 2.5, sell 0.25 -> `max_position_pct` reject. Same after a mid jump (H-B11 derives the base limit from mid): long 2.5 at limit, mid +20% -> limit 2.083, sell 0.25 rejected. Fix: allow an order when `abs(net + order) < abs(net)` (reduce-only passes), reject only exposure-increasing orders. | open | |
| R-03 | P1 | crates/bot_core/src/routing/router.rs:160-171, crates/bot_core/src/risk/manager.rs:187-208 | Cancels go through the full pre-trade check, so `CancelAllVenue` is refused with `StaleData` / `VenueError` exactly when a venue goes stale. Proven: resting order on Kraken, book 600 ms old, CancelAllVenue -> order still open. Then the engine has already dropped its `resting` entry (`quoting/engine.rs:411-416`), so when data returns `place_quote` posts a new pair without a cancel (`engine.rs:372` cancels only if `resting` has the venue) -> two bids + two asks on that venue = double send, until the next requote. Fix: Cancel / CancelAllVenue skip every pre-trade check (never gate a risk-reducing action); test: stale venue cancel succeeds. | open | |
| R-04 | P1 | crates/bot_core/src/quoting/engine.rs:146-153, 321-322 | Crossing quote: the touch clamp applies to the desired prices only; a held side is re-sent at its old price. Proven: short at limit (skew -25 bps > half-spread 5 bps), bid joins 1999.5; book gaps to 1998.7/1998.8; ask is moved, so the pair is re-sent with bid 1999.5 > best ask 1998.8. Paper fills it at 1999.5 on the next sell print (overpay); a real venue rejects post-only. Fix: in `quote_venue`, clamp the final (bid, ask) from `plan_requote` to `bid < best_ask` / `ask > best_bid` (pull a held side that crosses); test as above. | open | |
| R-05 | P1 | crates/bot_core/src/risk/limits.rs:94-156; crates/shared_core/src/venues/paper.rs:361-426 | No price collar (G1): neither risk nor paper venue checks the order price vs mark or the touch. Proven: post-only bid at 3000 with book 1999/2001 passes risk and rests. Fix: pre-trade collar `abs(price - mid)/mid <= collar_bps` (config, conservative default) and post-only cross reject (`buy >= best_ask`, `sell <= best_bid`) in the risk check; paper venue rejects crossing post-only orders like a real venue. | open | |
| R-06 | P1 | crates/bot_core/src/bus.rs:129; crates/bot_core/src/main.rs:156-175; docker-compose.yml:60 | Kill is not persisted (G2): the flag starts `false` on every boot and the comment says a restart clears it; Docker auto-restarts the bot on a crash, so a manual kill or a drawdown kill silently disappears (a daily-loss kill re-trips only because today's fills are replayed). Fix: persist the halt (reason, at) to a file/DB row on trigger, load it at startup before any task starts and stay Killed until an explicit PIN-gated `clear-kill` action; test: trigger, rebuild state, still halted. | open | |
| R-07 | P2 | crates/bot_core/src/risk/manager.rs:71 | `reset_day` is never called, and `PnLAccount` never resets: in a process that runs past UTC midnight, "daily" loss is cumulative since start. Day 1 -$200 then day 2 -$150 = -$350 > $300 -> spurious kill. Restart instead resets it (restore loads only today). Fix: UTC-midnight rollover in both RiskManager instances (day-start equity = current equity) and in the publisher's daily loss; test with an injected clock. | open | |
| R-08 | P2 | crates/bot_core/src/main.rs:536-545, 554-558 | Risk publisher averages the last mid of every venue ever seen; a dead venue's mid stays in the average forever. Long position, Kraken feed dies at 2000, market falls to 1800: marked at 1866.7, loss understated by 1/3 -> late kill (router's check uses a fresh venue mid, so it partly covers this while orders flow). Fix: drop mids older than `stale_threshold_ms` (store receive time with the mid). | open | |
| R-09 | P2 | crates/bot_core/src/quoting/engine.rs:376-388 | The engine records a quote as resting as soon as the command is queued, with no feedback from the router; a rejected Place (position limit, stale, no mid) is still published as a resting Quote to the dashboard and is not re-sent until the market moves past threshold or 30 s quote life. Fix: router returns per-order outcome (ack/reject) on a channel; engine clears the side on reject. | open | |
| R-10 | P2 | crates/bot_core/src/restore.rs:73-81 | Restore replays only fills since UTC midnight: inventory carried over midnight vanishes on restart (bot believes flat; real exposure invisible to the position limit). Fix: persist and restore position (net, lots) separately from the daily P&L window, or replay all fills since the last flat point; G5 startup reconciliation. | open | |
| R-11 | P2 | crates/bot_core/src/routing/router.rs:180-181 | G3: `client_order_id` is created but never passed to the venue nor persisted before send; order id comes back from the venue only. Blocks live, harmless in paper. Fix: `place_limit_order` takes the client id, router persists it (state CREATED) before send. | open | |
| R-12 | P2 | crates/bot_core/src/main.rs:162-174; crates/bot_core/src/routing/router.rs:83-85 | In-flight orders at kill: the watcher runs one `cancel_all` pass and exits; the router stops on kill, so a fill of any order that survives that pass (router passed the check just before the flag, inserts after the watcher's snapshot, `paper.rs:386-400` vs `paper.rs:468-475`) is never forwarded to `fill_tx` / persistence. Window is narrow (mutex wait), but nothing verifies zero open orders after a kill. Fix: watcher repeats cancel_all until `get_open_orders` is empty on every venue; router keeps forwarding fills after kill (stop only order commands). | open | |
| R-13 | P2 | crates/bot_core/src/risk/kill_switch.rs:6; crates/bot_core/src/main.rs:590 | G2(a): doc lists "unrecoverable venue error on all venues" as a trigger but no code implements it; no kill on all venues stale/down, clock drift or lost heartbeat (only per-venue pause). Fix: kill when all venues are Down for > N s or on drift above threshold (with R-14). | open | |
| R-14 | P2 | crates/bot_core/src/main.rs (no offset code) | G8: no measurement of local vs exchange clock offset at start or periodically, no halt on drift. Fix: estimate offset from Binance trade/event time vs receive time (median over a window), log at start, publish as a metric, halt above threshold. | open | |
| R-15 | P2 | crates/bot_core/src/routing/router.rs:169,184 | G10: order decisions (placed/rejected/cancelled with reason) are only tracing logs; no append-only order event log for replay. Fix: persist order events (CREATED/ACK/REJECT/CANCEL with reason) to an `order_events` table. | open | |
| R-16 | P3 | crates/bot_core/src/main.rs:582-586 | H-B12: a kill raised by the router's pre-trade check (`manager.rs:218-220`) gets the generic reason "kill switch triggered" when the publisher's own numbers are under the limit, losing the real limit name; the SIGTERM path (`main.rs:180-181`) can also record it as a halt. Fix: record the reason at the trigger site (pass `HaltState` into the router's RiskManager) and skip halt recording on shutdown. | open | |
| R-17 | P3 | crates/bot_core/src/signals/cumulative_delta.rs:30,36; crates/bot_core/src/signals/large_print.rs:40,53 | Trade-tape windows push exchange timestamps and evict against local `now`; with the clock 8 s behind, every window holds 8 s extra (60 s windows ~13% longer). Fix: stamp trades with receive time for windows (keep exchange ts for display). | open | |
| R-18 | P3 | crates/bot_core/src/main.rs:562 | On a fill the publisher marks at `max(agg_mid, venue_mid)`, biased up: inflates the equity peak for a long (later spurious drawdown of a few bps), understates for a short. Fix: mark with the same mid as the timer path. | open | |
| R-19 | P3 | crates/bot_core/src/config.rs:456; crates/bot_core/src/quoting/skew.rs:30-35 | `max_drawdown_pct = 0.0` validates and kills on the first dip; inventory skew is unbounded over the limit (only the touch clamp stops it). Fix: require `max_drawdown_pct > 0`; clamp skew to `+-max_skew_bps`. | closed 2026-11-26 | skew clamp `skew.rs`, `(0, 1]` check `config.rs` |

## Correctness and quality

Attack-by-attack trace:

- **Double send** - single path quoting -> `order_cmd` mpsc -> router; each requote is `CancelAllVenue` then two Places, processed in order on one task (`router.rs:106-116`), and paper `cancel_all` awaits each cancel (`paper.rs:467-488`), so the normal path is clean. Broken by R-03 (cancel refused on stale, pair re-posted without cancel). No retries anywhere.
- **Crossing / off-market quote** - desired prices are clamped to the touch (`engine.rs:321-322`, test `heavy_skew_never_crosses_the_book`), own bid < own ask enforced (`engine.rs:154-156`). Broken by R-04 (held side) and R-05 (no collar anywhere downstream).
- **Position over limit** - per-order check exists and has boundary tests (`limits.rs:203-220`); broken by R-01 (resting orders across 3 venues and held sides), and once over, stuck (R-02). Partial fills: paper partial fill clears the whole side in the engine (`engine.rs:261-268`), the next cycle cancels the remainder before re-posting, so partials do not stack beyond R-01.
- **Trade while halted** - every Place re-checks the flag (`limits.rs:136`), router, engine and reconciler exit on kill (`router.rs:83`, `engine.rs:214`, `reconciler.rs:52-55`), watcher cancels all within 100 ms (`main.rs:167-169`); cancel_all includes not-yet-ACKed orders (`paper.rs:472`), and the matcher only fills ACK/partial orders (`order.rs:40-42`). Residual: R-12. Pause mode relies on CancelAllVenue, so R-03 also leaves orders resting on a stale venue while paused.
- **Missed kill** - daily loss / drawdown checked every second by the publisher and on every command by the router. Gaps: R-08 (stale mids), R-13 (no error / stale / drift triggers), R-07 (day boundary, can also go the other way after a restart: losses before a midnight restart are forgotten).
- **Spurious kill** - startup with restored inventory and mid 0 is guarded (`manager.rs:111-119`, test `unknown_mid_does_not_mark_inventory_at_zero`); drawdown is a fraction of capital-based equity (`manager.rs:100`, H-B9 test); publisher skips ticks with no mid (`main.rs:567-569`). Mid jumps re-derive the base limit (`manager.rs:123-128`) but do not trip a kill; they block reducing orders instead (R-02). Remaining: R-07, R-18, R-19.
- **H-B8 / H-B12 / H-B11 extra look** - H-B8 drawdown publish is correct (`manager.rs:141-146`, `manager.rs:49-55`). H-B12: first-wins `HaltState` is sound and WS contract is in sync (`serializers.rs` PositionDto `halted/halt_reason/halted_at` <-> `dashboard/types/index.ts:150-155`); issue R-16; the TS doc example still says `daily_loss_limit_usd` (cosmetic). H-B11: no quote without mid (`engine.rs:299-309`, test `no_valid_mid_means_no_quote_and_a_cancel`), Place without mid refused (`limits.rs:100-104`), removed keys rejected (`config.rs:177-192`), `quote_notional_pct <= max_position_pct` validated (`config.rs:471-475`) - but that guard is per quote, not per 3 venues x 2 sides (R-01).

### Evidence (commands run, output tails)

```
$ cargo test --workspace            (host, repo)  EXIT=0
bot_core       test result: ok. 181 passed; 0 failed
dashboard_api  test result: ok. 18 passed; 0 failed
shared_core    test result: ok. 34 passed; 0 failed

$ cargo clippy --workspace --all-targets -- -D warnings   EXIT=0
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.79s

$ (scratch copy, throwaway tests, NOT in repo) CARGO_TARGET_DIR=<scratch>/target cargo test -p bot_core --lib adv_
test risk::manager::adv_review::adv_mid_jump_blocks_reducing_order ... ok                         (R-02)
test risk::manager::adv_review::adv_three_venue_bids_each_pass_then_all_fill_over_limit ... ok    (R-01, R-02)
test quoting::engine::adv_review::adv_held_bid_is_resent_through_the_best_ask ... ok              (R-04)
test routing::router::adv_review::adv_off_market_price_passes_risk_and_rests ... ok               (R-05)
test routing::router::adv_review::adv_stale_venue_cancel_all_is_rejected_and_orders_keep_resting ... ok  (R-03)
test result: ok. 5 passed; 0 failed
```

Each `adv_` test asserts the defect (passing = defect reproduced). They can be turned into the regression tests of the H-tasks below by inverting the final assertion.

## Security

Not run in this step (pointer only: dev secrets literal in `docker-compose.yml:46-48`).

## Design

Not run (no UI change in scope).

## Final verification

Pending the fix loop: re-run `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, and the dashboard checks after the H-tasks below land.

## Proposed H-tasks (paste into docs/plan.md)

```
- [ ] H-B13 · BE · Pre-trade exposure counts resting orders and allows reduce-only (R-01, R-02; G1). Risk layer tracks open orders per side across venues (approved Places minus cancels/fills); reject a Place if abs(net + open_same_side + order) > max_position_base(mid); always allow an order that reduces abs(net). Property test: random interleavings of 3-venue quotes and fills never exceed the limit; test: over the limit (fills or mid jump) the reducing side is placed.
  owner: backend-dev · model: sonnet · depends: H-R1
  owns: crates/bot_core/src/risk/**, crates/bot_core/src/routing/router.rs
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings; new tests adv_three_venue_* and adv_mid_jump_* inverted and green

- [ ] H-B14 · BE · Cancels are never gated by pre-trade checks (R-03). Cancel / CancelAllVenue skip position, loss, stale, venue-health and kill checks in RiskManager::check_order; engine re-posts after a stale period only after a CancelAllVenue for that venue.
  owner: backend-dev · model: sonnet · depends: H-R1
  owns: crates/bot_core/src/risk/manager.rs, crates/bot_core/src/risk/limits.rs, crates/bot_core/src/routing/router.rs, crates/bot_core/src/quoting/engine.rs
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; test: venue book 600 ms old, CancelAllVenue leaves 0 open orders; test: stale -> fresh never leaves 2 bids on one venue

- [ ] H-B15 · BE · Price collar and post-only cross protection (R-04, R-05; G1). Pre-trade collar abs(price-mid)/mid <= risk.price_collar_bps (config, conservative default, validated) and post-only cross reject (buy >= best_ask, sell <= best_bid) in the router's check with the venue book; engine clamps the final planned bid/ask (incl. held sides) to the touch; paper venue rejects crossing post-only orders.
  owner: backend-dev · model: sonnet · depends: H-R1
  owns: crates/bot_core/src/risk/**, crates/bot_core/src/routing/router.rs, crates/bot_core/src/quoting/engine.rs, crates/bot_core/src/config.rs, config/config.yaml, crates/shared_core/src/venues/paper.rs
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; tests: held bid after a gap is never above best ask; Place at 3000 with book 1999/2001 rejected; order exactly at the collar passes

- [ ] H-B16 · BE · Persistent kill switch and automatic triggers (R-06, R-13; G2). On any kill write {reason, at} to a durable store (DB row or file on a volume) before cancel-all; at startup load it before spawning quoting/router and stay Killed until a PIN-gated clear-kill control action; add kill on all venues Down > N s. Watcher repeats cancel_all until every venue reports 0 open orders (R-12).
  owner: backend-dev · model: sonnet · depends: H-R1
  owns: crates/bot_core/src/main.rs, crates/bot_core/src/bus.rs, crates/bot_core/src/risk/kill_switch.rs, crates/dashboard_api/src/rest_handlers.rs, crates/dashboard_api/src/halt.rs, migrations/**
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; test: kill -> restart -> still halted with the same reason; qa drill: docker restart of a killed bot stays HALTED on the dashboard

- [ ] H-B17 · BE · Reconciliation and restore beyond today (R-10; G5). Restore position (net, lots) across UTC days, separate from the daily P&L window; startup reconcile local open orders/position vs venue client before the first quote; mismatch -> halt + alert.
  owner: backend-dev · model: sonnet · depends: H-B16
  owns: crates/bot_core/src/restore.rs, crates/bot_core/src/routing/reconciler.rs, crates/bot_core/src/main.rs, crates/bot_core/src/persistence/**
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; test: fills before and after midnight restore the full position; injected mismatch halts

- [ ] H-B18 · BE · Client order ids and order event log (R-11, R-15; G3, G10). place_limit_order takes the client_order_id; router persists CREATED before send and ACK/REJECT(reason)/CANCEL after; rejects visible on the dashboard alerts.
  owner: backend-dev · model: sonnet · depends: H-R1
  owns: crates/shared_core/src/venues/**, crates/bot_core/src/routing/router.rs, crates/bot_core/src/persistence/**, migrations/**
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; test: every Place has a CREATED row before the venue call; duplicate client id rejected

- [ ] H-B19 · BE · Clock offset and day rollover (R-14, R-07, R-08, R-17; G8). Measure local vs exchange offset (median of event time vs receive time), log at start, publish as metric, halt above threshold; UTC-midnight reset of day-start equity and daily P&L in both RiskManagers; publisher ignores mids older than stale_threshold_ms; signal windows use receive time.
  owner: backend-dev · model: sonnet · depends: H-B16
  owns: crates/bot_core/src/main.rs, crates/bot_core/src/risk/**, crates/bot_core/src/market_data/**, crates/bot_core/src/signals/**
  uses: [skill:test-driven-development, skill:verification-before-completion, rule:tests]
  check: cargo test/clippy -D green; drift-injection test halts; test: loss on day 1 does not count on day 2; dead venue mid not in the mark
```

P2/P3 not covered above (R-09, R-16, R-18, R-19): fold into H-B13/H-B16 if cheap, else log.

## Trap-worthy (copy to known-traps.md)

- **Risk checks on cancels**: running the full pre-trade check (stale data, venue health, kill) on Cancel/CancelAll refuses the cancel exactly when the venue goes stale, leaving orders resting; if the engine then forgets them and re-posts, two pairs rest = double send. Cancels must bypass every gate. (2026-11-22, MarketMaking H-R1)
- **Per-order position check ignores resting orders**: `abs(net + order) <= max` per order lets N venues x held passive sides fill past the limit; and once over, the same formula refuses the reducing side. Count open same-side orders and always allow reduce-only. (2026-11-22, H-R1)
- **Touch clamp on desired prices does not cover held sides**: a passive requote that keeps an old price can re-post it through the touch after a gap; clamp the final order prices, not the targets. (2026-11-22, H-R1)


## Round 2 (2026-11-23) — merged summary
Three independent reviewers on HEAD after H-B13..H-F7: `docs/review/correctness-r2.md` (reviewer, opus), `docs/review/security-r2.md` (security-reviewer, opus), `docs/review/design-r2.md` (design-reviewer, sonnet).
- Correctness: P0 0 / P1 4 (R-20 fills lost during kill, R-21 kill waits on DB, R-22 daily-loss baseline after restart, R-23 kill/resume wiring untested) / P2 7 / P3 6; round-1 closed 14, partial 2, open 3; mutation check 25/36 guards caught. Tasks H-B20, H-B21, H-B22.
- Security: P0 0 / P1 2 (S-01 permissive CORS + committed JWT secret + PIN 000000 → any website controls the bots; S-02 all ports on 0.0.0.0 with default creds) / P2 5 / P3 3. Tasks H-S1, H-S2 (S-02 fixed in 868b2cb).
- Design: P0 0 / P1 2 (D-01 TopBar clipped, D-02 modal focus) / P2 11 / P3 4. Task H-F9 (fixed in 43b046d, incl. D-05 waterfall sign bug).
Gate table (paper scope): G1 PARTIAL, G2 FAIL, G3 PASS(paper), G5 PARTIAL, G8 PASS(paper), G9 FAIL until H-S1, G10 PARTIAL; G0 G4 G6 G7 G11 N/A. Exit (P0 = P1 = 0) not yet met: open H-B20, H-B21, H-B22, H-S1.

### Round 2 verification (2026-11-23) — `docs/review/verify-r2.md`
All 8 round-2 P1 CLOSED (R-20..R-23, S-01, S-02, D-01, D-02) with file:line + test/live evidence; mutations M25-M28, M37 now killed; no new P0/P1. New: R-37 P2 (user: rotate PIN/password, drop MM_DEV_INSECURE), R-38..R-41 P3. **Exit P0 = P1 = 0: YES** — review step done. Open P2/P3 backlog for the user: R-09, R-24..R-30, R-37, S-03..S-08, D-03..D-13, R-31..R-41.
