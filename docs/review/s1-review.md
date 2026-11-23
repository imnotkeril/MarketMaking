# Sprint S1 review (ab03ed2..3e1b6d5)

Reviewer: correctness/quality (opus). Scope: S1-O05, S1-B05, S1-U08, S1-F05, S1-O08. The uncommitted S1-F13 work (recorder, migration 015) was ignored. Tests and clippy ran on a `git archive 3e1b6d5` export, so they cover committed code only. Every DB check was a read-only query on the live paper DB at about 2026-11-23 01:20 UTC.

## Findings

| id | sev | file:line | problem | concrete failure scenario | fix |
|---|---|---|---|---|---|
| S1R-01 | P2 | crates/bot_core/src/restore.rs:109, scripts/backfill_fill_pnl.sql:52, crates/bot_core/src/routing/fill_pnl.rs:65 | The live tracker stamps `fills.pnl` in arrival (broadcast) order. Restore replays `ORDER BY ts ASC`, which has no tie-breaker, and the backfill uses `(ts, fill_id)`. Paper fills often share a ts (one print fills several orders: 924 BTC and 1655 ETH tied ts values). FIFO lot matching therefore runs in a different order after a restart, and that order changes from one restart to the next. | Measured today (UTC): BTC `sum(fills.pnl)` = -6.558949, but RiskManager realized (latest `pnl_snapshots`) = -6.634711. ETH: -2.574193 vs -2.656167. 133 BTC and 172 ETH rows stamped live (all after 00:31, the B-05 deploy) disagree with a FIFO recompute in ts order, and 130 and 159 of those are at tied ts. My FIFO-by-ts recompute matches the BTC snapshot exactly. Effect: Analytics/attribution net (built from `fills.pnl`) and the P&L panel / daily-loss realized (RiskManager) differ by about 1 %, and each restart can move the risk realized by cents. | Add a persisted monotonic arrival key, e.g. `fills.seq BIGINT GENERATED ALWAYS AS IDENTITY`. The persist channel and `push_values` keep publish order, so the identity follows arrival order. Use `ORDER BY seq` (or `ts, seq`) in `load_restored_state` and in the backfill. Existing rows get seq in `(ts, fill_id)` order, which is what the backfill used. |
| S1R-02 | P2 | crates/dashboard_api/src/markouts.rs:243 (with :35, :302) | The attribution query reads `ORDER BY f.ts ASC LIMIT 50000`, but `u_end` is the latest snapshot. When the window holds more than 50k fills, the newest fills are dropped without any warning. Realized, fees, edge, adverse and `fills` then cover only the oldest part of the window, while net uses the unrealized at the end of the window. | Measured rate over the last 24 h: BTC 8 232 and ETH 12 251 fills, i.e. about 58k and 86k per 7 d. From about day 4 of continuous running, the 7d view of the P&L waterfall shows a wrong net and wrong components, and inventory absorbs the error. | Aggregate in SQL instead (sum of `round(pnl,18)`, fees, edge `CASE ... COALESCE(mid_at_quote, mid_at_fill)`, markout join; round each sum), or at least `ORDER BY ts DESC` and return a `truncated` flag that the UI shows. |
| S1R-03 | P2 | migrations/20260101000014_lifecycle.up.sql:38-44 | The `order_events` prune runs `DELETE ... WHERE ts < now() - N days` over the whole table. No index leads with `ts`: only `(symbol, ts DESC)`, `(client_order_id)` and a partial unique index exist. At the measured write rate, 30 d of retention is a very large table. | Last hour: 136 156 rows (CREATED 53.5k, ACK 52.8k, CANCEL 29.3k even with R-32, REJECT 0.7k). The table is 325 MB for 1.20M rows (about 270 B/row). 30 d is about 98M rows, roughly 26 GB, against an 860 MB DB today. Each daily run does a full scan plus a single-transaction delete of about 3.3M rows (WAL spike, bloat). The 7 daily `pg_dump` copies on the same disk grow with it. | Delete per symbol so the `(symbol, ts)` index is used, or add an index on `(ts)`. Delete in batches (loop with `LIMIT`/ctid, or COMMIT between batches in the procedure). Pick `keep_days` from the measured rate (for example 7 d), or stop logging per-cycle ACKs. |
| S1R-04 | P3 | crates/bot_core/src/restore.rs:33 vs crates/bot_core/src/routing/router.rs:142-148, crates/bot_core/src/main.rs:534 | Restore now replays spread capture against the aggregated cross-venue `mid_at_fill`. Live accounting uses the fill venue's own mid (router: venue book mid; publisher: `fresh_mid(fill.venue)`). | After a restart, `spread_capture` for today's fills is recomputed against a different reference. The Spread Capture KPI jumps although no fill changed, and the router and publisher no longer match their pre-restart values. Position, realized and fees are unaffected. | Use one definition: either live uses `fill.mid_at_fill.unwrap_or(venue mid)`, or persist the venue mid and replay that. |
| S1R-05 | P3 | dashboard/components/layout/TopBar.tsx:288 | The pause confirm text says "Existing resting orders will NOT be cancelled". The new PAUSED banner (TopBar.tsx:272) and the engine (engine.rs:21: paused, all venues cancelled; R-32 comment in router.rs) say they are cancelled. | The operator reads two contradicting statements on the same screen and may expect orders to keep resting during a pause. | Change the modal copy to "No new quotes; resting orders are cancelled." |
| S1R-06 | P3 | dashboard/components/layout/TopBar.tsx:113-116 | The `/api/health` poll checks `alive` only before `res.json()`. A response that is still in flight when the pair switches is applied after the effect cleanup. | Switch from a paused ETH instance to a running BTC instance while a poll is in flight: `setMode("Paused")` from ETH lands after the switch. The BTC view shows the PAUSED banner for up to 5 s, until the next poll. | Re-check `alive` after `await res.json()`, or tag the response with `apiUrl` and compare it with the current pair. |
| S1R-07 | P3 | crates/shared_core/src/math/attribution.rs:73-77 | When a fill has a 5 s markout but no reference mid (`mid_at_quote` and `mid_at_fill` both None, i.e. no fresh venue when the fill arrived), its whole markout is booked as adverse with edge 0. | Under a feed gap the adverse share is biased: those fills add adverse but no edge to the denominator. Rare in current data (all 788 post-F05 fills have both mids). | Count adverse only when `fill_edge` is Some (book the markout to inventory otherwise), or count those fills separately. |

Counts: P0 0, P1 0, P2 3, P3 4.

## Verified OK

- **FillPnlTracker locking and hot path:** `std::sync::Mutex` is held only across sync code. `forward_fill` does a broadcast `send` plus an mpsc `try_send`, with no await. `stamp_mids` runs before the tracker lock. No deadlock is possible: the AggMid/OrderMids locks are never taken inside the tracker lock.
- **One tracker shared by all forwarders:** fills are published inside the tracker critical section, so broadcast order equals FIFO order. Router and publisher RiskManagers consume that same broadcast, so they agree with the stamps within a process (test `sum_of_stamped_pnl_equals_risk_manager_realized`). The divergence in S1R-01 appears only after a restart or replay.
- **Restart seeding:** the tracker is seeded with `carryover ++ today`, the same list and order that `replay_state` feeds both RiskManagers (main.rs:120). On clear-kill resume the router reloads from the DB, but the tracker is not reloaded. They differ only if fills were lost from persistence, which is an existing router/publisher property and not new.
- **Flips and partial closes:** `closes` is taken from the sign of the pre-fill position. The realized value is the closing leg only, a break-even close gives `Some(0)`, and an opener gives `None` (unit tests cover open, extend, partial, flip, re-flat).
- **Markout sign:** `side.sign() * (mid_h - price)`, so a buy gains when the mid rises. Unit tests cover all four cases. Live means are -0.3 to -2.9 bps, consistent with adverse selection on passive fills.
- **Horizon timing:** both the reference time and the mid history use the local clock (`note_arrival` in `stamp_mids`). After a restart the job falls back to the fill ts. Horizons before the history start return None and are skipped. Writes are idempotent (PK `(fill_id, horizon_s, ts)` plus `ON CONFLICT DO NOTHING`). The lookback is bounded at 180 s.
- **Poll query cost:** the 1 s poll runs in 1.7 ms (index scan on `idx_fills_symbol_ts`, index-only scan of the `fill_markouts` PK per fill, 581 shared hits). The attribution query over 7 d on 12k ETH fills runs in 10 ms (merge join). Fill markouts are inserted only for fills up to 180 s old, so always into the current, uncompressed chunk.
- **Decimal scale:** the max scale in the DB is 28 (`pnl_snapshots.*`, `fill_markouts.markout_*`). All of these values were written by Rust, so they decode. SQL `avg()` is rounded (`round(...,8/10)`) and `pnl` is read as `round(pnl,18)` in restore, history and attribution.
- **Attribution sum:** `edge + adverse + inventory + fees == net` holds exactly in Decimal (unit tests). Inventory is defined as the residual. The window net is `realized - fees + delta unrealized(snapshot <= since .. latest)`, which is correct for P&L over a window.
- **Engine and router (mid_at_quote):** quote prices, sizes and the requote plan are unchanged. The only addition is `aggregated_mid` (O(number of venues), at most 3 books), computed only when an order is actually placed, plus one map insert on ack. The order-mid race (insert after ack) was not observed: 0 of 788 post-F05 fills lack `mid_at_quote`.
- **R-32:** an empty cancel-all writes no CANCEL row, and a non-empty one still writes one. Both are covered by tests.
- **Migration 013:** fully `IF NOT EXISTS`, and the down migration is symmetric.
- **Migration 014, policies:** all 11 S1 jobs are present (`timescaledb_information.jobs` 1000-1010).
- **Migration 014, compressed tables:** no compressed table is updated or deleted by code (grep of UPDATE/DELETE/ON CONFLICT): `kill_state` and `risk_state` are plain tables, `fills` is not compressed (the backfill can still run), and `alerts`, `pnl_snapshots`, `signals`, `quotes_sent` and `venue_health` are insert-only.
- **Migration 014, retention:** restore reads only `fills` (no retention) and `risk_state`. The attribution `u_start` needs at most 7 d of `pnl_snapshots`, well inside the 90 d retention.
- **Backup service:** the password is only in `PGPASSWORD` env. Process args are `sh /scripts/backup.sh loop` and `sleep 7729`, and the script prints no credentials. Each dump is written as `.part` and then renamed. Pruning runs only after a successful dump and keeps the newest, so the only good dump is never deleted. `backups/` is gitignored, two 94 MB dumps exist, and busybox `date -d` works (it computed the next 03:15 UTC run). `git ls-files --eol` shows `i/lf w/lf attr/text eol=lf` for `scripts/backup.sh`.
- **WS/REST contract:** `FillDto` and `FillRow` (`mid_at_quote`, `mid_at_fill`: `Option<f64>` = `number | null`), `MarkoutPointDto`, `MarkoutCurveDto` and `AttributionDto` (22 fields; the `Option<f64>` fields map to `number | null`) match `dashboard/types/index.ts` field by field. `pnl: Option<f64>` maps to `number | null`.
- **Null pnl in the dashboard:** KPIs, by-hour, win-rate and Sharpe all filter `pnl !== null`. Below `MIN_FILLS_KPI` they show "-" with a hint, and null is never counted as 0.
- **TopBar polling and halted state:** the 5 s health poll is one unauthenticated GET per tab, which is negligible. Halted is `position.halted || mode === "Killed"`, so it does not depend on the poll. PAUSE and KILL are disabled while halted.
- **Dependencies:** the pyo3 0.29 `Python::attach` migration compiles and clippy is clean.

## Commands run (output tails)

```
# committed tree only: git archive 3e1b6d5 -> scratchpad, host rustc 1.96.0
cargo test --workspace
test result: ok. 310 passed; 0 failed ...   (bot_core lib)
test result: ok. 8 passed; ... 49 passed; ... 6 passed; ... 48 passed; 0 failed
=> 421 passed, 0 failed
cargo clippy --workspace --all-targets -- -D warnings
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 41.27s   (no warnings)

cd dashboard && npx tsc --noEmit   -> TypeScript: No errors found
npx next lint                      -> Errors: 0 | Warnings: 0

psql (read-only):
 timescaledb 2.32.1; no chunk compressed yet (one chunk per hypertable)
 EXPLAIN ANALYZE markout poll      -> Execution Time: 1.721 ms
 EXPLAIN ANALYZE attribution 7d    -> Execution Time: 10.206 ms (12180 rows)
 fills today: BTC sum_pnl -6.558949 | snapshot realized -6.634711
              ETH sum_pnl -2.581378 | snapshot realized -2.656167
 offline FIFO recompute (ts order): BTC today -6.634711 (== snapshot), 133 rows differ from stored
 order_events: 1204063 rows, 325 MB; last hour 136156 rows
 fills last 24 h: BTC 8232, ETH 12251
 docker compose exec backup ps: "sh /scripts/backup.sh loop", "sleep 7729"
```

## Trap-worthy

- When FIFO realized P&L is recomputed from the DB, ordering by the exchange `ts` alone is not deterministic: paper fills share a ms when one print fills several orders. Persist an arrival sequence and order by it.
- A `LIMIT ... ORDER BY ts ASC` over a time window that is combined with an end-of-window snapshot silently produces inconsistent totals once the window outgrows the limit. Aggregate in SQL instead.
- Size retention against the measured write rate, not a round number: `order_events` writes about 3.3M rows/day here.
