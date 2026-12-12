# BIG-02 - deposit x fee tier scenarios (2026-12-13)

**Question:** what does a bigger deposit change through fees alone, and which tiers would the account really earn?
**Answer today:** the tool works and its fees are checked by hand; the strategy question is open, because `mm` cannot be
replayed yet (F3-15). The tables run the `probe`, a smoke test that loses by design. Paper / recorded data only.

## Run it

```bash
research/big_account/run.sh instances/probe_bybit_linear.yaml 2026-12-12T09:10:00Z 2026-12-12T12:10:00Z --scale-params order_usd
python research/big_account/check.py research/big_account/out/probe_bybit_linear   # every fee again, exit 1 on a difference
```

For `mm` / `mm_pro`: write an instance yaml, list its quote-currency parameters in `--scale-params`; nothing else changes.

- Cell = one full replay. Deposit, `max_position_usd`, `max_order_usd` and the named parameters scale together; order
  counts, collar and loss limits (fractions) do not. All cells see the same rows.
- Tier slots per venue: `config/fees/scenarios/<venue>.yaml` (what the tier asks for); rates: `config/fees/<venue>.yaml`.
- Reachability per venue: volume = window volume extrapolated to 30 days (Hyperliquid 14); maker share = own weighted maker
  volume / weighted 24 h catalog volume of the venue. Conditions a replay cannot see (BNB held) are printed as not checked.
- Several venues: a venue without rates for a slot stays on retail and says so. Different tiers per venue are refused by
  the paper engine until F3-08.

## Tables: `probe`, BTC perp, 2026-12-12 09:10 -> 12:10Z, $200 order per $10k deposit, 50 ms latency

### binance_usdm

| deposit | tier | maker / taker bps | fills (maker) | volume | 30d pace | fees | net PnL | net bps | refused | reachability |
|---|---|---|---|---|---|---|---|---|---|---|
| $10k | retail `retail` | 2.0 / 5.0 | 437 (218) | $71.31k | $17.11M | 24.96 | -24.85 | -3.49 | 0 | reachable: no requirement |
| $10k | vip `vip3` | 1.2 / 3.2 | 437 (218) | $71.31k | $17.11M | 15.69 | -15.58 | -2.19 | 0 | **not reachable**: needs $50M in 30d, run pace $17.11M, 3x short |
| $10k | mm | - | - | - | - | - | - | - | - | not run: Futures LP program exists, rates not read |
| $100k | retail `retail` | 2.0 / 5.0 | 889 (558) | $730.43k | $175.3M | 255.65 | -256.06 | -3.51 | 0 | reachable: no requirement |
| $100k | vip `vip3` | 1.2 / 3.2 | 889 (558) | $730.43k | $175.3M | 160.69 | -161.11 | -2.21 | 0 | not fully checked: 30d volume $175.3M >= $50M; needs 100 BNB held |
| $100k | mm | - | - | - | - | - | - | - | - | not run: Futures LP program exists, rates not read |
| $1M | retail `retail` | 2.0 / 5.0 | 2527 (1629) | $7.22M | $1.73B | 2526.78 | -2554.31 | -3.54 | 0 | reachable: no requirement |
| $1M | vip `vip3` | 1.2 / 3.2 | 2527 (1629) | $7.22M | $1.73B | 1588.26 | -1615.79 | -2.24 | 0 | not fully checked: 30d volume $1.73B >= $50M; needs 100 BNB held |
| $1M | mm | - | - | - | - | - | - | - | - | not run: Futures LP program exists, rates not read |

### bybit_linear

| deposit | tier | maker / taker bps | fills (maker) | volume | 30d pace | fees | net PnL | net bps | refused | reachability |
|---|---|---|---|---|---|---|---|---|---|---|
| $10k | retail `retail` | 2.0 / 5.5 | 963 (590) | $74.36k | $17.85M | 27.89 | -27.9 | -3.75 | 0 | reachable: no requirement |
| $10k | vip `pro1` | 0 / 2.5 | 963 (590) | $74.36k | $17.85M | 9.3 | -9.31 | -1.25 | 0 | **not reachable**: needs $100M in 30d, run pace $17.85M, 6x short |
| $10k | mm `mm1` | -0.20 / 2.5 | 963 (590) | $74.36k | $17.85M | 8.55 | -8.57 | -1.15 | 0 | **not reachable**: needs maker share 0.03 %, maker share about 0.0015 % of the venue |
| $100k | retail `retail` | 2.0 / 5.5 | 3145 (2508) | $756.5k | $181.56M | 283.69 | -288.35 | -3.81 | 0 | reachable: no requirement |
| $100k | vip `pro1` | 0 / 2.5 | 3145 (2508) | $756.5k | $181.56M | 94.56 | -99.23 | -1.31 | 0 | reachable: 30d volume $181.56M >= $100M |
| $100k | mm `mm1` | -0.20 / 2.5 | 3145 (2508) | $756.5k | $181.56M | 87 | -91.66 | -1.21 | 0 | **not reachable**: needs maker share 0.03 %, maker share about 0.0153 % of the venue |
| $1M | retail `retail` | 2.0 / 5.5 | 9528 (7693) | $6.42M | $1.54B | 2406.56 | -2555.4 | -3.98 | 0 | reachable: no requirement |
| $1M | vip `pro1` | 0 / 2.5 | 9528 (7693) | $6.42M | $1.54B | 802.18 | -951.02 | -1.48 | 0 | reachable: 30d volume $1.54B >= $100M |
| $1M | mm `mm1` | -0.20 / 2.5 | 9528 (7693) | $6.42M | $1.54B | 738 | -886.84 | -1.38 | 0 | reachable: maker share about 0.1302 % of the venue >= 0.03 % |

### okx_swap

| deposit | tier | maker / taker bps | fills (maker) | volume | 30d pace | fees | net PnL | net bps | refused | reachability |
|---|---|---|---|---|---|---|---|---|---|---|
| $10k | retail `retail` | 2.0 / 5.0 | 1154 (857) | $66.34k | $15.92M | 23.22 | -23.22 | -3.5 | 0 | reachable: no requirement |
| $10k | vip `vip8` | -1.0 / 2.5 | 1154 (857) | $66.34k | $15.92M | 4.98 | -4.98 | -0.75 | 0 | **not reachable**: needs $1B in 30d, run pace $15.92M, 63x short |
| $10k | mm | - | - | - | - | - | - | - | - | not run: no public MM program found |
| $100k | retail `retail` | 2.0 / 5.0 | 2434 (2024) | $666.91k | $160.06M | 233.42 | -235.87 | -3.54 | 0 | reachable: no requirement |
| $100k | vip `vip8` | -1.0 / 2.5 | 2434 (2024) | $666.91k | $160.06M | 50.02 | -52.47 | -0.79 | 0 | **not reachable**: needs $1B in 30d, run pace $160.06M, 6x short |
| $100k | mm | - | - | - | - | - | - | - | - | not run: no public MM program found |
| $1M | retail `retail` | 2.0 / 5.0 | 5977 (4894) | $6.15M | $1.48B | 2152.74 | -2258.04 | -3.67 | 0 | reachable: no requirement |
| $1M | vip `vip8` | -1.0 / 2.5 | 5977 (4894) | $6.15M | $1.48B | 461.29 | -566.58 | -0.92 | 0 | reachable: 30d volume $1.48B >= $1B |
| $1M | mm | - | - | - | - | - | - | - | - | not run: no public MM program found |

The `10000-retail` cell on Bybit has the same digest and the same `fills.csv` as a plain `replay` of that instance.

## One fill per tier by hand (notional x bps / 10,000; first maker and first taker fill of the $10k run)

| venue | tier | maker fill, USD | fee | taker fill, USD | fee |
|---|---|---|---|---|---|
| binance_usdm | retail 2 / 5 | 190.7108 | 0.038142 | 190.7012 | 0.095351 |
| binance_usdm | vip3 1.2 / 3.2 | 190.7108 | 0.022885 | 190.7012 | 0.061024 |
| bybit_linear | retail 2 / 5.5 | 47.7345 | 0.009547 | 47.7459 | 0.026260 |
| bybit_linear | pro1 0 / 2.5 | 47.7345 | 0 | 47.7459 | 0.011936 |
| bybit_linear | mm1 -0.2 / 2.5 | 47.7345 | **-0.000955** (rebate) | 47.7459 | 0.011936 |
| okx_swap | retail 2 / 5 | 14.3031 | 0.002861 | 14.3031 | 0.007152 |
| okx_swap | vip8 -1 / 2.5 | 14.3031 | **-0.001430** (rebate) | 14.3031 | 0.003576 |

Engine values equal these, and `check.py` finds 0 differences over every fill of every cell. Rates of the venues without a
table (Binance / Gate / MEXC spot, Hyperliquid) are covered by unit tests only.

## What the numbers show

- At $10k no better tier is earned anywhere, even by a strategy that turns its deposit over 50-60 times a day.
- "Reachable" means by volume, not worth it. At $100k Bybit pro1 is earned at the run's pace, but the loss at pro1 is
  ~$800 a day, and the first 30 days are paid at retail (~$2,300 a day): linear extrapolation of 3 h.
- MM1 on Bybit needs ~0.03 % of the venue with altcoins weighted 8x: $100k makes half of it, $1M four times of it.

## What they do not show

- **Nothing about `mm`.** The probe buys at the bid and closes at market: half of its volume is taker, its turnover is set
  by a timer. Volumes, tiers and bps of `mm` will differ.
- **No own impact.** At $1M the probe is 1.0 % (Binance), 3.3 % (Bybit), 1.5 % (OKX) of the recorded BTC volume and its
  orders still fill as if nobody reacted. Loss before fees grows only 0.04-0.23 bps from $10k to $1M: that is the recorded
  book being walked, not impact. Every $1M row is optimistic until BIG-03.
- One 3 h window, one symbol per venue: no error band. 30-day pace and maker share are extrapolations; the venue volume is
  the catalog's of the day of the run (2026-12-13), not of the window.
- No MM column for Binance and OKX: their rates are not public or not read (FEES.md gaps).
- No table for spot venues: `pf_*` has only best quotes for Gate and MEXC, no trades, so a maker fill cannot be simulated.
  Their catalog ids (`gate`, `mexc`) also do not match the fee files (`gate_spot`, `mexc_spot`), so any instance on them
  is refused at start.
