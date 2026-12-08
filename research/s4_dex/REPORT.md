# S4-D01 - DEX: Uniswap v3 LP (fees vs LVR) and Hyperliquid order-book paper MM

Public data only: no wallet, no keys, no transactions, no orders. Dashboard: Research page, kind `dex`
(`python research/s4_dex/publish.py`).

## (a) Uniswap v3 LP simulator - `uni_v3_lp.py`

Data: WETH/USDC 0.05 % pool on Ethereum - hourly USD volume from GeckoTerminal (public API), the pool's in-range
liquidity `liquidity()` from one `eth_call` on a public RPC, and Binance ETHUSDC 1-minute closes as the price the
arbitrageurs move the pool to. Window **2026-06-22..2026-12-05 (166 d)**: ETH 1734 -> 1324, sigma 57.5 %/yr,
pool volume $77M/day.

Model, per minute: position of liquidity L on [S/(1+w), S(1+w)] holds x = L(1/sqrt S - 1/sqrt pb) ETH and
y = L(sqrt S - sqrt pa) USDC; fees = minute volume (hour volume split by Binance minute volume) x 5 bps x
L / (L_pool + L) while in range; **LVR** = -(dV - x dS) (Milionis et al. 2022: loss versus the rebalancing
portfolio). A delta-hedged LP earns fees - LVR. Modes: static (set once) and recenter (re-centre when the price
leaves the range; pays 5 bps on the swapped amount + $5 gas). $10k capital.

Model check: full-range LVR 4.40 % APR vs sigma^2/8 = 4.13 % (the closed form for a constant-product pool).

| half-width | mode | in range | recenters | fees APR | LVR APR | costs APR | hedged net APR | fees / LVR | unhedged vs HODL |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 0.5 % | static | 1.6 % | 0 | 129 % | 33 % | 0 | 96 % | 3.9 | +47 % |
| 0.5 % | recenter | 100 % | 3679 | 1179 % | 226 % | 436 % | 517 % | 5.2 | |
| 2 % | recenter | 100 % | 313 | 920 % | 191 % | 43 % | 685 % | 4.8 | |
| 5 % | static | 17 % | 0 | 118 % | 33 % | 0 | 85 % | 3.6 | +43 % |
| 5 % | recenter | 100 % | 54 | 574 % | 131 % | 8 % | 435 % | 4.4 | |
| 25 % | recenter | 100 % | 5 | 160 % | 37 % | 0.8 % | 122 % | 4.3 | +50 % |
| full | static | 100 % | 0 | 18.4 % | 4.4 % | 0 | 14.0 % | 4.2 | +7.6 % |

By month (full range): fees / LVR 2.8-7.3; lowest in the most volatile months (Jun, Nov: LVR grows with sigma^2, fees
only with volume).

Findings:
- **LVR is the easy, reliable part**: it follows sigma^2 / 8 of the position value (x the concentration for a narrow
  range) and the minute replay reproduces the closed form within 7 %.
- **Width is leverage, not edge.** While in range, fees and LVR both scale with L per dollar, so fees / LVR is ~4 at
  every width. A narrow static range is in range 2-17 % of the time and ends as a one-sided ETH bet; a recentred
  narrow range pays its fees back in swap fees + gas (0.5 %: 3679 recenters, costs = 37 % of fees).
- **The fee share is the hard part, and here it is an upper bound.** The pool liquidity is today's snapshot for the
  whole window; two reads a few minutes apart differed by 9 % (1.006M -> 0.916M), and just-in-time (JIT) liquidity that is
  minted around large swaps never shows in a snapshot but takes fees. Fees / LVR ~4 means the pool could hold ~4x
  today's liquidity before hedged LPs break even - the market's equilibrium is lower, so the realistic fee side is
  smaller. A proper answer needs historical tick liquidity (archive node or subgraph key: not available keyless).
- Unhedged, the LP P&L is dominated by the ETH move (-24 % in the window): every static range lost vs USD except via
  fees, and "beat HODL" here only because the fees are overstated by the constant-liquidity assumption.

## (b) Hyperliquid order-book paper MM

Recorder `hl_recorder.py` (public WS): the public `l2Book` stream pushes only every ~12 s (checked 2026-12-05) while
`bbo` is per block (~0.1 s), so a book row = the latest bbo as level 1 + the levels of the latest l2Book behind it;
trades from `trades`. Window **2026-12-05 19:15-22:23Z (3.1 h)**, BTC, ETH, HYPE, NEAR, WIF perps.
Replay: `research/s4_longtail/paper_mm.py --venue hyperliquid` (honest queue rules, 250 ms latency, $100 quotes,
$600 cap). Fees (docs, checked 2026-12-06): base tier perps maker 1.5 / taker 4.5 bps; 0 maker from $500M 14-day
volume; rebates -0.1..-0.3 bps for top maker share.

Fix found on the way: the host clock is ~2.8 s behind the exchanges; HL book rows carry the exchange time and trades
the local receive time, which put prints 2.5 s ahead of the book and doubled the measured adverse selection.
`paper_mm.py` now replays books and trades on the receive clock (Gate rows unchanged: both stamps were local).

| coin | spread | quote | fills | notional | edge | 5 s markout | P&L before fee | net (1.5 bps) | P&L $ |
|---|---:|---|---:|---:|---:|---:|---:|---:|---:|
| BTC | 0.23 bps | touch | 7450 | $427k | -0.44 | -1.32 | -1.48 | -2.98 | -127 |
| BTC | | 5 bps | 352 | $24k | +1.82 | -4.09 | +5.2 | +3.7 | +9 |
| ETH | 0.76 bps | touch | 3465 | $186k | -0.44 | -1.56 | -1.62 | -3.12 | -58 |
| HYPE | 0.33 bps | touch | 4751 | $227k | -0.49 | -1.05 | -2.09 | -3.59 | -82 |
| NEAR | 1.05 bps | touch | 1707 | $104k | -0.67 | -1.90 | -4.86 | -6.36 | -66 |
| WIF | 5.85 bps | touch | 379 | $16k | -0.50 | -1.77 | -7.73 | -9.23 | -15 |
| any | | 10-25 bps | 2-68 | < $5k | | | (noise) | | |

Findings:
- **Hyperliquid majors behave like Binance majors** (S4-H01: -1.3..-1.8 bps before fees): one-tick spreads, negative
  edge at the fill after 250 ms (we are filled when the touch is about to move), -1.5..-2.1 bps per fill before fees
  for BTC / ETH / HYPE. The base 1.5 bps maker fee is 5x smaller than Binance's 7.5 bps, so the net loss is -3 instead
  of -15 bps - still a loss. Even at 0 fee (the >$500M tier) the touch loses.
- **Thinner perps (NEAR, WIF) are worse**, not better: wider spread but -5..-8 bps before fees - the long-tail lesson
  of S4-L01 again.
- Quoting 5 bps away on BTC was +5 bps on 352 fills ($9 in 3 h): a hint worth a longer run, not a result. 10-25 bps
  rows have a handful of fills and their P&L is inventory drift.

## Limits and next

- Uniswap: historical tick liquidity (or the pool's Swap / Mint / Burn events) to replace the constant-L assumption;
  JIT share; per-block LVR with the fee threshold (Milionis et al. 2023) instead of frictionless per-minute.
- Hyperliquid: 3 h only; the recorder runs to ~05:14Z - rerun on the full window; depth behind the bbo is up to
  12 s old; no funding P&L on the perp inventory (small at < $600 and 3 h).
- Fix the host clock (2.8 s behind): the Rust bot's latency / data-age metrics share it.
