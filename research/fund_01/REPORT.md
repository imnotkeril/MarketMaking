# FUND-01 - Delta-neutral spot-perp funding carry as a paper strategy

**Verdict: NEGATIVE at retail fees.** On the 2024-01-01 .. 2026-12-21 hold-out, the best pre-registered rule earns
+0.9 %/yr more than holding USDC at 4.5 % (HAC t 0.9). The bar fixed in advance was +1 %/yr with t >= 2. The carry
itself is real: +3.2 %/yr on capital with t 2.8 and a 0.8 % max drawdown. But that is below the cash yield. The only
reason the rule beats cash at all is that it sits in yield-bearing cash about half the time. No F3 paper spec was
written.

Rules, windows, costs and the verdict were committed before any return was computed (`PREREG.md`, ebd2d48). The
configuration was frozen on dev before the hold-out was read (`FROZEN.json`, 94bcf14).

## Setup

- **Data.** Settled funding and hourly candles, all from public endpoints with no keys:
  - Binance: `fapi/v1/fundingRate`, `api/v3/klines`, `fapi/v1/klines`.
  - Bybit: `v5/market/funding/history`, `v5/market/kline`.
  - OKX: `api/v5/public/funding-rate-history`, `api/v5/market/history-candles`. OKX serves only about 3 months of
    funding.
  - Borrow-rate proxy: OKX `api/v5/finance/savings/lending-rate-history`.
  - Cross-check: the recorded `arb_funding` table (main DB, read-only) and `pf_book` L1 spreads.
- **Universe.** BTC, ETH and SOL, plus 5 alts picked on dev only: AAVE, LINK, XRP, FIL, LTC. The picks are the
  highest mean Binance funding over 2021-2023 among perps listed before 2021, with a Binance spot pair and a median
  daily volume of at least $100M (`out/universe_dev.csv`). Each coin is traded on Binance and on Bybit (spot and perp
  on the same venue), so there are 16 pairs.
- **Position.** Long spot and short perp (V2 also allows the reverse, with borrowed spot). Capital per pair = notional
  x (1 + 1/3), i.e. the perp is margined at 3x.
- **Costs.** Taker fees on both legs plus half the spread:
  - Binance: spot 10 bps, perp 5 bps. Bybit: spot 10 bps, perp 5.5 bps.
  - Half-spread: at least 0.5 bps, else the recorded `pf_book` value. Recorded L1 spreads are 1 tick: about 0.01 bps
    on BTC and 1-4 bps on alts.
  - So a round trip costs about 32 bps of notional on BTC.
- **Other mechanics.**
  - Margin is rebalanced when the perp moves 15 % (at taker cost).
  - Liquidation is checked on every hourly high/low; maintenance margin is 1 % for majors and 2.5 % for alts, plus a
    1 % liquidation fee.
  - Funding is booked only for prints strictly after entry, up to and including exit.
  - Flat capital earns y = 4.5 %/yr. "Excess" means PnL including that idle yield, minus y.
- **Rules.**
  - V0: always on.
  - V1: enter when the trailing W-day settled funding APR is above E_in, exit when it falls below E_out. 32-cell grid,
    chosen on dev by pooled excess.
  - V2: V1 plus the reverse carry when funding is below -E_in.
- **Statistics.** Equal-weight pooled daily PnL, Newey-West SE (30-day lag), max drawdown of cumulative PnL.

## Dev 2021-2023 (choice)

V1* = W 7 days, E_in 10 %, E_out 0 %. Grid spread: pooled excess from +4.6 to +7.0 %/yr across all 32 cells, so the
choice is not a knife edge. V2 added +0.6 %/yr on dev, so it was kept. A data bug was fixed after the freeze (see
"Data fix" below); with clean data the choice is the same.

| rule | carry on capital | excess over 4.5 % | pairs with excess > 0 | liquidations |
|---|---:|---:|---:|---:|
| V0 always on | +6.8 % (SE 3.4, MDD 6.9 %) | +2.3 % (t 0.7) | 75 % | 10 |
| V1* | +10.2 % (SE 2.7, MDD 3.1 %) | +7.0 % (t 2.7) | 100 % | - |
| V2* | +11.1 % (SE 2.8, MDD 3.1 %) | +7.7 % (t 2.8) | 100 % | 3 |

Almost all of the dev edge comes from 2021: funding averaged 38 %/yr that year, and V2 earned +19.6 %/yr excess.

## Hold-out 2024-01-01 .. 2026-12-21 (frozen configuration, 16 pairs)

| rule | carry on capital | excess over 4.5 % | pairs with excess > 0 | trips |
|---|---:|---:|---:|---:|
| V0 always on | +4.2 % (SE 1.1, t 3.9, MDD 0.7 %) | -0.3 % (t -0.3, MDD 6.2 %) | 50 % | 18 |
| V1* | +3.3 % (SE 1.1, t 3.0, MDD 0.6 %) | +1.1 % (SE 0.9, t 1.2) | 94 % | 70 |
| **V2*** (frozen primary) | +3.2 % (SE 1.1, t 2.8, MDD 0.8 %) | **+0.9 % (SE 0.95, t 0.9)** | 94 % | 98 |

How V2* compares with the pre-registered bar:
- Excess: +0.86 %, bar +1 %. Fails.
- t: 0.9, bar 2. Fails.
- Share of pairs with excess > 0: 94 %, bar 60 %. Passes.

V1* would have cleared the size bar (+1.14 %) but not the t bar (1.2).

**Per year, pooled excess (%/yr)** (2024 / 2025 / 2026):
- Settled funding, mean over the 16 pairs: 13.6 / 4.2 / 2.0.
- V0: +5.2 / -2.7 / -3.5.
- V1*: +5.2 / -1.3 / -0.4.
- V2*: +5.2 / -1.7 / -0.8.

The edge on the hold-out is entirely 2024 (an ETF and halving bull market with about 14 % funding). Since 2025,
funding (2-4 %/yr) sits below the cash yield. The rule then stays flat and earns about y minus its entry and exit
costs.

**Per pair, V2* hold-out excess**: from -1.3 % (bybit XRP) to +1.7 % (binance LTC). The best single pair has t 1.9.
- One liquidation: bybit XRP, at the November 2024 XRP spike. It cost about 2.5 %/yr of that pair's return.
- PnL decomposition (median pair, per year): funding +4.3 %, price/basis about 0, fees and spread -0.5 %,
  rebalancing -0.3 %, borrow (V2 reverse leg) 0 to -0.5 %, idle yield +2.2 %.

**Sensitivities (V2*, hold-out excess)**:

| case | excess |
|---|---:|
| base | +0.86 % |
| maker on both legs (ignores non-fills and leg risk) | +1.03 % |
| margin 1/2 (2x) | +0.63 % |
| margin 1/5 (5x) | -6.2 %, MDD 15 % (liquidations) |
| borrow x2 | +0.79 % |
| y = 4 % | +1.11 % |
| y = 5 % | +0.60 % |

No case clears t 2. Leverage is the dominant risk: at 5x, alt spikes liquidate the short perp leg and the carry turns
into a -6 %/yr loser.

**Recent window, 2026-10-16 .. 12-21, with OKX alongside.** OKX only has funding for this window, so it is the only
window where OKX can be checked. Funding was about 1-3 %/yr on all three venues.
- V0 carry: +0.04 % on OKX, +0.12 % on Binance and Bybit. That is -4.4 % excess.
- V1* and V2* never entered: excess -0.3 % on OKX, -0.7 % on Binance and Bybit, which is the cost of the forced
  closes at the window edges. In effect they hold cash.

## Recorded cross-check (`arb_funding`, 184 h of 30 s snapshots, 2026-12-06 .. 12-22, arb-bot now stopped)

- The predicted rate in the last hour before settlement matches the settled print: correlation 0.992-1.000, mean
  absolute gap 0.002-0.016 bps. So the public history used above is the same series the monitor records.
- Perp basis to index: mean -4.3 to -6.5 bps on all 9 venue/coin pairs. Its standard deviation is 0.6-0.9 bps, and
  its 8-hour change has a standard deviation of 0.6-1.2 bps.
- Basis noise is therefore about 30x smaller than one round trip of fees (32 bps). Fees, not basis risk, decide entry
  and exit. That is why a fast or tight switching rule cannot help.

## What this means

1. At retail fees, spot-perp carry earns roughly the funding rate minus about 1 %/yr of costs. Funding exceeds a 4.5 %
   cash yield only in bull regimes: 2021 averaged 38 %/yr and 2024 averaged 14 %/yr, while 2022, 2025 and 2026 sat at
   -1 to 4 %/yr. Over 2024-2026 the regime-switching rule beats cash by +0.9 %/yr, which is statistically
   indistinguishable from zero.
2. Switching on a 7-day funding mean does work as a regime filter. It turns the always-on result of -0.3 % into
   +0.9 to +1.1 % and cuts the drawdown, because the rule parks in cash when funding is low. S4-A01 (b) found the
   opposite with a 3-day mean and no idle yield.
3. This should be a regime alarm, not a strategy. When the 7-day settled funding APR on BTC/ETH is above about 10-15 %
   (2021, 2024), carry pays 5-20 %/yr over cash with small drawdowns at 2-3x. Today it is about 2 %.

**Reopen** if any of these holds:
- 7-day funding above 10 % on at least half of the 16 pairs.
- A VIP or maker fee tier cuts the round trip below about 10 bps.
- Spot can be posted as perp collateral (portfolio margin), which removes the 1/3 idle margin.

Even then: no more than 3x leverage on alts, with liquidation monitoring.

## Data fix (after the freeze, before the final numbers)

The first hold-out pass showed `in_pos > 1` on some Bybit pairs. The cause was 5 Bybit candle series with holes of
exactly 1000/2000/3000 hours. These were transient empty API answers that my paginator skipped. They were not
exchange downtime.
- The loader now retries an empty chunk and fails loudly if it persists. The 5 series were refetched (now gapless).
- The evaluator now counts calendar days, so a hole can no longer inflate annualisation.
- Dev was rerun on clean data. The grid choice is identical (W7, 10 %, 0 %, keep V2): the dev table above uses clean
  data, and `dev_grid.csv` is the clean-data grid.
- The hold-out numbers above are from clean data. The buggy pass gave V2* +0.95 % (t 1.0), the same verdict.

## Biases and limits

- **Survivorship.** The alts come from today's trading Binance perps, so coins delisted since 2021 are missing. This
  favours carry.
- **Fill model.** Hourly closes are the fill prices: no slippage on top of the half-spread and no leg risk between the
  two legs.
- **Capital on two venues.** Real capital would be split across spot and futures wallets on two venues. Transfers and
  counterparty risk are not modelled. Idle margin earns nothing.
- **Borrow.** The borrow cost is the OKX lending market rate (10 %/yr where missing), not each venue's actual margin
  rate. The reverse leg was rarely used: borrow cost was below 0.5 %/yr on every pair.
- **Statistics.** The window-edge days (forced close or entry) are annualised as single days in the per-year table;
  only rows with more than 30 days are quoted.

## Files

- `PREREG.md`: pre-registration.
- `FROZEN.json`: frozen configuration.
- `dev_grid.csv`: clean-data dev grid.
- `results/`: hold-out summary, sensitivities, per-year table, recorded cross-check (copies from `out/`).
- `data.py`: public loaders with cache.
- `universe.py`: alt selection.
- `sim.py`: hourly carry simulation.
- `stats.py`: Newey-West SE and drawdown.
- `run.py`: driver.
- `tests/test_fund01.py`: 20 tests.

Run from `research/`:

```
MSYS_NO_PATHCONV=1 PYTHONPATH=. python -m fund_01.run fetch|dev|holdout|recorded
```

- `fetch`: about 40 minutes, slowed by Binance rate limits.
- `dev`: about 3 minutes.
- `holdout`: about 5 minutes.
- Outputs go to `out/` (git-ignored). The public data cache in `out/cache` is about 100 MB.
