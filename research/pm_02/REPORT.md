# PM-02 - Polymarket paper rewards maker: the verdict on 2 weeks of `pm_bot`

Data: every `pm_*` table of `pm_bot` (compose `pm-bot`) from 2026-12-06 07:35 to 2026-12-22 05:37 UTC (pm-bot was
then stopped on purpose). **Paper only**: public CLOB data, no wallet, keys, signing or orders; DB read-only.
Numbers: `PYTHONPATH=research python -m pm_02.run [--replay]` -> `research/pm_02/out/tables.md` (git-ignored);
full replay grid `python -m pm_02.sweep`. Tests: `python -m pytest research/pm_02/tests` (14 passed).

## Verdict

- **Rewards are real and stable: $91.7 +- 7.4 per 24 h** (mean +- SE over 8 usable days; central scenario), $80 +- 7
  pessimistic, $110 +- 8 optimistic, on ~$1.15k of quoted capital (8 markets x 1x min size).
- **Trade P&L eats about half: -$51.6 +- 48.9 per 24 h.** Not adverse selection at the fill (-0.35 c/share at 5 min,
  -$111 in total) but inventory piled up **into trends**: Spider-Man top-grossing (-$225, short YES from 0.63 to 0.96),
  Dejan Soskic PM (-$148), Anthropic $1.75T (-$94), Avengers best opening (-$85), AI bubble by 06-2027 (-$78).
- **Net as run: +$40 +- 48 per 24 h (+$52 +- 37 per $1k capital per day) - NOT credibly positive** (t = 0.8, 8 days).
  Whole recording: rewards $683 + trade -$547 = **+$136** over 7.5 days of quoting.
- **The loss has one mechanical cause, and a fix that is positive in-sample:** pm_bot's inventory cap is the
  resolution loss *at the current mark* (`|inv| x (1 - mid)` for a short YES), which **shrinks as a short loses**, so
  the cap never binds in a trend (test `test_worst_rule_lets_a_short_grow_as_the_price_rises`). A trend guard (stop
  ADDING to a position against a > 5 c mid move over 6 h; the reducing side keeps quoting) applied to pm_bot's own
  fills: **net $90 +- 20 per 24 h** (trade -$63 instead of -$547, rewards -11 %), positive in both halves
  (H1 +$381, H2 +$160) and for every nearby setting (3 c/6 h $84, 5 c/24 h $82, 10 c/6 h $70, 5 c/2 h $73).
  This is chosen after seeing the data: it needs a forward paper run before anybody believes $90/day.

## Rewards (a)

Source: docs.polymarket.com/programs/liquidity-rewards, read 2026-12-22 (same rule as S4/S5 read on 12-06):
`S = ((v - s)/v)^2 x size` for orders >= min size within `v` cents of the size-cutoff-adjusted mid;
`Q_min = max(min(Q1, Q2), max(Q1, Q2)/c)`, `c = 3.0` on all markets, two-sided only outside [0.10, 0.90]; one random
sample per minute; epoch = one UTC day (1,440 samples); reward = pool x our summed share / all makers' summed share;
**$1 minimum payout**. pm_bot implements exactly this (checked: `rewards.rs`, `research/pm_02/scoring.py` reproduce the
docs' worked example).

Our share: pm_bot scores our paper quotes against the displayed book with the **crowd as one maker**. Its comment
says this makes our share a lower bound - **that is wrong in general** (tests `test_crowd_one_is_not_a_bound`): the
per-maker split of the aggregated book is unknown. Exact bounds over every split (`scoring.py`):
crowd_hi = min + (max - min)/3 (pessimistic), crowd_lo = max((A + B)/4, max/3) (optimistic); A/B ratio from the
recorded 10 s book, level from pm_bot's full-book crowd_q (the top-10 book cuts the `v` window on 0.001-tick markets).

| scenario | whole recording $ | per 24 h (8 days) |
|---|---|---|
| central (crowd = one maker) | 683 | 91.7 +- 7.4 |
| pessimistic (crowd_hi) | 595 | 79.9 +- 6.6 |
| optimistic (crowd_lo) | 821 | 110.2 +- 8.4 |

Quoting 84.7 % of samples, mean share when quoting 10.8 %. Not modelled: sub-min-size orders inside a level (crowd
over-stated -> share under-stated), the crowd's reaction to our real orders, and our orders moving the adjusted mid.
Pools change over time (AI bubble $75 -> $400/day); pm_markets keeps only the latest, so the rate is recovered per
sample (`usd x 1440 / share`).

Per market (top by central rewards; full table in `out/tables.md`):

| market | hours | pool $/d | share % | rewards $ | trade $ | net $ | net $/24h | max worst $ |
|---|---|---|---|---|---|---|---|---|
| AI bubble burst in 2026? | 101 | 314 | 13.1 | 109.0 | +12.2 | 121.2 | 28.8 | 249 |
| Miami median home value | 39 | 108 | 34.9 | 62.0 | +3.7 | 65.8 | 40.6 | 67 |
| Anthropic valuation $2.0T | 131 | 75 | 9.4 | 38.3 | +26.9 | 65.2 | 12.0 | 112 |
| Anthropic valuation $1.75T | 103 | 125 | 7.0 | 37.2 | -93.9 | -56.6 | -13.3 | 72 |
| Avengers best domestic opening | 16 | 215 | 22.6 | 36.3 | +19.1 | 55.3 | 81.0 | 162 |
| AI bubble by 06-30-2027 | 81 | 100 | 8.8 | 29.5 | -77.9 | -48.4 | -14.4 | 107 |
| Dejan Soskic next PM | 53 | 143 | 7.8 | 28.7 | -147.9 | -119.2 | -54.0 | 325 |
| Spider-Man top grossing 2026 | 51 | 419 | 1.2 | 10.4 | -225.0 | -214.6 | -101.2 | 236 |

Share, not pool, decides the income (S5 finding holds): the two biggest pools we touched ($407-419/day, share ~1 %)
paid $7-10 and lost on trends.

## Fills, markouts, inventory, worst case (b)

956 fills, 31.9k shares, $15.8k notional, 82 % prints through our price.

| horizon | $ | c/share |
|---|---|---|
| edge at fill (vs mid) | +299.7 | +0.94 |
| 10 s | -66.0 | -0.21 |
| 1 min | -100.5 | -0.32 |
| 5 min | -111.4 | -0.35 |
| 30 min | -107.4 | -0.35 |
| 2 h (810 fills with a mid) | -74.4 | -0.27 |
| 1 d (274 fills with a mid) | -150.6 | -1.45 |

Adverse selection at the fill is ~ -1.15 c/share within 10 s (the 0.94 c edge turns into -0.21 c), i.e. the fills are
informed but small money; the -$547 of marked trade P&L is the inventory held through trends (1 d markouts reach
-1.45 c/share on the fills still recorded a day later). Worst case if every open position resolved against us:
p50 $239, p95 $931, **max $1,080** across markets (per market up to $325 despite the $300 cap - the cap is checked
at the mark, not at the cost). No selected market resolved while quoted (48 h end-date buffer), so the
resolution jump itself was never hit; the worst case above is the exposure, not a realised loss.

## Net per $ capital (c)

| per 24 h, 8 usable days | mean | SE | mean +- 2 SE |
|---|---|---|---|
| rewards central | 91.7 | 7.4 | 76.9 .. 106.5 |
| trade P&L | -51.6 | 48.9 | -149.3 .. 46.1 |
| net central | 40.1 | 48.4 | -56.7 .. 136.9 |
| net pessimistic | 28.3 | 48.5 | -68.7 .. 125.3 |
| net central per $1k capital | 52.3 | 36.9 | -21.4 .. 126.1 |

Capital = resting collateral (bid p x q, ask (1 - p) x q) + inventory value: p50 $1,062, mean $1,154, max $2,086.
Daily net ranges from -$268 (12-15, the Spider-Man trend) to +$152 (12-20). SE ignores autocorrelation; 8 days.

## Sensitivity (d)

**Inventory rules** - censoring pm_bot's own fills (exact for stricter rules; base reproduces trade -$547.0 and
956/956 fills), rewards cut for blocked sides:

| rule | fills kept | rewards $ | trade $ | net $ | net/24h +- SE | H1 / H2 net $ | max worst $ |
|---|---|---|---|---|---|---|---|
| pm_bot: worst at mark $300 | 956 | 677 | -547 | 130 | 39.5 +- 48.7 | 303 / -173 | 628 |
| worst $100 | 791 | 573 | -305 | 268 | 45.0 +- 35.4 | 208 / 60 | 256 |
| cost basis $100 | 777 | 569 | -265 | 305 | 48.6 +- 31.2 | 217 / 87 | 226 |
| shares <= 2 x quote size | 777 | 594 | -225 | 369 | 55.5 +- 25.0 | 293 / 76 | 313 |
| shares <= 1 x quote size | 470 | 427 | -11 | 416 | 56.9 +- 10.2 | 231 / 185 | 226 |
| MTM stop $25 per market/run | 781 | 633 | -363 | 270 | 36.5 +- 41.2 | 295 / -24 | 441 |
| **trend 5 c / 6 h** | 783 | 604 | -63 | **541** | **90.4 +- 19.6** | 381 / 160 | 547 |
| trend 3 c / 6 h | 745 | 579 | -78 | 501 | 83.9 +- 22.9 | 295 / 206 | 520 |
| trend 5 c / 24 h | 812 | 598 | -119 | 479 | 82.5 +- 20.1 | 263 / 215 | 527 |
| trend 5 c/6 h + shares <= 2x | 658 | 542 | -111 | 431 | 62.3 +- 19.6 | 315 / 116 | 387 |

**Quote distance, size, guards** - replay on the recorded 10 s books / prints / reward samples (`replay.py`). Rewards
match pm_bot (base $681 vs $683 logged); fills do not (1.6x pm_bot's shares, trade P&L is path noise: +$74 vs -$547),
so read only rewards and fill volume / markouts relative to the replay's base:

| variant | rewards x base | filled shares x base | 2 h markout c/share | 2 h markout $ |
|---|---|---|---|---|
| base d = 1 c, 1x min size | 1.00 ($681) | 1.0 | -0.4 | -187 |
| d = 0.5 c | 1.16 | 1.7 | -0.4 | -355 |
| d = 2 c | 0.69 | 0.4 | -0.5 | -103 |
| size 2x | 1.42 | 1.8 | -0.8 | -712 |
| size 3x | 1.64 | 2.0 | -1.3 | -1281 |
| jump / burst guards off | 1.37 | 1.7 | -0.4 | -377 |

- Distance: 1 c stays right; 0.5 c buys +16 % rewards with +70 % fills; 2 c loses 31 % of rewards.
- Size: rewards grow sub-linearly (share saturates), fills and per-share markout grow faster - **do not scale size**
  before the trend problem is fixed.
- Guards: jump + burst pulls cost 190 h (10 % of samples). Without them the replay earns +$254 of rewards but takes
  ~ -$190 more 2 h markout (scaled to pm_bot's fill volume about -$120): +$8..18 per day, inside the noise.
- Selector: estimate at selection vs realised over 165 stints >= 1 h: Spearman 0.67, median real/est 0.86; the top
  quartile (est $37/day) realised $17/day - big estimates are over-stated (crowd joins), small ones under-stated.

## Data gaps (what is usable)

18 runs (each restart flattens the paper inventory at the mark - a paper artefact, the real position would stay).

| day | hours | | day | hours |
|---|---|---|---|---|
| 12-06 | 12.7 | | 12-15 | 24.0 |
| 12-07 | 15.8 | | 12-16 | 20.1 |
| 12-08 | 4.6 | | 12-17 | 24.0 |
| 12-09, 12-10 | 0 | | 12-18 | 5.7 |
| 12-11 | 1.3 | | 12-19 | 0 |
| 12-12 | 7.4 | | 12-20 | 19.6 |
| 12-13 | 17.9 | | 12-21 | 4.0 |
| 12-14 | 20.6 | | 12-22 | 2.9 (stopped on purpose) |

Usable for $/day: 8 days with >= 12 h (scaled to 24 h), 4 full days (>= 20 h). 12-09/10 and 12-19 have no data;
12-18..12-22 are fragments of the Docker outages. The 1 d markouts cover only 274 of 956 fills (market dropped or
recording stopped). The top-10 book snapshot cuts the reward window on 0.001-tick markets (used only for side ratios).

## Improvements, ranked by expected $/day (paper-only; none implemented in Rust yet)

Not implemented here: net as run is not credibly > 0 (the task's condition), and the owner limited CPU (one heavy
process, `--cpus=2`). The first item is specified to the line so a worker can add it behind a flag:

1. **Trend guard** (+$50/day in-sample, both halves positive). `crates/bot_core/src/polymarket/strategy.rs`:
   `StrategyConfig.trend_c: f64` (0 = off, default 0) and `trend_h: f64`; keep a per-market `VecDeque<(ms, mid)>`
   in `Guard` (pushed in `after_book`, trimmed to `trend_h`); in `targets()` drop a side when it ADDS to the
   position (`bid` with inv >= 0, `ask` with inv <= 0) against a move > `trend_c` (ask on a rise, bid on a fall).
   Tests: a 30 c rise blocks the adding ask and keeps the reducing bid; off by default. Config: `trend_c: 5.0`,
   `trend_h: 6` in a separate paper run. Reference: `research/pm_02/policy.py::side_allowed`.
2. **Fix the inventory cap's unit** (+$15/day alone, cuts max worst case $628 -> $226-313): cap the cost basis
   (`shares x entry`) or the shares (`<= 2 x quote size`) instead of the resolution loss at the current mark. Behind a
   flag `cap_mode: mark | cost | shares` (default `mark`).
3. **Carry inventory across restarts** (no $, correctness): 18 restarts flattened inventory for free at the mark;
   persist `inv`/`cash` per market in `pm_pnl` and reload on start, so the paper P&L includes holding through.
4. **Selector shrink for crowded big pools** (small +): realised/est 0.47 in the top quartile; discount the estimated
   share by the observed real/est of the market's previous stints, and skip pools where our share < 2 % (the two
   $400+ pools: $17 rewards, -$243 trade).
5. **Guards off or looser** (+$8..18/day, inside noise): only after 1-2 are live, as an A/B paper run.
6. Size 2x / distance 0.5 c: more rewards but more fills and worse markouts - only after 1-2.

## Proposal for orchestrator 7 (pm-bot is not restarted by this worker)

Implement 1 and 2 (flags, default off, tests), then a forward paper run of `pm-bot` with `trend_c: 5, trend_h: 6,
cap_mode: shares (2x)` for >= 7 full days, compared with this report's base ($40 +- 48/day net, $92 +- 7 rewards).
The decision to restart / rebuild `pm-bot` stays with orchestrator 7.
