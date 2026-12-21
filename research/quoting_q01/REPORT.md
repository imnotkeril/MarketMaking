# MM-Q01 - quoting changes for `mm_pro` pre-fee edge (2026-12-21)

**Verdict: negative.** No candidate lifts the pre-fee (gross) edge of `mm_pro` toxkeep on Binance spot by anything near the +1.2 bps
needed. Best delta over 16 dev window-pairs: **+0.10 bps (SE 0.12)** (`as4`), i.e. zero within noise. The four candidates are in the
code behind default-off flags and stay there as measured dead ends. Hold-out was **not read** (nothing to confirm). Paper / recorded data only.

## What was built (branch claude/mm-q01-quoting-20d571, `crates/bot_core/.../mm_pro/q01.rs`, hooks in `mod.rs`, params in `pro.rs`)
| flag | idea |
|---|---|
| `as_skew` (`as_window_ms`, `as_flow_usd`, `as_flow_bps`, `as_micro_weight`) | both quotes shifted by signed print flow of all venues (capped) and by the touch-microprice offset |
| `vol_widen` (`vw_window_ms`, `vw_range_bps`, `vw_widen_bps`, `vw_cap`) | both quotes pushed away from the mid when the venue mid's range in the window exceeds a threshold |
| `inv_asym` (`ia_bps`) | only the inventory-adding side is quoted further away, in proportion to position / cap |
| `flip_cancel` (`fc_levels`, `fc_threshold`, `fc_hold_ms`) | a venue side is cancelled and held out while the top-N book imbalance leans against it |

All off = byte-identical to before (test `should_send_what_mm_pro_sends_with_the_q01_parts_off`, set-but-off params). Unit tests in
`q01.rs` (pure functions) and `tests.rs` (5 end-to-end: skew, widen, asymmetry, flip pull + return, off = off).

## Method
- Same cells as BIG-05 Binance: `mm_pro` toxkeep (tox 2 s / ETH 40k BTC 100k / hold 3 s + keep_queue), $10k deposit (quote 5 %), retail_bnb fee, own
  impact `full` (BIG-03 coefficients), 8 golden dev windows x ETH, BTC = **16 runs per config**, warmup 15 min. Harness `run.sh`, table `agg.py`.
- Base re-run with the new binary equals the BIG-05 cell exactly on d23a ETH (fills 5223, notional, fees, equity identical) - so the base is the
  BIG-05 number and the all-off path is unchanged.
- Gross bps per run = 1e4 (equity - deposit + fees) / notional. d = gross bps(config) - gross bps(base) of the same pair and window;
  mean over runs, SE = sd / sqrt(n). Configs were fixed before their replays (`configs_dev.txt`; `configs_dev2.txt` frozen after round 1).

## Round 1 + as5 (dev, $10k, Binance)
| config | params | runs | notional vs base | pooled gross bps | d gross bps (SE) | better | d markout 5 s |
|---|---|---:|---:|---:|---:|---:|---:|
| base | toxkeep | 16 | 1.00 | -1.25 | - | - | - |
| as1 | flow 1 bps (2 s) | 16 | 1.00 | -1.25 | +0.061 (0.100) | 8/16 | +0.01 |
| as2 | flow 2 bps | 16 | 1.03 | -1.27 | +0.016 (0.125) | 6/16 | -0.01 |
| as3 | microprice x1 | 16 | 0.99 | -1.24 | -0.017 (0.076) | 8/16 | +0.05 |
| as4 | flow 1 + micro x1 | 16 | 0.99 | -1.26 | **+0.096 (0.115)** | 6/16 | +0.03 |
| as5 | flow 4 bps (round 2, finished) | 16 | 1.16 | -1.29 | +0.037 (0.137) | 6/16 | -0.03 |
| vw1 | range 3 bps, +1/unit, cap 3 | 16 | 0.80 | -1.32 | -0.005 (0.086) | 6/16 | +0.05 |
| vw2 | range 3, +2/unit | 16 | 0.69 | -1.35 | +0.038 (0.096) | 9/16 | -0.03 |
| vw3 | range 6, +2/unit | 16 | 0.93 | -1.29 | +0.005 (0.065) | 7/16 | -0.01 |
| ia1 | 2 bps at full position | 16 | 0.98 | -1.31 | -0.058 (0.082) | 8/16 | -0.02 |
| ia2 | 6 bps | 16 | 0.95 | -1.30 | -0.024 (0.071) | 7/16 | +0.04 |
| fc1 | 3 levels, 0.6, 1 s | 12 | 0.01 | -34.1 | -27.6 (17.1) | 3/12 | +1.03 |
| fc2 | 5 levels, 0.8, 0.5 s | 14 | 0.02 | -4.0 | -3.4 (5.3) | 8/14 | +0.04 |
| fc3 | 1 level, 0.9, 0.5 s | 15 | 0.03 | -3.0 | -8.4 (6.9) | 8/15 | +0.38 |

fc rows have fewer than 16 runs: some runs ended with no fills (notional 0) and are dropped by `agg.py`, and the Docker Desktop outage of the
evening killed part of the later queue. They are far from base either way.

## Reading
- **Signal skew, vol widening, inventory asymmetry**: every delta is within +-0.1 bps and within 1 SE (z <= 0.8); 6-9 of 16 runs better, a coin
  flip. Strength up (as2, as5, vw2, ia2) does not help: more skew changes volume (as5 +16 %, vw2 -31 %) but gross per notional stays -1.25..-1.35.
  The markout 5 s does not move either. The toxic-flow pull already in the base removes the part of this signal that is cheap to harvest
  (BIG-04: tox +0.27 bps).
- **flip_cancel** at any threshold that triggers starves the strategy (1-3 % of base notional): top-of-book imbalance is beyond 0.6-0.9 for much of
  the time on Binance ETH/BTC, and each pull is reported to the engine as a reject, whose exponential backoff keeps the side out longer than the
  hold. Gross on that tiny volume is noise (SE 5-17 bps). Not a viable quote policy as built; a stricter edge-triggered version (fc4-fc6) was
  frozen but not run.
- Required +1.2 bps is 10x the best point estimate and 10x its SE: no candidate comes close, so the BIG-05 stop line stands. The remaining
  routes are as listed in BIG-05 (Binance spot LP rebate > ~1.5 bps; recorded books of a venue with a published rebate).

## Not run (frozen, `configs_dev2.txt`)
as6 (microprice x3; 6 of 16 runs finished: -0.11 (0.16)), ia3 (15 bps), vw4 (range 2, +3/unit), fc4, fc5, fc6 (thresholds 0.95-0.995). Not run on the
orchestrator's decision (round 1 already answers the question; auto mode also blocked the replay launch after the Docker outage). Hold-out
(h14a/h14b, `SCHEMA=public WINDOWS=research/big_account/mm_pro/windows_holdout.txt SET=holdout`) not read: no candidate to confirm.

## Reproduce
`research/quoting_q01/run.sh build; run.sh run $PWD/research/quoting_q01/configs_dev.txt 4; python research/quoting_q01/agg.py dev 10000`
(needs the main stack's read-only database). Outputs in git-ignored `research/quoting_q01/out/` of this worktree (about 230 run dirs,
~0.5 GB); nothing outside it.
