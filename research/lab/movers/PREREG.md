# INT-P14 pre-registration (written 2026-12-23, before any forward return was computed)

Question: after a perp moves by X % inside a short window, does the move continue over the next 1, 5 and 15 minutes by
more than a 12 bps taker round trip? The answer decides whether a live mover service is worth building.

Seen before this file was written: the schema of `pf_bbo`, the list of recorded symbols in a few 10-minute windows, and
the minutes of BTCUSDT quotes per day (coverage only). No move, no event count and no forward return.

## Rule (`rules.py`)

- Signal at step t: `|price(t) / price(t - W) - 1| >= X`, only if **every** step in [t - W, t] has a price.
- Volume floor: 24 h quote volume (1m klines closed at or before t, all 1440 present) >= 500,000 USDT.
- Cooldown: after an event the same symbol and rule are silent for 900 s (one position at a time, longest horizon).
- Direction: follow the move (up -> buy, down -> sell). Up and down are pooled; separately they are description only.

## Trials

- W in {30, 60, 300} s x X in {0.5, 1, 2, 3} % = 12 rules; horizons H in {1, 5, 15} min. **36 trials** on the recorded
  quotes (the donor's default, 30 s and 3 %, is one of them).
- On klines only W >= 60 s exists: 8 rules x 3 horizons = **24 trials**, the same definitions.
- Nothing else is a trial and nothing is tuned: no threshold, window, horizon or filter is added after this commit.

## Sample 1: recorded quotes (primary)

- `pf_bbo`, `binance_usdm`, every symbol recorded in [2026-12-07, 2026-12-23) UTC. The recorder follows 25 at a time
  (10 fixed, 15 by 24 h volume, so the set changes).
- 1 s grid on the **host receive time**; the last quote of each second; a quote older than 16 s = gap.
- Entry one step (1 s) after the signal: buy at the ask, sell at the bid. Exit H later on the other side.
  Signal price = mid.
- Cost: **net = return between those quotes - 12 bps** (taker fee on both legs plus slippage beyond the top of book; the
  spread is already in the quotes).
- An event with any gap between the signal and the exit is dropped and counted; a crossing whose window touches a gap
  is counted as `dropped_window`.
- Train: 2026-12-07 .. 12-15. Test: 2026-12-16 .. 12-22. Coverage is far below the brief's "about 30 days": the
  recording starts on 12-07 and has long holes (about 8 days of 16).

## Sample 2: 1m klines (longer check)

- Binance USD-M public klines, 2026-10-08 .. 2026-12-06 (60 days, entirely before sample 1).
- The 25 symbols recorded at 2026-12-07 10:00 UTC (list in `data.py`). Signal price = close; entry at the next minute's
  open, exit at the open H later. Cost: 12 + 2 = **14 bps** (klines have no spread).
- Volume floor from the same klines; one warm-up day before the period.

## Primary measure and statistics

- Primary: **mean net bps per event** of a trial.
- 95 % interval and one-sided p (mean <= 0) from a bootstrap that resamples whole UTC days (all coins of a day
  together), 10,000 draws, seed 14. A trial has **enough events** with n >= 30 on >= 4 distinct days.
- Multiple testing: Benjamini-Hochberg over all 36 trials on the test period (a trial without enough events has p = 1).

## Verdict (in code: `stats.verdict`)

- **yes** (build the live service): at least one trial with enough events in train and in test, mean net > 0 in both,
  test q <= 0.05, and, where the klines sample has that trial with enough events, a mean net > 0 there too.
- **no**: not yes, at least one trial has enough events (train and test pooled, or klines), and none of those has mean
  net > 0 with an uncorrected one-sided p <= 0.05.
- **not enough evidence**: everything else.

## Known limits, fixed in advance

- 25 perps chosen by the recorder are not the market; the rotating 15 are there because they had high volume, and the
  klines list is taken at the end of its own period. Some are not crypto (NVDA, XAU, XAG, SKHYNIX, SNDK, SOXL, ...).
- BTCUSDC / ETHUSDC duplicate the USDT pairs; day resampling keeps duplicates together.
- Few days are few clusters: day-bootstrap intervals with 6-7 days are optimistic.
- 1 s entry delay is optimistic for a polling service; latency and market impact are not modelled.
