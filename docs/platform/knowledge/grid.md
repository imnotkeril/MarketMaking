# Grid

## Mechanics
Ladder of buy orders below and sell orders above a centre; each fill re-arms the opposite level. Profits in ranges,
accumulates inventory in trends. Economically a slow MM with fixed spacing.

## What we measured
Nothing yet. GridBot (owner project) ran paper fills on ticker price once per loop: no queue, no wicks, no fees realism.

## Pitfalls
Trend = growing one-sided inventory (needs inventory cap and trend stop); spacing below 2x fee loses by construction;
re-grid triggers (out of range by 5 %, inactivity, vol change) create path dependence to test.

## Validation recipe
Same honest paper as MM; report per-level fill counts, inventory path, PnL vs buy-and-hold over the same window.

## Sources
`TS/GridBot/core/grid.py`, `strategies/*.py`, `analysis/volatility.py` (vol -> grid params).

## Open questions
Log vs uniform spacing on perps with funding; best rebuild trigger.
