# BIG-04 - `mm_pro` parts against `mm` (final, 2026-12-15)

**Window defect in the numbers below (warm-up counted twice): see the note of 2026-12-23 at the end.**

**Result in one line:** the toxic-flow pull is a real improvement (+0.3-0.4 bps gross, hold-out confirmed), but every
configuration still loses about 10 bps of notional, and the quotes are negative **before** fees (gross -0.9 bps for the
best set). No fee tier with a non-negative maker fee makes this book of quotes net positive. Paper / recorded data only.

## Setup
- Plug-in `mm_pro` (crates/bot_core/src/platform/strategies/mm_pro): the same `QuotingCore` as `mm`; every part has its own
  switch, all off = `mm` (checked on real data: eth and btc d23a w15, fills.csv without client_id identical).
- `ab.sh`: replay over recorded md data, 8 golden dev windows x ETH/BTC x warmups 15/45 = 32 runs per config; each run trades
  exactly [from, to), the 2 replicates differ only in the history the signals saw. Instance = config/strategies/mm-<pair>.yaml,
  loss limits 0.99, open-order caps raised to 40 / 20 per venue for ALL configs (mm included), so $ figures are larger than
  the live `bot` with 12 / 6; compare in bps. Configs fixed before their runs: `configs_dev.txt`, `configs_ladderf.txt` (after
  the ladder fix), `configs_combo.txt`, `configs_hedge.txt`, `configs_holdout.txt`.
- Binaries: `replay_big04` (5da9acf) for mm, ladder3, keep, imb, tox; `replay_big04f` (ee98c00, ladder fix) for ladder3f,
  toxkeep, the hedge and the hold-out windows. The fix only touches the ladder path (all-off, tox and keep code unchanged).
- `agg.py`: net = equity - deposit, gross = net + fees, markout 5 s notional-weighted; d = config - base per window-pair (mean
  of replicates), summed over window-pairs, SE over window-pairs. `venue.py` / `venue_mk.py`: per-venue notional, fees, markout.

## Dev grid (16 window-pairs, 96 h of ETH + BTC)

| config | net $ | net bps | gross bps | fees bps | markout 5s bps | notional $ | refused | d net $ (SE) | better | d gross bps (SE) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| mm | -8103.7 | -12.16 | -1.48 | 10.68 | -1.29 | 6,665,349 | 0 | - | - | - |
| ladder3 (old, gate refusals) | -5963.4 | -11.13 | -1.46 | 9.67 | -1.24 | 5,358,098 | 407909 | +2140 (420) | 16/16 | +0.03 (0.06) |
| **ladder3f** (fixed) | -8370.3 | -12.25 | -1.46 | 10.79 | -1.25 | 6,835,098 | 84852 | **-267 (93)** | 1/16 | +0.05 (0.03) |
| keep (same price only) | -8025.4 | -12.22 | -1.47 | 10.76 | -1.29 | 6,565,464 | 0 | +78 (43) | 9/16 | +0.00 (0.02) |
| imb (5 levels, 2 bps, tilt 0.5) | -8206.3 | -12.38 | -1.53 | 10.86 | -1.35 | 6,626,291 | 6246 | -103 (140) | 8/16 | -0.09 (0.05) |
| **tox** (2 s flow > ETH 40k / BTC 100k, hold 3 s) | -4015.1 | -10.38 | -1.03 | 9.36 | -0.89 | 3,866,785 | 0 | **+4089 (912)** | 16/16 | +0.27 (0.09) |
| **toxkeep** (tox + keep) | -3993.8 | -10.38 | -1.03 | 9.35 | -0.92 | 3,847,665 | 0 | **+4110 (908)** | 16/16 | +0.27 (0.10) |

### Ladder: the old +2140 $ was an artefact
- Old ladder3 refusals over 32 runs: max_position 514k, order_window 302k. The ladder levels were sent right after each engine
  quote, ate the 135-orders-per-10 s window and the position cap, so later engine quotes of the same batch were refused: the
  bot simply traded 20 % less, mostly on the expensive venues (Kraken notional -56 %, Coinbase -35 %, Binance -16 %).
  Fee saving 1938 $ of the 2140 $; on Binance its markout was worse (-1.27 vs -1.20 bps).
- Fix (ee98c00): ladder levels are sent after every engine quote of the batch, and only if they fit the position cap (all own
  resting orders of the side counted, this batch's too) and the order rate (window share left for the engine's quotes, 80 % of
  the per-second limit). Counter `ladder_skipped`; test `should_send_only_the_ladder_levels_that_fit_the_position_cap`.
- With the fix: order_window refusals 302k -> 579, max_position 514k -> 169k (left: the runtime gate still counts orders whose
  cancel is in flight, which the plug-in no longer counts). Notional back to mm's level, **d net -267 $ (SE 93), 1/16 better**:
  deeper levels add fills at a slightly better markout (+0.05 bps gross, n.s.), which does not pay their fees. Ladder fails.

### Per venue (dev, markout 5 s, bps on notional)
| config | Binance (7.5 bps fee) | Coinbase (25) | Kraken (40) |
|---|---|---|---|
| mm | -1.20 on 5.73 M | -1.21 on 0.62 M | -3.14 on 0.32 M |
| tox | -1.01 on 3.54 M | +0.73 on 0.23 M | -0.43 on 0.09 M |
| toxkeep | -1.05 on 3.52 M | +0.69 on 0.23 M | -0.24 on 0.09 M |

tox improves the markout on every venue, so its gain is not only venue mix; but much of its $ gain is the 42 % lower notional
(each avoided $ saves ~10.7 bps of fees and ~1.3 bps of adverse selection).

## Perps hedge (off-line, `hedge_sim.py`, dev hedge windows e13a/e13b, spot md + binance_usdm pf_book)
`replay --source md` has no perp rows, so the hedge was replayed on the spot fills of finished runs (taker 5 bps, 80 ms latency,
500 ms cycle; maker = upper bound with no adverse selection). $ per window set (12 h ETH + BTC); sd / max DD = mean per run.

| spot run | hedge | hedge pnl $ | hedge fees $ | sd 1 min equity | max DD $ |
|---|---|---:|---:|---:|---:|
| mm (spot -767) | taker 500 | -84 | 156 | 1.42 -> 1.46 | 192.5 -> 213.5 |
| | taker 1000 | -8 | 66 | 1.42 -> 1.44 | 192.5 -> 194.4 |
| | taker 2500 | +4 | 6 | 1.42 -> 1.42 | 192.5 -> 191.4 |
| | maker 1000 (bound) | +39 | 27 | 1.42 -> 1.44 | 192.5 -> 182.8 |
| toxkeep (spot -388) | taker 500 | -46 | 81 | 0.51 -> 0.59 | 97.4 -> 108.8 |
| | taker 1000 | -16 | 11 | 0.51 -> 0.55 | 97.4 -> 101.4 |
| | taker 2500 | 0 | 0 | 0.51 -> 0.51 | 97.4 -> 97.4 |

The hedge does not lower the risk: mm's own inventory skew keeps the spot net position small, and the drawdown comes from fees
and adverse selection, not from inventory. It only adds fees. **Hedge fails** (not in the chosen set). Same rule on the
hold-out toxkeep runs (taker 1000): hedge -16 $, sd 0.68 -> 0.73, max DD 160.9 -> 164.9.

**A mixed md + pf replay source (described, not built):** `replay --source mixed` would open `MdSource` for the three spot
venues and `PfSource` for the `binance_usdm` perp (`Stream::Book` only), merge both into one input stream ordered by
`ts_local` (k-way merge of the two chunked iterators), build the catalog from `venue_catalog` (spot) plus `load_instruments`
(perp), relax `check_streams` for the perp instrument, and apply the pf clock offsets to the perp only. The change is confined
to `bin/replay.rs` plus a small merge adapter in `runtime/` (owned by others now); `mm_pro` with `hedge_enabled` then runs as is.

## Hold-out (read once: 2026-12-14 04-16Z, 2 windows x 2 pairs x 2 warmups, base mm-h14)

| config | net $ | net bps | gross bps | fees bps | markout 5s | notional $ | d net $ (SE) | better | d gross bps (SE) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| mm | -1025.7 | -11.89 | -1.29 | 10.60 | -1.13 | 862,511 | - | - | - |
| toxkeep | -644.6 | -10.38 | -0.91 | 9.46 | -1.00 | 621,144 | **+381 (65)** | 4/4 | +0.37 (0.24) |
| toxkeep, ETH | -373.9 | -10.45 | -1.23 | 9.22 | -1.16 | 357,742 | +187 (54) | 2/2 | +0.16 (0.27) |
| toxkeep, BTC | -270.7 | -10.28 | -0.48 | 9.79 | -0.79 | 263,402 | +194 (59) | 2/2 | +0.58 (0.44) |

The dev hedge windows e13 (public schema) agree: toxkeep +380 $ (SE 39), 4/4, gross +0.73 bps.

## Verdict per part
| part | verdict | why |
|---|---|---|
| tox (toxic-flow pull) | **pass** | +4089 $ dev, +381 $ hold-out, 16/16 + 4/4, gross +0.27..0.37 bps, markout better on every venue |
| keep (queue keep) | neutral, kept | +78 $ (SE 43), gross 0.00; +21 $ on top of tox; harmless. Paper caveat: levels below the 20 recorded ones have queue 0 |
| ladder | **fail** | old gain = refusals starving the engine's quotes; fixed: -267 $ (SE 93) |
| imb (imbalance skew) | fail | -103 $ (SE 140), gross -0.09 |
| hedge (perps) | fail | no drop of sd or DD, only fees (off-line sim) |

Chosen set: tox + keep, `mm-pro-eth.yaml` in this folder (research instance: not in config/strategies, no host loads it; its
caps are mm-eth's 12 / 6, the runs used 40 / 20).

## Honest net result
- Best set: **-10.4 bps of notional** net on dev and hold-out (mm -11.9 .. -12.2): about half of mm's $ loss, still a loss.
- Fees are 9.4 bps, but gross before fees is **-0.91 bps** (hold-out) / -1.03 (dev): the quotes lose to adverse selection even
  at zero fee. Net positive would need a maker **rebate** above ~1 bps on the traded mix (exchange MM-programme level), not
  merely a lower fee tier. For BIG-05: account size alone cannot fix it; only a rebate tier, or a better toxic-flow model
  (tox is the one lever that moved gross), can.

## Note 2026-12-23: warm-up counted twice (BT-01)

`ab.sh` moved `--from` back by the warm-up although `replay` subtracts `--warmup-mins` itself (`Window::start()`), so every
run above began trading one warm-up before its window: 15 min (w15, +4 % of 6 h) or 45 min (w45, +12.5 %). "Each run trades
exactly [from, to)" and "the replicates differ only in the history" were not true. The script is fixed.

One cell rerun before and after the fix, `toxkeep`, BTC, d06 (12-06 08:00-14:00Z), w45, the largest warm-up. The original
outputs and binaries of BIG-04 are gone, so both runs used `replay_big03` (2ba6813, has the ladder fix); $/h = run $ / 6 h.

| run | first fill | fills | notional $ | net bps | gross bps | net $/h | gross $/h |
|---|---|---:|---:|---:|---:|---:|---:|
| before | 07:15:07Z | 13,670 | 531,848 | -10.24 | -0.60 | -90.8 | -5.3 |
| after | 08:00:09Z | 11,423 | 464,122 | -10.26 | -0.88 | -79.4 | -6.8 |

- Net bps unchanged (-0.02); gross bps 0.29 lower; net $ loss 13 % smaller, fills 16 % fewer. No sign changes.
- Verdicts: not expected to change. The $ totals and $ deltas above are too large (all configs had the same extra minutes);
  "loses before fees" holds in this cell and more clearly so.
- Not measured: the other cells, and the `mm` run of this cell, so the change of the delta `toxkeep - mm` (+0.27 bps gross
  on dev) is not known; only one config was rerun.
