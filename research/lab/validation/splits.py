"""Purged splitters with embargo (Lopez de Prado, AFML ch. 7).

Index space is observation positions 0..n-1 in time order. A label at i is
assumed to use information up to ``i + horizon``; ``purge`` drops train rows
whose label window overlaps the test window, ``embargo`` additionally drops
train rows right after the test window (serial correlation leaks backwards).

Guarantee (unit-tested): for every fold no train index lies in
``[test_start - purge, test_end + embargo]``.
"""
from __future__ import annotations

from collections.abc import Iterator
from dataclasses import dataclass

import numpy as np


@dataclass(frozen=True)
class Fold:
    fold: int
    train: np.ndarray
    test: np.ndarray

    @property
    def test_start(self) -> int:
        return int(self.test[0])

    @property
    def test_end(self) -> int:
        return int(self.test[-1])


def _check(n: int, n_folds: int, purge: int, embargo: int) -> None:
    if n <= 0:
        raise ValueError("n must be positive")
    if n_folds < 1:
        raise ValueError("n_folds must be >= 1")
    if purge < 0 or embargo < 0:
        raise ValueError("purge and embargo must be >= 0")


def purged_walk_forward(
    n: int,
    n_folds: int,
    *,
    test_size: int | None = None,
    min_train: int | None = None,
    purge: int = 0,
    embargo: int = 0,
    expanding: bool = True,
) -> Iterator[Fold]:
    """Forward-only walk-forward: train strictly before test, never after.

    The last ``n_folds * test_size`` rows are cut into consecutive test windows;
    each train set is every earlier row (``expanding``) or the ``min_train``
    rows before the test (rolling), minus the ``purge`` rows next to the test.
    ``embargo`` has no effect on forward-only train sets (nothing after the
    test is trained on) and is accepted so callers can pass one config.
    """
    _check(n, n_folds, purge, embargo)
    if test_size is None:
        test_size = n // (n_folds + 1)
    if test_size < 1:
        raise ValueError("test_size < 1: too few rows for n_folds")
    first_test = n - n_folds * test_size
    if min_train is None:
        min_train = first_test - purge
    if min_train < 1 or first_test - purge < min_train:
        raise ValueError("not enough rows before the first test window for min_train + purge")
    idx = np.arange(n)
    for k in range(n_folds):
        t0 = first_test + k * test_size
        t1 = t0 + test_size  # exclusive
        train_end = t0 - purge  # exclusive
        train_start = 0 if expanding else max(0, train_end - min_train)
        yield Fold(k, idx[train_start:train_end], idx[t0:t1])


def purged_kfold(
    n: int,
    n_folds: int,
    *,
    purge: int = 0,
    embargo: int = 0,
) -> Iterator[Fold]:
    """K contiguous test blocks; train is everything else minus purge before the
    test block and purge + embargo after it (for CV-style tuning, not OOS reporting)."""
    _check(n, n_folds, purge, embargo)
    if n_folds < 2 or n_folds > n:
        raise ValueError("purged_kfold needs 2 <= n_folds <= n")
    bounds = np.linspace(0, n, n_folds + 1).astype(int)
    idx = np.arange(n)
    for k in range(n_folds):
        t0, t1 = int(bounds[k]), int(bounds[k + 1])
        lo = t0 - purge
        hi = t1 + purge + embargo  # exclusive upper bound of the dropped zone
        keep = (idx < lo) | (idx >= hi)
        yield Fold(k, idx[keep], idx[t0:t1])
