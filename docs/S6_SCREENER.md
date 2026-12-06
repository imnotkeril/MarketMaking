# S6 screener - first findings (2026-12-06, 1.7 h of sampling)

Where is market making worth it, per coin: the `screener` binary (ADR-S6, ARCHITECTURE section 11) samples coins on
Gate.io, MEXC and Binance (baseline) through public REST for 10-minute windows and simulates a $100 passive quote at
the touch with the S4-L01 queue rules. Rank = net bps per fill = edge vs mid + 5 s markout - maker fee. Dashboard:
`/screener` (API :8084). Paper / public data only.

Run: 2026-12-06 09:00-10:40Z, scratch DB, 154 windows (Gate 66, MEXC 66, Binance 22), 152 coins, $0.71M simulated
fill notional vs $53M market volume in the windows (fills <= volume holds), 1 window flagged `trades_lost`.
Venue clocks are +4.0..4.1 s ahead of the host (the host clock is behind - same as S4).

## Venue medians (coins with any fills; bps per fill)

| venue | coins | >= 20 fills | spread | edge | 5 s markout | 30 s markout | pre-fee | net 5 s | coins net5 > 0 (>= 20 fills) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Binance | 20 | 17 | 2.4 | +1.3 | -2.7 | -3.1 | -1.5 | -11.5 | 0 |
| Gate | 66 | 59 | 7.5 | +3.1 | -3.5 | -2.9 | -0.1 | -10.1 | 0 |
| MEXC | 66 | 30 | 7.7 | +3.4 | -2.4 | -3.6 | -0.1 | -0.1 | 10 |

Correlation of median spread with 5 s markout across coins: -0.90 Binance, -0.89 Gate, -0.62 MEXC.

## Findings

1. **Before fees a touch quote is break-even everywhere** (pre-fee medians -1.5 / -0.1 / -0.1 bps): the edge earned
   is paid back by the 5 s markout almost exactly - the S4-L01 result, now over 150 coins instead of 3.
2. **The fee decides the venue.** At 10 bps maker (Gate VIP0, Binance) no coin with >= 20 fills is positive; MEXC's
   0 bps maker (`makerCommission` = 0 on its spot pairs) turns the same break-even into 10 positive coins.
3. **Wider spread = more adverse selection** (corr -0.9): the best MEXC lines are wide coins whose edge outruns the
   markout (EVAA 58 bps spread, +26.8 edge, -10.6 markout = +16.2; INJ +12.1; ALGO +10.3), but they are one window
   and 22-39 fills each - candidates to re-sample, not results.
4. **Worst lines are wide Gate coins with heavy flow** (AKE 21.6 bps spread, 669 fills, 5 s markout -20.6, net -19.5;
   BSV -17.9; STRK -15.8): many fills and a markout larger than the half-spread - toxic flow.
5. The same coin differs by venue: EVAA is +16.2 on MEXC (58 bps spread, 33 fills) and -15.7 on Gate (11 bps, 473
   fills) - tighter Gate quotes get the informed flow.

## Limits

- 1.7 h and one window per coin so far; the scheduler starts with the highest-volume candidates, so the long tail
  (the S4 target) is mostly not sampled yet - a full rotation of 400 candidates x 2 venues takes ~11 h at 6 slots.
- 1 s book polling: queue position is coarser than S4's 250 ms replay; prints through our price fill up to the
  print's size. 30 s markout needs the fill >= 30 s before the window end.
- Gate fee: the API's pair `fee` field says 0.2 % but is not documented as the maker rate; 10 bps (VIP0) is used.
- Next: let it run >= 24 h for the daily table, add per-coin confidence (fills, windows) to the rank, markout-aware
  quoting on the MEXC candidates (widen after sweeps).
