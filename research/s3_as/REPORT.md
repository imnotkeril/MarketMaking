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
