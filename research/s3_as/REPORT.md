# S3-T01 Avellaneda-Stoikov quoting

Date 2026-12-12. Paper only. Code: `crates/bot_core/src/quoting/avellaneda.rs` (model + variance estimator, 6 tests),
`quoting/engine.rs` (`spread_and_skew`, `with_avellaneda`, 1 engine test), `config.rs` (`quoting.model`,
`quoting.avellaneda`, env `MM_QUOTING_MODEL`, `MM_AS_*`, validation + 1 test). Default stays `model: linear_skew`.

## Model

Everything in bps of the mid, inventory normalised by the position limit (`q = net / max_position`), so one `gamma`
fits both pairs:

```
reservation offset  r = q * gamma * sigma^2 * tau                       (both sides move by -r, long -> down)
half spread         h = gamma * sigma^2 * tau / 2 + ln(1 + gamma / k) / gamma    clamp [min, max] / 2
```

* `gamma` = `quoting.risk_aversion_gamma` (the knob that was configured but never read; it is used now).
* `sigma^2`: EWMA (half-life 60 s) of the squared log return of the aggregated mid per second, sampled each 500 ms
  cycle; gaps > 10 s restart the return; the model quotes only after 20 samples (~10 s) and the linear model is used
  until then.
* `tau` fixed 60 s. The venue offset (T-06), the touch clamps, toxicity, lead pull, inventory age and the skew cap
  `max_skew_bps` apply exactly as with the linear model. The regime multiplier is NOT applied (sigma is the
  volatility input).

## k fit (fill intensity per venue)

`fit_k.sql` + `fit_k.py`: for each 1 s bucket the first top-of-book mid and the highest / lowest print in that second;
`lambda(delta)` = share of seconds in which a quote `delta` bps from the mid would have been reached (bid and ask
averaged), `delta` 0.25..10 bps. Least squares of `ln lambda = ln A - k delta` on 0.5..6 bps. Fit on the 6 training
windows only (the 2026-12-07 hold-out of S3-B04 is excluded):

| symbol | venue | k per window (d06, d23a, d23b, d26a, d26b, d27) | pooled k (1/bps) | A (1/s) | R2 |
|---|---|---|---:|---:|---:|
| BTC | binance | 0.35 0.95 0.57 0.97 1.20 0.97 | 0.46 | 0.212 | 0.986 |
| BTC | coinbase | 0.15 0.45 0.19 0.77 0.95 0.62 | 0.24 | 0.017 | 0.998 |
| BTC | kraken | 0.25 0.77 0.42 0.83 0.97 0.74 | 0.37 | 0.025 | 0.992 |
| ETH | binance | 0.39 0.87 0.53 0.89 1.02 0.98 | 0.51 | 0.220 | 0.988 |
| ETH | coinbase | 0.21 0.43 0.22 0.58 0.44 0.83 | 0.26 | 0.019 | 0.991 |
| ETH | kraken | 0.24 0.45 0.31 0.54 0.67 0.76 | 0.33 | 0.009 | 0.990 |

Config defaults (ETH/BTC averaged): binance 0.48, coinbase 0.25, kraken 0.35. The exponential fits well (R2 0.99),
but k moves 3x between windows (quiet days ~1, the volatile 2026-12-06 ~0.35): a fixed k is a compromise; the
sigma term carries most of the regime adaptation. Realised sigma on two windows: 0.66-0.84 bps/sqrt(s) (11-26),
1.36-1.47 (12-07). With gamma 0.1, tau 60: half spread 3.1-8.3 bps, skew at the limit 2.6-13 bps, the same range
as the linear model (half 5 bps x regime 1-2.5, skew cap 25).

## Backtest (480 runs: 5 configs x optimistic / honest x 8 windows x 3 warmups x ETH / BTC)

`PROFILES="honest optimistic" sweep.sh as ../s3_as/configs.txt`, tables from `grid_agg.py as --venues`. Net bps is the
mean over the 8 windows of the warmup-mean (realised FIFO P&L - fees). "net $ / 6 h" is the same per window in dollars.
`base` = linear_skew, the best wave-A config (S3-B03 adopted nothing).

Honest profile (the judge):

| config | ETH fills | ETH net bps | vs base | windows | ETH $ / 6 h | BTC fills | BTC net bps | vs base | windows | BTC $ / 6 h |
|---|---:|---:|---:|---|---:|---:|---:|---:|---|---:|
| base | 741 | -15.56 | | | -225 | 455 | -14.67 | | | -211 |
| as_g005 | 1069 | -13.44 | +2.12 | 6/8 | -261 | 611 | -14.08 | +0.60 | 5/8 | -265 |
| as_g01 | 934 | -14.23 | +1.33 | 5/8 | -257 | 615 | -14.65 | +0.02 | 4/8 | -271 |
| as_g02 | 855 | -14.98 | +0.58 | 4/8 | -245 | 571 | -15.89 | -1.22 | 4/8 | -259 |
| as_g01_min6 | 920 | -13.38 | +2.18 | 6/8 | -244 | 575 | -16.18 | -1.51 | 3/8 | -266 |

Optimistic profile: every AS config is within -0.11..+0.04 bps of base (ETH -1.71, BTC -1.45); as_g005 trades 1.6-1.9x
more and loses more dollars, as_g02 trades 0.6-0.7x and loses fewer.

Dollars, ETH + BTC, marked to market (`tune.py as hon mtm`; the realised basis gives the same ranking):

| config | 6 training windows $ | hold-out (12-07) $ |
|---|---:|---:|
| base | -2,352 | -1,123 |
| as_g02 | -2,901 | -1,121 |
| as_g01_min6 | -2,981 | -1,095 |
| as_g01 | -3,068 | -1,125 |
| as_g005 | -3,127 | -1,081 |

## Verdict: not adopted, `linear_skew` stays the default

- The gate as written before the run was "honest net beats base on both symbols", in bps. Read literally **as_g005
  passes it** (+2.12 / +0.60) and as_g01 ties on BTC (+0.02). This is a decision against the literal gate, for the
  reasons below; the dollar argument was made after seeing the numbers.
- as_g005 improves bps per dollar traded while trading 30-41 % more notional, and that flow still loses ~14 bps. Total
  loss grows 33 % on the training windows (-3,127 $ vs -2,352 $), and base ranks first on score and net there.
- The ETH gain leans on one window (d23b +12.1 bps; the other seven average +0.7). Across windows the gain is
  +2.12 +- 1.47 (ETH) and +0.60 +- 0.69 (BTC) standard errors, t = 1.4 and 0.9: not significant even before
  correcting for the 4 AS variants tried.
- On the hold-out as_g005 is 42 $ better in total, yet 3 of its 4 symbol-window bps deltas are negative: no clear sign.
- No config makes money under honest fills; fees dominate, and quoting less beats quoting better. With every config
  losing, a dollar objective also rewards simply trading less, so it does not prove linear_skew is the better model.
- No live A/B proposed. The model stays in the code behind `quoting.model: as`, default off.

## Correction after the S3 review (2026-12-12, docs/review/s3-review.md)

The numbers above are weaker than they look; "not adopted" stands, because it keeps the default.

- **Halted runs (S3R-01).** The -$300 daily-loss kill stopped quoting in 19 of 48 base runs and 27 of 48 as_g005 runs
  (honest). Dollar totals are capped by that limit, above all on the hold-out, and the bps of halted windows (d23b: +12.1)
  compare different hours. Open inventory is not marked after the halt.
- **Replicate noise (S3R-02).** The honest backtest is not deterministic. The same base config gave -14.14 bps (ETH) in the
  S3-B03 sweep and -15.56 here: 1.4 bps, as large as the AS gains.
- **Latency and queue (S3R-03, S3R-04).** Simulated latency adds up per command, which penalises requoting; orders outside
  the recorded book are treated as first in the queue.
- **Model variant (S3R-13).** One fill is 0.1 of the position limit, not 1, so the volatility part of the spread is about
  10x too large relative to the skew. This is a verdict on this variant, not on Avellaneda-Stoikov in general.
- **Rerun (S3-F4, ../s3_backtest/RECHECK.md).** Corrected backtest, marked to market, ETH / BTC: as_g005 +0.76 (sd 0.02) / +1.04 (0.06)
  bps vs base, 8 of 8 windows on both; as_g01 +0.37 / +0.66, 5 of 8. So the per-dollar gain of as_g005 is real in this data, but it
  trades 1.4-1.6x the notional and loses more: -$805 / -$1,052 per 6 h vs -$627 / -$713. "Not adopted" stands for that reason.
