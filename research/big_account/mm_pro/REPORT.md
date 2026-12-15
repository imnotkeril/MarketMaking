# BIG-04 - `mm_pro` parts against `mm` (interim, 2026-12-15; worker 1 handed over at the context limit)

**Status:** plug-in built and tested; dev grid of 4 parts done; hedge, combined set, hold-out NOT run yet. Paper / recorded data only.

## Setup
- Plug-in `mm_pro` (crates/bot_core/src/platform/strategies/mm_pro): the same `QuotingCore` as `mm`; every part has its own switch,
  all off = `mm`. Checked on real data: eth and btc d23a w15, fills.csv without client_id identical (6b0601b8.., 18389bb6..).
- `ab.sh` (replay binary `replay_big04` = commit 5da9acf, volume mm-big04): 8 golden windows x ETH/BTC x warmups 15/45 = 32 runs per
  config. Every run trades exactly [from, to) (`--warmup-mins` mutes the warmup), so the 2 replicates differ only in the history
  the signals saw. Instance = config/strategies/mm-<pair>.yaml, loss limits 0.99, open-order caps raised to 40 / 20 per venue for
  ALL configs (mm included). Configs fixed before the first run: `configs_dev.txt`.
- `agg.py`: net = equity - deposit (open position marked), gross = net + fees, markout 5 s notional-weighted. d = config - mm per
  window-pair (mean of the replicates), summed over the 16 window-pairs; SE over window-pairs; rep sd = pooled sd between replicates.
- Hold-out fixed before any run: `windows_holdout.txt` (2026-12-14 04-10Z, 10-16Z). Not read yet.

## Dev result (16 window-pairs, $ per window set = 96 h of ETH + BTC)

| config | net $ | net bps | gross bps | fees bps | markout 5s bps | notional $ | fills | refused | d net $ (SE) | better | d gross bps (SE) | rep sd $ |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| mm | -8103.7 | -12.16 | -1.48 | 10.68 | -1.29 | 6,665,349 | 173825 | 0 | - | - | - | - |
| ladder3 (3 levels, 4 bps) | -5963.4 | -11.13 | -1.46 | 9.67 | -1.24 | 5,358,098 | 141813 | 407909 | +2140 (420) | 16/16 | +0.03 (0.06) | 31.9 |
| keep (same price only) | -8025.4 | -12.22 | -1.47 | 10.76 | -1.29 | 6,565,464 | 171651 | 0 | +78 (43) | 9/16 | +0.00 (0.02) | 9.1 |
| imb (5 levels, 2 bps, tilt 0.5) | -8206.3 | -12.38 | -1.53 | 10.86 | -1.35 | 6,626,291 | 154288 | 6246 | -103 (140) | 8/16 | -0.09 (0.05) | 14.5 |
| tox (2 s flow > ETH 40k / BTC 100k USD, hold 3 s) | -4015.1 | -10.38 | -1.03 | 9.36 | -0.89 | 3,866,785 | 105494 | 0 | +4089 (912) | 16/16 | +0.27 (0.09) | 18.4 |

## Reading so far (to be checked by the next worker)
- Every config still loses 10-12 bps of notional; fees (9-11 bps, spot retail incl. Coinbase 25 / Kraken 40) dominate, as in S3.
- **tox** is the only part that improves the quotes themselves: gross +0.27 bps (SE 0.09), markout 5 s -0.89 vs -1.29, 16/16 windows.
  Part of its $ gain is simply trading 42 % less notional, and fees bps fall too (venue mix?): to be split per venue.
- **ladder3**: +2140 $ in 16/16 windows, but gross bps unchanged; the gain is lower fees bps and less notional with 408k gate
  refusals (ladder orders over the caps). Probably the venue-mix effect of S3, not edge. Per-venue check open.
- **keep**: +78 $ (SE 43), no change in gross bps: the queue place lost by re-sending at the same price is worth little here.
  Paper caveat: levels below the 20 recorded ones have queue 0 (optimistic), so keep and ladder are biased upward if anything.
- **imb**: no gain (-103, SE 140; gross -0.09). The size tilt leaves 6k refusals.
