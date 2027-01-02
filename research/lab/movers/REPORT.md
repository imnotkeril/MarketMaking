# INT-P14: does a sudden move continue? (run once on 2026-12-23)

Rules, trials, costs and the verdict rule: `PREREG.md`, committed (056f6e0) before the run. All rows: `results/`.

## Answer: **no** - do not build a live mover service that trades with the move

- After a move of 0.5-3 % in 30-300 s the price did **not** continue by more than the 12 bps taker round trip.
- Every one of the 36 trials on recorded quotes and of the 24 trials on klines has a **negative mean net result**
  (quotes, pooled: -69 to -11 bps per event). No trial passed; no trial came close.
- Before any cost the continuation is about zero, or negative after large moves: the best gross figure over a whole
  sample is +9.7 bps (klines, 60 s, 1 %, 5 min; net -4.3, 95 % CI -13.0 .. +3.3), still below the cost.
- One cell out of all train / test / pooled / kline rows with enough events has a positive mean: test period, 30 s,
  3 %, 15 min, +23 bps, n = 95 over 5 days, p = 0.26 (q = 1.00). The same trial is -93 bps in the train period.
  That is noise.
- The two independent samples agree (different periods, different price source).
- Not excluded: for the rare large moves the intervals are wide (upper bound up to +56 bps on quotes, 30 s, 3 %,
  15 min), so a small edge there cannot be ruled out. Nothing points to one.

What this does not say: that an alert is useless to a person who then chooses what to do. It says that following the
move blindly loses the costs or more.

## Data and gaps

| sample | period | symbols | coverage |
|---|---|--:|---|
| recorded quotes (`pf_bbo`, binance_usdm) | 2026-12-07 .. 12-22 (16 days) | 47 over time, 25 at once | 184 h with any quote (7.7 days of 16); 4,568 symbol-hours. No data on 12-09, 12-10, 12-19; partial on most other days |
| 1m klines | 2026-10-08 .. 12-06 (60 days) | 25 | 86,400 of 86,400 bars for every symbol |

- The brief expected about 30 days of quotes; there are 16 calendar days with long holes.
- Events dropped for a gap between signal and exit: at most 97 in any trial on quotes (13 on klines). Crossings whose
  window touched a gap: at most 9. Refused by the 500,000 USDT volume floor: at most 8.
- **25 perps chosen by the recorder are not the market.** 15 of the 25 are there because of high 24 h volume and rotate;
  the klines list was taken at the end of its own period; several are not crypto (NVDA, XAU, XAG, SKHYNIX, SNDK, SOXL).

## How to read the tables

`mean net bps` = per event, follow the move, enter one step later, exit after H. `hit` = share of events with a positive
net result. `95 % CI` = bootstrap over whole days. `train` (12-07..15) and `test` (12-16..22) are the two halves of the
quote sample; `test q` is Benjamini-Hochberg over the 36 test trials. `mid gross` / `gross` = the same path before spread
and fees: what the price itself did after the signal (positive = continued).

## Table 1. Recorded quotes (net of spread and 12 bps), 36 trials

| W, s | X, % | H, min | n | mean net bps | 95 % CI | hit | train | test | test q | mid gross |
|--:|--:|--:|--:|--:|:--:|--:|--:|--:|--:|--:|
| 30 | 0.5 | 1 | 3183 | -12.7 | -15 .. -10 | 0.35 | -12.0 | -13.4 | 1.00 | +1.7 |
| 30 | 0.5 | 5 | 3172 | -17.7 | -22 .. -14 | 0.39 | -18.1 | -17.2 | 1.00 | -3.3 |
| 30 | 0.5 | 15 | 3145 | -16.2 | -22 .. -10 | 0.44 | -14.8 | -17.6 | 1.00 | -1.8 |
| 30 | 1 | 1 | 1411 | -16.8 | -21 .. -12 | 0.35 | -17.2 | -16.2 | 1.00 | -1.8 |
| 30 | 1 | 5 | 1407 | -23.4 | -31 .. -16 | 0.38 | -25.5 | -21.2 | 1.00 | -8.4 |
| 30 | 1 | 15 | 1398 | -12.5 | -33 .. +9 | 0.43 | -12.2 | -12.8 | 1.00 | +2.5 |
| 30 | 2 | 1 | 499 | -10.9 | -20 .. -2 | 0.38 | -6.8 | -14.8 | 1.00 | +5.1 |
| 30 | 2 | 5 | 498 | -36.2 | -65 .. -11 | 0.39 | -40.5 | -32.0 | 1.00 | -20.5 |
| 30 | 2 | 15 | 494 | -44.7 | -83 .. -21 | 0.41 | -54.7 | -35.2 | 1.00 | -28.9 |
| 30 | 3 | 1 | 201 | -24.3 | -47 .. -5 | 0.38 | -27.9 | -20.4 | 1.00 | -7.6 |
| 30 | 3 | 5 | 200 | -49.5 | -96 .. -17 | 0.40 | -59.9 | -38.1 | 1.00 | -32.7 |
| 30 | 3 | 15 | 199 | -37.7 | -130 .. +56 | 0.41 | -93.3 | +23.2 | 1.00 | -21.4 |
| 60 | 0.5 | 1 | 4027 | -14.1 | -15 .. -13 | 0.31 | -15.1 | -13.0 | 1.00 | +0.1 |
| 60 | 0.5 | 5 | 4010 | -16.0 | -19 .. -13 | 0.37 | -19.0 | -13.0 | 1.00 | -1.9 |
| 60 | 0.5 | 15 | 3978 | -15.1 | -24 .. -7 | 0.42 | -21.2 | -8.8 | 1.00 | -0.8 |
| 60 | 1 | 1 | 1825 | -13.2 | -17 .. -10 | 0.34 | -11.1 | -15.3 | 1.00 | +1.7 |
| 60 | 1 | 5 | 1817 | -16.8 | -25 .. -9 | 0.37 | -19.4 | -14.0 | 1.00 | -2.1 |
| 60 | 1 | 15 | 1805 | -25.5 | -44 .. -5 | 0.41 | -38.2 | -12.1 | 1.00 | -10.7 |
| 60 | 2 | 1 | 676 | -15.0 | -20 .. -9 | 0.39 | -17.0 | -13.0 | 1.00 | +0.7 |
| 60 | 2 | 5 | 675 | -23.2 | -43 .. -5 | 0.41 | -45.1 | -1.9 | 1.00 | -7.7 |
| 60 | 2 | 15 | 668 | -27.9 | -80 .. +11 | 0.44 | -48.0 | -8.4 | 1.00 | -12.4 |
| 60 | 3 | 1 | 301 | -14.1 | -34 .. +11 | 0.38 | -10.4 | -17.9 | 1.00 | +2.2 |
| 60 | 3 | 5 | 300 | -46.7 | -90 .. -4 | 0.39 | -60.3 | -32.1 | 1.00 | -30.5 |
| 60 | 3 | 15 | 298 | -68.6 | -137 .. -10 | 0.37 | -99.8 | -35.3 | 1.00 | -52.5 |
| 300 | 0.5 | 1 | 6788 | -14.3 | -15 .. -13 | 0.23 | -15.6 | -13.1 | 1.00 | -0.5 |
| 300 | 0.5 | 5 | 6773 | -14.5 | -17 .. -12 | 0.34 | -15.2 | -13.8 | 1.00 | -0.6 |
| 300 | 0.5 | 15 | 6695 | -14.2 | -21 .. -7 | 0.40 | -18.0 | -10.5 | 1.00 | -0.3 |
| 300 | 1 | 1 | 2897 | -11.4 | -14 .. -8 | 0.34 | -10.8 | -12.0 | 1.00 | +3.0 |
| 300 | 1 | 5 | 2890 | -14.5 | -19 .. -10 | 0.37 | -17.1 | -11.8 | 1.00 | -0.1 |
| 300 | 1 | 15 | 2869 | -11.4 | -21 .. -2 | 0.44 | -17.0 | -5.7 | 1.00 | +3.0 |
| 300 | 2 | 1 | 1253 | -18.2 | -25 .. -11 | 0.34 | -14.0 | -22.6 | 1.00 | -3.1 |
| 300 | 2 | 5 | 1248 | -25.7 | -35 .. -17 | 0.40 | -19.4 | -32.4 | 1.00 | -10.7 |
| 300 | 2 | 15 | 1240 | -24.8 | -38 .. -11 | 0.43 | -20.8 | -29.2 | 1.00 | -9.8 |
| 300 | 3 | 1 | 703 | -25.6 | -34 .. -17 | 0.35 | -27.9 | -23.2 | 1.00 | -10.2 |
| 300 | 3 | 5 | 703 | -32.0 | -47 .. -18 | 0.40 | -26.1 | -37.8 | 1.00 | -16.7 |
| 300 | 3 | 15 | 696 | -17.2 | -51 .. +8 | 0.44 | -4.4 | -30.1 | 1.00 | -2.0 |

## Table 2. 1m klines, 60 days (net of 14 bps), 24 trials

| W, s | X, % | H, min | n | mean net bps | 95 % CI | hit | q | gross |
|--:|--:|--:|--:|--:|:--:|--:|--:|--:|
| 60 | 0.5 | 1 | 12100 | -14.8 | -17 .. -13 | 0.30 | 1.00 | -0.8 |
| 60 | 0.5 | 5 | 12100 | -13.6 | -17 .. -10 | 0.38 | 1.00 | +0.4 |
| 60 | 0.5 | 15 | 12097 | -14.9 | -21 .. -10 | 0.41 | 1.00 | -0.9 |
| 60 | 1 | 1 | 3595 | -14.1 | -19 .. -9 | 0.38 | 1.00 | -0.1 |
| 60 | 1 | 5 | 3595 | -4.3 | -13 .. +3 | 0.43 | 1.00 | +9.7 |
| 60 | 1 | 15 | 3594 | -8.5 | -23 .. +4 | 0.44 | 1.00 | +5.5 |
| 60 | 2 | 1 | 1161 | -22.7 | -37 .. -10 | 0.38 | 1.00 | -8.7 |
| 60 | 2 | 5 | 1161 | -17.9 | -40 .. +4 | 0.45 | 1.00 | -3.9 |
| 60 | 2 | 15 | 1160 | -24.6 | -56 .. +8 | 0.43 | 1.00 | -10.6 |
| 60 | 3 | 1 | 569 | -27.4 | -53 .. -5 | 0.42 | 1.00 | -13.4 |
| 60 | 3 | 5 | 569 | -39.7 | -76 .. -0 | 0.45 | 1.00 | -25.7 |
| 60 | 3 | 15 | 568 | -28.8 | -74 .. +17 | 0.46 | 1.00 | -14.8 |
| 300 | 0.5 | 1 | 32981 | -14.1 | -15 .. -14 | 0.21 | 1.00 | -0.1 |
| 300 | 0.5 | 5 | 32981 | -14.9 | -16 .. -14 | 0.33 | 1.00 | -0.9 |
| 300 | 0.5 | 15 | 32972 | -14.4 | -16 .. -13 | 0.38 | 1.00 | -0.4 |
| 300 | 1 | 1 | 10065 | -13.4 | -15 .. -12 | 0.32 | 1.00 | +0.6 |
| 300 | 1 | 5 | 10064 | -13.4 | -17 .. -10 | 0.39 | 1.00 | +0.6 |
| 300 | 1 | 15 | 10061 | -9.7 | -16 .. -4 | 0.41 | 1.00 | +4.3 |
| 300 | 2 | 1 | 2986 | -16.0 | -23 .. -9 | 0.39 | 1.00 | -2.0 |
| 300 | 2 | 5 | 2986 | -12.3 | -23 .. -4 | 0.43 | 1.00 | +1.7 |
| 300 | 2 | 15 | 2985 | -13.7 | -34 .. +4 | 0.43 | 1.00 | +0.3 |
| 300 | 3 | 1 | 1529 | -13.9 | -22 .. -6 | 0.43 | 1.00 | +0.1 |
| 300 | 3 | 5 | 1528 | -12.1 | -29 .. +4 | 0.44 | 1.00 | +1.9 |
| 300 | 3 | 15 | 1528 | -10.9 | -39 .. +16 | 0.44 | 1.00 | +3.0 |

## Seen after the run, not tested

Several large-move rows have negative gross figures (the price gave back part of a 2-3 % move), for example -29 bps at
30 s / 2 % / 15 min on quotes and -26 bps at 60 s / 3 % / 5 min on klines. Trading **against** the move was not a
pre-registered trial, the intervals are wide, and it would pay spread and fees as well. It is not a result. Testing it
needs a new pre-registration and data not used here.

## Limits and what was not verified

- About 8 covered days in the quote sample and 5-13 event days per trial in it: day-bootstrap intervals are optimistic.
- A 1 s entry delay; a longer latency was not tested. Market impact (it would only make the result worse) and funding
  (negligible over 15 minutes) are not modelled.
- Klines hold trade prices, not quotes; 2 bps stands for the spread.
- Events were not spot-checked by hand against charts; the code is covered by tests with known answers (planted
  continuation found, random walk inside noise, future prices never change past events, gaps, entry at ask / bid).

## Reproduce

From `research/`, with the lab interpreter: `python -m pytest lab/movers/tests -q`, then `python -m lab.movers.study
--fetch` (read-only queries and throttled public klines, about 40 minutes the first time) and `python -m lab.movers.study`
(2.5 minutes from the cache). Quotes older than 30 days are removed from the live table, so a later rerun of sample 1
needs the `.cache/` or an archive copy.
