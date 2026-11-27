# S3-B01 backtest engine: parity report

Run: `research/s3_backtest/run.sh <eth|btc> <from> <to> [--warmup-mins N] [--regime recorded|computed] [--out DIR]`
(`cargo run --release --bin backtest` in `rust:1-bookworm` on the compose network, read-only DB session).
Variant knobs go through `BT_ENV`, e.g. `BT_ENV="MM_EVENT_DRIVEN=true" research/s3_backtest/run.sh eth ...`.
Outputs per run (git-ignored): `out/<dir>/fills.csv`, `markouts.csv`, `attribution.csv`, `summary.txt`.

## What runs

The live `QuotingEngine` (built by the same `supervisor::build_quoting_engine`), the `Router` with its
`RiskManager` (pre-trade checks, order caps, price collar), the paper venues and the fill forwarder with the
FIFO P&L tracker, on a current-thread Tokio runtime with paused time. Every timer (500 ms cycle, paper
latencies, 250 ms mid samples) fires in simulated time; the engine, risk manager and paper venues read a
`TokioClock` (`crates/bot_core/src/clock.rs`). Live keeps the wall clock (`SystemClock` default, unchanged).

* Books are emitted at `md_book.ts` (local receive time of the last update, the stamp the live staleness check
  uses), trades at `md_trades.recv_ts` with the exchange `ts` as the trade time. Coinbase re-sends hours-old trades
  on reconnect (up to 2 h 46 m late on 2026-11-26); they are replayed at arrival, as live saw them.
* Markouts: same `MidHistory` / `due_markouts` rule as the live job (+1/5/30/60 s, 2 s max sample gap, 180 s lookback).
* Attribution: same formulas as `scripts/ab_attribution.sh`, plus per-venue rows.
* Data gap = no row of any venue for `--gap-secs` (5). Trading is paused 1 s after the last row (engine cancels every
  venue) and resumes when data returns, so nothing rests across a gap. 2026-11-26T20:00 to 27T08:00 ETH: one gap
  23:28:41 to 06:23:04 (host down), 0 fills inside.
* Regime: by default the regime the live instance published (`signals.regime`, 1 Hz) mapped to the config
  multipliers. It depends only on market data, so it holds for every quoting variant. `--regime computed` runs the
  live signal + regime task on the replayed books instead, but the books are recorded at 4 Hz (250 ms samples):
  realized vol per sample is inflated and the bot sits in CHAOTIC 18 % of the time vs 4 % live (ETH 10-16Z), which
  costs ~17 % of the fills.
* Deterministic: paper matching now uses price-time priority (best price, then oldest of our orders) and cancels
  oldest first instead of the hash-map order, and the fill forwarders are spawned in a fixed venue order. Two runs
  give identical fills. Before this fix, two runs on the same data differed by 0.5 bps net.
* Speed: a 6 h replay takes 8 s (ETH, 0.27 M books + 0.50 M trades) to 10 s (BTC, 0.26 M + 1.24 M), plus the cargo build.

## Parity: 2026-11-26 10:00-16:00Z, control config

Live control numbers come from `docs/STATE.md` (same query as `ab_attribution.sh`). The tolerance is +-15 % fills and +-0.3 bps net.

| | fills | net bps | edge bps | markout 5 s bps | regime C/R/T ticks |
|---|---:|---:|---:|---:|---|
| ETH live control | 4,738 | -1.587 | 1.951 | -1.342 | 912 / 7390 / 13298 |
| ETH backtest (warmup 30) | 4,939 (+4.2 %) | -1.313 (+0.27) | 2.100 | -1.432 | 912 / 7390 / 13298 |
| ETH backtest, mean of 5 warmups | 4,905 (+3.5 %) | -1.325 (+0.26) | | | |
| BTC live control | 2,579 | -1.077 | 2.058 | -1.010 | 373 / 3346 / 17881 |
| BTC backtest (warmup 30) | 2,813 (+9.1 %) | **-1.488 (-0.41)** | 2.281 | -1.249 | 373 / 3346 / 17881 |
| BTC backtest, mean of 5 warmups | 2,738 (+6.2 %) | -1.252 (-0.18) | | | |

Path noise (same data, warmup 15 / 30 / 45 / 60 / 90 min; the inventory at 10:00 differs):

| | fills | net bps |
|---|---|---|
| ETH | 4792 / 4939 / 5229 / 4642 / 4921 | -1.327 / -1.313 / -1.287 / -1.414 / -1.282 |
| BTC | 2715 / 2813 / 2736 / 2675 / 2749 | -1.302 / -1.488 / -1.172 / -1.076 / -1.222 |

Verdict: fill counts are within tolerance on both symbols in every run. Net is within +-0.3 bps on ETH in every
run, and on BTC for the ensemble mean (-0.18) and 4 of 5 runs. The default single BTC run is 0.41 bps off.
One 6 h run carries about +-0.2 bps of path noise on net: a small change in the opening inventory moves every later
fill. Live shows the same size of noise: on this window every ETH variant beat its control and every BTC variant
lost to it, by 0.2 to 0.5 bps, and `docs/STATE.md` put that gap down to instance-level noise. So compare variants
on the same warmups (or the mean of several), never one run against live.

Known systematic gaps (both from the recording, not the engine):
* Books are 4 Hz samples. The live engine requotes on the full-rate book, the replay on a book up to 250 ms
  older. Effect: edge is higher (+0.15 to +0.22 bps) and the 5 s markout is lower (-0.09 to -0.24 bps), because
  quotes lag a little more. ETH lands net +0.26 (better than live), BTC -0.18 (worse than live).
* The replay starts flat at `from - warmup`. Live carried inventory from earlier days.
* Not replayed: the risk publisher's daily-loss kill, the reconciler, the clock-drift monitor, persistence.
  The router's own book staleness and alert throttling still read the wall clock (router.rs is not on the
  clock). In a replay its books always look fresh. The engine pauses stale venues on the simulated clock first.
