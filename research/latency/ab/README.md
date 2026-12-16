# F3-31 A/B: `mm-*` against `mm-*-fast` (paper)

| arm | instances | quoting |
|---|---|---|
| A | `mm-eth`, `mm-btc` | 500 ms cycle, depth book, cancel-all + new orders (unchanged) |
| B | `mm-eth-fast`, `mm-btc-fast` | same engine and parameters, plus `event_driven`, `touch` (BBO; Binance `bookTicker`), `pace_from_budget` (1112 ms per venue, cycle paced too), `cancel_replace` |

Only the fast-path parameters and the order window differ (test
`should_configure_the_fast_instances_as_mm_plus_the_fast_path`). B's window is 69 orders per 10 s over three venues =
23 per venue = 198,720 a day, under the venue limit of 200,000; cancels never count.

## Start (orchestrator)

1. Merge the branch, build `strategy-host`, restart it. The host loads every file in `config/strategies/`, so both fast
   instances start with it; a venue whose BBO an instance wants gets the fast `bookTicker` feed (F3-28) on its own.
   Nothing else changes for the running instances.
2. Note the start time `T0` (UTC, the `start` events of `mm-eth-fast` / `mm-btc-fast` in `st_events`).
3. Leave both arms running for at least 6 h. No restarts of `strategy-host` inside the window; a restart splits the
   run, then report each part.

## Report

```bash
bash research/latency/ab/report.sh <T0+10min> <T0+6h10min>   # e.g. 2026-12-16T00:10:00Z 2026-12-16T06:10:00Z
```

Read only (`default_transaction_read_only`), one psql session in `marketmaking-timescaledb-1`
(`AB_DB_CONTAINER` to change). Four parts:

1. **P&L per arm**: orders (and orders a day and venue: must stay under 200,000 for B), fills, maker fills, notional,
   fees, P&L from `st_equity`, net bps of the notional, 5 s markout.
2. **Noise floor**: the hourly net bps of B minus A per pair, mean, SD and SE over the hours. `outside noise` = the
   mean difference is more than 2 SE from zero; anything inside is the A/A noise of this setup.
3. **Latency per segment** from the host's `latency` events (one per instance and 60 s with p50 / p99 / max, us):
   `queue` (feed received -> step starts), `decide` (step -> orders decided), `send` (screening, write-ahead,
   storage -> paper venue has the orders), `total`. A has these too, so both arms are compared on the same path.
4. **Refusals** of each instance in the window: a storm after a reconnect would show here as many `rejected` rows.

## What to look at

- B's `orders_day_venue` below 200,000, refusals not above A's.
- `total` p50 / p99 of B against A: the touch path decides on every BBO, so B has many more steps; the per-step
  numbers should be of the same order.
- Net bps difference B - A against its SE (part 2) for each pair. Speed is never dropped on one A/B without gain
  (owner, 2026-12-12): the report says under which conditions it did or did not pay.
