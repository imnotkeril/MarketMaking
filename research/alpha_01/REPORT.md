# ALPHA-01 - can mm_pro's adverse selection be predicted and avoided? (2026-12-22)

**Verdict: negative.** No threshold reaches +1.2 bps gross, and none reaches +0.6 bps on a horizon where adverse selection
lives. The mid move *after* a fill is predictable (LightGBM OOS R^2 0.30 at 100 ms, 0.24 at 1 s), but the fill's markout
from its own price is not (R^2 <= 0, IC 0.00-0.05 at 5 s and 30 s): what moves after the fill is already paid for by the
fill price. Pulling the quotes the model calls most toxic gains at most **+0.04 bps (SE 0.017)** at 5 s, 0 at 30 s and
60 s; that is <= 6 % of a perfect-foresight pull of the same size. The one large dev number (+2.2 bps to the run's end)
is an hours-long drift effect, not toxicity, and the hold-out reversed it (-0.5 bps, 1 of 4 better). Nothing exported to
Rust. The BIG-05 stop line stands. Paper / recorded data only.

## Method (`research/alpha_01/`)
- **Events** = the real fills of `mm_pro` toxkeep, $10k, Binance spot, own impact `full`: the 16 MM-Q01 base runs (= BIG-05
  cells, 8 golden dev windows x ETH, BTC; 100,863 fills, $3.5M) and the 4 BIG-05 hold-out runs (h14a/h14b; 22,331 fills).
- **Features** (48, `features.py`), computed from rows with venue ts <= t_fill - **160 ms** (80 ms market data + 80 ms cancel:
  the latest information on which a quote can still be pulled), signed by the fill side: spread, L1 microprice deviation,
  depth imbalance (1/3/10 levels), Cont OFI level 1 and levels 1-5 over 0.5/2/10 s, queue depletion of our and the far touch
  over 1 s, mid returns 0.5/2/10/60 s, realized vol 5/30 s, print flow imbalance 0.25/1/5/30 s, print intensity (notional,
  count) 1/30 s, last print side/age/price; cross-asset (the other pair's Binance returns, imbalance, OFI, flow);
  cross-venue (Coinbase mid deviation, returns, imbalance); own state (position from earlier fills, fill count 5 s, time
  since last fill); quote distance from the mid (quote price = fill price rounded to the tick away from the impact).
- **Targets**: mid move after the fill dm_h (h = 0.1, 1, 5 s) and markout from the fill price mk_h (5, 30, 60 s, and
  mk_end = to the run's end). mk_end is the fill's exact share of the run's gross: sum(notional x mk_end) equals the engine's
  gross to the cent (d23a ETH -2.4087 bps, BTC -2.2387 bps both ways). Engine markout 5 s differs slightly from ours
  (d23a ETH -1.60 vs -1.45 bps: mid convention), used only as a check.
- **Models**: weighted ridge (closed form, lambda by inner split) and LightGBM (15 leaves, rounds by early stopping on the
  inner split), weights = notional, training targets winsorized at +-20 bps.
- **Walk-forward by UTC day**: test day D (11-26, 11-27, 12-06, 12-07) trains on earlier days only, rows whose target ends
  within 10 min of D's first fill are purged; asserted in `walkforward.split`. OOS = 12 window-pairs, 8 day-pairs.
- **Pull simulation**: a fill whose prediction is below the threshold is removed; d = gross bps of the kept fills - gross
  bps of all, per window-pair; mean, SE over window-pairs. Thresholds = 2-50 % quantiles of the fold's training predictions,
  or absolute (pred < 0, -1, -2, -4 bps). Oracle = removing the realised worst fills of the same notional share.

## Results, dev walk-forward (`out/dev_r2.csv`, `out/dev_pull.csv`)
Prediction, OOS mean over 12 window-pairs (SE):

| target | ridge R^2 | ridge IC | LightGBM R^2 | LightGBM IC |
|---|---:|---:|---:|---:|
| mid move 100 ms | 0.099 (0.009) | 0.14 | **0.300 (0.017)** | 0.54 |
| mid move 1 s | 0.217 (0.023) | 0.38 | **0.242 (0.025)** | 0.41 |
| mid move 5 s | 0.064 (0.011) | 0.20 | 0.043 (0.006) | 0.20 |
| markout 5 s | -0.005 (0.010) | 0.05 | -0.017 (0.008) | 0.02 |
| markout 30 s | -0.007 (0.006) | 0.01 | -0.010 (0.004) | -0.01 |

Pull the 10 % / 20 % most toxic by prediction (d gross bps, SE, window-pairs better of 12; oracle d; share of oracle):

| model / target | eval | pull 10 % | pull 20 % | oracle 10 % | share |
|---|---|---|---|---:|---:|
| ridge / mk 5 s | mk 5 s | **+0.040 (0.017)** 9/12 | +0.034 (0.021) 9/12 | 0.71 | 5.6 % |
| ridge / mk 5 s | mk 30 s | +0.015 (0.037) 6/12 | -0.046 (0.086) 5/12 | 1.63 | 0.9 % |
| LightGBM / mk 5 s | mk 30 s | +0.038 (0.034) 6/12 | +0.031 (0.079) 5/12 | 2.35 | 1.6 % |
| LightGBM / mk 30 s | mk 30 s | -0.024 (0.036) 5/12 | -0.080 (0.066) 6/12 | 1.63 | - |
| LightGBM / mk 30 s | mk 60 s | -0.025 (0.065) 7/12 | -0.127 (0.110) 7/12 | 2.28 | - |
| LightGBM / mk 30 s | mk_end | +2.16 (0.91) 10/12 | +3.18 (1.13) 11/12 | 27.1 | 8 % |
| ridge / mk 5 s | mk_end | -0.81 (1.07) 3/12 | -1.95 (1.63) 3/12 | 25.9 | - |

Absolute thresholds are no better: pred < 0 pulls 70-97 % of the notional (almost every fill is predicted negative), pred < -2 pulls
4-8 % for +0.01 bps. Horizon profile of the LightGBM / mk 30 s pull at 10 % (d bps): 5 s -0.01, 30 s 0.00, 60 s 0.00,
5 min +0.12 (0.12), 30 min +0.23 (0.25), run end +2.28 (1.08). The pulled fills are not more toxic at 30 s (-0.96 vs -0.83
bps for all); the gain appears only over hours, i.e. it is a bet on the window's drift against the inventory, carried by
a first-order counterfactual (the inventory path and skew of the real bot would change), and it was 1 of ~120 rule x
target x eval cells looked at.

## Hold-out (read once, `FROZEN.json` committed first in 957ec0c; `out/holdout_pull.csv`)
LightGBM / mk 30 s trained on all 8 dev windows, thresholds = 10 / 20 % quantiles of its training predictions; h14a/h14b x
ETH, BTC (4 window-pairs, gross of all fills -1.1 bps):

| eval | pull 10 % (pulled 12 %) | pull 20 % (pulled 23 %) |
|---|---|---|
| mk 5 s | +0.026 (0.027) 2/4 | +0.063 (0.076) 3/4 |
| mk 30 s | -0.085 (0.080) 2/4 | -0.129 (0.162) 2/4 |
| mk 60 s | -0.131 (0.101) 1/4 | -0.217 (0.185) 1/4 |
| mk_end (gross) | **-0.51 (1.03) 1/4** | **-1.57 (1.07) 1/4** |

The dev run-end gain does not survive; the short horizons stay at zero.

## Why (reading)
- Fills are already conditioned on the state that makes them toxic: at t - 160 ms the touch imbalance is against the fill in
  most cases (signed L1 imbalance mean -0.78 on d23a), the tox pull of the base removes the cheap part of the flow signal
  (BIG-04, MM-Q01), and what remains predictable is the move after the fill relative to the post-fill mid, which the
  spread capture of that same fill offsets.
- Fraction of the adverse-selection cost predictable OOS, by pulling: <= 6 % of the oracle at 5 s, ~0 % at 30-60 s. In bps:
  +0.04 against the +1.2 needed (30x short), and the hold-out gives the same zero.

## Not done / limits
- Perps book (`pf_book`) features: recorded only from 12-07, so only d07a/d07b of the dev set have it; with one training day
  no walk-forward is possible. Not built.
- Skewing instead of pulling needs the engine (a shifted quote changes which prints fill it); not simulated. Given that the
  fill-level markout is unpredictable, a skew driven by these features has nothing to act on.
- Counterfactual is first order (removed fills only; queue, impact, later quotes and inventory path unchanged).

## Reproduce (from `research/`, read-only DB, lab venv)
`PYTHONPATH=. python -m pytest alpha_01/tests -q` (15 tests, synthetic, no DB) ·
`PYTHONPATH=. python -m alpha_01.run dev` (~15 min, fetches and caches the 10 windows) · `python -m alpha_01.run holdout`.
Needs the git-ignored fills of the main checkout (`research/quoting_q01/out/dev`, `research/big_account/out/capacity_holdout`).
Venv change: `lightgbm 4.7.0` installed into `mm-lab` (`--no-deps`; numpy and scipy were present). Outputs: git-ignored
`research/alpha_01/out/` (1.9 GB, mostly the market-data cache; deletable).
