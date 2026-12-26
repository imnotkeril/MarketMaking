# FUND-01 pre-registration (written 2026-12-22, before any return of any rule was computed)

Question: does delta-neutral spot-perp funding carry, run as a paper strategy at retail fees, earn credibly more on
capital than holding USDC at ~4.5 %/yr?

Data read before this file was written: recorded L1 spreads (pf_book, md_book) and fee schedules only. No funding
average, no PnL, no basis statistic was computed before the commit of this file. Everything below is fixed.

## Data

- Settled funding prints, public endpoints, no keys: Binance `fapi/v1/fundingRate`, Bybit `v5/market/funding/history`
  (category linear), OKX `api/v5/public/funding-rate-history` (OKX serves only the last ~3 months).
- Hourly candles (close = mark used for PnL, high/low for the liquidation check): Binance spot `api/v3/klines`, Binance
  USD-M `fapi/v1/klines`, Bybit `v5/market/kline` (spot, linear), OKX `api/v5/market/history-candles` (spot, swap).
- Borrow-rate proxy for the reverse leg: OKX `api/v5/finance/savings/lending-rate-history` (field `rate`, the market
  lending rate). Missing hours or coins -> flat 10 %/yr.
- Recorded (read-only, main TimescaleDB): `arb_funding` (30 s funding/basis snapshots, 3 venues x BTC/ETH/SOL, since
  2026-12-06) as a cross-check of the public history and of basis noise; `pf_book` / `md_book` L1 spreads.
- Data end fixed at 2026-12-21 23:00 UTC.

## Windows (by date)

- dev: 2021-01-01 .. 2023-12-31 (bull 2021, bear 2022, recovery 2023). Bybit spot candles start 2021-07, so Bybit
  pairs start there.
- hold-out: 2024-01-01 .. 2026-12-21. Read once, with the configuration frozen in `out/FROZEN.json` (committed copy
  `FROZEN.json`) before the hold-out run.
- OKX: only the last ~90 days of funding exist on the API -> OKX is reported for that recent window only, next to
  Binance / Bybit over the same days, with the frozen configuration. Not used for any choice.
- Each window starts flat and closes everything at its end (exit costs charged). Signals may use data before the
  window start (warm-up), never after the decision time.

## Universe

- BTC, ETH, SOL.
- 5 alts, chosen on dev data only: Binance USD-M USDT perpetuals with `onboardDate` before 2021-01-01, status TRADING
  today, base not BTC/ETH/SOL/stablecoin, a TRADING Binance spot `<base>USDT` pair; median daily perp quote volume over
  dev >= $100M; ranked by mean settled funding rate over dev; top 5. (Survivorship: delisted coins are not in today's
  exchangeInfo - stated as a bias in the report.)
- Venues: Binance and Bybit (spot and perp on the same venue). A pair exists where both candle series exist.

## Mechanics (per pair, capital 1, not compounded)

- Positive carry: long q spot, short q perp, q = N / spot price, N = 1 / (1 + m), m = 1/3 (perp margin at 3x).
- Reverse carry (V2 only): short q spot (borrowed), long q perp; borrow cost = borrow APR / 8760 x spot notional per
  hour. Same capital formula (conservative).
- Decisions on hourly closes. A position opened at decision time t receives/pays funding prints with ts > t; a
  position closed at t receives/pays prints with ts <= t. Funding = rate x q x perp close at the print hour (print
  times floored to the hour).
- Costs per leg per trade, bps of notional (retail VIP0, `config/fees/*.yaml`, spot pages checked 2026-12-22):
  binance spot 10 / 10 (maker / taker), perp 2 / 5; bybit spot 10 / 10, perp 2 / 5.5; okx spot 8 / 10, perp 2 / 5.
  Base case = taker on both legs plus half-spread; half-spread = max(0.5 bp, recorded median L1 half-spread of the
  coin's Binance perp, rounded up to 0.1) if recorded, else 2 bps; spot assumed the same.
  Sensitivity: maker on both legs, no half-spread (ignores non-fill and leg risk).
- Margin rebalance: when the perp close moved >= 15 % from the reference price, re-split position equity so that spot
  = N' and perp margin = m N' again; trade |q - q'| on both legs at base taker cost; reference := close.
- Liquidation check on each hourly high (short perp) / low (long perp): perp equity at the extreme < maintenance
  (1 % majors BTC/ETH/SOL, 2.5 % alts) x notional -> perp closed at the extreme, liquidation fee 1 % of notional, the
  other leg closed at the close (taker). Counted and reported.
- Idle capital: two accountings, both reported. (a) carry only: idle capital earns 0. (b) with yield: capital earns
  y = 4.5 %/yr whenever flat (in position: the perp margin and the spot leg earn nothing). Excess = (b) - y.

## Rules

- V0 always-on: positive carry from the first hour of the window to its end (one round trip), no tuning.
- V1 switching (positive carry only): signal = sum of settled funding prints over the trailing W days / W x 365
  (APR, known at t). Enter when signal > E_in, exit when signal < E_out.
  Grid: W in {3, 7, 14, 30} days, E_in in {5, 10, 20, 30} %/yr, E_out in {0, E_in / 2}  (32 configurations).
  Choice: the configuration with the highest dev pooled excess (equal-weight portfolio of all dev pairs, base costs);
  ties (within 0.1 %/yr) -> fewer round trips.
- V2 = V1* plus reverse carry when signal < -E_in*, exit when signal > -E_out*. Kept for the hold-out only if it
  raises dev pooled excess over V1*; otherwise reported as a dev-only negative.
- Sensitivities on the hold-out (reported, never used to choose): maker costs, m in {1/2, 1/5}, borrow x2,
  y in {4, 5} %/yr.

## Statistics

- Daily PnL per pair (UTC days), annualised mean = mean x 365; SE = Newey-West (Bartlett, 30-day lag) on daily PnL x
  365; pooled = equal-weight average of the pairs live that day, SE on the pooled daily series (keeps cross-pair
  correlation). Max drawdown of cumulative PnL (fraction of capital). Per-year breakdown. PnL decomposition: funding,
  price/basis, fees + spread, rebalance, borrow, idle yield.

## Verdict (fixed now)

"Credibly better than USDC" = hold-out V1* (or V2* if kept) pooled excess over y >= +1 %/yr with HAC t >= 2, and
excess > 0 on >= 60 % of the hold-out pairs. Then a paper-strategy spec for the F3 runtime is written (no live code).
Otherwise the report states the negative and the regime in which carry did pay.
