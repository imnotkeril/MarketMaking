# LAT-09a: local hot-path tuning (no key, no server)

Date 2026-12-22. Paper only. Harness: `cargo bench -p bot_core --bench hot_path` (LAT-03), 5 runs per variant, each run
100,000 single calls per case. Cell = median over runs of p50 / median of p99 / best run's p99, microseconds.
Build: `f332-rust:1.96 --offline`, pool volume `mm-build-1`; scripts `bench.sh`, `agg.py`; raw `base.txt`, `lto.txt`, table `table.txt`.
**Machine was not quiet** (about 18 containers running, base p50 was ~1.5x the LAT-03 table), so p99 is mostly noise.

| change | verdict | evidence |
|---|---|---|
| release `lto="fat"`, `codegen-units=1` | **p50 wins 8-15 %** (`total` 92.8 -> 84.7 us, `parse/spot_trade` 1.24 -> 0.72, `book/publish_200` 1.28 -> 0.77, `quote/event_requote` 2.95 -> 2.38). **p99 not proven**: median p99 better in 10 of 15 cases, best-run p99 worse in 9 of 15; `total` p99 282 -> 321 median, 154 -> 243 best. Kept only as opt-in `[profile.fast]` (not default; build 15 min vs 7). Rerun on a quiet machine before making it the default. |
| `panic = "abort"` | **rejected, unsafe**. The runtime isolates a panicking strategy with `catch_unwind` (`platform/runtime/core.rs:481`, `host.rs:1012`, `restore.rs:126`) and `strategy_host.rs:894` reads `JoinError::is_panic`. Abort would kill the whole host on one strategy bug. |
| integer price/qty ticks on the quote path | **not done, bounded by measurement**. `quote/*` + `risk/check_place` are 2-8 us of ~90 us `total` (under 5 %), so even a 2x gain is below the p99 noise; parse + book apply are 80+ %. A tick type touches `shared_core` Decimal types, parity hashes and every strategy: not a surgical change. Next candidate if a quiet-machine run shows quote p99 matters. |
| single-thread hot path | **not done**. `book/clone_200` (the broadcast copy a subscriber pays) is 0.2 us p50 / 0.35 p99; nothing to remove at this level. The segment that holds ms is `send` (LAT-09, journal), see `research/latency/lat09/REPORT.md`. |

Table (p50 / median p99 / best p99, us; base = default release, lto = fat + cgu 1):

```
case                             base p50/p99 (n)         lto p50/p99 (n)         
control/clock                        0.02/   0.03/   0.03 (5)     0.02/   0.03/   0.03 (5)
parse/spot_trade                     1.24/   2.23/   1.78 (5)     0.72/   1.98/   1.55 (5)
parse/spot_depth_20                  8.53/  38.16/  15.42 (5)     7.66/  36.65/  29.64 (5)
parse/spot_depth_100                37.84/ 160.36/  82.31 (5)    33.52/ 137.00/  90.53 (5)
parse/platform_depth_20              4.81/  22.43/   6.40 (5)     4.34/  28.68/   6.27 (5)
parse/platform_depth_100            20.90/  82.23/  42.81 (5)    17.95/  81.28/  52.38 (5)
book/apply_20                        5.37/  22.54/   7.01 (5)     4.46/  20.62/   7.54 (5)
book/apply_100                      29.27/ 108.17/  94.83 (5)    25.29/  97.34/  69.65 (5)
book/publish_200                     1.28/   1.91/   1.53 (5)     0.77/   1.73/   1.68 (5)
book/clone_200                       0.21/   0.35/   0.30 (5)     0.19/   0.36/   0.32 (5)
quote/event_hold                     1.91/   3.45/   2.50 (5)     1.74/   3.90/   2.60 (5)
quote/event_requote                  2.95/   9.65/   4.25 (5)     2.38/   4.71/   3.77 (5)
quote/cycle_requote_3_venues         8.20/  41.06/  23.89 (5)     6.80/  32.87/  28.72 (5)
risk/check_place                     0.47/   0.89/   0.83 (5)     0.56/   0.86/   0.76 (5)
total/depth_100_to_2_orders         92.84/ 281.94/ 154.17 (5)    84.68/ 321.48/ 242.58 (5)
```
