# Validation rules (cross-cutting)

1. Hypothesis is written (lab_hypotheses) before the first run; every run is logged; trial count = logged runs.
2. Signal at t acts at t+1 or later; completed bars only; causality perturbation test per feature.
3. Nothing fitted beyond the train window (scalers, hedge ratios, thresholds).
4. Costs are mandatory: fee tier from FEES.md, retail tier printed alongside; funding for perps; slippage through depth.
5. Fills: honest profile (queue, latency, partial, <= printed volume).
6. Statistics: purged walk-forward, block bootstrap CIs, BH-FDR over grids, deflated Sharpe (per-period, raw
   kurtosis, trial variance), PBO via CSCV. Null distributions must have variance (unit test).
7. Report OOS from forward windows only; Sharpe > 3 is a bug until proven otherwise.
8. Do not reuse: GQ `strategy_validation` (F1-F4), BacktestJP bootstrap, AL OOS-as-fitness pipeline (F5).

## Rules as built in the lab (F4, 2026-12-17)

What `research/lab` does today; the numbered rules above are the intent, these are the code.

- **Registry and trials.** `python -m lab new` stores the spec (hash frozen by the first `lab_runs` row). A change is a new file with
  `version: N + 1`, and its parameter sets count as new trials of the family. Failed and aborted runs are trials too, never data.
- **Folds.** One fold = one UTC day, forward only. Train = hours before the test day minus the purge
  (`max(feature window - 1 min, max hold)` from the spec `horizon`, rounded up to hours); embargo 1 h. The parameter set of a
  test day is chosen by the spec `objective` on train only. OOS = chosen sets' test days concatenated.
- **Statistics.** Retail-tier net bps per trade with moving-block bootstrap 95 % CI; DSR with the family trial count and the
  variance of the family's trial Sharpes; PBO via CSCV over the grid; BH q over every evaluated hypothesis on the board;
  minimum detectable effect; capacity. The chosen tier (VIP) is shown beside, never used for the verdict.
- **Verdict.** `evidence` needs ALL of: retail CI above 0, DSR >= 0.95, PBO <= 0.2 (if a grid was tried), q <= 0.10,
  >= 30 OOS trades, engine parity passed (event kind: record of this id@version in `research/lab/parity/result.json`, else
  `pending`) and taker repricing applied (plugin kind). `negative` = CI entirely below 0. Everything else = `no evidence`
  (the usual honest answer).
- **R-08, aux runs.** With `LAB_DSN` set (a scratch database) every run is stored as aux: status `aborted`, `metrics.aux`.
  It counts as a trial but `eval` never pools it, so a scratch run of a registered id cannot become evidence.
- **R-11, deposit bps.** Event-engine hourly series are in bps of the fixed `deposit_usd` (16000), not of trade notional, so
  hours with no trade count as zero and the Sharpe is comparable with plugin runs.
- **R-06, hole exit.** Setups take signals from decision-time data only; the recorder's next hole is not known to a live
  trader. A position still open when the feed drops exits at `hole_exit_ms` (the funding time of the hole), not earlier.
- **Rule 2 repricing.** Taker fills are valued at the worse of the replay price and the first print of their side within 5 s.
  A plugin run whose outputs are missing is flagged `taker_repriced: false` and capped at `no evidence`.
