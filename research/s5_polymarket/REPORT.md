# S5-R01 - Polymarket paper rewards maker in the platform: first 3 h live paper run

Run `20261206T073643Z` of `pm_bot` (compose `pm-bot`, :8082), 2026-12-06 07:38 -> 10:40 UTC (3.03 h, no restart).
**Paper only**: public CLOB REST/WS, no wallet, keys, signing or orders. Numbers: `python research/s5_polymarket/report.py 20261206T073643Z`
(pm_* tables in TimescaleDB). Page: dashboard `/polymarket`.

## Setup
- Selector scanned 2635 rewarded markets, scored 37, kept the 8 with the best pool $/day x estimated share
  (two outcomes, mid in [0.10, 0.90], > 3 days to end, |1d change| <= 10 c, est. >= $1/day). Pools $50-183/day.
- Quotes: bid / ask 1 c from the size-cutoff-adjusted mid, size = 1x the rewards min size, 500 ms latency; ~$780 of
  capital quoted in total. Inventory cap: a side stops growing once its worst case (resolution against us) > $300.
- Guards: jump (> 3 c in 60 s), print burst, stale book, mid outside [0.10, 0.90], 48 h before end; 5 min cooldown.
- Fills: queue-aware (back of displayed size, prints at our price eat the queue, cancels ahead shrink it, a print
  through fills us, fill <= print size). Rewards: official scoring sampled once a minute at a random second; the
  displayed crowd counts as one maker, so our share is a **lower bound**.

## Results
| market | pool $/d | samples | scored | mean share % | rewards $ | rewards $/d | prints | print sh | fills | bought | sold | through | trade P&L $ | inv YES | max worst $ | mid c |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| AI bubble burst in 2026? | 75 | 183 | 177 | 39.7 | 3.79 | 30.0 | 12 | 2627 | 3 | 41 | 0 | 3 | -0.16 | 41 | 10 | 25.2 |
| Taylor Swift pregnant before 2027? | 50 | 182 | 176 | 27.0 | 1.71 | 13.5 | 1 | 655 | 0 | 0 | 0 | 0 | 0.00 | 0 | 0 | 33.5 |
| Will Anthropic's valuation hit (HIGH) $1.75T by  | 125 | 183 | 183 | 9.4 | 1.50 | 11.9 | 3 | 20 | 0 | 0 | 0 | 0 | 0.00 | 0 | 0 | 84.0 |
| Will Vesna Spasojević Brkić be the next Prime Mi | 143 | 183 | 177 | 5.4 | 0.99 | 7.8 | 7 | 1017 | 0 | 0 | 0 | 0 | 0.00 | 0 | 0 | 24.7 |
| Will Milica Vasiljević Blagojević be the next Pr | 183 | 182 | 174 | 2.3 | 0.52 | 4.2 | 2 | 546 | 0 | 0 | 0 | 0 | 0.00 | 0 | 0 | 29.4 |
| Will Anthropic's valuation hit (HIGH) $2.0T by D | 75 | 182 | 182 | 4.0 | 0.38 | 3.0 | 0 | 0 | 0 | 0 | 0 | 0 | 0.00 | 0 | 0 | 43.5 |
| Will Sanja Fric be the next Prime Minister of Se | 63 | 182 | 177 | 4.6 | 0.37 | 2.9 | 0 | 0 | 0 | 0 | 0 | 0 | 0.00 | 0 | 0 | 12.1 |
| Howard Lutnick out as Secretary of Commerce by D | 165 | 183 | 183 | 0.8 | 0.17 | 1.3 | 2 | 35 | 0 | 0 | 0 | 0 | 0.00 | 0 | 0 | 18.5 |

totals: rewards $9.33, trade P&L $-0.16, net $9.17, worst case now $10, peak total worst case $10, fills 3

| horizon min | fills | markout $ | mean c/share |
|---|---|---|---|
| 1 | 3 | 0.08 | -0.12 |
| 5 | 3 | 0.03 | -0.28 |
| 10 | 3 | 0.03 | -0.28 |
| 30 | 3 | -0.07 | -0.53 |

| event | count | markets |
|---|---|---|
| selected | 8 | 8 |
| jump | 5 | 4 |
| pulled | 5 | 4 |
| resumed | 4 | 4 |
| ws | 1 | 1 |

| time | kind | market | detail |
|---|---|---|---|
| 08:57:45 | jump | Will Milica Vasiljević Blagojević be the | mid moved 3.3 c in 60 s |
| 09:08:17 | jump | AI bubble burst in 2026? | mid moved 3.8 c in 60 s |
| 09:39:40 | jump | Taylor Swift pregnant before 2027? | mid moved 5.0 c in 60 s |
| 10:35:40 | jump | Will Vesna Spasojević Brkić be the next  | mid moved 4.0 c in 60 s |
| 10:39:24 | jump | Will Milica Vasiljević Blagojević be the | mid moved 4.4 c in 60 s |

(markout: sum in $ is size-weighted, the c/share mean is per fill.)

## Findings
- **Rewards are the income, trade P&L is noise.** $9.33 of rewards vs -$0.16 trade P&L in 3 h: net +$9.17, i.e. a
  run rate of ~$74/day on ~$780 quoted (the 3 h annualisation is not a forecast). This matches S4-P01 ($4-18/day per
  ~$600 pair on the large pools) and confirms it live, with real-time queue position instead of a replay.
- **Share, not pool size, decides the money.** The biggest pools (Milica $183/d, Lutnick $165/d) paid $1-4/day because
  the crowd is deep (share 1-2 %); the $75 "AI bubble" pool paid $30/day at a 40 % share. The selector's ranking by
  pool x estimated share is the right objective; reselecting every 6 h should move capital away from crowded pools.
- **Fills are rare.** 3 fills in 3 h, all on one market and all a print through our bid (bought 41 YES). Rewarded
  markets are quiet: 0-12 prints per market in 3 h.
- **Adverse selection: small and slightly negative.** The 3 fills drift from +$0.08 (1 min) to -$0.07 (30 min);
  -0.5 c/share at 30 min. Too few fills to size it; it is far below the rewards.
- **Inventory risk stayed tiny.** Peak total worst case $10 (41 YES at 25 c), far under the $300 per-side cap.
- **Jump guard fired 5 times on 4 markets** (3.3-5.0 c in 60 s, no fill around them); each pulled both sides for the
  cooldown and resumed (the last one still cooling at the cut). Minutes pulled cost 0-8 of ~183 reward samples per
  market - a cheap insurance.

## Limits
- 3 h, 8 markets, one quote setting (1 c, 1x min size); no resolution or real news jump was hit, so the worst-case
  path is untested live.
- Rewards share is a lower bound (one-maker crowd); real payouts also depend on Polymarket's own sampling and the
  daily minimum payout.
- Fills cannot see hidden or same-millisecond size; paper never moves the book.

## Next
- Let the run continue past a reselection (6 h) and a few days; compare realised $/day with the selector estimate.
- Try 2-3x min size on the high-share markets (S grows linearly with size, risk with inventory).
- Replay a market through a resolution / news event to size `max_worst_loss_usd` on a real jump.
