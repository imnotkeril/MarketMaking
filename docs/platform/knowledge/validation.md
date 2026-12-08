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
