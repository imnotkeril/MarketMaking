# Python side — PyO3 bridge (SPEC §1.4, §5.3)

Everything in the bot is Rust **except** the two pieces below, which live here
and are called from Rust via [PyO3](https://pyo3.rs):

| File | Role | Called from |
|------|------|-------------|
| `regime_classifier.py` | GMM regime inference (`load_model` + `predict`) | `bot_core::regime::classifier::GmmClassifier` (feature `ml`) |
| `train_regime.py` | Offline trainer → writes the `.joblib` model file | operator (CLI) |
| `phase_space.py` | Offline phase-space clustering for regime discovery | analysis / labeling aid |
| `requirements.txt` | Python deps (numpy, scipy, scikit-learn, joblib) | `pip install` |

The rest of the bot never touches Python: if the `ml` feature is off, or no
model file is configured/found, Rust uses the rule-based fallback
(`regime/rules.rs`) and this directory is irrelevant.

## Contract (must stay in lockstep with `regime/classifier.rs`)

```python
model = regime_classifier.load_model(path)                       # at startup
regime, confidence, spread_mult, size_mult = model.predict(      # every tick
    spread_bps, ofi, momentum, vol_accel, cum_delta_normalized,
)
```
- `regime` ∈ `{"RANGING", "TRENDING", "CHAOTIC"}` (matches `Regime::as_str`)
- `confidence` ∈ `[0, 1]` (GMM posterior of the winning component)
- `spread_mult`, `size_mult`: quoting multipliers, baked into the model at
  train time (kept in sync with `config.yaml -> regime.multipliers`)
- feature order is fixed: `[spread_bps, ofi, momentum, vol_accel, cum_delta_normalized]`

## Quick start

```bash
pip install -r requirements.txt

# No recorded data yet → bootstrap a usable model from a synthetic prior:
python train_regime.py --synthetic --out models/regime_gmm.joblib

# …or train from recorded signal features (CSV with the 5 SPEC columns):
python train_regime.py --data signals.csv --out models/regime_gmm.joblib
```

Then point the bot at it and build with the `ml` feature:

```yaml
# config/config.yaml
regime:
  model_path: "research/regime/models/regime_gmm.joblib"
```

```bash
cargo run -p bot_core --features ml
```

If the model file is missing or any Python call fails, the bot logs a warning
and falls back to the rule classifier — it never crashes on a bad model.

## How the model is built

`train_regime.py`:
1. standardizes the 5-feature vectors,
2. fits a 3-component `GaussianMixture`,
3. un-standardizes the component centroids and labels each
   `RANGING / TRENDING / CHAOTIC` by the §5.3 heuristic (vol/spread → chaotic,
   |momentum| → trending, else ranging),
4. wraps everything (`gmm`, scaler stats, component→regime map, multiplier
   table) into a `RegimeModel` and `joblib.dump`s it.

`phase_space.py` is the numpy/scipy analysis aid: embed a recorded history into
`(imbalance, momentum, vol_accel)` phase space, cluster it (`scipy.cluster.vq`),
and score recurrence density — useful for discovering/validating regimes before
training.
