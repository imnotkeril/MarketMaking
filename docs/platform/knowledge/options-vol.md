# Volatility and options (later layer)

## Mechanics
Variance risk premium (IV vs RV), gamma scalping, skew and term structure, event straddles; delta hedge in perps
with funding as carry cost.

## What we measured
Nothing. Deribit is the assumed primary venue (volume share claim unverified, F22).

## Pitfalls
Short-vol tails hidden by Sharpe; hedge frequency vs fees; convention mismatch across venues; IV solve failures.

## Validation recipe
Chain snapshots with quote age, IV surface arbitrage checks, hedge PnL separated from option PnL.

## Sources
Options APP ТЗ, OPT-CRY digest, VXX Croc course (topics), options primer PDF.

## Open questions
Whether the owner wants options at all before F5 is done.
