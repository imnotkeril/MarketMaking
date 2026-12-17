# mm_pro latency map v3: queue position with pro-rata cancels (MM-Q1)

Same grid as v2 (REPORT-mm_pro-v2.md, LAT-05c): `mm_pro` at the touch with real cancel-replace, Binance spot BTC / ETH,
19 blocks of 4 h, latency 250 / 50 / 10 / 5 / 2 ms, sizes `1k` ($10k deposit) and `5k` ($100k), 380 runs. Only the paper
queue model differs: `paper_queue: pro_rata` (MM-Q1, see MM-Q1.md) instead of `cancels_behind` (every earlier run).
`cancels_behind` numbers are the v2 runs: flag off reproduces them bit for bit (same digests, checked on block 1214-12).
Built from commit 5bebce6 (replay volume mm-q1-lat), runs 2026-12-17 10:18-11:31Z, 4 at a time, 380/380 ok.

Both models already put an order that creates a level first and an order that joins a level behind the displayed size
at arrival. `pro_rata` adds: cancels at our price move us up by our share of the level (`d x ahead / shown`), instead of
being all behind us. It is the neutral estimate; all-cancels-ahead is not modelled.

## Verdict

- `pro_rata` is +0.03..+0.10 bps per fill better than `cancels_behind` at every latency, pair and size (paired per
  block, sd 0.04-0.15, n 19), with 2-7 % fewer fills (an order that moves up sooner fills before the touch moves away
  less often against it, and drops out of more adverse prints).
- 250 -> 10 ms under `pro_rata`: 1k BTC -0.047 (sd 0.188), ETH -0.039 (sd 0.090); 5k BTC +0.003 (sd 0.081), ETH -0.010
  (sd 0.072) bps per fill, n 19. Same as `cancels_behind` (-0.029 / -0.016 / -0.017 / +0.004) within sd: speed still
  pays < 0.05 bps per fill, far below the 0.3 bps mark, at every latency down to 2 ms.
- Net stays ~-8.6 to -8.8 bps per fill at every latency: the queue model does not change the LAT-05b / 05c answer for
  `mm_pro` at the touch. The "back of the queue" caveat of v1 / v2 is closed for cancels; remaining caveats: no L3 data
  (queue position is estimated from size changes), book-vs-print alignment of a few ms (a book that shows a trade before
  its print double counts it, optimistic, both models), no own impact (BIG-03), one venue. Speed work stays.

How to repeat: `VOL=mm-q1-lat bash run.sh build`, then `for s in 1k 5k; do VOL=mm-q1-lat INSTANCE=mmpro-$s
TAG=v3-mmpro-$s QUEUE=pro_rata bash run.sh 4; done` (v2 outputs in out/v2-mmpro-<size>), then `python compare_queue.py`.

## Tables (mean over 19 blocks; fills per 4 h run; net bps per fill = 5 s markout - fee, notional weighted)

### 1k

| pair | latency ms | fills cb | fills pr | net bps/fill cb | net bps/fill pr | pr - cb net bps (paired) |
|---|---:|---:|---:|---:|---:|---|
| BTC | 250 | 11609 | 10850 | -8.647 | -8.577 | +0.069 (sd 0.111, n 19) |
| BTC | 50 | 11337 | 10608 | -8.702 | -8.606 | +0.096 (sd 0.060, n 19) |
| BTC | 10 | 11508 | 10667 | -8.676 | -8.624 | +0.052 (sd 0.151, n 19) |
| BTC | 5 | 11471 | 10719 | -8.687 | -8.635 | +0.052 (sd 0.142, n 19) |
| BTC | 2 | 11517 | 10736 | -8.679 | -8.631 | +0.048 (sd 0.120, n 19) |
| ETH | 250 | 8977 | 8489 | -8.731 | -8.678 | +0.053 (sd 0.080, n 19) |
| ETH | 50 | 8932 | 8602 | -8.757 | -8.719 | +0.037 (sd 0.069, n 19) |
| ETH | 10 | 9041 | 8612 | -8.748 | -8.717 | +0.031 (sd 0.067, n 19) |
| ETH | 5 | 9060 | 8644 | -8.746 | -8.692 | +0.054 (sd 0.051, n 19) |
| ETH | 2 | 9045 | 8704 | -8.751 | -8.694 | +0.058 (sd 0.058, n 19) |

250 -> L ms, net bps per fill (L minus 250, paired per block), 1k:

| pair | model | 50 | 10 | 5 | 2 |
|---|---|---|---|---|---|
| BTC | cancels_behind | -0.055 (sd 0.125, n 19) | -0.029 (sd 0.110, n 19) | -0.040 (sd 0.135, n 19) | -0.032 (sd 0.162, n 19) |
| BTC | pro_rata | -0.029 (sd 0.120, n 19) | -0.047 (sd 0.188, n 19) | -0.058 (sd 0.218, n 19) | -0.053 (sd 0.200, n 19) |
| ETH | cancels_behind | -0.025 (sd 0.116, n 19) | -0.016 (sd 0.119, n 19) | -0.015 (sd 0.112, n 19) | -0.020 (sd 0.113, n 19) |
| ETH | pro_rata | -0.041 (sd 0.100, n 19) | -0.039 (sd 0.090, n 19) | -0.014 (sd 0.078, n 19) | -0.016 (sd 0.093, n 19) |

### 5k

| pair | latency ms | fills cb | fills pr | net bps/fill cb | net bps/fill pr | pr - cb net bps (paired) |
|---|---:|---:|---:|---:|---:|---|
| BTC | 250 | 62866 | 60098 | -8.769 | -8.725 | +0.044 (sd 0.057, n 19) |
| BTC | 50 | 64198 | 61411 | -8.790 | -8.729 | +0.061 (sd 0.052, n 19) |
| BTC | 10 | 64296 | 61329 | -8.786 | -8.722 | +0.064 (sd 0.060, n 19) |
| BTC | 5 | 64340 | 61358 | -8.775 | -8.738 | +0.036 (sd 0.080, n 19) |
| BTC | 2 | 64748 | 61779 | -8.771 | -8.734 | +0.037 (sd 0.056, n 19) |
| ETH | 250 | 49196 | 48460 | -8.850 | -8.806 | +0.044 (sd 0.055, n 19) |
| ETH | 50 | 50032 | 49214 | -8.843 | -8.788 | +0.055 (sd 0.042, n 19) |
| ETH | 10 | 49865 | 49215 | -8.846 | -8.815 | +0.031 (sd 0.044, n 19) |
| ETH | 5 | 50225 | 49510 | -8.840 | -8.799 | +0.041 (sd 0.053, n 19) |
| ETH | 2 | 50507 | 49750 | -8.827 | -8.783 | +0.044 (sd 0.042, n 19) |

250 -> L ms, net bps per fill (L minus 250, paired per block), 5k:

| pair | model | 50 | 10 | 5 | 2 |
|---|---|---|---|---|---|
| BTC | cancels_behind | -0.021 (sd 0.081, n 19) | -0.017 (sd 0.077, n 19) | -0.005 (sd 0.098, n 19) | -0.001 (sd 0.098, n 19) |
| BTC | pro_rata | -0.004 (sd 0.068, n 19) | +0.003 (sd 0.081, n 19) | -0.013 (sd 0.086, n 19) | -0.008 (sd 0.078, n 19) |
| ETH | cancels_behind | +0.007 (sd 0.090, n 19) | +0.004 (sd 0.099, n 19) | +0.010 (sd 0.104, n 19) | +0.023 (sd 0.095, n 19) |
| ETH | pro_rata | +0.017 (sd 0.060, n 19) | -0.010 (sd 0.072, n 19) | +0.006 (sd 0.073, n 19) | +0.022 (sd 0.070, n 19) |
