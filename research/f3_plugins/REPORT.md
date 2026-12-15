# F3-21: grid, cvd_div and pairs over the recorded days

## Rules, fixed before the first run

- Instances: `config/strategies/{grid-sol,cvd-btc,pairs-eth-btc}.yaml` as committed. One parameter set each. No tuning, no profit gate.
- Data: `pf_*`, Binance USD-M. One run per segment of `segments.txt`, each with a fresh 10,000 USD. A position open at the end of a
  segment is marked, not closed.
- `pairs` gets 480 min of warmup with muted orders inside the segment; segments without 1 h left after it are skipped for it.
  `grid` and `cvd_div` start cold, as on the live host.
- Fee tier: the committed tier is `retail`, so "chosen" and "retail" are the same number. The same fills at vip3 are given for scale
  only (needs 50M USD of volume in 30 days).
- Buy-and-hold next to the grid: 3,300 USD of SOL (the inventory cap of the grid) bought at the first ask of every segment and sold at
  the last bid, retail taker fee both ways, without funding.
- Uncertainty: standard error of the total from hourly P&L (sd x sqrt(hours)). The smallest true result the sample could show with 80 %
  power at 5 % is 2.8 standard errors.
- Markouts: 5, 30 and 300 s after every fill against the recorded book mid, positive = the price went our way, weighted by notional.

## Run

`bash research/f3_plugins/run.sh && python research/f3_plugins/check.py`, 2026-12-15 00:06Z. `replay` built from 314c7c2 (image
`f332-rust:1.96`, `cargo --offline`, volume mm-t2). 15 runs, each done twice: summary, fills, equity curve and markouts are byte-equal,
digests in `results.json`. Outputs in `out/` (git-ignored); `pf_book` keeps 30 days, so the runs can be repeated until about 2027-01-06.
`check.py` passes: split = equity change in every run (also rebuilt from the fills and the last mark), 5 sampled fills per plugin each have
a print at or through their price (passive) or a book level at their price (aggressive), no book gap over 16 s inside a segment.

## Data and holes

Binance USD-M (SOLUSDT, BTCUSDT, ETHUSDT), `pf_book` 1 s snapshots of 20 levels and every print, 2026-12-07 01:49Z to 2026-12-15 00:00Z.
Used: 65.7 h in 6 segments (`segments.txt`); `pairs` 30.7 h in 3 of them after its 8 h warmup.

| segment | from | to | hours |
|---|---|---|---|
| A | 12-07 01:49 | 12-07 15:22 | 13.6 |
| B | 12-08 03:19 | 12-08 07:53 | 4.6 |
| C | 12-11 22:43 | 12-12 00:45 | 2.0 |
| D | 12-12 07:59 | 12-12 12:19 | 4.3 |
| E | 12-12 21:37 | 12-13 17:51 | 20.2 |
| F | 12-14 03:03 | 12-15 00:00 | 21.0 |

Excluded (no rows, host or Docker down): 12-07 15:22-23:18 (and the 24 min after it, too short), 12-07 23:42-12-08 03:18,
12-08 07:53-12-11 22:42, 12-12 00:45-07:58, 12-12 12:19-21:36, 12-13 17:51-12-14 03:02. Gaps of 5-16 s inside segments are reconnects
(`pf_gaps`); the host marks the instrument stale and the plugins wait (8 / 5 / 0 such holes in the runs).

VPN incident of 2026-12-14 08:56-13:02Z: `pf_*` is not affected. Receive time minus venue time of the books, p1 / p50 / p99 in ms
(negative = host clock behind): before -183 / -89 / -71, during -133 / -74 / -57, after -115 / -68 / -40, same row count per hour,
worst single row 0.13 s. The socket of `platform` was opened at 08:27Z, before the VPN. The measured clock offset was noisier in that
window (-478 to +290 ms in hour 11 against a drift of a few ms per minute), so the runtime clock of those rows is off by up to 0.5 s.
No row came out of order (`replay` refuses such a run).

## Results (chosen tier = retail, deposit 10,000 USD per segment)

| | grid-sol | cvd-btc | pairs-eth-btc |
|---|---|---|---|
| parameter sets tried | 1 | 1 | 1 |
| hours traded | 65.7 | 65.7 | 30.7 |
| orders / fills (maker) | 959 / 550 (547) | 269 / 132 (18) | 24 / 28 (0) |
| refused | 0 | 3 collar, 5 order rate | 4 warmup |
| notional USD | 163,208 | 85,726 | 23,552 |
| P&L USD | **+41.89** | **-22.73** | **-4.30** |
| = spread | +60.92 | +3.58 | -0.06 |
| + inventory | +14.67 | +15.54 | +7.53 |
| - fees | 33.55 | 41.85 | 11.78 |
| + funding | -0.14 | 0 | 0 |
| P&L before fees | +75.44 | +19.12 | +7.47 |
| bps of notional | +2.57 | -2.65 | -1.83 |
| same fills at vip3 fees (scale only) | +55.25 | -7.64 | -0.06 |
| max drawdown, worst segment / chained | 97.62 / 96.88 | 17.07 / 22.73 | 8.97 / 12.88 |
| trips flat to flat (won) | 19 (18) | 49 (22) | 5 (2) |
| standard error of the total | 116.95 | 12.73 | 7.85 |
| smallest true result it could show | 327 | 36 | 22 |

Per segment, P&L USD: grid A +36.72, B +10.83, C -1.62, D +3.62, E +31.16, F -38.82 · cvd A -11.07, B +0.88, C 0, D +0.02, E -5.91,
F -6.65 · pairs A -4.57, E -3.41, F +3.68. Positions open at a segment end are marked: grid in A-E (up to 26 SOL), pairs in A and E.

Markouts, bps, notional-weighted, positive = price went our way (`check.py`, every fill against the recorded mid):

| | 5 s | 30 s | 300 s |
|---|---|---|---|
| grid, 547 maker fills | -0.79 | -2.09 | +2.52 |
| cvd, 114 taker fills | +2.28 | +1.54 | +0.71 |
| cvd, 18 maker fills (targets) | -4.37 | -0.47 | +12.53 |
| pairs, 28 taker fills | +0.26 | +0.36 | +1.93 |

Grid against buy-and-hold of 3,300 USD of SOL per segment: hold A +33.18, B +10.59, C +23.89, D +6.97, E +5.87, F -104.62, total
**-24.12** (worst drawdown 208.47) against the grid's +41.89 (96.88). SOL fell 3.1 % in F, where the grid lost 38.82 after its trend stop.
The difference, 66 USD, is half a standard error of the grid alone: the sample does not separate them.

## How far the fills can be trusted

**Books are 1 s snapshots** (live: 100 ms). An aggressive order walks the last snapshot, which can be up to a second old, so its price
can be better or worse than the market at that moment. Example: cvd-btc 2026-12-07 09:19:57, the stop triggered on a print at 48,524.3
and filled at 48,572.9 from the book of 09:19:56.678, while prints were at 48,520-48,550. Measured on all fills: the same taker fills
at the first print of their side at or after the fill would change cvd by **-18.46 USD (-2.24 bps)**, so cvd is about **-41 USD**
rather than -23; grid +0.18 (3 fills), pairs +0.74. Stops are hit hardest: they trigger in fast markets, where the old book is furthest off.

Passive fills: a level deeper than the shown 20 levels starts with no queue ahead (optimistic). For 97 % of the grid's maker notional
(536 of 547 fills) the price also traded through within 60 s, so those would have filled behind any queue; 3 % depends on the queue
assumption. Fill sizes are capped by the printed size. Latency 50 ms per order and cancel, retail fees, funding from `pf_funding` for grid and pairs.

## What a sample of this length can and cannot say

- 65.7 h (30.7 h for pairs) in 6 pieces of one week; SOL ended each segment within 1.2 % of its start except F (-3.1 %). Hourly P&L standard deviation: grid 14.1,
  cvd 1.5, pairs 1.4 USD. Grid +41.89 is 0.36 and pairs -4.30 is 0.55 standard errors from zero: **no evidence of an edge or of its
  absence.** cvd -22.73 is 1.8 standard errors below zero, -41 after the repricing below 3.2: the only result that leans one way, and it
  leans negative; with one week, one parameter set and no out-of-sample window that is a reason not to run it longer as it is, not a
  measured loss rate. Hourly errors assume independent hours; positions held for hours make the real error larger still.
- What it can say: the plugins run on real data without refusals of the gate in their normal path (grid 0 refusals in 959 orders), they
  trade at the expected rate, their accounting is exact, and the fee load per strategy: grid fees are 44 % of its gross, cvd fees 2.2 x
  its gross, pairs fees 1.6 x its gross.
- Not checked: other fee tiers as runs (vip3 is a repricing of the same fills, and the plugins' own `maker_fee_bps` / `taker_fee_bps`
  stayed at retail); funding over days (segments are 2-21 h); cvd with 100 ms books; funding of cvd (it does not subscribe to funding, so its 0 is not measured; trades last minutes); pairs over more than 3
  windows; that the live host trades the same as the replay over these days (F3-V03).

## Ideas for F4 (not tested here, each one a new trial)

1. Grid: 30 bps spacing earns +2.6 bps per notional after fees, carried by 300 s markouts of +2.5 bps while 5-30 s ones are negative;
   test wider spacing and a rebuild that does not chase the trend (F lost 38.82 in one leg down).
2. Grid: compare with buy-and-hold over a month with up and down weeks; one week cannot.
3. cvd: fees are 2.2 x the gross; enter with a limit at the signal price instead of a market order, or take only signals with a
   larger expected move than the 30 bps first target.
4. cvd: stops fill on a 1 s book in fast markets; record 100 ms books for BTCUSDT before any decision on this plugin.
5. pairs: 14 signals in E were skipped by the edge filter and 2 entries fell into the warmup; it needs weeks of data, not days, and a
   check whether `exit_z` 0.5 leaves enough of the move after 4 x 6 bps of costs.
6. Replay: start every segment with the strategy state of the end of the previous one (or a warmup for grid and cvd as for pairs), so
   that holes cost less of the sample.
