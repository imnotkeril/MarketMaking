# S4-L01 - Long-tail venue market making (Gate.io) vs majors

Public data only (Gate.io public WS: no keys, no orders). Dashboard: Research page, kind `longtail`
(`python research/s4_longtail/publish.py`). Tests: `python research/s4_longtail/test_longtail.py` (connectors + fill rules).

## Setup

- `gate_recorder.py XTEN_USDT MEME_USDT ELIZAOS_USDT BTC_USDT` -> md_book (top 20, <= 4 snapshots/s) and md_trades,
  venue `gate`. Window: **2026-12-05 18:50-22:20Z (3.5 h)**; market volume in it: XTEN $30k, MEME $79k, ELIZAOS $181k,
  BTC $128M.
- `paper_mm.py`: offline replay with the S4-H01 honest rules - order live after 250 ms, post-only on arrival, joins the
  back of the displayed size, prints at our price eat the queue first, a shrinking level moves us up, a print through
  our price fills us **up to the print's size**. $100 quotes, cycle 500 ms, inventory cap $500 with skew. Quote = touch
  (h = 0), touch + 1 tick (`--improve`), or mid -/+ h bps (never inside the touch). Maker fee 10 bps (Gate VIP0 spot,
  0.1 % maker = taker) and 20 bps as a stress case.
- Fix found on the way: the first version filled the whole order on any print through it; on MEME touch+1 the
  simulated fills ($111k) exceeded the market's real volume ($79k). With the cap the sim fills <= 40 % of the volume.
- Fix 2: pandas 3 reads timestamps as microseconds; `paper_mm.py` now converts explicitly to ms (hours were 1000x off).

## Results (3.5 h, maker fee 10 bps)

| coin | spread (median) | quote | fills | notional | edge at fill | 5 s markout | P&L before fee | net (10 bps) | net (20 bps) | P&L $ (10 bps) |
|---|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|
| XTEN | 28 bps | touch | 298 | $6.6k | +11.0 | -22.7 | -22.4 | -32.4 | -42.4 | -21 |
| XTEN | | 50 bps | 95 | $1.8k | +22.6 | -28.8 | -10.4 | -20.4 | -30.4 | -4 |
| MEME | 31 bps | **touch** | 879 | $14.4k | +14.3 | -10.2 | **+16.6** | **+6.6** | -3.4 | **+9.5** |
| MEME | | touch + 1 tick | 1888 | $30.6k | +12.0 | -5.8 | +8.2 | -1.8 | | -5 |
| MEME | | 50 bps | 380 | $6.6k | +15.7 | -11.8 | +5.9 | -4.1 | -14.1 | -3 |
| ELIZAOS | 46 bps | touch | 1144 | $20.0k | +19.6 | -25.3 | -13.5 | -23.5 | -33.5 | -47 |
| ELIZAOS | | 100 bps | 508 | $8.3k | +21.3 | -20.9 | -14.8 | -24.8 | -34.8 | -21 |
| BTC (Gate) | 0.02 bps | touch | 8275 | $488k | -0.1 | -1.2 | -1.3 | -11.3 | -21.3 | -550 |
| BTC (Gate) | | 10 bps | 219 | $4.4k | +4.8 | -8.3 | +14.8 | +4.8 | -5.2 | +2 |

All numbers in bps of filled notional; edge = vs mid at the fill; P&L = cash + inventory at the last mid.

Majors for comparison (S4-H01 honest Rust paper, backtest 6 h windows): ETH -1.8 / BTC -1.3 bps before fees, -16.0 /
-15.0 after the real Binance / Coinbase / Kraken maker fees.

## Findings

- **The long-tail spread is real but mostly paid back to informed flow.** We earn 11-23 bps of edge per fill (vs 0
  on majors where the spread is one tick), and the price moves 10-29 bps against us within 5 s. The difference is
  coin-specific: MEME keeps +4..+17 bps, XTEN and ELIZAOS lose even before fees.
- **Fees decide the sign.** At Gate's retail 10 bps maker fee only one of three coins (MEME at the touch) is
  positive: +6.6 bps on $14k in 3.5 h = $9.5, inside the noise of one evening. At 20 bps nothing with a real sample survives (BTC 25 bps: 12 fills).
- **Wider quotes do not fix adverse selection.** Quoting 25-100 bps from mid gets fewer fills with the same or worse
  markout: the prints that reach a wide quote are the informed ones (sweeps).
- **Improving the touch doubles fills and halves the markout on MEME** but the extra edge is gone: queue position
  versus price - the same trade-off as on majors, one level up.
- **BTC on Gate behaves like BTC anywhere**: a 1-tick spread, -1.3 bps before fees at the touch; the 10-25 bps rows
  have 12-219 fills and are noise.
- Compared to majors, long-tail MM is "less negative before fees and much higher variance": it needs a fee tier
  well under 10 bps (Gate VIP / market-maker programme) and coin selection by measured markout, not by spread.

## Limits and next

- One evening (3.5 h), three coins; the recorder keeps running to ~08:50Z - rerun the grid on the full 14 h before
  drawing conclusions about MEME.
- Queue model sees only the displayed top 20 and our own size is not in the book; no hidden / iceberg orders.
- Next: a coin screener (spread, volume, markout per coin, daily) to pick long-tail pairs by measured toxicity; a
  markout-aware quote (widen after sweeps, pull on large prints).
