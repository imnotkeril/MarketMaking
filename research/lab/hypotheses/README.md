# Hypotheses (F4-09)

One file = one hypothesis version, registered with `python -m lab new` (`PYTHONPATH=research`) **before** any engine runs it.
The first `lab_runs` row freezes it in the database: any change after that is a new file with `version: N + 1` in the
same `family`, and its parameter sets count as new trials of that family.

| file | setup | kind | family | sets |
|---|---|---|---|---|
| H01.yaml | density bounce, spot BTC / ETH (archive D1) | event | OF-2-density | 8 |
| H02.yaml | breakout after consolidation at a level (D2) | event | OF-3-breakout | 8 |
| H03.yaml | absorption fade (D7, Cluster Search) | event | OF-5-absorption | 8 |
| H04.yaml | false breakout fade (D4) | event | OF-4-false-break | 8 |
| H05.yaml | grid, wider spacing (F3-21 idea 1) | plugin | GR-1-grid | 6 |
| H06.yaml | cvd_div, larger moves only (F3-21 idea 3) | plugin | OF-1-cvd-div | 4 |
| H07.yaml | pairs, exit level (F3-21 idea 5) | plugin | SA-1-pairs | 4 |

## Format

Required by `lab.registry`: `id`, `version`, `family`, `statement`, `data_spec`, `grid`, `objective`, `exposure`. The whole
document is stored in `lab_hypotheses.spec` and hashed, so every other key below is frozen with it.

- `statement`: first line = short title (what `lab list` shows); then the claim with its numbers and the null.
- `kind`: `event` (Python event engine, F4-04), `plugin` (Rust plugin through `replay`, F4-05), `bars` (closed bars,
  see "Kind `bars`") or `scan` (many candidates tested at once, see "Scans").
- `rules` (event) / `plugin` (plugin): every fixed number is `{value: X, src: "..."}` when it is written in the owner's
  archive or a committed file, or `{value: X, assumed: true, why: "..."}` when nothing gives it (Q-F4-3 default).
- `plugin.paper_cross_fill`: `true` when left out (since 2026-12-23): a resting order also fills when the recorded opposite side
  crosses it (`research/sim_01/REPORT.md`). H05, H06 and H07 version 1 were registered before and stay without. Write `false`, with
  the reason in the spec, only when a run has to match an older one.
- `grid`: `axes: {name: {values: [...], src | assumed + why}}`; the parameter sets are the full product of the axes in
  file order (first axis slowest), `sets` = that count (<= 12; the only exception is `kind: scan`). A parameter set is `{axis: value, ...}` exactly as listed;
  its hash is `lab.registry.params_hash` of that mapping. Plugin values are strings, as in the instance files.
- `objective`: how the train part of a fold picks one parameter set. Statistics come from test parts only (F4-06).
- `horizon`: longest hold and feature look-back, so F4-06 can set purge = max(feature window - 1, horizon), embargo 1 h.
- `exposure`: plan F4 rules 1-5 (queue position, taker price, far densities, sub-second events, quoting / latency).
- `kill`: when the family is retired or parked instead of tried again.
- `prior_look`: what of this data anyone has already seen with these rules (the forward-since-registration window is
  the only one nobody saw).
- Optional, for the reader only (no code reads them): `rationale` (why the effect should exist), `conflicts` (hypotheses or
  running strategies that trade the same thing), `data_gaps` (known holes and what they do to the result), `fixture` (where
  the hand-made example of `known_answer` comes from).

Fees: the verdict uses `retail` (Q-F4-4); the tier under `beside` is shown next to it, never used for the verdict.

## Kind `bars`

For claims on closed bars of 1m to 1d, hourly and daily first of all. The fill, funding and missing-bar rules are in the header of
`research/lab/engine/bars.py`; in short: decided at a close, filled at the next open, always taker with stated slippage, stop
before target, the worse case whenever a bar does not tell the order of events.

Keys the engine needs (a missing or malformed one is an error before anything runs):

```yaml
kind: bars
data_spec: {venue: binance_usdm, instruments: [BTCUSDT, ETHUSDT], interval: 1h, from: "2024-01-01"}  # UTC midnight
engine:
  slippage_bps: {value: 2, assumed: true, why: "..."}   # per fill; no default, 0 must be written out
  funding: settled                                      # default; "none (spot)" switches it off
  fees: {verdict_tier: retail, beside: [vip3]}
  notional_usd: 1000                                    # gross, all legs together
  deposit_usd: 16000
horizon: {feature_window_min: 10080, max_hold_min: 4320}  # look-back the setup gets; longest hold, enforced by the engine
walk_forward: {test_days: 30, train_days: 365}          # train_days optional: default = everything since data_spec.from
```

- `interval` is not a grid axis: another interval is another version of the family.
- Blocks of `test_days` are counted from `data_spec.from`. `python -m lab run H --from .. --to ..` cuts its range into whole
  blocks and stores one run per (block, set); `lab eval` ignores runs that are not exactly one block. The train slice of a block
  ends `max(feature window - 1 min, longest hold)` before it, rounded up to whole hours (days for bars longer than 1h).
- Statistics use an hourly series for bars up to 1h and a daily one for longer bars. An objective on the Sharpe ratio has to name
  it: "Sharpe of hourly net P&L" or "Sharpe of daily net P&L".
- A dry run covers at most 48 bars.

The setup is `lab.setups.<id lower>.HYPOTHESIS`, a `lab.engine.bars.BarsHypothesis`:

```python
class Setup(BarsHypothesis):
    def fit(self, train, params):            # selection; sees the train slice of this block and nothing else
        return {"pairs": [...]}              # the state; attributes set on self are lost, the engine works on copies
    def signals(self, data, params, state):  # data.bars["binance_usdm:BTCUSDT"], data.funding[...]: DataFrames
        return [BarSignal(bar=t, legs=(("binance_usdm:BTCUSDT", 0.5), ("binance_usdm:ETHUSDT", -0.5)), key="p1", hold_bars=48),
                BarExit(bar=u, key="p1")]    # bar = open time of the bar whose close decides
    def known_answer(self):                  # a small example worked out by hand, run at every run
        return KnownAnswer(data=..., params=..., trades=({"entry_t": ..., "net_bps": ...},))
```

- `fit` gets empty frames in the first block. Its result is stored with the run (`metrics.fit`). Every instrument it may pick has
  to be listed in `data_spec.instruments`.
- A trade has one or more legs with signed weights. All legs fill at the same bar; fees, slippage and funding are charged per
  leg; P&L is per trade over the gross notional. `stop_px` / `target_px` work for one leg only.
- A bar with volume 0 is no bar. After a contract stops trading the venue keeps serving flat bars without volume; the setup does
  not see them and nothing is filled on them. **A trade that is open when trading ends** stays open until the data of its block
  ends (longest hold plus one day after the block), is then valued at the last close with trades of each leg, pays the exit costs,
  and is reported as `exit_reason: end`, `marked: true` (count: `marked_trades`). It is part of the result, but the exit is a
  valuation, not a fill. A several-leg trade is held whole: the legs that still trade are not closed alone.
- **Gate.** Every run perturbs and removes the future after some bars and checks that the signals before stay the same, and runs
  the known answers of the engine and of the setup. The record is `metrics.gate`, with a hash of the engine and setup files.
  Without a passed gate of one code in all runs the verdict is never `evidence`. What it cannot see: a setup that keeps data in
  module-level variables, or reads anything but its arguments. Don't.
- Shown beside the verdict, never part of it (`metrics.bars`): max drawdown, profit factor, win rate, hour and weekday buckets,
  and the same trades entered at random bars.

## Scans

`kind: scan` tests many candidates at once, for example all pairs of 49 coins. It is the only exception to the limit of 12 sets,
because it makes no claim about trading: **its verdict is always `no evidence`**, whatever the numbers are. It nominates
candidates; trading one needs a hypothesis of kind `bars` that selects inside the train slice.

- The universe is a declared axis, `pair: {pairs_of: [BTCUSDT, ETHUSDT, ...]}` = every unordered pair, "BTCUSDT/ETHUSDT";
  `sets` is the full count, n (n - 1) / 2 times the other axes.
- `python -m lab scan` stores every candidate as one run (`lab.run.record_scan`), so each one counts as a trial of the family. A
  scan that returns fewer, more or other candidates than declared is refused; one that could not be computed is stored as failed.
- `metrics` of a candidate: `p, q, beta, half_life_bars, hurst, net_edge_bps, n_bars`. With several intervals (S01) `q` is over the pairs of one
  interval and `q_all` over every candidate of the scan.
