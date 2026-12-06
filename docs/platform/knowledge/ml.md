# ML (after F4)

## Mechanics
Use ML as a filter on a base setup (meta-labeling with triple-barrier labels) rather than raw direction prediction.

## What we measured
Owner projects: SPY GBM honest acc ~0.45, AUC ~0.60 after leakage fixes; mfv LSTM/PPO: no edge, method demo.

## Pitfalls
Leakage (global scaler, boundary rows, overlapping targets), accuracy thresholds without payoff/costs (F16).

## Validation recipe
Purged + embargoed CV, nested tuning, permutation importance on holdout, after-cost metrics with CI.

## Sources
`NB/Optimization/ML/ml_pipeline_reference_v2.md`, `labels_and_meta_models/*`, Stock Prediction ML audit.

## Open questions
First base setup to meta-label (OF-1?).
