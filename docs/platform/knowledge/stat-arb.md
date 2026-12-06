# Statistical arbitrage

## Mechanics
Trade the mean reversion of a spread between cointegrated instruments: z-score entry, exit near 0, stop on
divergence; hedge ratio static (OLS) or dynamic (Kalman); filter by half-life and Hurst.

## What we measured
Nothing in the platform. Owner's SAP screener (Binance perps) works with 140 tests; review items R-01..R-19.

## Pitfalls
Multiple testing across all pairs (use BH-FDR); full-sample hedge ratio (look-ahead); exit_z without hysteresis
(F6); Kalman z not scale-invariant (R-03); funding on both legs; survivorship of delisted perps.

## Validation recipe
Walk-forward with fixed in-window hedge ratio, costs 4 x (fee + slip) + funding over the holding period, net edge
before entering, FDR across the candidate set.

## Sources
`TS/Statistical Arbitrage Pairs Screener/docs/RULES.md`, `modules/screener/*`.

## Open questions
Daily vs 5 m pairs; basket residual vs pairs.
