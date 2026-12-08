# Order flow and the owner's manual setups

## Mechanics
Read aggressor flow (tape, delta, CVD), resting liquidity (DOM densities, icebergs) and clusters (footprint) to find
where a move starts or fails. Owner workflow: Binance USD-M perps, M5 working timeframe, 144-tick / M1 entries,
CScalp DOM + ATAS footprint (archive.md B).

## Setups (rules in archive.md D)
- CVD divergence on 10-range bars (OF-1): price at the old extreme, CVD far beyond its old extreme -> fade.
- Density bounce (OF-2): density score = size / avg 5-min passing volume, age, touches, round number.
- Breakout after 1-3 h consolidation (OF-3), false breakout (OF-4), knife/spring (OF-7).

## What we measured
Nothing on these setups yet. Related: lead/lag IC 0.30-0.35 but capture under fees (S4-S01).

## Pitfalls
z-score of cumulative CVD is non-stationary (use CVD change); Binance depth diffs give size changes not order ids,
so iceberg/"переставляш" detection is approximate; breakout edge vs taker fees on 0.5-1 % moves; discretionary
vocabulary must be defined numerically before testing.

## Validation recipe
Event replay on recorded aggTrades + depth; entries at t+1 event; taker fees on entries, maker on limit exits; report
per-setup hit rate with CI, expectancy in R and bps after fees, trial count.

## Sources
archive.md C-D, `Плюшки/` CVD cheat sheet, Notion "VA ..." cluster strategies, Scalping Screener engine.

## Open questions
Which setups the owner wants first after OF-1; tick vs range bars for footprint storage.
