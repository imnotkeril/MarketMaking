# Lab setup features (F4-10)

Causal inputs for the event hypotheses H01-H04 (F4-11). Every value at time t uses data up to t only; each feature has a
causality test in `research/lab/tests/test_features.py` (random cuts, cuts inside signal bars, prefix equality).

| Module | Feature | Input | Used by |
|---|---|---|---|
| `levels.py` | swing highs / lows (confirmed `right` bars later), levels with touch count, unbroken check, round numbers; `TimedLevels.at_ms` for kline times | klines (OHLC) | H02, H04 |
| `consolidation.py` | range width of the last N bars vs NATR(14), `is_consolidation` | bars | H02 |
| `tape.py` | 60 s volume / trades vs a 30 min base, buy share | prints | H01 (tape spike), H02 |
| `density.py` | density score size / avg 5-min volume, age, touches, hits, traded, eaten / pulled | book level updates or snapshots + prints (LAT-02, F4-14, `pf_book`) | H01, H02 density variant |
| `footprint.py` | epoch-aligned time bars with bid / ask volume per bucket, POC, complete bars only | prints | H03, H04 |
| `absorption.py` | one-sided cell at a wick end, price held, optional book refill | footprint bars (+ as-of book) | H03 |
| `false_breakout.py` | stab beyond a level, above-average volume, POC beyond, close back inside | footprint bars + levels | H04 |

Input shape: `_common.Prints` (ts ms, px, qty, buy); `prints_from_frame` (`lab.data.pf.prints`) and
`prints_from_lat02` (`lab.data.lat02.trades`) convert.

## Differences from the Rust indicators (`crates/bot_core/src/platform/indicators`)

- **density** (`density.rs`): threshold = k x the mean of the last `vol_bars` whole 5-minute slots (H01), Rust
  `Volume` mode = k x volume per minute over a sliding 5 min (Rust k = 5 x this k on a steady tape); median / manual
  modes and `huge` not ported; one exact book level instead of a ladder bucket; Rust touches = `hits` here (aggressor
  prints into the level, 1 s merge), `touches` here = H01's approach rule (within 5 bps after > 20 bps away); Rust
  `since` = `level_age_ms` here, `age_ms` (time above the threshold) is new; `traded`, eaten / pulled are new.
- **footprint** (`footprint.rs`): bucket step may be bps of the bar open (`bucket_bps`); only complete bars are
  published (a print at or after the bar end, or `end_ms`); tick / range bars, diagonal imbalances, stacked runs and
  value area not ported. Same epoch alignment, floor buckets, POC lowest price on a tie.
- **absorption**: no Rust absorption indicator; nearest is `iceberg.rs` (traded >= mult x shown and the level still
  stands). Here the refill is an optional as-of book check; "traded more than shown" is not required.
- **CVD** (`cvd.rs`): not re-implemented; `footprint.Bar.delta` per bar equals Rust `cvd::from_bars` deltas
  (cumulative sum without the daily reset).
- levels, consolidation / NATR, tape acceleration, false breakout: no Rust counterpart.
