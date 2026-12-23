# DCA-01 pre-registration (written 2026-12-23, before any price was fetched or any rule was run on real prices)

Question: money comes in every month. Does "improved DCA" (invest most of it at once, keep a reserve, spend the reserve
when the price is low) end with more money than plain DCA (invest all of it at once) on crypto spot, after retail costs?
The answer decides whether a paper strategy is worth building.

**Whose rules.** The owner did not confirm the rules point by point; they left the decision to the lead. The rules below
are the lead's reading of the owner's DCA project and of two notebooks, and all three versions are tested.

**What the author knew.** No price, return or result was loaded for this study before this file was committed. The
author does know the public history in outline (crypto fell in 2018 and 2022 and rose in 2020-21 and 2023-24), so the
test period is out of sample for the rules, not for the author's general knowledge.

## Data

- Binance spot daily bars (UTC), public REST, no keys, quote USDT, from 2017-08-01 to 2026-11-30.
- Holes inside a coin's life of up to 3 days are filled with the last close (no trading then); a longer hole stops the run.

### Coins

Picked once, as a saver could have on 2018-07-01, from listing dates and volume only:

1. candidates: every `<base>USDT` spot symbol that Binance's exchange information or its public data archive knows
   **today, whatever its status** (delisted ones included); stablecoins, fiat and leveraged tokens are left out;
2. first daily bar on or before 2018-06-01;
3. the 12 largest by median daily quote volume over 2018-06-01 .. 2018-06-30 (fewer if there are fewer).

The same coins are used in training and in the test. No coin is replaced later.

**Delisted coins** stay in. Their accounts end at the last bar: contributions stop, coins are valued at the last close,
reserves at face value, for every strategy alike. Swaps into a successor token are not followed. An account with fewer
than 3 contributions is dropped.

## Accounts

- One account = one coin, one start month, one strategy: 1,000 USDT on the first day of each month for 24 months, valued
  at the last close of the 24th month. No starting capital, no leverage, no selling (except the take-profit variants).
- Signal on the daily close, fill at the next daily open. The monthly money arrives at that open too, before the fill.
- Costs: fee 10 bps (retail spot taker, `config/fees/binance_spot.yaml`) plus slippage 10 bps against the open, on every
  trade (assumption for orders of about 1,000 USDT). No interest on the reserve.
- Every strategy on a coin and start month has the same contributions, dates and prices.
- Ledger check on every day of every account: contributions + P&L - costs = value within one cent; no reserve below zero.

## Periods

| | Start months | Last value |
|---|---|---|
| Training | 2018-07 .. 2020-01 (19) | 2021-12-31 |
| Test | 2022-01 .. 2024-12 (36) | 2026-11-30 |

Indicators use all bars since the coin's listing; accounts and their flags start empty.

## Strategies

Plain DCA: all of the monthly money at the open of the first day.

**P (project).** 70 % at once, 15 % dip reserve, 10 % Z reserve, 5 % cash that is never spent.
- Dip: fall of the close from the all-time high of 10 / 20 / 30 / 40 % spends 15 / 25 / 40 / 50 % of the dip reserve; the
  deepest unused step first, one step a day, each step once; all steps re-armed when the fall is less than 5 %.
- Z = (close - 200-day mean) / 200-day standard deviation. Z <= -1.5 spends 10 % of the Z reserve; again only after more
  than 30 days or after Z > -1.

**N1 (notebook "smart buying").** Split now / dip / MA by regime: calm 55/30/15, volatile 60/20/20, crisis 80/10/10.
Crisis: volatility rank >= 80 and fall <= -20 %; volatile: rank >= 60 or fall <= -15 %; else calm.
- Score 0-100: fall from the all-time high (10/20/30/40 %: 10/20/30/40 points), RSI-14 (<40/<30/<20: 10/15/20), Z (<=-1.5/-2/-2.5:
  10/15/20), 30-day volatility rank (>=75/85/95: 10/15/20). Any input missing: 0.
- Needs a fall of 5 % or more and speed of the last 10 days below -0.5 % a day. Score >= 80 buys; 40-79 buys only with a
  reversal (low of the last 3 closes above the low of the 3 before by 0.1 %, or a day of more than +2 %).
- Size 300 x (1 / 2 / 3 from score 40 / 60 / 80) x speed (1 / 1.25 / 1.75 / 2.5) x market-wide fall (1 / 1.5 / 2 / 2.5 / 3), at most the reserve.
- 30 days between buys, unless the fall is more than 10 points deeper than at the last buy.

**N2 (notebook copy, more active).** Split as N1. Score from the fall from the 90/180-day high, RSI, Z, distance to the
20-day low, MACD histogram and volatility rank; a recovery signal lifts a score of 15 or more to at least 25.
- Needs a fall of 3 % or more. Score >= 25 buys; 10-24 buys only with a reversal. Size 400 x 0.5 / 1 / 1.5 / 2.5 / 3.5, the
  same multipliers (speed at least 0.5, not applied on a recovery signal).
- 7 days between buys, unless 5 points deeper or score >= 70. More than 90 days after the last reserve buy: forced buy.

The exact point tables are those of the source and are fixed by the tests of `signals.py`.

**Thresholds.** (a) *as written*. (b) *in units of the coin's volatility*: every price move x that is compared with a fixed
percentage is first turned into exp(ln(1 + x) / m) - 1, m = the coin's annual volatility (last 365 days, at least 90) / 16 %,
never below 1. 16 % a year is an assumption: about the volatility of the US stock index the percentages were written
for. At 80 % volatility the steps 10/20/30/40 % become 41/67/83/92 %. RSI, Z, volatility rank and MACD have no unit and stay.

**Take profit**, beside the main case, for P only: (z) Z >= 1.5 / 2 / 2.5 sells 30 / 40 / 50 % of the coins; (ma) close 15 / 20 /
25 / 30 % above the 200-day mean sells 20 / 30 / 40 / 50 %. A step also uses up the lower ones; all are re-armed below the
lowest step. The proceeds go to the dip reserve.

### Known defects of the sources, fixed here

1. The notebooks count reserve money twice (it stays in `cash` and is also in the reserves). Here each dollar has one place.
2. The volatility rank uses the whole history, future included. Here: rank among the coin's past values only (at least 60).
3. Signal and fill share one close. Here: fill at the next open.
4. No costs. Here: fee and slippage.

### Other deviations from the sources

1. One account per coin. The sources hold a basket (SPY/AGG/GLD) with one common reserve and at most one buy a day.
   So there is no choice between coins and no rebalancing: this study is about the timing of buys only.
2. No starting capital (the sources start with 100 months of contributions; P puts 15 % / 10 % of it into the reserves).
   Checked as a sensitivity for P.
3. The regime of N1 / N2 uses the account's own coin; the market-wide multiplier uses all coins of the study alive that day.
4. P's Z buy is 10 % of the reserve (project plan), not a fixed 100 (project requirements: either is allowed).
5. P's dip steps follow the requirement's order (one step a day), not `signals.py` (all steps at once).
6. Take profit: the sources would sell again every day and do not say where the money goes; see above.
7. Annual volatility uses 365 days; it only enters through its rank or m.

## Controls

- **Random days**: the version's split, number of buys and share of the reserve spent at each buy, on random days of the
  same account. 200 seeds.
- **Constant cash**: a fixed share c of every contribution is never invested; c is set per account so that the average
  share of cash equals that of the version. With thresholds that never trigger, P equals this control with c = 30 %.

## Primary measure

For each account d = (final value improved - final value plain) / money put in. **G = mean of d over all accounts of the
period** (cents per dollar put in, over 24 months).

Why not a ratio or a logarithm: on a price without drift, both favour whoever holds more cash, only because the value is
less volatile. d has mean zero there (up to costs), so it does not reward idle cash by itself. The mean log ratio and the
median d are shown as secondary numbers.

## Trials

- 10 strategy variants: {P, N1, N2} x {as written, volatility units} = 6 main, and P x 2 thresholds x 2 take-profit = 4 beside.
- Only the 6 main ones can lead to a yes. **Training picks one threshold variant per version** (higher G in training). The
  test therefore has **3 primary comparisons**; intervals are 98.33 % (Bonferroni). All 10 are shown for both periods.
- Everything is computed in one frozen run; the choice is made by the code.

## Uncertainty

Accounts that start in neighbouring months share most of their prices, and coins move together. The test holds 59 months:
two or three separate 24-month windows and **about one market cycle**. So:

- **Primary interval: resampled markets.** The daily returns of all coins together are cut into blocks of 180 days and
  drawn again (500 paths over the test period, after the real history up to 2021-12-31; coins alive through the whole
  test). All accounts are rerun on every path. The interval is the percentile range of G over the paths.
- Second interval: moving-block bootstrap of the 36 monthly means of d, blocks of 12 starts. It is too narrow, because
  there are fewer than two independent 24-month windows; it is shown for reference only.

## Verdict

For each version, with the variant chosen in training, on the test period:

**YES** if all hold:
1. G >= +1 cent per dollar;
2. the lower end of the primary interval is above 0;
3. G is above the 95th percentile of the random-day control;
4. G is above that of the constant-cash control;
5. the mean d is positive on at least two thirds of the coins.

**NO** if G <= 0 in both training and test, or if the upper end of the primary interval is below +1 cent.

**NOT ENOUGH EVIDENCE** otherwise.

The study says yes if at least one version is a yes, no if all three are a no, and not enough evidence otherwise. Only a
yes is a reason to build a paper strategy.

## Secondary (shown, not used for the verdict)

Money-weighted return (median over accounts); largest fall of the value below the money put in, as a share of the money
put in; average share of cash; share of days with more than one contribution in cash; mean log ratio; median d; share of
accounts with d > 0; results per coin; one long account per coin over the whole test period.

Sensitivities for the 6 main variants: 4 % a year on all cash; slippage 30 bps; 12-month and 36-month accounts; for P also
100 contributions of starting capital split like the monthly money. They change no verdict.

## Procedure

1. Commit this file. 2. Code and tests on synthetic prices. 3. Coin choice by the rule above, then the bars. 4. `FROZEN.json`:
hashes of this file, the code and the data, committed. 5. One run; it refuses to start if a hash differs. 6. `REPORT.md`.
Nothing is tuned after the run. If a bug is found later, the report says so and shows both results.

## Amendment 1 (2026-12-23, after the bars were stored, before the freeze and before any strategy ran)

The backfill reported a hole of 4 days in BCCUSDT (2018-11-16 .. 19), followed by one last bar on 2018-11-20: trading had
stopped and the pair was then removed. By the text above this would stop the study. Changed rule: if fewer than 30 bars
follow a hole of more than 3 days, the coin's life ends at the last bar before the hole; otherwise the run still stops. Only
the list of missing dates was read to decide this, no price. No other coin has a hole.
