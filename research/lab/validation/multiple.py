"""Benjamini-Hochberg FDR (same result as statsmodels ``multipletests(method='fdr_bh')``,
which SAP's screener used; kept dependency-free here)."""
from __future__ import annotations

import numpy as np


def bh_fdr(pvals: np.ndarray, alpha: float = 0.05) -> tuple[np.ndarray, np.ndarray]:
    """Return ``(reject, q_values)`` in the input order.

    q_i = min_{j >= i} (m / j) p_(j), capped at 1; reject = q <= alpha.
    The count m is every test run (pass all of them, not a pre-filtered subset).
    """
    p = np.asarray(pvals, dtype=float).ravel()
    if p.size == 0:
        return np.zeros(0, dtype=bool), np.zeros(0)
    if np.any(np.isnan(p)) or np.any((p < 0) | (p > 1)):
        raise ValueError("p-values must be in [0, 1] and not NaN")
    if not 0.0 < alpha < 1.0:
        raise ValueError("alpha must be in (0, 1)")
    m = p.size
    order = np.argsort(p, kind="mergesort")
    ranked = p[order] * m / np.arange(1, m + 1)
    q_sorted = np.minimum.accumulate(ranked[::-1])[::-1]
    q_sorted = np.minimum(q_sorted, 1.0)
    q = np.empty(m)
    q[order] = q_sorted
    return q <= alpha, q
