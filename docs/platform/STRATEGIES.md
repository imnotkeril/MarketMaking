# Strategy catalog (F0, 2026-12-07)

One row per strategy idea the platform may host. Sources: inventory (specs-knowledge.md
section 2, archive.md section D, code-projects.md) and S4-S6
measurements. Family notes with mechanics, pitfalls and reading live in [knowledge/](knowledge/README.md).

Columns:
- **Evidence**: what we have measured ourselves. `+` positive line, `-` negative after honest fees, `~` mixed/thin,
  `0` nothing measured yet.
- **Form**: `bot` (autonomous plugin), `assist` (signal/alert in the terminal, human decides), `monitor` (data only),
  `lab` (research study first).
- **Phase**: first phase where it can run (BLUEPRINT section 5).
- Evidence filled in F3-27 from the reports in the repository, the lab board and the exit run of the strategy host (F3-V04). One week, one parameter set and no out-of-sample window cannot show an edge: read the standard errors given.
- The F3-V04 figures are the equity of a paper instance at its last start on 2027-01-01, out of a deposit of 10,000 USD. They have accumulated since mid-December over several builds, with breaks while the PC was off (never 24 h in one piece, longest 19.4 h): they are not one controlled measurement and say nothing about an edge.
- Validation always includes: retail-tier and chosen-tier fees, fills <= printed volume, signal at t acts at t+1,
  trial count logged (DSR), markout for every passive fill.

## 1. Market making and quoting (knowledge/market-making.md)

| ID | Strategy | Core idea | Data | Venue needs | Evidence | Form | Phase | Source |
|---|---|---|---|---|---|---|---|---|
| MM-1 | Spot MM on majors (current engine) | skewed two-sided quotes, inventory and vol-driven spread, signals for skew | L2, trades, own fills | CEX, maker fee <= 0 for a chance | `-` at retail 10 bps (S4); untested with rebates. Ported as plug-in `mm` (F3): same decisions as the old engine on the golden windows (99.9981 % of 3.2 M commands equal, L2 passed); closed loop 8 windows x 2 pairs: net -11.9 bps (BTC) / -11.8 bps (ETH) at retail, order count outside tolerance (L3 not passed). `research/f3_parity/REPORT.md`. F3-V04: `mm-btc` 8,138.71 USD; `mm-eth`, `mm-eth-fast` and `mm-btc-fast` were stopped by their 20 % drawdown guard. After fees the market maker loses money. | bot | F3 (port) | running bot |
| MM-2 | MM fee-tier matrix | where does MM-1 pay if fee = VIP / MM-program rebate, by liquidity class | recorded books/trades, FEES.md | Binance, Bybit, OKX, Gate, MEXC | `~` zero-fee cross > 0 on 0.1-0.3 % of ticks (S6-ARB) | lab | F1 | ROADMAP quick win |
| MM-3 | Long-tail spot MM | wide spreads on thin coins, coin picked by measured edge + markout - fee | screener windows | Gate, MEXC (0 maker pairs) | `~` 1 of 3 coins positive (S4-L01); screener live | bot | F3 | S4-L01, S6 screener |
| MM-4 | Perp MM with funding skew | MM-1 on perps, skew by funding and OI, funding in PnL | L2, trades, funding, mark | Binance/Bybit/OKX perps | `0` | bot | F3 | new |
| MM-5 | Polymarket rewards maker | quote inside the reward band, earn liquidity rewards | PM book, reward pools | Polymarket CLOB | `+` $4-18/day per ~$600 (S4-P01), pm-bot live | bot | running; port F5 | S4-P01, S5 |
| MM-6 | Avellaneda-Stoikov calibrated | reservation price + optimal spread with gamma/kappa/sigma fitted on recorded fills | own fills, book | as MM-1 | `0` (S3-T01 open) | lab -> bot | F4 | GQ strategies 6 |
| MM-7 | Options MM | quote vol surface, delta-hedge in perps | chain, perp | Deribit | `0` | later | later | CHAT-OPT, OPT-TZ |
| MM-8 | Uniswap v3 LP | concentrated liquidity, fees vs LVR | swap/mint/burn logs | EVM | `~` LVR predictable, fee share hard (S4-D01) | bot | F5 | S4-D01 |

## 2. Grid (knowledge/grid.md)

| ID | Strategy | Core idea | Data | Venue needs | Evidence | Form | Phase | Source |
|---|---|---|---|---|---|---|---|---|
| GR-1 | Grid (uniform/log) | ladder of resting orders, sell above buy | trades, L2 | spot or perp, low maker fee | `~` plug-in `grid` on SOL, 65.7 h of 6 segments, one parameter set: +41.89 USD (0.36 standard errors from zero), fees 44 % of gross, 547 maker fills (550 in all) with 5 s markout -0.79 bps; buy-and-hold of the same inventory -24 USD. No evidence of an edge or of its absence (`research/f3_plugins/REPORT.md`); F3-V04: `grid-sol` 10,050.97 USD (funding that settled while the host was down is not booked); Lab H05 (grid, wider spacing, 2026-12-17 board): no evidence, 25 OOS trades, -1.85 bps. | bot | F3 | GridBot `core/grid.py` |
| GR-2 | Pivot / directional grid | grid centred on VWAP/MA pivot, rebuild on range exit, trend stop | OHLC, vol | same | `0` | bot | F3 | GridBot `strategies/*` |

## 3. Order flow and owner setups (knowledge/order-flow.md)

| ID | Strategy | Core idea | Data | Venue needs | Evidence | Form | Phase | Source |
|---|---|---|---|---|---|---|---|---|
| OF-1 | CVD divergence ("balance skew") | price retests old extreme while CVD is far beyond its old extreme -> fade; stop beyond extreme, BE after fees, TP in thirds | aggressor trades, range bars | Binance USD-M BTC | `-` plug-in `cvd_div` on BTC, 65.7 h, one parameter set: -22.73 USD (1.8 standard errors below zero, about -41 USD with taker fills repriced to the trades), 132 fills, fees 2.2 x gross. Leans negative, not a measured loss rate (`research/f3_plugins/REPORT.md`); F3-V04: `cvd-btc` 9,917.40 USD; Lab H06 (larger moves only, 2026-12-17 board): negative, 17 OOS trades, -1.57 bps, CI [-2.72, -0.54]. | bot + assist | F3 | archive D8 |
| OF-2 | Density bounce | limit entries just before a large long-standing resting order; stop behind it; exit if it gets eaten | L2 with order age, tape, avg 5 min volume | Binance perps alts | `0`; Lab H01 (2026-12-17 board): no evidence, 0 OOS trades. | assist -> bot | F3/F4 | archive D1 |
| OF-3 | Level breakout after consolidation | 1-3 h consolidation at a cascaded level, enter on density eaten / tape acceleration | L2, trades, klines, NATR | Binance perps, >= $200M vol coins | `0`; fees vs 0.5-1 % move is the question; Lab H02 (2026-12-17 board): no evidence, 11 OOS trades, -5.28 bps, CI [-11.10, 5.22], DSR 0.209, parity pending. | assist -> bot | F4 | archive D2 |
| OF-4 | False breakout ("закол") | stab beyond level on high cluster volume, close back inside -> fade to range opposite side | footprint, tape | perps | `0`; Lab H04 (2026-12-17 board): no evidence, 30 OOS trades, -11.93 bps, CI [-36.77, 15.01], parity passed. | assist -> bot | F4 | archive D4 |
| OF-5 | Footprint detectors | absorption, exhaustion, stacked imbalance, POC shift | footprint bars | any with aggressor flag | `0`; Lab H03 absorption fade (2026-12-17 board): negative, 107 OOS trades, -5.41 bps, CI [-9.40, -1.71]. | indicator | F2 | archive D7 |
| OF-6 | Spot-perp divergence / leader-follower | follower lags leader (BTC, spot vs perp) | multi-instrument L2/trades | Binance spot + perps | `-` lead IC 0.30-0.35 but 0.1-0.56 bps capture (S4-S01) | assist | F2 | archive D6, S4 |
| OF-7 | Knife / spring dislocation | > 7 % 1-min impulse, spread gap, tape stall | trades, L2 | perps alts | `0` | assist only | F2 | archive D3 |
| OF-8 | Mover scanner | rule windows (x % in y s), min volume, cooldown; add "did the move continue" markouts | tickers / trades | Binance USD-M | `0` | monitor | F1/F2 | Scalping Screener |

## 4. Arbitrage and carry (knowledge/arbitrage-carry.md)

| ID | Strategy | Core idea | Data | Venue needs | Evidence | Form | Phase | Source |
|---|---|---|---|---|---|---|---|---|
| AR-1 | Cross-exchange spot | buy cheap venue, sell dear, pre-funded | multi-venue books | CEX | `-` retail net -63..-164 bps (S6-ARB) | monitor | running | S4-A01, S6-ARB |
| AR-2 | Triangular | 3-leg cycle on one venue | one venue books | CEX | `-` retail -23/-29 bps; zero-fee > 0 ~20 % ticks <= 2.5 bps | monitor | running | S6-ARB |
| AR-3 | Funding carry / basis | long spot + short perp, or perp vs perp across venues | funding, basis | Binance/Bybit/OKX | `~` 0.3-5.1 % APR gross, net -2..+1.5 % (S6-ARB) | lab -> bot | F3 | ARB, AL FundingArb |
| AR-4 | Polymarket calendar spread | nested events, front vs back expiry | PM series | Polymarket | `0`; claims unverified (F13) | lab | F5 | INB |
| AR-5 | Prediction cross-venue | same event Polymarket vs Kalshi | both books | Polymarket, Kalshi | `0` | monitor | F5 | new |

## 5. Statistical arbitrage (knowledge/stat-arb.md)

| ID | Strategy | Core idea | Data | Venue needs | Evidence | Form | Phase | Source |
|---|---|---|---|---|---|---|---|---|
| SA-1 | Cointegrated pairs | z of spread, half-life filter, entry/exit/stop state machine | perp closes, funding | 2-leg perps | `0` in platform; SAP screener works on Binance. Plug-in `pairs` ETH/BTC, 30.7 h, one parameter set: -4.30 USD (0.55 standard errors from zero), 28 fills, fees 1.6 x gross (`research/f3_plugins/REPORT.md`); F3-V04: `pairs-eth-btc` 9,969.71 USD; Lab H07 (exit level, 2026-12-17 board): no evidence, 3 OOS trades, +0.27 bps. Lab H08 (pairs picked walk-forward, 2026-12-23 board): no evidence, 12 OOS trades. Lab S01 (pair scan over 49 perps, in-sample): only nominates candidates. | lab -> bot | F3/F4 | SAP screener |
| SA-2 | Kalman dynamic hedge | live beta, innovation z (scale fix R-03) | 5 m bars | same | `0` | bot | F4 | SAP `kalman.py` |
| SA-3 | Basket / PCA residual | residual vs BTC/ETH/SOL factor | perp panel | perps | `0` | lab | F4 | QP, ARB V2 |
| SA-4 | Rotation BTC/ETH | relative-strength phases | daily | spot | `0` | lab | F4 | archive D13 |

## 6. Directional and systematic (knowledge/directional.md)

| ID | Strategy | Core idea | Data | Venue needs | Evidence | Form | Phase | Source |
|---|---|---|---|---|---|---|---|---|
| DI-1 | Trend / TSMOM | breakout or MA, vol-scaled size, trailing stop | 1 h / 1 d bars | perps | `~` Lab, 2026-12-23 board, retail fees, out of sample: H12 (weekly time-series momentum) no evidence, 6557 trades, +30 bps, CI [-83, +153], PBO 0.97; H13 (channel break) no evidence, 1150 trades, +444 bps, CI [-124, +1194]. The coin list holds surviving coins, which pushes H13 up. | lab | F4 | GQ strategies 3, Nikkei TSMOM |
| DI-2 | Cross-sectional momentum | rank coins by 12-1 or 7-1 momentum, L/S | perp panel | perps | `~` Lab H14 (weekly, 2026-12-23 board): no evidence, 106 weeks, +35 bps, CI [-34, +103]; survivorship risk | lab | F4 | AL 7.1 |
| DI-3 | Knife catcher (Keltner MR) | scale-in at 3/4/5 ATR below EMA20 | bars | spot/perps | `0`; martingale-like tail (F12) | lab | F4 | KC |
| DI-4 | SMC/ICT detectors | FVG, liquidity sweep, session highs/lows as overlays | 1-15 m bars | any | `0`; vocabulary undefined (F11) | indicator | F2 | archive D9, SMC |
| DI-5 | Hour-of-day seasonality | intraday return/vol by UTC hour | bars | any | `0` | lab | F4 | Quant School, archive D12 |

Lab hypotheses without a row in this catalog (2026-12-23 board): H09 (return to the week open) negative, H10 (Fibonacci retracement) negative, both retired by their kill rules; H11 (drift after US releases) no evidence.

## 7. Volatility and options (knowledge/options-vol.md) - later layer

| ID | Strategy | Core idea | Data | Venue needs | Evidence | Form | Phase | Source |
|---|---|---|---|---|---|---|---|---|
| OV-1 | VRP / short vol hedged | sell IV > RV, delta-hedge | chain, perp | Deribit | `0` | lab | later | GQ 5, OPT-TZ |
| OV-2 | Gamma scalping | long options, rebalance delta | chain, ticks | Deribit | `0` | lab | later | OPT-TZ 2.3.4 |
| OV-3 | Event straddles | premium around FOMC/CPI | chain, calendar | Deribit | `0` | lab | later | INB |
| OV-4 | Vol forecast for MM spread | GARCH/Parkinson input to MM-1 spread | bars | - | `0` | indicator | F4 | Indicator, mfv |

## 8. ML (knowledge/ml.md) - after F4

| ID | Strategy | Core idea | Evidence | Form | Phase | Source |
|---|---|---|---|---|---|---|
| ML-1 | Triple-barrier + meta-labeling on a base setup | ML decides whether to take OF-x signals, not direction | `0` | lab | later | NB labels_and_meta_models |
| ML-2 | GBM direction | features -> 3-class direction | `-` honest acc ~0.45 on SPY (owner project) | lab | later | Stock Prediction ML |

## 9. Suggested first plugins (needs owner yes, see BLUEPRINT section 6)

1. **MM-2 fee-tier matrix (F1)**: answers the open question "does MM pay anywhere with rebates" from data we already record.
2. **OF-1 CVD divergence (F3)**: clean rules, one market, only trades; first directional plugin and first terminal assist.
3. **MM-1 port with A/A parity (F3)**: proves the plugin host.
4. **GR-1 grid (F3)** and **SA-1 pairs (F3/F4)**: reuse owner code, exercise 2-leg paper and funding accrual.
5. **AR-3 funding carry (F3)**: first carry plugin, depends on ADR-P4 funding accrual.
