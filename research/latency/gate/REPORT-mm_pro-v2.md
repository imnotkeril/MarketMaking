# LAT-05c - Latency map of `mm_pro` again, now that `touch` and `cancel_replace` act (BIG-04b)

Same grid as LAT-05b (REPORT-mm_pro.md): 19 blocks x 5 total latencies (250, 50, 10, 5, 2 ms) x BTC + ETH, sizes `1k`
($10k deposit) and `5k` ($100k deposit), the same `mmpro-<size>-<pair>.yaml` (toxic pull + queue keep, at the touch,
fast-path flags on, order budget 23 / 10 s). Code: develop after BIG-04b (73b7fbb, merged e423f34): `mm_pro` now requotes
on the touch (BBO) and sends each requote as one cancel-replace per side and level. 380 runs, 0 failed. The 1kfree
control was not rerun.

## Result

**Below the 0.3 bps mark again.** 250 -> 10 ms net bps per fill (paired per block, mean, sd over blocks, n 19):

| size | pair | LAT-05c (v2) | LAT-05b (v1) |
|---|---|---:|---:|
| 1k | BTC | -0.03 (sd 0.11) | +0.03 (sd 0.19) |
| 1k | ETH | -0.02 (sd 0.12) | -0.08 (sd 0.15) |
| 5k | BTC | -0.02 (sd 0.08) | +0.01 (sd 0.12) |
| 5k | ETH | +0.00 (sd 0.10) | +0.00 (sd 0.12) |

- Cancel-replace is now the main path: 71-80 % of fill notional comes from orders sent as cancel-replace (v1: 0 %).
  The fill notional quoted at the touch stays about the same (73-82 %, v1 75-84 %).
- Fills per block are about the same or slightly higher (ETH 1k +2 %, 5k +11 %, BTC 5k +5 % at 250 ms; BTC 1k -2 %), and
  the cost per fill is unchanged: net -8.65 to -8.85 bps at every latency (v1 -8.68 to -8.85).
- USD per block, 250 -> 10 ms: 1k BTC -1.3 (sd 6.6), ETH -2.5 (sd 9.2); 5k BTC -47 (sd 192), ETH -41 (sd 84). Faster still
  means a few more fills at the same loss, so slightly more USD lost; smaller than in v1 (5k BTC -77, ETH -92).
- Verdict for BIG-05: real cancel-replace does not change the LAT-05b answer. `mm_pro` at the touch is net negative
  (~-8.7 bps of notional per fill, ~-310 USD per 4 h block at 1k and ~-3,000 at 5k) at every latency; 250 -> 10 ms is
  worth < 0.05 bps per fill on both pairs and both sizes. Caveats as in LAT-05b: back-of-queue fill model, no own impact
  (BIG-03), one venue (Binance spot). Speed work stays.

How to repeat: `VOL=mm-lat05c bash run.sh build`, then `for s in 1k 5k; do VOL=mm-lat05c INSTANCE=mmpro-$s
TAG=v2-mmpro-$s bash run.sh 4; done`, then `python analyze.py --tag v2-mmpro-$s && python report.py v2-mmpro-$s`.
`analyze.py` now also reports `cr`, the share of fill notional whose order was the new half of a cancel-replace.

## Tables, 1k

### At the touch and USD (mean over blocks; sd over blocks)

| pair | latency ms | notional / block USD | share of fill notional quoted at the touch | share via cancel-replace | net bps / fill | net USD / block |
|---|---:|---:|---:|---:|---:|---:|
| BTC | 250 | 363,235 | 81.0 % (sd 2.8) | 74.9 % (sd 4.9) | -8.65 (sd 0.10) | -313.9 (sd 63.7) |
| BTC | 50 | 361,777 | 82.3 % (sd 3.0) | 75.3 % (sd 5.0) | -8.70 (sd 0.14) | -314.8 (sd 66.1) |
| BTC | 10 | 363,226 | 82.9 % (sd 2.5) | 76.6 % (sd 4.8) | -8.68 (sd 0.12) | -315.2 (sd 66.0) |
| BTC | 5 | 363,097 | 82.9 % (sd 2.4) | 76.5 % (sd 4.9) | -8.69 (sd 0.16) | -315.4 (sd 65.2) |
| BTC | 2 | 363,612 | 83.1 % (sd 2.4) | 77.0 % (sd 5.0) | -8.68 (sd 0.20) | -315.4 (sd 64.4) |
| ETH | 250 | 356,493 | 82.1 % (sd 2.6) | 70.9 % (sd 9.0) | -8.73 (sd 0.15) | -311.2 (sd 57.5) |
| ETH | 50 | 357,987 | 83.7 % (sd 2.4) | 73.4 % (sd 9.7) | -8.76 (sd 0.15) | -313.2 (sd 65.5) |
| ETH | 10 | 358,814 | 83.8 % (sd 2.3) | 75.0 % (sd 10.1) | -8.75 (sd 0.14) | -313.7 (sd 65.8) |
| ETH | 5 | 359,072 | 84.0 % (sd 2.3) | 75.4 % (sd 10.4) | -8.75 (sd 0.14) | -313.8 (sd 66.1) |
| ETH | 2 | 358,996 | 84.3 % (sd 2.5) | 76.0 % (sd 9.9) | -8.75 (sd 0.15) | -314.0 (sd 66.0) |

### Gain from 250 ms, paired per block: mean (replicate sd over blocks, n blocks)

| pair | to ms | net bps / fill | 5 s markout bps | edge bps | fills / block | net USD / block |
|---|---:|---:|---:|---:|---:|---:|
| BTC | 50 | -0.05 (sd 0.13, n 19) | -0.05 (sd 0.13, n 19) | -0.00 (sd 0.02, n 19) | -272.42 (sd 903.95, n 19) | -0.93 (sd 5.27, n 19) |
| BTC | 10 | -0.03 (sd 0.11, n 19) | -0.03 (sd 0.11, n 19) | -0.01 (sd 0.03, n 19) | -100.95 (sd 850.45, n 19) | -1.32 (sd 6.62, n 19) |
| BTC | 5 | -0.04 (sd 0.14, n 19) | -0.04 (sd 0.14, n 19) | -0.00 (sd 0.02, n 19) | -138.68 (sd 856.49, n 19) | -1.47 (sd 6.50, n 19) |
| BTC | 2 | -0.03 (sd 0.16, n 19) | -0.03 (sd 0.16, n 19) | -0.01 (sd 0.03, n 19) | -91.79 (sd 1085.50, n 19) | -1.51 (sd 6.79, n 19) |
| ETH | 50 | -0.03 (sd 0.12, n 19) | -0.03 (sd 0.12, n 19) | -0.02 (sd 0.02, n 19) | -44.58 (sd 352.32, n 19) | -2.03 (sd 8.71, n 19) |
| ETH | 10 | -0.02 (sd 0.12, n 19) | -0.02 (sd 0.12, n 19) | -0.02 (sd 0.02, n 19) | +64.26 (sd 393.63, n 19) | -2.49 (sd 9.16, n 19) |
| ETH | 5 | -0.01 (sd 0.11, n 19) | -0.01 (sd 0.11, n 19) | -0.02 (sd 0.03, n 19) | +83.05 (sd 454.54, n 19) | -2.63 (sd 9.53, n 19) |
| ETH | 2 | -0.02 (sd 0.11, n 19) | -0.02 (sd 0.11, n 19) | -0.02 (sd 0.02, n 19) | +68.53 (sd 376.48, n 19) | -2.79 (sd 9.68, n 19) |

## Tables, 5k

### At the touch and USD (mean over blocks; sd over blocks)

| pair | latency ms | notional / block USD | share of fill notional quoted at the touch | share via cancel-replace | net bps / fill | net USD / block |
|---|---:|---:|---:|---:|---:|---:|
| BTC | 250 | 3,459,590 | 73.3 % (sd 2.2) | 74.7 % (sd 3.4) | -8.77 (sd 0.11) | -3,033.8 (sd 161.2) |
| BTC | 50 | 3,489,303 | 74.1 % (sd 2.3) | 76.5 % (sd 3.5) | -8.79 (sd 0.14) | -3,067.0 (sd 300.1) |
| BTC | 10 | 3,506,325 | 74.3 % (sd 2.1) | 77.7 % (sd 3.6) | -8.79 (sd 0.13) | -3,081.0 (sd 348.1) |
| BTC | 5 | 3,506,934 | 74.5 % (sd 2.1) | 77.7 % (sd 3.5) | -8.77 (sd 0.14) | -3,077.1 (sd 344.8) |
| BTC | 2 | 3,511,102 | 74.5 % (sd 2.1) | 78.3 % (sd 3.5) | -8.77 (sd 0.15) | -3,079.5 (sd 353.2) |
| ETH | 250 | 3,312,990 | 74.5 % (sd 1.9) | 74.3 % (sd 7.0) | -8.85 (sd 0.17) | -2,931.2 (sd 137.9) |
| ETH | 50 | 3,355,930 | 75.5 % (sd 1.8) | 77.9 % (sd 7.2) | -8.84 (sd 0.13) | -2,967.4 (sd 71.1) |
| ETH | 10 | 3,360,880 | 75.9 % (sd 1.4) | 79.8 % (sd 7.4) | -8.85 (sd 0.14) | -2,972.7 (sd 63.1) |
| ETH | 5 | 3,371,201 | 75.8 % (sd 1.6) | 80.2 % (sd 7.5) | -8.84 (sd 0.14) | -2,979.8 (sd 60.5) |
| ETH | 2 | 3,377,223 | 76.0 % (sd 1.5) | 80.8 % (sd 7.3) | -8.83 (sd 0.13) | -2,980.8 (sd 54.6) |

### Gain from 250 ms, paired per block: mean (replicate sd over blocks, n blocks)

| pair | to ms | net bps / fill | 5 s markout bps | edge bps | fills / block | net USD / block |
|---|---:|---:|---:|---:|---:|---:|
| BTC | 50 | -0.02 (sd 0.08, n 19) | -0.02 (sd 0.08, n 19) | -0.00 (sd 0.02, n 19) | +1332.37 (sd 5542.91, n 19) | -33.23 (sd 144.60, n 19) |
| BTC | 10 | -0.02 (sd 0.08, n 19) | -0.02 (sd 0.08, n 19) | -0.00 (sd 0.02, n 19) | +1430.63 (sd 6401.08, n 19) | -47.20 (sd 192.11, n 19) |
| BTC | 5 | -0.01 (sd 0.10, n 19) | -0.01 (sd 0.10, n 19) | -0.01 (sd 0.03, n 19) | +1474.58 (sd 6688.62, n 19) | -43.30 (sd 189.54, n 19) |
| BTC | 2 | -0.00 (sd 0.10, n 19) | -0.00 (sd 0.10, n 19) | -0.00 (sd 0.03, n 19) | +1882.11 (sd 6668.26, n 19) | -45.66 (sd 197.49, n 19) |
| ETH | 50 | +0.01 (sd 0.09, n 19) | +0.01 (sd 0.09, n 19) | -0.01 (sd 0.02, n 19) | +836.89 (sd 2229.89, n 19) | -36.17 (sd 78.52, n 19) |
| ETH | 10 | +0.00 (sd 0.10, n 19) | +0.00 (sd 0.10, n 19) | -0.01 (sd 0.02, n 19) | +669.89 (sd 2577.76, n 19) | -41.43 (sd 83.84, n 19) |
| ETH | 5 | +0.01 (sd 0.10, n 19) | +0.01 (sd 0.10, n 19) | -0.02 (sd 0.02, n 19) | +1029.79 (sd 2428.95, n 19) | -48.57 (sd 91.26, n 19) |
| ETH | 2 | +0.02 (sd 0.10, n 19) | +0.02 (sd 0.10, n 19) | -0.01 (sd 0.02, n 19) | +1311.89 (sd 2449.04, n 19) | -49.58 (sd 95.23, n 19) |

