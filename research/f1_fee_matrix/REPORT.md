# F1-08 - MM fee-tier matrix (2026-12-08)

**Question:** where does passive touch quoting pay once fee tiers are applied?
**Answer:** nowhere on the three perp venues, at any tier in `config/fees/`. Paper / public data only.

## Method

- Data: `pf_book` (1 s, touch) + `pf_trades`, exchange clock, 2026-12-07 01:48 -> 15:22 and 23:18 -> 23:42 UTC
  (13.6 h usable, see docs/platform/F1-V01.md). 20 instruments. Liquidity class from the catalog.
- Quoter: the screener's rules (`crates/bot_core/src/screener/metrics.rs`): $q per side at the touch, back of the
  queue, through-prints capped at print size. `replay.py`; `test_replay.py` mirrors the Rust rule tests.
- Per fill: net = edge vs mid + markout(5 s or 30 s) - maker fee. $/day = every instrument of the row quoted 24 h.
- Sensitivities: 250 ms re-quote latency; $1,000 quotes. OKX sizes are contracts (converted by contract size).

## Net by venue x class x tier (bps per fill)

| venue | class | column | tier | maker bps | net 5s | net 30s | $/day q=$100 | net 5s +250ms | net 5s q=$1000 | $/day q=$1000 |
|---|---|---|---|---|---|---|---|---|---|---|
| binance_usdm | T1 | retail | retail | 2 | -3.10 | -3.18 | -6531.1 | -3.22 | -3.14 | -62313 |
| binance_usdm | T1 | VIP-a | vip3 | 1.2 | -2.30 | -2.38 | -4846.8 | -2.42 | -2.34 | -46428 |
| binance_usdm | T1 | VIP-b | vip9 | 0 | -1.10 | -1.18 | -2320.3 | -1.22 | -1.14 | -22601 |
| binance_usdm | T2 | retail | retail | 2 | -3.73 | -3.80 | -2892.0 | -3.92 | -3.92 | -20566 |
| binance_usdm | T2 | VIP-a | vip3 | 1.2 | -2.93 | -3.00 | -2271.7 | -3.12 | -3.12 | -16367 |
| binance_usdm | T2 | VIP-b | vip9 | 0 | -1.73 | -1.80 | -1341.3 | -1.92 | -1.92 | -10068 |
| bybit_linear | T1 | retail | retail | 2 | -3.16 | -3.26 | -4904.6 | -3.32 | -3.26 | -41713 |
| bybit_linear | T1 | VIP-a | pro1 | 0 | -1.16 | -1.26 | -1797.4 | -1.32 | -1.26 | -16116 |
| bybit_linear | T1 | VIP-b | pro6 | 0 | -1.16 | -1.26 | -1797.4 | -1.32 | -1.26 | -16116 |
| bybit_linear | T1 | MM | mm3 | -0.5 | -0.66 | -0.76 | -1020.6 | -0.82 | -0.76 | -9717 |
| bybit_linear | T2 | retail | retail | 2 | -3.96 | -4.16 | -1157.0 | -4.18 | -4.06 | -7950 |
| bybit_linear | T2 | VIP-a | pro1 | 0 | -1.96 | -2.16 | -573.3 | -2.18 | -2.06 | -4032 |
| bybit_linear | T2 | VIP-b | pro6 | 0 | -1.96 | -2.16 | -573.3 | -2.18 | -2.06 | -4032 |
| bybit_linear | T2 | MM | mm3 | -0.6 | -1.43 | -1.62 | -417.8 | -1.65 | -1.53 | -2992 |
| okx_swap | T1 | retail | retail | 2 | -3.14 | -3.22 | -4946.2 | -3.26 | -3.21 | -45777 |
| okx_swap | T1 | VIP-b | vip8 | -1 | -0.14 | -0.22 | -227.6 | -0.26 | -0.21 | -2929 |
| okx_swap | T2 | retail | retail | 2 | -3.94 | -4.17 | -1297.3 | -4.09 | -4.03 | -9573 |
| okx_swap | T2 | VIP-b | vip8 | -1 | -0.94 | -1.17 | -308.4 | -1.09 | -1.03 | -2449 |

Columns: Binance VIP-a/b = VIP3/VIP9; Bybit = Pro1/Pro6, MM = MM3; OKX has only VIP8 in `config/fees`.
Bybit MM1 (-0.2) would be 0.3 bps (T1) / 0.4 bps (T2) worse than MM3.

## Flow before fees

| venue | class | n | spread bps | fills/h/inst | edge | markout 5s | markout 30s | pre-fee 5s ± se | pre-fee 30s |
|---|---|---|---|---|---|---|---|---|---|
| binance_usdm | T1 | 4 | 0.67 | 3124 | +0.21 | -1.32 | -1.40 | -1.10 ± 0.03 | -1.18 |
| binance_usdm | T2 | 6 | 1.88 | 712 | +1.01 | -2.74 | -2.81 | -1.73 ± 0.05 | -1.80 |
| bybit_linear | T1 | 3 | 0.07 | 7281 | +0.13 | -1.28 | -1.39 | -1.16 ± 0.03 | -1.26 |
| bybit_linear | T2 | 2 | 1.64 | 3003 | +0.76 | -2.72 | -2.91 | -1.96 ± 0.07 | -2.16 |
| okx_swap | T1 | 3 | 0.07 | 11067 | +0.12 | -1.27 | -1.34 | -1.14 ± 0.02 | -1.22 |
| okx_swap | T2 | 2 | 1.64 | 1331 | +0.77 | -2.71 | -2.94 | -1.94 ± 0.06 | -2.17 |

"se" = standard error over hourly blocks (it does not cover day-to-day regime risk).

## Per instrument

| venue | symbol | class | spread bps | fills/h | edge | pre-fee 5s | pre-fee 30s |
|---|---|---|---|---|---|---|---|
| binance_usdm | ADAUSDT | T2 | 7.69 | 138 | +3.84 | -1.87 | -2.32 |
| binance_usdm | AVAXUSDT | T2 | 1.74 | 772 | +0.88 | -1.63 | -1.67 |
| binance_usdm | BTCUSDT | T1 | 0.02 | 4531 | +0.01 | -0.95 | -1.03 |
| binance_usdm | DOGEUSDT | T2 | 2.01 | 833 | +1.01 | -1.72 | -1.73 |
| binance_usdm | ETHUSDT | T1 | 0.07 | 4908 | +0.03 | -0.98 | -1.05 |
| binance_usdm | LINKUSDT | T2 | 1.31 | 1044 | +0.66 | -1.65 | -1.85 |
| binance_usdm | LTCUSDT | T2 | 2.85 | 547 | +1.43 | -1.84 | -1.85 |
| binance_usdm | SOLUSDT | T1 | 1.62 | 1540 | +0.81 | -1.33 | -1.52 |
| binance_usdm | SUIUSDT | T2 | 1.69 | 937 | +0.85 | -1.82 | -1.81 |
| binance_usdm | XRPUSDT | T1 | 1.27 | 1519 | +0.63 | -1.59 | -1.63 |
| bybit_linear | BTCUSDT | T1 | 0.02 | 7822 | +0.01 | -0.99 | -1.09 |
| bybit_linear | DOGEUSDT | T2 | 2.01 | 1763 | +1.01 | -2.10 | -2.31 |
| bybit_linear | ETHUSDT | T1 | 0.07 | 10705 | +0.03 | -1.19 | -1.24 |
| bybit_linear | SOLUSDT | T1 | 1.62 | 3317 | +0.81 | -1.68 | -1.96 |
| bybit_linear | XRPUSDT | T2 | 1.27 | 4243 | +0.63 | -1.90 | -2.08 |
| okx_swap | BTC-USDT-SWAP | T1 | 0.02 | 16332 | +0.01 | -1.03 | -1.07 |
| okx_swap | DOGE-USDT-SWAP | T2 | 2.01 | 870 | +1.01 | -1.86 | -2.21 |
| okx_swap | ETH-USDT-SWAP | T1 | 0.07 | 15392 | +0.03 | -1.09 | -1.18 |
| okx_swap | SOL-USDT-SWAP | T1 | 1.62 | 1478 | +0.81 | -1.72 | -1.87 |
| okx_swap | XRP-USDT-SWAP | T2 | 1.27 | 1793 | +0.63 | -1.98 | -2.14 |

## Spot and T3 (screener samples)

`scr_samples`, 2026-12-06 20:30 -> 12-07 23:38 UTC, 1,617 windows, coins with >= 20 fills, 5 s markout. Class here is
by the sampled volume rate (T1 >= $500M/day, T2 >= $20M, else T3).

| venue | class | coins | fills | median pre-fee | pooled pre-fee | pooled 30 s | retail maker | coins net > 0 |
|---|---|---|---|---|---|---|---|---|
| Binance spot | T1 | 2 | 29,400 | -1.50 | -1.48 | -1.60 | 10 | 0 |
| Binance spot | T2 | 15 | 55,672 | -2.08 | -2.29 | -2.20 | 10 | 0 |
| Binance spot | T3 | 5 | 1,123 | -4.13 | -3.66 | -3.95 | 10 | 0 |
| Gate | T1 | 1 | 1,263 | -0.95 | -0.95 | -0.74 | 10 | 0 |
| Gate | T2 | 6 | 1,720 | -0.40 | -0.33 | -0.16 | 10 | 0 |
| Gate | T3 | 147 | 15,932 | -1.62 | -2.13 | -2.98 | 10 | 4 |
| MEXC | T2 | 6 | 2,703 | -0.53 | -0.57 | -0.69 | 0 | 0 |
| MEXC | T3 | 61 | 5,169 | -0.67 | -3.85 | -8.70 | 0 | 28 |

MEXC T3 winners are few windows and few fills each, picked after the fact: candidates to re-sample, not an edge.
Gate's GT discount (9 bps) changes nothing. Spot tiers in `config/fees` have no VIP / MM rows.

## Checks

**Hand check** (`handcheck.py`, binance_usdm ADAUSDT): book before the fill 0.1316 / 0.1317, mid 0.13165, 486,862
ahead of us. A 43,584 sell at 0.1316 only eats queue (no fill). A 200 sell at 0.1315 goes through our bid: fill
200 @ 0.1316 = $26.32, edge +3.80 bps; 5 s later mid 0.13155 -> markout -7.60 bps. All match the replay.

**Reproduction of earlier numbers** (`repro.py`, 1 s books, 5 s markout, before fees):

| data | this replay | earlier |
|---|---|---|
| Binance spot BTC / ETH, 12-07 | -1.32 / -1.50 | screener -1.37 / -1.63; S4-H01 -1.3..-1.8 |
| Gate BTC, S4-L01 recording | -1.33 | majors -1.3..-1.8 |
| Gate MEME / XTEN / ELIZAOS | +4.4 / -7.9 / -4.1 | S4-L01 +4..+17 / -10..-39 / -10..-39 (inventory P&L, 250 ms) |

Majors agree within noise. The Gate long tail agrees in sign only: S4-L01 measured cash + inventory P&L with a cap,
not per-fill markout, and its XTEN / ELIZAOS losses were larger.

## Limits

- 13.6 h of one day. The sign is stable by hour; the size can change with the regime.
- A naive quoter: no signal, no skew, re-quotes once a second. A faster, signal-driven maker faces less adverse
  selection (S4-S01: book imbalance predicts 0.1-0.6 bps). That could close OKX VIP8 T1 (-0.14), not retail (-3.1).
- Queue position is estimated from 1 s snapshots; cancels ahead of us are seen only through the level size.
- Exit cost of leftover inventory and funding are not counted, so real results would not be better than these.

## Reproduce

```
python test_replay.py && python replay.py && python report.py --publish
python repro.py && python handcheck.py
```
