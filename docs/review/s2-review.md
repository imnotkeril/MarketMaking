# Sprint S2 review (S2-R)

Reviewer: opus, adversarial pass over `dc54fa5..d6c7753` (crates, dashboard, docker-compose.yml, scripts, config).
Commits: f070825 router kill guard, 689d1e9 healthchecks + watchdog, 4a6fc00 + 4dbc51c dashboard Live, 507ab77 order-path pack,
ac6cc62 clock drift all-venues rule, f69e9e0 microprice + OFI, bfa1833 A/B attribution script, d6c7753 toxicity spread.
Review only: no product code changed. The paper A/B (ETH microprice + OFI 0.10 vs BTC mid, until 18:06Z) was not touched.

## Summary

| Severity | Count |
|---|---|
| P0 | 0 |
| P1 | 1 |
| P2 | 4 |
| P3 | 8 |

Checked and found correct (no finding):
- Cancel / CancelAllVenue are never gated: `check_order_with_book` returns `Ok` for anything that is not a Place before any cap or limit (`risk/manager.rs:457`). Caps are evaluated only after `limits.check` passes, and the rate budget records only Places that passed (`manager.rs:482-489`), so rejected attempts do not use up the budget and a binding cap cannot lock itself out.
- No path puts an order on a venue without going through the router (the reconciler only reads, the supervisor only cancels).
- Kill guard (f070825): a command received after the kill flag rose is dropped (`router.rs:164`); the supervisor sweeps cancel-until-flat again after the tasks stop (`supervisor.rs:286-293`), so a Place already past the check is still cleaned up (see S2R-10).
- Reconcile mismatch halt: the counter needs the same (venue, id, kind) on `mismatch_strikes` (3) consecutive audits and is rebuilt every audit (`reconciler.rs:212`), so place/ack and cancel races and the per-cycle churn cannot add up to a halt. On a restart both the tracked set and the venue are empty (startup reconcile with an empty known set), so it does not falsely halt there.
- Reject feedback: `sent_ids` only clears a side if the reject is for the id sent last (`engine.rs:319`), so a late reject cannot clear a newer quote. A lagged reject channel only falls back to the old behaviour (side re-posted at `max_quote_life_ms`). Nothing gets stuck.
- Touch clamp: `clamp_to_touch_margin` keeps bid < ask even on a locked or crossed book. Bid ends <= best_bid and ask >= best_ask, so a post-only order never crosses. The router checks against the newest book (`drain_books`).
- Fair value: the microprice offset is bounded by half the Binance spread. The OFI shift is clipped (alpha <= 1, clip <= 10, cap <= 2 bps, validated). It is zero during the 30 s warm-up and zero when the lead book is stale or missing. The result is rounded to 12 dp (no scale-28 blow-up). Spread, skew and size are still computed from the venue mid.
- Toxicity: each multiplier is >= 1 (f64 to Decimal goes through `try_from`, NaN/inf become 1, `.max(ONE)`). Factor is on a 0.05 grid and bounded by validated config (max_factor 1..=5, dir 1..=3). Every buffer is bounded: pending fills 1000, VPIN n buckets, OFI 1 s, depth 240 samples. Cost per cycle is O(10).
- Inventory limits are unchanged: max position, collar, notional cap and kill checks all still run on every Place.
- WS contract: `crates/dashboard_api/src/serializers.rs` and `dashboard/types/index.ts` have no changes in the range.
- Dashboard: the persisted layout store (version 4) gains `presets` without a migration, but the zustand default shallow merge keeps the initial `{}`, so this is safe. The Trading preset has its own grid id. Paused shows PULLED, halted shows HALTED, and Print Chart records "no quote" while paused.

## Findings

S2R-01 | P1 | crates/bot_core/src/market_data/clock.rs:84-87 (with :38-45, :21) | **A real clock drift can now be missed: one quiet or disconnected venue vetoes the G8 halt.** Samples are kept by count (`WINDOW` 200), never by age, and `drift_breach` halts only when *every* venue with at least 20 samples is beyond the limit on the same side.
Scenario 1: Kraken's WS drops (or the pair goes quiet) with its last offsets at about -200 ms. The Docker VM clock then drifts to +45 s (known trap). Binance and Coinbase show +45 000, Kraken is frozen at -200, `all_ahead` is false, and there is never a halt. Before ac6cc62 the 3-venue median was +45 000, so it halted.
Scenario 2 (drift behind): the clock falls 60 s behind while one venue replays old trades (the 2026-11-23 Coinbase case, +3.3e6). The signs disagree, so there is no halt. The old median halted.
So the change is a regression for any 3-venue setup. The 2-venue false kill it fixed was real, but the fix trades a false positive for a false negative on a live gate (G8).
Fix: time-stamp samples and ignore venues with no sample in the last N s (e.g. 60 s). Use the upward-only bias the module doc already states (latency and backfill only make a sample *larger*). Halt "behind" when the minimum venue offset is below -limit. Halt "ahead" when all *fresh* venues are above +limit (report the minimum). Tests: quiet venue + drift ahead halts; stale-backfill venue + drift behind halts; the existing 2-venue case still does not halt.

S2R-02 | P2 | crates/bot_core/src/quoting/engine.rs:318-329 with :526 / risk/limits.rs:121-131 | **A persistent reject now causes a cancel/re-post loop every 500 ms cycle.** R-09 clears the rejected side. On the next cycle `plan_requote` sees the side missing, and `place_quote` sends CancelAllVenue plus both Places. If the reason does not go away (price collar, notional cap, venue refusing the same price), the *accepted* side is cancelled and re-posted every cycle as well. Each loop writes CREATED+REJECT plus CREATED+ACK+CANCEL rows and logs an `error!` line. Before R-09 the side waited for `max_quote_life_ms` (30 s).
The venue rate cap keeps this bounded (rejected attempts cost nothing; one accepted Place per cycle is about 20/10 s, below 45). So this is churn, DB and log volume, and lost queue position on a live venue, not a breach.
Fix: back off per (venue, side, reject class), e.g. do not re-post that side for `max(cycle, 2^k x 1 s)` capped at `max_quote_life_ms`. Re-post only the rejected side, without cancelling the resting side.

S2R-03 | P2 | crates/bot_core/src/quoting/engine.rs:500-512 with config/config.yaml:76,82,142 | **With toxicity on, quotes can be widened past the 50 bps price collar, which feeds S2R-02.** The worst case with *default* settings: chaotic `spread_mult` 2.5 gives a half-spread of 12.5 bps. Times `max_factor` 2 and `dir_widen_mult` 1.5 that is 37.5 bps, plus a full inventory skew of 25 bps, so the bid ends 62.5 bps below mid. That is above `price_collar_bps` 50, so the pre-trade check rejects it every cycle (S2R-02 loop) while long into a sell-flow dump. With the validated maxima (5 x 3) it is 212 bps. Without T-02 the worst case was 37.5 bps, so this is new with d6c7753. It is fail-safe: there is no bid when long, which is the side we do not want. But it is a hidden coupling between two configs, and the dashboard will show a reject storm exactly in the stress moment. Default off, so the running A/B is not affected.
Fix: clamp the widened distance in the engine to `collar - margin` (e.g. 0.9 x collar, from the risk config) and log it once. Also add a config cross-check: `base/2 x max(regime spread_mult) x max_factor x dir_widen_mult + max_skew_bps < price_collar_bps`, as a warning or an error.

S2R-04 | P2 | docker-compose.yml:81-82 (S2-T03 A/B design), scripts/ab_attribution.sh | **The running A/B cannot attribute a change to microprice + OFI by itself.** The treatment is the ETH instance and the control is the BTC instance: different instruments, books, tick-to-price ratios and flow. A cross-symbol difference in adverse_share is mostly instrument effect. The S1 baseline already differs (ETH 2.4 vs BTC 2.6).
The expected effect is also tiny compared with the half-spread. On Binance ETHUSDT (tick 0.01 at about 3000) the microprice offset is at most half a tick, about 0.02 bps. The OFI shift is capped at alpha x clip = 0.3 bps, and the half-spread is 5 bps.
Fix (reporting, not code): report a difference-in-differences: (ETH during the A/B - ETH S1 baseline) - (BTC during the A/B - BTC baseline), over the same UTC windows. Give the fill counts and a bootstrap CI or per-hour spread for adverse_share and net bps. If the CI includes 0, state "no measurable effect". For T-02, prefer alternating 2 h windows on the same symbol (the plan already allows this).

S2R-05 | P2 | config/config.yaml:58-60, risk/manager.rs:117-123 | **The order-rate cap is per bot instance, but the venue limit it claims to respect is per account.** The comment says "45 / 10 s stays under Binance spot's 50 orders / 10 s". Binance's ORDERS limit is per account, and two instances (ETH and BTC) on one account can together send up to 90 per 10 s. Paper is unaffected. This matters for gate G1 before live.
Fix: document the cap as per-instance and set `max_orders_per_window` to venue_limit / instances (about 22), or share the budget (e.g. a Redis token bucket) before any live gate.

S2R-06 | P3 | crates/bot_core/src/routing/reconciler.rs:142-155, :202-212 | When a venue's `get_open_orders` fails, that venue is left out of `at_venue`, so its strike counters reset. A venue whose order query fails every other audit never reaches 3 strikes. It also fails open: there is no mismatch check while the query errors, only Warning alerts. Fix: keep the previous counts for venues that could not be read (do not reset), and escalate after N consecutive read failures.

S2R-07 | P3 | crates/bot_core/src/routing/router.rs:195-198 | If the router's fill receiver lags, the fill is skipped. The filled order stays in `open_orders`, and 15 s later the reconciler halts with "tracked by the router, not open at the venue". Failing closed is right, since risk's position would be wrong too. But the halt reason points at reconciliation, not at the lost fill. Fix: when lagged, log the count with Error level and raise an alert that names the fill gap, so the halt can be diagnosed.

S2R-08 | P3 | crates/bot_core/src/quoting/engine.rs:203-213 | `touch_tick` infers the tick from the finest scale in the top 5 levels per side. When every one of them sits on a round price (e.g. all at x.x0 or integers), the inferred tick is 10x or 100x the real one. That margin is only conservative (sides join their own touch), but it can move an inside-spread quote to the touch on wide books. It never undershoots. Fix: take the tick from exchange info / config per venue, and keep the inference as a fallback.

S2R-09 | P3 | crates/bot_core/src/quoting/toxicity.rs:120 | The large-print component reuses `signals.large_print_threshold_eth` (10 base units) for every pair. On the BTC instance that is about $1M per print, so if T-02 is turned on for BTC the 0.2 component almost never fires. This breaks the pair-agnostic rule (H-B11). Fix: a USD threshold (`large_print_threshold_usd`), or scale by mid.

S2R-10 | P3 | crates/bot_core/src/routing/router.rs:164-168, :218, :257 | The kill re-check happens only when the command is received. A kill that rises during `begin_place` (CREATED insert, up to 500 ms) still sends that Place to the venue. The supervisor's post-stop sweep cancels it, so this is defence in depth only. Fix: re-check `is_killed()` right before `place_limit_order`.

S2R-11 | P3 | scripts/watchdog.sh:234, :277-279 | The `$sym` from `WATCHDOG_TARGETS` goes into the SQL without escaping (only the message is escaped). The input comes from the operator env, so the risk is low. The `fired` marker is set before the insert, so if the DB is down at that moment the CRITICAL row is lost for the whole outage (log only). Fix: pass values with `psql -v sym=... ` and `:'sym'`. Retry the insert on the next loop while `fired` exists and the row has not been written (keep a separate `written` marker).

S2R-12 | P3 | scripts/ab_attribution.sh:6,14 | `$from`/`$to` are put straight into the SQL heredoc, so a typo or quote breaks the query or injects SQL. It is a local operator script. Fix: `psql -v from="$1" -v to="$2"` and `:'from'::timestamptz`.

S2R-13 | P3 | crates/bot_core/src/quoting/fair_value.rs:13-15 | The module doc says the OFI windows "run on the exchange timestamps of the lead-venue book updates". The Binance adapter stamps books with `Utc::now()` at receive (`market_data/binance.rs:110`), so the windows are local-clock based. That is the right behaviour, since local time is immune to the exchange clock offset, but the doc is wrong. Fix: correct the comment.

## Trap-worthy (for known-traps.md)
- A rule of the form "all sources must agree before halting" turns one silent source into a veto. Rolling windows that hold samples by count, not age, keep a disconnected source's last value forever (S2R-01).
- Feeding pre-trade rejects back to the quoting engine without backoff turns a persistent reject into a per-cycle cancel/re-post loop (S2R-02).
- When strategy layers multiply widths (regime x toxicity x direction + skew), check the product against the risk collar, or the stress case becomes a reject storm (S2R-03).

## Checks run (reviewer, this session)

```
MSYS_NO_PATHCONV=1 docker run --rm ... rust:1-bookworm bash -c 'rustup component add clippy; cargo clippy -q --workspace --all-targets -- -D warnings && cargo test -q --workspace'
test result: ok. 399 passed; 0 failed; 0 ignored   (bot_core lib)
test result: ok. 8 passed; 0 failed                 (integration)
test result: ok. 50 passed; 0 failed
test result: ok. 6 passed; 0 failed
test result: ok. 50 passed; 0 failed
EXIT 0    (clippy -D warnings clean, 513 tests green)

cd dashboard && npx tsc --noEmit && npx next lint
TSC EXIT 0
✔ No ESLint warnings or errors
LINT EXIT 0
```

Not done in review mode: the S2-R check also asks for P0 = P1 = 0 and then push + PR. S2R-01 (P1) must be fixed first. Push and PR need the orchestrator / owner.
