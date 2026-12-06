# Directional and systematic

## Mechanics
Trend following (breakouts, MA, TSMOM), cross-sectional momentum, mean reversion (Keltner knife catcher), calendar
effects, pattern detectors (SMC/ICT). Position sized by volatility; edge per trade must clear taker fees + funding.

## What we measured
Nothing in the platform. Owner research: honest SPY ML accuracy ~0.45 (3-class).

## Pitfalls
Same-close fills, forming-bar look-ahead, survivorship, untested post-2005 trend edge, martingale scale-ins (F12),
undefined SMC terms (F11), sessions irrelevant in 24/7 markets unless anchored to UTC opens.

## Validation recipe
Bars from recorder or exchange klines, signal at close t fills at open t+1, funding on perps, DSR with true trial
count, PBO, stress periods (2020-03, 2022-05, 2022-11, 2024-08).

## Sources
GQ strategies 2-4, INB posts (treat as claims), KC docx, Nikkei TSMOM notebook.

## Open questions
Which timeframe the owner cares about beyond scalping (H1/H4 context?).
