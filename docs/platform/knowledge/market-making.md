# Market making

## Mechanics
Earn the spread by resting on both sides; lose to adverse selection (markout) and inventory moves. PnL = spread
capture + inventory revaluation - fees (+ rebates, + rewards). Reservation price skews by inventory
(Avellaneda-Stoikov), spread widens with volatility and toxicity.

## What we measured (S2-S6)
- Majors at retail maker fee (10 bps Binance VIP0): negative; fees decide the sign (S4 lesson 1).
- Microstructure signals: IC 0.24 at 1 s, capture 0.1-0.56 bps, below fees (S4-S01).
- Long tail (Gate): spreads 28-46 bps, 5 s markout takes back 10-29 bps, 1 of 3 coins positive at 10 bps (S4-L01).
- Polymarket rewards: $4-18/day per ~$600 (S4-P01); pm-bot running since S5.
- Uniswap v3: LVR ~ sigma^2/8 predictable, fee share hard to estimate (S4-D01).

## Pitfalls
Touch is not a fill; queue position decides; simulators err optimistic. Inventory caps and age-out needed. Rebates are
tier-gated by volume you do not have in paper: always print the retail result next to the rebate result.

## Validation recipe
Replay with the honest fill profile, markout at 1/5/30 s, PnL attribution summing to total, A/A noise floor
(> 0.3 bps), fee tiers from FEES.md.

## Sources
`docs/S4_SUMMARY.md`, `research/s4_*`, Wah/Wright/Wellman MM welfare paper (archive `PDF файлы`), GQ strategies 6.

## Open questions
Does MM pay at VIP/MM-program rebates on T2/T3 coins (MM-2 matrix, F1)? Perp MM with funding skew (MM-4)?
