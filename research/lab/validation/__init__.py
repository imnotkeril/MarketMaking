"""Lab validation kit (F4-03): honest statistics for trading hypotheses.

numpy + stdlib only. Modules:

- ``splits``      purged walk-forward / purged k-fold splitters with embargo
- ``bootstrap``   Politis-White block length, moving-block bootstrap CI,
                  null-centred p-values, paired delta-CI between two hypotheses
- ``multiple``    Benjamini-Hochberg FDR
- ``sharpe``      per-period Sharpe, PSR, expected max Sharpe, deflated Sharpe
- ``pbo``         probability of backtest overfitting via CSCV
- ``power``       minimum detectable effect at a given power
- ``causality``   perturbation test: a feature at t must not move when data after t changes
"""
from __future__ import annotations

from .bootstrap import (
    BootstrapResult,
    DeltaResult,
    block_bootstrap_ci,
    block_bootstrap_means,
    bootstrap_mean_test,
    delta_ci,
    null_bootstrap_means,
    politis_white_block_length,
)
from .causality import CausalityViolation, assert_causal, causality_violations
from .multiple import bh_fdr
from .pbo import PboResult, pbo_cscv
from .power import mde_mean, mde_sharpe, n_eff_ar1
from .sharpe import (
    deflated_sharpe_ratio,
    expected_max_sharpe,
    probabilistic_sharpe_ratio,
    sharpe_moments,
    sharpe_ratio,
)
from .splits import Fold, purged_kfold, purged_walk_forward

__all__ = [
    "BootstrapResult",
    "CausalityViolation",
    "DeltaResult",
    "Fold",
    "PboResult",
    "assert_causal",
    "bh_fdr",
    "block_bootstrap_ci",
    "block_bootstrap_means",
    "bootstrap_mean_test",
    "causality_violations",
    "deflated_sharpe_ratio",
    "delta_ci",
    "expected_max_sharpe",
    "mde_mean",
    "mde_sharpe",
    "n_eff_ar1",
    "null_bootstrap_means",
    "pbo_cscv",
    "politis_white_block_length",
    "probabilistic_sharpe_ratio",
    "purged_kfold",
    "purged_walk_forward",
    "sharpe_moments",
    "sharpe_ratio",
]
