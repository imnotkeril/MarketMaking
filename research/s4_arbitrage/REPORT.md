# S4-A01 - Arbitrage module (cross-exchange spot gaps, spot-perp funding carry)

Separate from MM quoting: both parts are read-only analyses of public / recorded data. Paper only, no keys.
Dashboard: Research page, kind `arbitrage` (`python research/s4_arbitrage/publish.py`).

## (a) Cross-exchange spot gaps - `cross_exchange.py`

Data: recorded L1 of BTC/USDT and ETH/USDT on Binance, Coinbase, Kraken, 2026-11-23..28 (~52 h of overlapping,
non-stale books), 250 ms grid. For each route "buy on A at ask, sell on B at bid":
raw gap = (bid_B - ask_A) / mid; net = raw - taker_A - taker_B (lowest retail tier: Binance 7.5, Coinbase 50,
Kraken 80 bps, from `config/config.yaml` paper.fees); executable = still net-positive 150 ms later; size = L1.
Transfers / inventory rebalancing are ignored, so every number is an upper bound.

| route | fees (bps, both legs) | raw gap > 0, % of time | net > 0, % of time | executable after 150 ms | $/h upper bound |
|---|---:|---:|---:|---:|---:|
| BTC binance -> coinbase | 57.5 | 1.3 | 0.03 | 0.03 % | 0.02 |
| BTC coinbase -> binance | 57.5 | 2.2 | 0.01 | 0.01 % | 0.03 |
| BTC binance <-> kraken | 87.5 | 20-30 | 0 | 0 | 0 |
| ETH binance -> coinbase | 57.5 | 1.5 | 0.18 | 0.18 % | 0.09 |
| ETH coinbase -> binance | 57.5 | 2.4 | 0.23 | 0.22 % | 0.12 |
| ETH binance <-> kraken | 87.5 | 21-26 | 0-0.001 | 0 | 0 |
| any route via kraken + coinbase | 130 | 0.8-1.3 | ~0 | 0 | 0 |
| **zero fees**, BTC kraken -> binance | 0 | 30 | 30 | 26 % | 39.6 |
| **zero fees**, ETH binance -> kraken | 0 | 26 | 26 | 20 % | 68.6 |
| **zero fees**, Binance <-> Coinbase | 0 | 1.3-2.4 | same | 0.9-1.8 % | 1.4-2.5 |

Findings:
- Median raw cross gap is negative (-0.3..-4.3 bps): books on the three venues overlap almost all the time. When a
  gap opens, its median size is 0.3-1.2 bps; the p99 is ~1 bps. The retail round trip costs 57-130 bps, i.e. two
  orders of magnitude more. Only a handful of Binance<->Coinbase ETH episodes in 52 h clear fees, worth cents.
- Kraken's book sits on the "wrong" side of Binance 20-30 % of the time by a fraction of a bp (it lags Binance by
  ~1 s, see S4-S01). With zero fees that is $30-70/h at L1 size - this is the edge that belongs to fee-free,
  co-located takers (and the reason our Kraken quotes get picked off).
- Latency kills ~15-30 % of the zero-fee opportunities already at 150 ms.

## (b) Spot-perp funding / basis carry - `funding_carry.py`

Long spot + short perpetual (delta-neutral); funding history from public Binance / Bybit / OKX endpoints for the last
90 days, 8 h prints. Costs per round trip (both legs, enter + exit): taker 25 bps, maker 19 bps. Capital =
notional + perp margin at 3x (1.33 x notional). "Switching" = hold only while the trailing 3-day mean funding APR
is above 10 %, exit below 0.

| coin | venue | funding APR | negative prints | net APR on capital (always on, maker) | switching | basis now (Binance) |
|---|---|---:|---:|---:|---:|---:|
| BTC | binance | 5.4 % | 10 % | 3.5 % | 1.3 % | -4.7 bps |
| BTC | okx | 5.2 % | 14 % | 3.3 % | 2.0 % | |
| BTC | bybit | 4.7 % | 13 % | 3.0 % | 0 | |
| ETH | binance | 3.9 % | 19 % | 2.3 % | 0 | -4.7 bps |
| ETH | bybit / okx | 3.1-3.3 % | 21-22 % | 1.8-1.9 % | 0 | |
| SOL | binance / okx / bybit | 2.0-3.4 % | 27-40 % | 0.9-2.0 % | -1.4..-0.3 % | -4.6 bps |
| DOGE | binance / okx / bybit | 2.2-5.3 % | 19-36 % | 1.1-3.4 % | -0.02..0.7 % | -6.0 bps |

Findings:
- In this (quiet, slightly bearish) 90-day window funding is a 2-5 % APR, and after costs and the margin buffer the
  carry earns 1-3.5 % on capital - at or below a cash yield, with exchange counterparty risk on two venues.
- Switching on a trailing mean is worse than always-on: funding regimes flip faster than 3 days, and each switch
  pays half a round trip. Positive carry is a bull-market phenomenon (funding 20-50 % APR); it is a state to
  detect, not a constant income.
- The perp currently trades ~5 bps under the index on all four coins (negative basis) - consistent with low funding.

## What this module taught

1. Pure price arbitrage between big venues is a fee and latency game; at retail fees it does not exist. The
   numbers here are the "price list" of that edge: ~0.3-1 bps per episode, minutes per hour, only fee-free.
2. Carry is real but small and regime-dependent; the right tool is a monitor (funding APR, basis, OI) with an alert
   when funding crosses ~15-20 % APR, not an always-on strategy.

## Next ideas

- Long-tail cross-venue gaps (Gate.io vs Binance on coins listed on both) where spreads are tens of bps.
- Funding monitor on the dashboard (live premiumIndex + 30-day funding per venue) with a threshold alert.
- Triangular / stablecoin-pair gaps on one venue (no transfer leg; Binance zero-maker FDUSD pairs).
