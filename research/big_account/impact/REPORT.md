# BIG-03 - own impact and capacity (2026-12-20)

**Window defect in the numbers below (warm-up counted twice): see the note of 2026-12-23 at the end.**

**Result in one line:** own impact is small next to the existing loss: at a $50k quote it costs Binance 0.1-0.3 bps,
Coinbase / Kraken 0.4-2.6 bps. `mm_pro` (toxkeep) is negative at every size on every venue and pair, before fees too
(Binance gross -1.2 at $500 to -2.5 bps at $50k). So there is **no size where net = 0**: a maker fee of -1.2 to -2.5 bps
(a rebate) on Binance would be needed just to break even. Capacity is limited by printed flow first: Binance BTC
notional grows only 31x for 100x the quote size. Paper / recorded data only.

## 1. Mid response to prints (`prints.py`, md_trades + md_book best quotes)
Data 2026-12-12 10:00Z - 12-18 08:00Z, 1 s bins of signed aggressor flow; holes (md empty 12-13 17:51 - 12-14 03:02Z,
power loss 12-12) dropped by the 2 s staleness rule; nothing after 12-18 08:25Z (Docker down until 12-20 04:20Z).
Response in bps toward the flow at 30 s; fit a x sqrt(flow / $100k) on buckets >= $1k, SE over days (6 days).

| venue pair | bins | $3-10k bps | $30-100k bps | a at $100k (SE) |
|---|---:|---:|---:|---:|
| binance BTC | 246k | +0.26 | +0.19 | 0.29 (0.04) |
| binance ETH | 302k | +0.40 | +0.04 | 0.74 (0.07) |
| coinbase BTC | 5.3k | +2.21 | +10.96 | 13.97 (2.29) |
| coinbase ETH | 12.5k | +1.16 | n = 4 | 12.75 (1.90) |
| kraken BTC | 7.2k | +1.88 | +2.86 | 1.37 (0.41) |
| kraken ETH | 10.0k | +2.68 | +4.41 | 7.00 (1.13) |

Free-exponent fits are unstable (d from -0.1 to 1.6); the square-root law is used. These are **upper bounds** of own
impact: the response includes the information in the flow (bins under $1k already move +0.1-0.2 bps on Binance, +0.3-1.8
on the others) and the replay's markout already holds part of it. Coinbase / Kraken USDT books are thin (5-12k busy
seconds in 6 days): their coefficients rest on 3-6 buckets.

## 2. Mid response to large resting orders (`resting.py`, LAT-02 Binance spot depth + bookTicker)
64 hour files (every 4th hour, 8 calendar days, ~120 h recorded of 189 h since 12-12; holes 12-12 12:19-21:36,
12-13 17:51-21:29, 12-16 09:34-13:24, 12-17 23:01-12-18 06:47, 12-18 08:27-12-20 04:19 UTC), 3.3 M events: one diff
adds >= $25k at a price within 10 bps of the mid. + = the mid moves AWAY from the level.

| added | BTC 30 s bps (SE) | n | ETH 30 s bps (SE) | n |
|---|---:|---:|---:|---:|
| $25-50k | -0.05 (0.04) | 1.57 M | -0.01 (0.01) | 617 k |
| $50-100k | +0.06 (0.04) | 369 k | +0.14 (0.03) | 215 k |
| $100-250k | +0.31 (0.05) | 233 k | +0.19 (0.04) | 180 k |
| $250-500k | +0.48 (0.13) | 62 k | +1.01 (0.15) | 4.5 k |
| $0.5-1M | +0.14 (0.27) | 7.9 k | n = 7 | |

A large displayed order makes the market step away from it (others join ahead or the price leans off it). In the fill
model this is the `rest_bps` term (0.31 BTC / 0.19 ETH at $100k, square root), charged on every maker fill: run
`full` below. Only Binance has a deep book; seven full recorded days exist about 2026-12-22, a rerun then can only
narrow these bands.

## 3. Fill model option (`paper_impact`, crates/bot_core/src/platform/exec/paper.rs)
Instance key `paper_impact: { <venue>: { a_bps, d, ref_usd = 100000, rest_bps = 0 } }`. Every fill on that venue is priced
worse by `a_bps x (fill notional / ref_usd)^d` bps, a maker fill also by `rest_bps x (order notional / ref_usd)^d`.
The recorded book is not moved and the fill quantity never changes (fills stay capped by the printed volume). Without
the key nothing changes: `research/f3_parity/baseline.sh verify` at 2ba6813 gives golden 48/48 and "baseline: all runs
identical" (16 hashes). Tests: `should_price_a_maker_fill_worse_by_the_impact_model_of_its_venue_only`,
`should_read_the_paper_impact_model_and_store_it_only_when_set`.

## 4. Capacity (`capacity.sh`, `capacity_agg.py`; out/capacity/capacity.md and curve.png)
`mm_pro` toxkeep on one venue x pair per run, 8 golden windows (6 h, 2026-11-23 .. 12-07), warmup 15 min, retail fees
(Binance 7.5, Coinbase 25, Kraken 40 bps), quote = 5 % of the deposit, impact off / on (prints) / full (prints + resting,
Binance). Band = SE over the 8 windows. Impact coefficients come from December data and are applied to the November
windows (out of sample).

| venue pair | quote $ | notional / day | gross bps off -> on (full) | net bps on (SE) | $/day on (SE) |
|---|---:|---:|---|---:|---:|
| binance BTC | 500 | $0.90 M | -1.19 -> -1.21 (-1.23) | -8.71 (0.17) | -785 (227) |
| binance BTC | 12,500 | $13.2 M | -1.43 -> -1.48 (-1.58) | -8.98 (0.28) | -11,846 (3,363) |
| binance BTC | 50,000 | $28.4 M | -2.19 -> -2.27 (-2.47) | -9.77 (0.28) | -27,735 (7,717) |
| binance ETH | 500 | $0.85 M | -1.22 -> -1.26 (-1.27) | -8.76 (0.23) | -742 (153) |
| binance ETH | 12,500 | $8.6 M | -1.88 -> -1.99 (-2.06) | -9.49 (0.44) | -8,174 (1,693) |
| binance ETH | 50,000 | $16.7 M | -1.68 -> -1.85 (-1.98) | -9.35 (0.47) | -15,635 (3,047) |
| coinbase BTC | 500 / 50,000 | $0.18 / 1.56 M | -4.02 -> -4.70 / -5.03 -> -7.59 | -29.7 / -32.6 | -548 / -5,069 |
| coinbase ETH | 500 / 50,000 | $0.17 / 1.41 M | -10.7 -> -11.4 / +9.1 -> +7.6 (SE 10) | -36.4 / -17.4 | -602 / -2,451 |
| kraken BTC | 500 / 50,000 | $0.14 / 2.56 M | -4.33 -> -4.41 / -10.8 -> -11.2 | -44.4 / -51.2 | -608 / -13,106 |
| kraken ETH | 500 / 50,000 | $0.07 / 1.19 M | -6.92 -> -7.30 / -9.80 -> -11.45 | -47.3 / -51.5 | -332 / -6,107 |

**Size where net = 0: none** on any venue x pair, with or without impact, at the retail fee; also none at a 0 fee except
Coinbase ETH at $50k (gross +7.6 bps, SE ~10 bps, 8 windows: noise). Break-even maker fee = gross bps: Binance needs a
rebate of 1.2 bps at $500 rising to 2.0-2.5 bps at $50k; the best Binance spot tier in config/fees/binance_spot.yaml is vip9 at +1.1 bps maker (>= $4B in 30 days), no rebate. At vip9 Binance BTC would still be about -2.3 bps at $500 and -3.4 bps at $50k.

## What this does not show
- Impact changes prices only, not how often we are filled: the fill count is the recorded print volume either way, so
  "more takers hit a bigger quote" is not modelled; capacity shows up as notional that stops growing with size.
- Coefficients are upper bounds (informed flow inside); the resting term exists for Binance only.
- 8 windows of 6 h, one strategy (toxkeep), single-venue runs: no cross-venue netting of the position as in `bot`.

## Note 2026-12-23: warm-up counted twice (BT-01)

`capacity.sh` moved `--from` back by 15 min although `replay` subtracts `--warmup-mins 15` itself, so every run above traded
from 15 min before its 6 h window (+4 % of the time). The script is fixed. `run` skips cells that have a `done` marker: a full
rerun needs a new `CAP_SET`.

One cell rerun before and after the fix, the one with the most fills: Binance BTC, $1M deposit, impact on, d06
(12-06 08:00-14:00Z), binary `replay_big03` (2ba6813). "Before" equals the stored output (digest aee4037406cbc09a).

| run | first fill | fills | notional $ | net bps | gross bps | net $/h | gross $/h |
|---|---|---:|---:|---:|---:|---:|---:|
| before | 07:45:57Z | 46,080 | 14,836,258 | -10.13 | -2.63 | -2,504 | -650 |
| after | 08:00:09Z | 44,165 | 14,087,190 | -9.80 | -2.30 | -2,302 | -541 |

- Net and gross bps 0.32 higher (less bad), net $ loss 8 % smaller. 0.32 bps is above one SE of the pooled row (0.28) and
  inside its 95 % band; signs are unchanged.
- Conclusions: "negative at every size, before fees too" and "a rebate is needed" hold. The break-even rebate (here and in
  `../REPORT.md`, BIG-05, which reads these outputs) may be too high by about that much; one cell only, not measured for the
  other sizes, venues or windows. `capacity_holdout` was made by the same script.
