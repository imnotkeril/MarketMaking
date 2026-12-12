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

# Correction (S3-F4, 2026-12-12): read [RECHECK.md](RECHECK.md) first

- Parity above was measured on the optimistic paper. That part stands, apart from its "Deterministic" line: the honest profile
  became deterministic only with S3-F1.
- The honest half of the wave-A section below is **void**: runs halted at -$300, replays were not repeatable and latency added up.
  On the corrected backtest, vs base (sd over warmups), ETH / BTC: e01 +0.28 (0.01) / +0.42 (0.03), e02 +2.32 (0.04) / +3.26 (0.07),
  e03 +0.74 (0.03) / +1.00 (0.10), all +2.68 (0.05) / +3.56 (0.06).
- "None is adopted, every variant is worse on Binance" is wrong. On Binance e02 is +0.18 / +0.24 and `all` +0.19 / +0.22 bps; the
  large totals come from fewer Coinbase / Kraken fills. Adoption is decided in S3-B04, whose grid contains the pull.

# S3-B03 wave A in the backtest (2026-12-12)

Run: `wave_a_sweep.sh run 8` (540 runs: 5 configs x 2 paper profiles x 9 windows x ETH/BTC x warmups 15/30/45),
tables `python wave_a_agg.py`. Configs: `base` (config.yaml), `e01` event-driven requote, `e02` lead-move pull 1 bps,
`e03` lead fair value h30, `all` = E01+E02+E03. Profiles: `optimistic` (S2 paper: first in queue, old fees; the live
A/B of S3-E01 ran on it) and `honest` (S4-H01 default: queue, latency, retail fees). Windows: the 5 of E02_E03.md plus
2026-12-06 08-14Z, 12-07 00-06Z, 12-07 08-14Z; `e01live` (11-27 07:40-13:40Z) only feeds the live-vs-backtest table.

## Verdict

* **Optimistic paper**: every knob improves ETH; `all` = +0.33 ETH (8/8 windows) / +0.29 BTC (6/8): ETH clears the
  0.3 bar, BTC misses it by 0.01; `e02` alone +0.24 / +0.28. Same picture as E02_E03.md, now on 8 windows.
* **Honest paper**: fills drop 12x (500-750 per 6 h) and the per-window deltas are noise of +-1..20 bps (one ETH
  window: e01 -21 bps). On Binance, where 85-90 % of the fills are, every variant is worse (-0.3..-1.2 bps). None is
  adopted. Fees (-9 Binance / -25 Coinbase / -41..-46 Kraken bps per fill) dwarf every wave-A effect.
* **Live vs backtest (E01)**: live delta ETH -0.00 / BTC +0.02, backtest ETH +0.15 / BTC -0.36 on the same window:
  signs disagree on BTC and the gap (0.38 bps) exceeds the 0.3 bar. A single 6 h window does not validate a 0.3 bps
  effect in either direction; live and backtest agree that E01 is ~0 (multi-window backtest +0.10 / -0.06).
  Rule kept: the backtest gates only on multi-window means (>= 8 windows x 3 warmups), never on one window.
* Wave A stays off (`event_driven`, `lead_fair_value`, `lead_pull` false). Wave C (S3-T01, S3-B04) is judged on the
  honest profile, with `base` as the best wave-A config.
### optimistic (S2 paper, what the live A/B ran on): total, mean over 8 windows of the warmup-mean

| config | symbol | fills | fills vs base | edge | adverse | markout 5s | net bps | net vs base | windows net > base |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| base | ETH | 9093 | 100 % | 2.150 | -3.639 | -1.488 | -1.715 | +0.000 | 0/8 |
| e01 | ETH | 8208 | 90 % | 2.115 | -3.568 | -1.451 | -1.612 | +0.103 | 6/8 |
| e02 | ETH | 8707 | 96 % | 2.195 | -3.523 | -1.327 | -1.479 | +0.236 | 7/8 |
| e03 | ETH | 8982 | 99 % | 2.262 | -3.705 | -1.443 | -1.622 | +0.094 | 7/8 |
| all | ETH | 8009 | 88 % | 2.214 | -3.474 | -1.259 | -1.390 | +0.325 | 8/8 |
| base | BTC | 10262 | 100 % | 2.417 | -3.699 | -1.281 | -1.437 | +0.000 | 0/8 |
| e01 | BTC | 9539 | 93 % | 2.319 | -3.627 | -1.308 | -1.496 | -0.058 | 5/8 |
| e02 | BTC | 9608 | 94 % | 2.558 | -3.619 | -1.059 | -1.158 | +0.279 | 7/8 |
| e03 | BTC | 9994 | 97 % | 2.525 | -3.690 | -1.164 | -1.301 | +0.136 | 6/8 |
| all | BTC | 9100 | 89 % | 2.497 | -3.570 | -1.073 | -1.144 | +0.293 | 6/8 |

### honest (S4-H01: real fees, queue, latency): total, mean over 8 windows of the warmup-mean

| config | symbol | fills | fills vs base | edge | adverse | markout 5s | net bps | net vs base | windows net > base |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| base | ETH | 754 | 100 % | 4.775 | -6.739 | -1.964 | -14.139 | +0.000 | 0/8 |
| e01 | ETH | 695 | 92 % | 5.022 | -7.279 | -2.256 | -17.179 | -3.040 | 4/8 |
| e02 | ETH | 775 | 103 % | 4.875 | -6.782 | -1.907 | -14.022 | +0.117 | 5/8 |
| e03 | ETH | 682 | 91 % | 4.889 | -7.075 | -2.186 | -15.699 | -1.560 | 4/8 |
| all | ETH | 701 | 93 % | 5.193 | -7.214 | -2.021 | -15.419 | -1.280 | 3/8 |
| base | BTC | 466 | 100 % | 4.540 | -6.037 | -1.496 | -14.875 | +0.000 | 0/8 |
| e01 | BTC | 457 | 98 % | 4.914 | -6.473 | -1.558 | -15.029 | -0.154 | 4/8 |
| e02 | BTC | 464 | 100 % | 4.877 | -6.290 | -1.412 | -13.927 | +0.949 | 5/8 |
| e03 | BTC | 439 | 94 % | 4.790 | -6.283 | -1.491 | -15.777 | -0.902 | 4/8 |
| all | BTC | 466 | 100 % | 5.174 | -6.563 | -1.389 | -14.515 | +0.360 | 4/8 |

### Net vs base per window (mean of warmups, bps)

| profile | config | symbol | d06 | d07a | d07b | d23a | d23b | d26a | d26b | d27 |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| opt | e01 | ETH | -0.08 | +0.10 | +0.07 | +0.13 | +0.30 | +0.27 | -0.20 | +0.24 |
| opt | e02 | ETH | +0.21 | -0.02 | +0.27 | +0.31 | +0.38 | +0.37 | +0.23 | +0.12 |
| opt | e03 | ETH | +0.13 | +0.10 | +0.06 | +0.07 | +0.27 | +0.03 | +0.13 | -0.04 |
| opt | all | ETH | +0.13 | +0.12 | +0.33 | +0.78 | +0.87 | +0.03 | +0.18 | +0.16 |
| opt | e01 | BTC | +0.09 | +0.04 | +0.04 | +0.05 | +0.06 | -0.21 | -0.22 | -0.31 |
| opt | e02 | BTC | +0.65 | +0.35 | +0.49 | +0.30 | +0.27 | -0.15 | +0.11 | +0.20 |
| opt | e03 | BTC | +0.36 | +0.23 | +0.17 | -0.07 | +0.35 | -0.25 | +0.16 | +0.14 |
| opt | all | BTC | +0.62 | +0.30 | +0.58 | +0.23 | +0.60 | -0.21 | -0.04 | +0.26 |
| hon | e01 | ETH | +0.07 | -0.77 | +0.41 | -2.44 | -21.36 | +0.01 | +0.12 | -0.37 |
| hon | e02 | ETH | +1.48 | -1.83 | +1.11 | +0.20 | -0.87 | +1.12 | -0.31 | +0.04 |
| hon | e03 | ETH | -0.97 | -0.60 | +0.25 | -0.36 | -12.24 | +0.72 | +0.62 | +0.10 |
| hon | all | ETH | -0.69 | -0.71 | +1.20 | -1.91 | -8.89 | +0.15 | -0.03 | +0.64 |
| hon | e01 | BTC | -1.66 | +2.05 | +0.51 | -0.46 | -1.13 | -0.62 | +0.03 | +0.06 |
| hon | e02 | BTC | -0.04 | +3.25 | -0.74 | +0.14 | +2.48 | -0.01 | +1.42 | +1.10 |
| hon | e03 | BTC | -0.49 | +1.12 | -1.88 | +0.26 | -5.99 | +0.08 | +0.04 | -0.36 |
| hon | all | BTC | +0.61 | +4.96 | -1.73 | +0.53 | -0.42 | +0.05 | -0.50 | -0.61 |

### Per venue (fills-weighted over all runs; fills = mean per run)

| profile | config | symbol | venue | fills/run | net bps | net vs base | adverse | markout 5s |
|---|---|---|---|---:|---:|---:|---:|---:|
| opt | base | ETH | binance | 8749 | -1.889 | +0.000 | -3.550 | -1.481 |
| opt | e01 | ETH | binance | 7876 | -1.805 | +0.084 | -3.406 | -1.425 |
| opt | e02 | ETH | binance | 8630 | -1.666 | +0.224 | -3.674 | -1.443 |
| opt | e03 | ETH | binance | 8740 | -1.780 | +0.109 | -3.589 | -1.471 |
| opt | all | ETH | binance | 7927 | -1.533 | +0.357 | -3.573 | -1.389 |
| opt | base | ETH | coinbase | 265 | -1.462 | +0.000 | -4.548 | -1.535 |
| opt | e01 | ETH | coinbase | 257 | -1.064 | +0.398 | -4.306 | -1.302 |
| opt | e02 | ETH | coinbase | 60 | -1.725 | -0.263 | -3.411 | 0.597 |
| opt | e03 | ETH | coinbase | 184 | -1.264 | +0.198 | -5.101 | -1.113 |
| opt | all | ETH | coinbase | 58 | -0.651 | +0.811 | -3.976 | 0.615 |
| opt | base | ETH | kraken | 79 | -4.384 | +0.000 | -6.430 | -2.903 |
| opt | e01 | ETH | kraken | 75 | -3.855 | +0.529 | -6.558 | -2.853 |
| opt | e02 | ETH | kraken | 18 | -4.379 | +0.005 | -4.674 | -0.698 |
| opt | e03 | ETH | kraken | 59 | -3.624 | +0.760 | -7.153 | -2.416 |
| opt | all | ETH | kraken | 24 | -4.140 | +0.244 | -4.978 | 0.566 |
| opt | base | BTC | binance | 9737 | -1.620 | +0.000 | -3.710 | -1.208 |
| opt | e01 | BTC | binance | 9034 | -1.632 | -0.012 | -3.569 | -1.247 |
| opt | e02 | BTC | binance | 9525 | -1.221 | +0.399 | -3.828 | -1.123 |
| opt | e03 | BTC | binance | 9622 | -1.409 | +0.210 | -3.794 | -1.216 |
| opt | all | BTC | binance | 8997 | -1.163 | +0.457 | -3.678 | -1.112 |
| opt | base | BTC | coinbase | 340 | -1.264 | +0.000 | -5.421 | -1.765 |
| opt | e01 | BTC | coinbase | 324 | -1.270 | -0.006 | -5.227 | -1.548 |
| opt | e02 | BTC | coinbase | 58 | -1.471 | -0.207 | -3.178 | 1.011 |
| opt | e03 | BTC | coinbase | 239 | -0.719 | +0.545 | -5.157 | -0.717 |
| opt | all | BTC | coinbase | 59 | -0.914 | +0.350 | -4.513 | 0.908 |
| opt | base | BTC | kraken | 185 | -2.740 | +0.000 | -5.232 | -2.556 |
| opt | e01 | BTC | kraken | 181 | -2.254 | +0.486 | -5.223 | -2.527 |
| opt | e02 | BTC | kraken | 26 | -4.081 | -1.341 | -3.970 | 1.199 |
| opt | e03 | BTC | kraken | 132 | -2.739 | +0.000 | -4.380 | -0.977 |
| opt | all | BTC | kraken | 44 | -3.103 | -0.364 | -5.285 | -0.720 |
| hon | base | ETH | binance | 652 | -9.011 | +0.000 | -5.493 | -1.267 |
| hon | e01 | ETH | binance | 596 | -10.154 | -1.143 | -5.785 | -1.283 |
| hon | e02 | ETH | binance | 684 | -9.493 | -0.482 | -5.585 | -1.295 |
| hon | e03 | ETH | binance | 586 | -9.510 | -0.499 | -5.537 | -1.286 |
| hon | all | ETH | binance | 616 | -10.209 | -1.198 | -5.840 | -1.239 |
| hon | base | ETH | coinbase | 76 | -25.272 | +0.000 | -11.583 | -4.244 |
| hon | e01 | ETH | coinbase | 73 | -26.769 | -1.497 | -12.358 | -4.783 |
| hon | e02 | ETH | coinbase | 69 | -25.680 | -0.408 | -12.564 | -4.499 |
| hon | e03 | ETH | coinbase | 73 | -25.604 | -0.332 | -12.288 | -4.723 |
| hon | all | ETH | coinbase | 64 | -26.632 | -1.359 | -13.032 | -4.988 |
| hon | base | ETH | kraken | 26 | -44.187 | +0.000 | -10.805 | -4.964 |
| hon | e01 | ETH | kraken | 26 | -47.866 | -3.679 | -10.023 | -4.535 |
| hon | e02 | ETH | kraken | 22 | -44.887 | -0.700 | -10.167 | -3.882 |
| hon | e03 | ETH | kraken | 23 | -47.657 | -3.470 | -10.804 | -5.006 |
| hon | all | ETH | kraken | 22 | -46.463 | -2.276 | -11.270 | -4.308 |
| hon | base | BTC | binance | 353 | -8.611 | +0.000 | -5.213 | -1.015 |
| hon | e01 | BTC | binance | 346 | -8.651 | -0.041 | -5.556 | -1.000 |
| hon | e02 | BTC | binance | 372 | -8.917 | -0.306 | -5.533 | -1.032 |
| hon | e03 | BTC | binance | 333 | -9.304 | -0.693 | -5.226 | -0.971 |
| hon | all | BTC | binance | 370 | -9.267 | -0.656 | -5.751 | -0.988 |
| hon | base | BTC | coinbase | 68 | -25.956 | +0.000 | -9.441 | -3.243 |
| hon | e01 | BTC | coinbase | 68 | -26.128 | -0.172 | -10.139 | -3.587 |
| hon | e02 | BTC | coinbase | 54 | -26.247 | -0.291 | -11.015 | -3.247 |
| hon | e03 | BTC | coinbase | 66 | -27.694 | -1.739 | -9.683 | -2.981 |
| hon | all | BTC | coinbase | 57 | -25.308 | +0.648 | -10.922 | -3.307 |
| hon | base | BTC | kraken | 44 | -41.155 | +0.000 | -8.149 | -2.410 |
| hon | e01 | BTC | kraken | 43 | -42.077 | -0.923 | -8.393 | -2.609 |
| hon | e02 | BTC | kraken | 38 | -42.063 | -0.909 | -9.282 | -2.392 |
| hon | e03 | BTC | kraken | 40 | -41.483 | -0.328 | -9.117 | -2.625 |
| hon | all | BTC | kraken | 39 | -41.093 | +0.061 | -8.808 | -2.256 |

### Live vs backtest: E01 on the live A/B window (e01live, 2026-11-27 07:40-13:40Z)

| symbol | metric | live E | live C (A/A) | live delta | backtest opt e01 | backtest opt base | backtest delta | live - backtest delta |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| ETH | net | -0.946 | -0.944 | -0.002 | -0.760 | -0.913 | +0.152 | -0.154 |
| ETH | mk5 | -1.128 | -1.159 | +0.031 | -1.162 | -1.170 | +0.008 | +0.023 |
| ETH | fills | 3690 | 3595 | +95 | 3760 | 4017 | -257 | +352 |
| BTC | net | -0.910 | -0.927 | +0.017 | -1.009 | -0.647 | -0.362 | +0.379 |
| BTC | mk5 | -1.310 | -1.131 | -0.179 | -1.277 | -1.180 | -0.097 | -0.082 |
| BTC | fills | 2251 | 2327 | -76 | 2254 | 2493 | -239 | +163 |

runs per config: {'hon_all': 54, 'hon_base': 54, 'hon_e01': 54, 'hon_e02': 54, 'hon_e03': 54, 'opt_all': 54, 'opt_base': 54, 'opt_e01': 54, 'opt_e02': 54, 'opt_e03': 54}

