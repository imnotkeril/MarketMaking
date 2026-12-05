# S4-P01 - Polymarket paper market making with liquidity rewards

Public data only: no wallet, no keys, no orders. Dashboard: Research page, kind `polymarket`
(`python research/s4_polymarket/paper_mm.py` publishes; `--no-publish` to skip).

## Setup

- `recorder.py select` picked 10 two-outcome markets with an active liquidity-rewards pool and mid in [0.15, 0.85]
  (7 pools of $500-1000/day, 3 pools of $3/day for contrast) -> `data/markets.json`.
- `recorder.py record` wrote every public WS `market` event of both tokens with a local receive time
  (`data/events-<hour>.jsonl.gz`, gitignored). Window used here: **2026-12-05 19:07-22:15Z (3.1 h)**.
- `paper_mm.py` replays the YES token's unified book (every `price_change` carries both mirrored legs). Each fill is
  published once, on the token it executed in - no `transaction_hash` appears on both tokens - so NO trades are mapped
  onto the YES book (NO at q, taker side S = YES at 1 - q, opposite side). Before this fix the replay ignored about half
  of the prints.
- Quotes: bid / ask at mid -/+ d cents (d = tick, 1, 2, v/2, 0.8 v), size 1x and 3x the rewards min size, 500 ms
  latency, inventory cap 4 x size. Fills: honest queue model of S4-H01 (back of the displayed size, prints at our price
  eat the queue first, cancels ahead shrink it, a print through fills us). Maker fee 0.
- Rewards (docs.polymarket.com, checked 2026-12-06): one sample per minute at a random second; for orders within v
  cents of the size-adjusted mid, S = ((v - s) / v)^2 x size; Q_min = max(min(Q1, Q2), max(Q1, Q2) / 3) when the mid is
  in [0.10, 0.90]. Our share = our Q_min / (ours + crowd), the crowd scored as **one** maker -> our share is a lower bound.

## Results (3.1 h)

| market (pool $/day) | trades in 3.1 h | best d (c) | size | fills | trade P&L $ | markout 10 min $ | reward share | reward $/day |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Jensen Huang out by Dec-31 (1000) | 49 | 0.1 (tick) | 600 | 12 | +17.4 | +19.2 | 1.7 % | 17.1 |
| RSA-2048 factored by 2027 (1000) | 4 | 1 | 600 | 0 | 0 | 0 | 1.8 % | 17.9 |
| Jensen Huang out by Mar-31 (600) | 26 | 2 | 600 | 0 | 0 | 0 | 2.9 % | 17.5 |
| TIME person of the year - Democrats (542) | 52 | 1 | 600 | 0 | 0 | 0 | 1.3 % | 7.2 |
| Le Pen wins 2027 (507) | 20 | 0.1 | 900 | 0 | 0 | 0 | 1.4 % | 7.2 |
| Talarico TIME POY (500) | 1 | 1 | 600 | 0 | 0 | 0 | 1.3 % | 6.3 |
| Mamdani TIME POY (500) | 8 | 1 | 600 | 0 | 0 | 0 | 0.8 % | 4.1 |
| Unit FDV > 600M (3) | 0 | 1 | 30 | 0 | 0 | 0 | 100 % | 3.0 |
| Unit FDV > 800M (3) | 0 | 1 | 90 | 0 | 0 | 0 | 46 % | 1.4 |
| Chiefs AFC champion (3) | 1 | 1 | 150 | 0 | 0 | 0 | 3.1 % | 0.1 |

By quote offset over all markets and both sizes: d = tick -> 26 fills, trade P&L +$22, rewards $6; d = 1 c -> 2 fills,
-$7, rewards $18 (the best scoring distance); d >= v/2 -> no fills and almost no reward (S falls with the square).

Capital per quote pair ~ size x $1 (a YES bid at p costs p x size, the ask side is a NO bid at 1 - p): $600 earns
$4-18/day of rewards, i.e. hundreds of % APR if it lasted - annualising 3 h is not a forecast.

## Findings

- **Rewards, not spread, are the income.** Rewarded markets are quiet: 0-52 prints in 3 h, most of them away from our
  price. The spread P&L is cents to tens of dollars; the reward is a steady $4-18/day per $600 pair on the large pools.
- **Adverse selection was not observable in 3 h** - the 12 fills on the busiest market had positive 10-minute
  markouts. The real risk of a prediction-market maker is a jump (news, resolution) on the inventory, which a few
  hours of a quiet window cannot measure; the inventory cap (4 x size, up to ~$2400) is the exposure to price.
- **The scoring rule shapes the quote.** S = ((v - s) / v)^2 rewards being close to the mid: 1 c from mid scores
  ~3-5x more than v/2; quoting at the touch earns fewer reward points per fill risk than 1 c out. Two-sided quoting
  matters when the mid is in [0.10, 0.90] (one-sided gets a third).
- **Small pools can be uncontested** ($3/day pools: we were 46-100 % of the score) - but $3/day is not worth the capital.
- Our share is a lower bound (crowd = one maker) and our quotes would also move the size-adjusted mid and the crowd's
  behaviour; neither is modelled.

## Limits and next

- 3 h of one evening; rerun `paper_mm.py` on the full 10 h recording (and over days) before believing any APR.
- Add a jump-risk test: replay markets around a resolution / news event, size the inventory cap by worst move.
- Per-maker crowd scoring needs maker addresses (on-chain fills) - would turn the lower bound into an estimate.
