# DCA-01 report: improved DCA against plain DCA on crypto spot (run 2026-12-23)

**Answer: no.** None of the three versions of improved DCA ended with more money than plain DCA, in training or in the
test. There is no reason to build a paper strategy from it.

The rules are the lead's reading of the owner's DCA project and notebooks; the owner did not confirm them point by point,
so all three versions were tested. Rules, periods and the verdict were fixed in `PREREG.md` before any price was loaded.

## Result

G = (final value improved - final value plain) / money put in: cents per dollar after 24 monthly payments. The threshold
variant was picked in training. Test: 11 coins, 36 start months (2022-01 .. 2024-12), 396 accounts.

| Version (picked variant) | G training | **G test** | 98.3 % interval, resampled markets | Coins with a gain | Verdict |
|---|---|---|---|---|---|
| P, volatility units | -94.2 c | **-5.1 c** | -42.4 .. +12.3 c | 4 of 11 | no |
| N1, as written | -18.8 c | **-1.7 c** | -23.8 .. +1.3 c | 2 of 11 | no |
| N2, as written | -0.6 c | **-0.1 c** | -0.8 .. +0.1 c | 1 of 11 | no |

Plain DCA itself ended at 1.24 per dollar in the test and 4.59 in training.

**How firm is the no.** For N2 the whole interval is below the +1 cent that was asked for. For P and N1 the no comes from the
other half of the rule: no gain in training and none in the test. Their intervals are wide and still contain a gain, so
the study does not prove that they lose; it finds nothing in their favour.

**A yes was almost out of reach for P by design.** The rule asks for a lower end above 0. P keeps about a quarter of the money in
cash, so in a resampled market that rises strongly it must fall far behind plain DCA: that alone makes most of the -42 c (the
timing part spans only -2.8 .. +1.8 c at 98.3 %). The failed interval check of P therefore says little; the lack of a gain in both
periods says more.

## Why: the reserve costs more than the timing earns

G is the sum of two parts: the same average share of cash with no timing at all, and the timing of the buys.

| Test period | G | = idle cash | + timing | Timing, 95 % resampled markets | Average cash share |
|---|---|---|---|---|---|
| P, as written | -6.2 c | -6.1 c | -0.2 c | -1.5 .. +1.7 c | 25 % |
| P, volatility units | -5.1 c | -6.2 c | +1.2 c | -2.1 .. +1.2 c | 25 % |
| N1, as written | -1.7 c | -2.6 c | +0.9 c | -6.5 .. +1.9 c | 7 % |
| N1, volatility units | -9.4 c | -9.4 c | +0.0 c | -6.1 .. +4.2 c | 36 % |
| N2, as written | -0.1 c | -0.0 c | -0.1 c | -0.4 .. +0.1 c | 0.1 % |
| N2, volatility units | +0.03 c | -0.3 c | +0.3 c | -1.3 .. +0.6 c | 0.6 % |

The timing interval is approximate and is not used in the verdict. In the real periods the constant-cash control is matched to
each account, as registered. On the resampled markets it uses one share per variant, the average of the real test accounts, not
one matched to each account and path.

- Buying dips did add about one cent for P (volatility units) and N1, better than at least 95 % of the random-day seeds. That does
  not pay for the waiting money, and on resampled markets the timing part cannot be told from zero.
- N2 spends its reserve within days, so it is plain DCA with more orders.
- P spends little: the 5 % cash is never used, the steps re-arm only near the old high, and most of these coins stayed far below it.

## All trials

10 variants x 2 periods; only the 6 without take profit could lead to a yes. Values in cents per dollar, except the last
three columns. "Random days" is the 95th percentile of 200 seeds. The start-month interval (95 %) is for reference and too narrow.

| Period | Variant | G | Start-month interval | Constant cash | Random days | Median d | Accounts with a gain | Money-weighted return (plain) | Largest shortfall (plain) |
|---|---|---|---|---|---|---|---|---|---|
| training | P as written | -96.7 | -140.1 .. -51.5 | -93.2 | -77.1 | -47.2 | 12 % | 99 % (131 %) | 36 % (49 %) |
| training | P vol units | -94.2 | -135.7 .. -48.4 | -95.6 | -90.8 | -42.6 | 15 % | 100 % (131 %) | 36 % (49 %) |
| training | N1 as written | -18.8 | -25.0 .. -7.5 | -24.9 | -11.8 | -5.0 | 23 % | 128 % (131 %) | 47 % (49 %) |
| training | N1 vol units | -45.1 | -68.5 .. -22.7 | -104.9 | -103.7 | -10.8 | 31 % | 120 % (131 %) | 30 % (49 %) |
| training | N2 as written | -0.6 | -0.8 .. -0.2 | -0.2 | -5.5 | 0.0 | 38 % | 131 % (131 %) | 49 % (49 %) |
| training | N2 vol units | -4.9 | -6.8 .. -1.8 | -3.8 | -7.3 | -0.3 | 34 % | 130 % (131 %) | 49 % (49 %) |
| training | P as written + TP z | -309.8 | -459.4 .. -159.9 | -267.3 | - | -152.2 | 17 % | 26 % (131 %) | 26 % (49 %) |
| training | P as written + TP ma | -304.1 | -446.2 .. -161.6 | -265.3 | - | -147.4 | 17 % | 20 % (131 %) | 25 % (49 %) |
| training | P vol units + TP z | -322.8 | -480.9 .. -163.3 | -289.3 | - | -140.7 | 20 % | 29 % (131 %) | 24 % (49 %) |
| training | P vol units + TP ma | -145.1 | -209.8 .. -70.9 | -161.8 | - | -21.0 | 30 % | 114 % (131 %) | 35 % (49 %) |
| **test** | P as written | -6.2 | -14.8 .. -0.6 | -6.1 | -5.5 | -1.5 | 44 % | 4.3 % (5.8 %) | 28 % (38 %) |
| **test** | P vol units | -5.1 | -13.4 .. +0.4 | -6.2 | -6.0 | -0.5 | 48 % | 5.3 % (5.8 %) | 28 % (38 %) |
| **test** | N1 as written | -1.7 | -3.9 .. -0.8 | -2.6 | -1.8 | -0.4 | 43 % | 5.5 % (5.8 %) | 36 % (38 %) |
| **test** | N1 vol units | -9.4 | -23.3 .. -0.9 | -9.4 | -9.1 | -2.0 | 44 % | 3.6 % (5.8 %) | 24 % (38 %) |
| **test** | N2 as written | -0.1 | -0.2 .. -0.1 | -0.0 | -0.4 | -0.1 | 20 % | 5.7 % (5.8 %) | 38 % (38 %) |
| **test** | N2 vol units | +0.03 | -0.2 .. +0.1 | -0.3 | -0.4 | +0.0 | 52 % | 5.8 % (5.8 %) | 37 % (38 %) |
| **test** | P as written + TP z | -11.1 | -37.0 .. +8.1 | -16.8 | - | +3.5 | 55 % | 11 % (5.8 %) | 19 % (38 %) |
| **test** | P as written + TP ma | -13.4 | -39.2 .. +5.2 | -16.8 | - | +1.2 | 52 % | 9.7 % (5.8 %) | 20 % (38 %) |
| **test** | P vol units + TP z | -8.0 | -35.2 .. +12.1 | -17.6 | - | +8.0 | 60 % | 14 % (5.8 %) | 19 % (38 %) |
| **test** | P vol units + TP ma | -4.4 | -18.7 .. +6.2 | -11.8 | - | +3.1 | 60 % | 16 % (5.8 %) | 26 % (38 %) |

Money-weighted return: median of the accounts, a year. Largest shortfall: how far the value fell below the money put in, mean.

**What improved DCA does give** is a smoother ride: for P the largest shortfall is 28 % instead of 38 %. Any plan that keeps a
quarter in cash does that. The take-profit variants hold 36-65 % cash; in the test they win on coins that kept falling and in the median
account, and lose more on the few coins that rose (XRP, BTC, BNB, XLM). In training the median account loses too (-152, -147, -141
and -21 c), and the mean is below plain DCA in both periods. They
were registered as side cases, and picking one now, after seeing the test, would be choosing by result.

By start year (test, P vol units): -7.9 c for 2022, -13.3 c for 2023, +6.0 c for 2024. The gain appears when the market falls
for the rest of the account, which is what holding cash gives; the timing part was +0.3 c for 2024.

## Sensitivities (test, G in cents)

| Case | P written | P vol | N1 written | N1 vol | N2 written | N2 vol |
|---|---|---|---|---|---|---|
| base | -6.2 | -5.1 | -1.7 | -9.4 | -0.1 | +0.03 |
| cash earns 4 % a year | -5.2 | -4.0 | -1.4 | -7.8 | -0.1 | +0.05 |
| slippage 30 bps | -6.2 | -5.0 | -1.7 | -9.3 | -0.1 | +0.03 |
| 12-month accounts | -2.2 | -1.8 | -1.1 | -3.2 | -0.1 | +0.04 |
| 36-month accounts | -8.6 | -6.7 | -1.6 | -13.1 | -0.1 | +0.12 |
| 100 contributions of starting capital (fixed, see below) | -6.0 | -6.2 | | | | |

None reaches +1 cent. In training every case is negative for every variant (`results/sensitivity.csv`).

## Bug found after the run

The sensitivity "starting capital" added 100 USDT instead of 100 contributions (100,000 USDT). It feeds no verdict. The
frozen code was left as it is; `addendum.py` repeats only this case. Test, P as written / vol units: wrong run -6.2 / -5.1 c, corrected
-6.0 / -6.2 c; training: wrong -96.6 / -94.2 c, corrected -79.6 / -88.3 c.

One change was made before the freeze: amendment 1 in `PREREG.md` (a 4-day hole before one stray last bar of BCCUSDT).

## Limits

- **About one market cycle in the test**, two or three separate 24-month windows. 396 accounts are not 396 observations:
  start months overlap and the coins move together. The resampled markets keep dependence only inside blocks of 180 days.
- The resampled interval is the range of G over reshuffled markets, not an error bar centred on the estimate, and it uses the 10 coins
  alive to the end of the test (without EOS).
- **Coins.** The rule gave exactly 12 coins, every pair listed by 2018-06-01, so the volume ranking left none out. Delisted ones are in:
  BCC (ends 2018-11-15, 3 training accounts) and EOS (ends 2025-05-26). Swaps into successor tokens are not followed. All are
  coins that were large in mid 2018; nothing is said about later ones.
- The mean is moved by the few coins that rose most; the median is shown beside it.
- The random-day control can draw a day on which the reserve is already empty, so it sometimes makes fewer buys. This matters for
  N2, which empties its reserve often; its "better than random" is therefore weak evidence.
- While Z stays at or below -1, two Z buys of P are at least 32 days apart, not 31: as in the source, the buy is checked before the flag is
  cleared.
- `data.py` drops a symbol without a record if the exchange answers HTTP 400 for it. It did not matter here: only one symbol was
  known to the archive alone (NBTUSDT), the exchange still answers for it, and its archive starts in 2022.
- One account per coin: the choice between coins and the rebalancing of the sources are not tested.
- Slippage 10 bps and the 16 % reference volatility are assumptions. The author knew the market's history in outline.

Other deviations from the sources, and their defects that were fixed, are listed in `PREREG.md`.

## Checks

- 47 tests (`tests/`): the ledger adds up on every account and day, a path worked out by hand, thresholds that never trigger equal the constant-cash
  control, planted dips are bought, no gain on a price without drift, future prices never change past buys, sells or splits, and the ledger check
  fails when reserve money is counted twice.
- The largest ledger error of the real run is far below one cent (`ledger_error` in `results/trials.csv`).
- A second, separately written plain-Python calculation of plain DCA, P and N1 (as written) on 4 coins and 3 start months gave the same 36
  final values within 1e-11 USDT (`tests/naive.py`; a test repeats the comparison on synthetic prices). N2 was checked only by its score table, line by line against the notebook's conditions.

## Files and rerun

`PREREG.md`, `FROZEN.json` (hashes), `coins.csv` (coin choice), `signals.py`, `engine.py` (ledger, strategies), `run.py`, `data.py`,
`addendum.py`, `results/`. From the repository root with `PYTHONPATH=research` and `LAB_DATA_DSN` set to a store that holds the bars:

```
python -m lab backfill --market spot --intervals 1d --from 2017-08-01 --to 2026-12-01 --write --symbols BTCUSDT EOSUSDT ETHUSDT BNBUSDT BCCUSDT XRPUSDT ADAUSDT LTCUSDT IOTAUSDT NEOUSDT XLMUSDT QTUMUSDT
python -m dca_01.run run        # about 3 minutes, refuses to start if a hash differs
python -m dca_01.addendum
```

The backfill ends with exit code 1 because it reports the days after the delisting of BCC and EOS as missing; that is expected.
