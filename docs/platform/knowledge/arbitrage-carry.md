# Arbitrage and carry

## Mechanics
Cross/triangular: a price gap larger than all-in costs (both taker fees, slippage through depth, latency haircut,
transfer). Carry: hold a delta-neutral pair and collect funding or basis.

## What we measured (S4-A01, S6-ARB live run)
- Cross retail net -63..-164 bps, 0 % positive; zero-fee cross > 0 on 0.1-0.3 % of ticks (<= 0.55 bps).
- Binance triangle zero-fee > 0 on ~20 % of ticks (<= 2.5 bps), retail -23/-29 bps.
- Funding 30 d 0.3-5.1 % APR, net carry -2..+1.5 % after costs.

## Pitfalls
Gaps exist mainly when you cannot trade them (stale books, halted withdrawals); funding regime flips; margin
fragmentation across venues; host clock offset 2.8 s distorts "simultaneous" quotes.

## Validation recipe
Walk depth at the target size, both fees, latency haircut, hold-time check (gap still there after 150 ms), funding
accrual at real timestamps.

## Sources
`research/s4_arbitrage`, `research/s6_arbitrage/NOTES.md`, ARCHITECTURE section 12, Klevtsov course topics.

## Open questions
Carry with VIP/rebate fees and perp-perp across venues; Polymarket vs Kalshi same-event spreads (F5).
