"""Information coefficient (IC): does a signal order or predict forward returns, how fast does that fade, and does the
signal already contain the future. Pure functions on arrays or DataFrames; numbers only, no verdict.

Input: ``signal`` and ``prices`` of one shape, rows = bars in time order, columns = coins (one-dimensional for the
time-series form). The rows are a complete grid: a missing bar is a NaN row, not a row left out, because horizon and
lag count rows (an uneven DatetimeIndex raises). ``signal[t]`` is known at the close of bar t.

Two forms, never mixed:
- ``cross_sectional_*``: one correlation per date over the coins, then the mean over dates, its spread over dates
  (``std``) and ``ir`` = mean / std per date (not annualised). Asks: does the signal rank coins on one date?
- ``time_series_*``: one correlation over time for one coin. Asks: does the signal time this coin?
``method`` is ``pearson`` (IC) or ``spearman`` (rank IC, average ranks for ties).

Undefined is NaN with a ``reason``, never 0:
- NaN in signal or return (not listed yet, stopped): the coin is left out of that date. A coin that stops inside the
  window has no return and so drops out; if stopping goes with a loss the numbers are too good (survivorship).
- fewer than ``min_coins`` coins on a date: no IC on that date, counted in ``n_few``.
- a signal (or return) equal for all coins of a date has no IC, counted in ``n_constant``.

Interval: percentile moving-block bootstrap (``bootstrap.py``). Returns over h bars overlap, so a block has at least
``horizon + lag`` rows; by default it is the larger of that and the Politis-White length. ``n_blocks`` = n_dates /
block is the honest sample size. Below ``MIN_BLOCKS`` there is no interval. With few blocks the interval is too narrow
(a known property of block bootstraps). Measured on noise with a slow signal (AR 0.95, 20 coins, 500 seeds), share of
95 % intervals that miss 0: 5 % at about 250 blocks, 7 % at 41, 8 % at 38, 13 % at 18.

A table over horizons, shifts, methods or signals is that many looks at the data: the best row is not a test. Evidence
comes from a hypothesis registered before its run.
"""
from __future__ import annotations

import math
from collections.abc import Callable, Sequence
from dataclasses import asdict, dataclass

import numpy as np
import pandas as pd
from numpy.typing import ArrayLike, NDArray

from .bootstrap import block_bootstrap_ci, block_bootstrap_means, politis_white_block_length

FloatArray = NDArray[np.float64]
Data = ArrayLike | pd.DataFrame | pd.Series

METHODS = ("pearson", "spearman")
MIN_BLOCKS = 10
_REL_TOL = 1e-12  # values closer than this (relative) count as equal: float noise is not a signal


@dataclass(frozen=True)
class ICResult:
    form: str  # cross_sectional | time_series
    method: str
    horizon: int
    lag: int
    ic: float
    lo: float
    hi: float
    std: float  # of the IC over dates; NaN for the time-series form
    ir: float  # ic / std, per date; NaN for the time-series form
    n_dates: int  # rows that entered the number
    n_coins: int  # different coins that entered
    coins_per_date: float
    block: int  # rows per bootstrap block, 0 = nothing to resample
    n_blocks: float  # n_dates / block
    n_few: int  # dates without an IC: too few coins (includes the last horizon + lag rows)
    n_constant: int  # dates without an IC: signal or return equal for all coins
    reason: str  # why a number is NaN, empty when nothing is missing


@dataclass(frozen=True)
class QuantileResult:
    group_returns: pd.DataFrame  # date x group (1 = lowest signal): mean forward return, NaN on unusable dates
    turnover: pd.DataFrame  # date x group: share of the members that were not in the group one row earlier
    table: pd.DataFrame  # per group: mean_return, turnover, coins (means over dates)
    spread: float  # top minus bottom group, mean over dates
    lo: float
    hi: float
    horizon: int
    lag: int
    n_dates: int
    n_coins: int
    block: int
    n_blocks: float
    reason: str


# ---------------------------------------------------------------- input


def _check_window(horizon: int, lag: int) -> None:
    if horizon < 1 or lag < 0 or int(horizon) != horizon or int(lag) != lag:
        raise ValueError(f"need whole horizon >= 1 and lag >= 0, got horizon={horizon}, lag={lag}")


def _values(x: Data, name: str, ndim: int) -> FloatArray:
    v = np.asarray(x, dtype=np.float64)
    if v.ndim != ndim:
        raise ValueError(f"{name} must have {ndim} dimension(s), got shape {v.shape}")
    if np.isinf(v).any():
        raise ValueError(f"infinite value in {name}")
    if isinstance(x, (pd.DataFrame, pd.Series)) and isinstance(x.index, pd.DatetimeIndex) and len(x) > 1:
        steps = np.diff(x.index.asi8)
        if steps[0] <= 0 or (steps != steps[0]).any():
            raise ValueError(f"{name}: rows must be an even, increasing time grid (reindex, missing bars as NaN)")
    return v


def _pair(signal: Data, prices: Data, ndim: int) -> tuple[FloatArray, FloatArray]:
    s, p = _values(signal, "signal", ndim), _values(prices, "prices", ndim)
    if s.shape != p.shape:
        raise ValueError(f"signal and prices must have one shape, got {s.shape} and {p.shape}")
    pandas_types = (pd.DataFrame, pd.Series)
    if isinstance(signal, pandas_types) and isinstance(prices, pandas_types):
        same = signal.index.equals(prices.index)
        if isinstance(signal, pd.DataFrame) and isinstance(prices, pd.DataFrame):
            same = same and signal.columns.equals(prices.columns)
        if not same:
            raise ValueError("signal and prices have different labels: align them first")
    return s, p


def _index(x: Data) -> pd.Index:
    return x.index if isinstance(x, (pd.DataFrame, pd.Series)) else pd.RangeIndex(len(np.asarray(x)))


def _forward(p: FloatArray, horizon: int, lag: int) -> FloatArray:
    _check_window(horizon, lag)
    if (p <= 0).any():
        raise ValueError("prices must be positive (a missing price is NaN)")
    out = np.full(p.shape, np.nan)
    n = len(p) - horizon - lag
    if n > 0:
        out[:n] = p[lag + horizon :] / p[lag : lag + n] - 1.0
    return out


def forward_returns(prices: Data, horizon: int, lag: int = 1) -> Data:
    """``prices[t + lag + horizon] / prices[t + lag] - 1`` on row t; the type and labels of the input are kept.

    The signal is known at the close of bar t and cannot be traded at that close. With closes ``lag=1`` enters one bar
    later; with opens ``lag=1`` enters at the open right after the signal. ``lag=0`` on closes assumes a fill at the
    price that made the signal. The last ``horizon + lag`` rows are NaN: a return is never shortened.
    """
    out = _forward(_values(prices, "prices", np.ndim(prices)), horizon, lag)
    if isinstance(prices, pd.DataFrame):
        return pd.DataFrame(out, index=prices.index, columns=prices.columns)
    if isinstance(prices, pd.Series):
        return pd.Series(out, index=prices.index, name=prices.name)
    return out


# ---------------------------------------------------------------- correlation and interval


def _check_method(method: str) -> None:
    if method not in METHODS:
        raise ValueError(f"method must be one of {METHODS}, got {method!r}")


def _is_constant(v: FloatArray) -> NDArray[np.bool_]:
    """Per row: all values equal, NaN ignored. Every row must have at least one value."""
    hi, lo = np.nanmax(v, axis=1), np.nanmin(v, axis=1)
    return hi - lo <= _REL_TOL * np.maximum(np.abs(hi), np.abs(lo))


@dataclass(frozen=True)
class _Rows:
    ic: FloatArray  # one per row, NaN = undefined
    used: NDArray[np.bool_]  # row x coin that entered a defined IC
    n_few: int
    n_constant: int


def _row_ic(s: FloatArray, f: FloatArray, method: str, min_coins: int) -> _Rows:
    ok = ~(np.isnan(s) | np.isnan(f))
    few = ok.sum(axis=1) < min_coins
    ic = np.full(len(s), np.nan)
    rows = np.flatnonzero(~few)
    n_constant = 0
    if rows.size:
        # ranks are taken among the coins that have both values
        x, y = np.where(ok, s, np.nan)[rows], np.where(ok, f, np.nan)[rows]
        const = _is_constant(x) | _is_constant(y)
        n_constant = int(const.sum())
        rows, x, y = rows[~const], x[~const], y[~const]
    if rows.size:
        if method == "spearman":
            x, y = (pd.DataFrame(v).rank(axis=1).to_numpy() for v in (x, y))
        dx, dy = (v - np.nanmean(v, axis=1, keepdims=True) for v in (x, y))
        norm = np.sqrt(np.nansum(dx**2, axis=1)) * np.sqrt(np.nansum(dy**2, axis=1))
        ic[rows] = np.clip(np.nansum(dx * dy, axis=1) / norm, -1.0, 1.0)
    return _Rows(ic, ok & ~np.isnan(ic)[:, None], int(few.sum()), n_constant)


def _block(scores: FloatArray, horizon: int, lag: int, block: int | None) -> int:
    least = horizon + lag
    if block is None:
        return max(least, math.ceil(politis_white_block_length(scores)))
    if block < least:
        raise ValueError(f"block {block} is shorter than horizon + lag = {least}: overlapping returns are dependent")
    return int(block)


def _too_few_blocks(n: int, block: int) -> str:
    if n / block >= MIN_BLOCKS:
        return ""
    return f"no interval: {n} dates are {n / block:.1f} blocks of {block}, need {MIN_BLOCKS}"


def _mean_interval(
    x: FloatArray, horizon: int, lag: int, block: int | None, n_boot: int, alpha: float, seed: int | None
) -> tuple[float, float, int, str]:
    """lo, hi, block, reason for the mean of ``x``. Undefined dates were dropped, so a block of b values spans at least
    b bars and still covers the overlap."""
    b = _block(x, horizon, lag, block)
    reason = _too_few_blocks(len(x), b)
    if reason:
        return math.nan, math.nan, b, reason
    lo, hi = block_bootstrap_ci(x, b, n_boot, alpha, seed)
    return lo, hi, b, ""


# ---------------------------------------------------------------- IC


def _check_cross(method: str, min_coins: int) -> None:
    _check_method(method)
    if min_coins < 3:
        raise ValueError("min_coins must be >= 3: two coins always correlate +1 or -1")


def cross_sectional_ic_by_date(
    signal: Data, prices: Data, horizon: int, *, lag: int = 1, method: str = "pearson", min_coins: int = 5
) -> pd.Series:
    """The IC over coins of every date; NaN where it is undefined (see module docstring)."""
    s, p = _pair(signal, prices, 2)
    _check_cross(method, min_coins)
    return pd.Series(_row_ic(s, _forward(p, horizon, lag), method, min_coins).ic, index=_index(signal), name="ic")


def cross_sectional_ic(
    signal: Data,
    prices: Data,
    horizon: int,
    *,
    lag: int = 1,
    method: str = "pearson",
    min_coins: int = 5,
    block: int | None = None,
    n_boot: int = 2000,
    alpha: float = 0.05,
    seed: int | None = 0,
) -> ICResult:
    """Mean over dates of the IC over coins, with a block-bootstrap interval over dates."""
    s, p = _pair(signal, prices, 2)
    return _cross(s, _forward(p, horizon, lag), horizon, lag, method, min_coins, block, n_boot, alpha, seed)


def _cross(
    s: FloatArray, f: FloatArray, horizon: int, lag: int, method: str, min_coins: int,
    block: int | None, n_boot: int, alpha: float, seed: int | None,
) -> ICResult:
    _check_cross(method, min_coins)
    r = _row_ic(s, f, method, min_coins)
    x = r.ic[~np.isnan(r.ic)]
    mean = std = ir = lo = hi = per_date = math.nan
    b = 0
    reason = f"no date with an IC: {r.n_few} with fewer than {min_coins} coins, {r.n_constant} constant"
    if x.size:
        mean, per_date = float(x.mean()), float(r.used.sum() / x.size)
        std = float(x.std(ddof=1)) if x.size > 1 else math.nan
        ir = mean / std if std > _REL_TOL else math.nan
        lo, hi, b, reason = _mean_interval(x, horizon, lag, block, n_boot, alpha, seed)
    return ICResult(
        "cross_sectional", method, horizon, lag, mean, lo, hi, std, ir, int(x.size), int(r.used.any(axis=0).sum()),
        per_date, b, x.size / b if b else 0.0, r.n_few, r.n_constant, reason,
    )


def time_series_ic(
    signal: Data,
    prices: Data,
    horizon: int,
    *,
    lag: int = 1,
    method: str = "pearson",
    block: int | None = None,
    n_boot: int = 2000,
    alpha: float = 0.05,
    seed: int | None = 0,
) -> ICResult:
    """Correlation over time of one coin's signal with its forward return.

    Blocks of rows (signal and return together, gaps included) are resampled and the correlation is recomputed. For
    ``spearman`` the ranks of the full sample are resampled, not ranked again: the same at a rank IC near 0, an
    approximation for a strong one.
    """
    s, p = _pair(signal, prices, 1)
    return _series(s, _forward(p, horizon, lag), horizon, lag, method, block, n_boot, alpha, seed)


def _series(
    s: FloatArray, f: FloatArray, horizon: int, lag: int, method: str,
    block: int | None, n_boot: int, alpha: float, seed: int | None,
) -> ICResult:
    _check_method(method)
    ok = ~(np.isnan(s) | np.isnan(f))
    n = int(ok.sum())
    ic = lo = hi = math.nan
    b = 0
    if n < 3:
        reason = f"{n} rows with both signal and return, need 3"
    elif _is_constant(s[ok][None, :])[0] or _is_constant(f[ok][None, :])[0]:
        reason = "signal or return is constant"
    else:
        x, y = s[ok], f[ok]
        if method == "spearman":
            x, y = pd.Series(x).rank().to_numpy(), pd.Series(y).rank().to_numpy()
        x, y = ((v - v.mean()) / v.std() for v in (x, y))
        ic = float(np.clip((x * y).mean(), -1.0, 1.0))
        # first-order effect of one row on the correlation: the series whose dependence sets the block
        b = _block(x * y - ic * (x**2 + y**2) / 2, horizon, lag, block)
        reason = _too_few_blocks(n, b)
        if not reason:
            lo, hi, reason = _corr_interval(x, y, ok, b, n_boot, alpha, seed)
    return ICResult(
        "time_series", method, horizon, lag, ic, lo, hi, math.nan, math.nan, n, int(n > 0), float(n > 0), b,
        n / b if b else 0.0, 0, 0, reason,
    )


def _corr_interval(
    x: FloatArray, y: FloatArray, ok: NDArray[np.bool_], block: int, n_boot: int, alpha: float, seed: int | None
) -> tuple[float, float, str]:
    if not 0.0 < alpha < 1.0:
        raise ValueError(f"alpha must be in (0, 1), got {alpha}")
    if seed is None:  # one seed for all moments below
        seed = int(np.random.default_rng().integers(2**63 - 1))
    first, last = np.flatnonzero(ok)[[0, -1]]
    where = np.flatnonzero(ok) - first

    def moment(v: FloatArray) -> FloatArray:
        # length, block and seed are the same in every call, so every call draws the same blocks
        full = np.zeros(last - first + 1)
        full[where] = v
        return block_bootstrap_means(full, block, n_boot, seed)

    m1, mx, my = moment(np.ones_like(x)), moment(x), moment(y)
    mxx, myy, mxy = moment(x * x), moment(y * y), moment(x * y)
    vx, vy = m1 * mxx - mx**2, m1 * myy - my**2
    good = (vx > _REL_TOL) & (vy > _REL_TOL)
    if not good.all():
        return math.nan, math.nan, f"no interval: signal or return constant in {(~good).sum()} of {n_boot} resamples"
    r = (m1 * mxy - mx * my) / np.sqrt(vx * vy)
    lo, hi = np.percentile(r, [100 * alpha / 2, 100 * (1 - alpha / 2)])
    return float(lo), float(hi), ""


# ---------------------------------------------------------------- decay and look-ahead profile


def _table(results: Sequence[ICResult], key: str, values: Sequence[int]) -> pd.DataFrame:
    df = pd.DataFrame([asdict(r) for r in results])
    df[key] = list(values)
    return df.set_index(key)


def _decay(one: Callable[..., ICResult], signal: Data, prices: Data, horizons: Sequence[int], kw: dict) -> pd.DataFrame:
    hs = list(horizons)
    if not hs or len(set(hs)) != len(hs):
        raise ValueError("horizons must be a non-empty list without repeats")
    return _table([one(signal, prices, h, **kw) for h in hs], "horizon", hs)


def cross_sectional_ic_decay(signal: Data, prices: Data, horizons: Sequence[int], **kw) -> pd.DataFrame:
    """``cross_sectional_ic`` per horizon, one row each (index ``horizon``); ``kw`` as there. The rows share data and
    each is one more look."""
    return _decay(cross_sectional_ic, signal, prices, horizons, kw)


def time_series_ic_decay(signal: Data, prices: Data, horizons: Sequence[int], **kw) -> pd.DataFrame:
    """``time_series_ic`` per horizon, one row each (index ``horizon``); ``kw`` as there."""
    return _decay(time_series_ic, signal, prices, horizons, kw)


def _profile(
    core: Callable[[FloatArray, FloatArray], ICResult], s: FloatArray, p: FloatArray, horizon: int, lag: int, k: int
) -> pd.DataFrame:
    f = _forward(p, horizon, lag)
    if k < 1 or len(s) <= 2 * k + horizon + lag:
        raise ValueError(f"need k >= 1 and more than 2k + horizon + lag rows, got k={k}, {len(s)} rows")
    f[:k] = np.nan  # the same dates for every shift, apart from gaps in the signal itself
    f[len(f) - k :] = np.nan
    shifts = range(-k, k + 1)
    rows = []
    for m in shifts:
        moved = np.full(s.shape, np.nan)
        if m >= 0:
            moved[m:] = s[: len(s) - m]
        else:
            moved[:m] = s[-m:]
        rows.append(core(moved, f))
    out = _table(rows, "shift", shifts)
    out.insert(0, "bars_seen", [min(max(-m - lag, 0), horizon) for m in shifts])
    return out


def cross_sectional_lookahead_profile(
    signal: Data, prices: Data, horizon: int, *, k: int = 5, lag: int = 1, method: str = "pearson",
    min_coins: int = 5, block: int | None = None, n_boot: int = 2000, alpha: float = 0.05, seed: int | None = 0,
) -> pd.DataFrame:
    """IC against one and the same forward return for the signal moved by -k .. +k bars (index ``shift``).

    Shift m puts ``signal[t - m]`` on row t: m > 0 is an older signal (a delay in trading), m < 0 a signal from a later
    bar, which could not be known. ``bars_seen`` = how many bars of the return window an honest signal computed from
    closes has already seen at that shift: 0 down to m = -lag, then growing. (For ``prices`` = opens it starts one
    shift earlier.)

    How to read it:
    - m >= 0: an honest signal fades as it gets older, at the speed of its own autocorrelation. A high IC at 0 that is
      gone at +1, for a signal that is itself slow, is suspicious.
    - ``bars_seen`` > 0: a high |IC| is normal for anything built from prices. Momentum at a later bar contains the
      return it is compared with. This is no defect.
    - -lag <= m < 0 (``bars_seen`` = 0): the wrong side. An honest signal has not seen the return here. A jump to a
      level that belongs to ``bars_seen`` > 0 means the signal contains later bars: a leak of j bars moves the whole
      picture j shifts to the right. A leak of more than ``lag`` bars reaches m = 0 and inflates the IC itself.
    - An autocorrelated honest signal is smooth through 0: its neighbours are nearly the same signal, so IC at -1 is
      close to IC at 0 and IC at +1, without a jump. A fast honest signal that predicts mainly the bar skipped by
      ``lag`` is also higher at -1, but at the size of a plausible IC.
    The profile cannot prove a signal clean; ``causality.assert_causal`` tests the code that computes it.
    """
    s, p = _pair(signal, prices, 2)
    return _profile(
        lambda a, f: _cross(a, f, horizon, lag, method, min_coins, block, n_boot, alpha, seed), s, p, horizon, lag, k
    )


def time_series_lookahead_profile(
    signal: Data, prices: Data, horizon: int, *, k: int = 5, lag: int = 1, method: str = "pearson",
    block: int | None = None, n_boot: int = 2000, alpha: float = 0.05, seed: int | None = 0,
) -> pd.DataFrame:
    """The profile for one coin over time; read it as ``cross_sectional_lookahead_profile``."""
    s, p = _pair(signal, prices, 1)
    return _profile(
        lambda a, f: _series(a, f, horizon, lag, method, block, n_boot, alpha, seed), s, p, horizon, lag, k
    )


# ---------------------------------------------------------------- quantile groups


def _groups(s: FloatArray, groups: int, min_per_group: int) -> NDArray[np.int64]:
    """Group 0 .. groups-1 of each coin per row, -1 = none. Average ranks, so tied coins share a group; a row where any
    group is smaller than ``min_per_group`` (too few coins, many ties) has no groups at all."""
    n = (~np.isnan(s)).sum(axis=1)
    twice = np.nan_to_num(2 * pd.DataFrame(s).rank(axis=1).to_numpy()).astype(np.int64)  # whole numbers: exact borders
    g = np.where(twice > 0, (twice - 1) * groups // np.maximum(2 * n, 1)[:, None], -1)
    sizes = np.stack([(g == i).sum(axis=1) for i in range(groups)], axis=1)
    g[(sizes < min_per_group).any(axis=1)] = -1
    return g


def quantile_returns(
    signal: Data,
    prices: Data,
    horizon: int,
    *,
    lag: int = 1,
    groups: int = 5,
    min_per_group: int = 2,
    block: int | None = None,
    n_boot: int = 2000,
    alpha: float = 0.05,
    seed: int | None = 0,
) -> QuantileResult:
    """Equal-weight mean forward return of the coins sorted into ``groups`` by signal, per date; group 1 is the lowest.

    Groups are formed from the signal alone, as a trader would at bar t: a coin that stops later keeps its place and is
    only missing from the mean. A date counts when every group has ``min_per_group`` returns, so all groups are
    averaged over the same dates. Turnover is per bar (not per holding period) between two rows that both have groups; a
    coin that enters the panel counts as a new member. A panel with fewer than ``groups * min_per_group`` columns
    raises.
    """
    if groups < 2 or min_per_group < 2:
        raise ValueError("need groups >= 2 and min_per_group >= 2: one coin is not a group")
    s, p = _pair(signal, prices, 2)
    if s.shape[1] < groups * min_per_group:
        raise ValueError(f"{s.shape[1]} coins are too few for {groups} groups of at least {min_per_group}")
    f = _forward(p, horizon, lag)
    g = _groups(s, groups, min_per_group)
    member = np.stack([g == i for i in range(groups)], axis=2)  # date x coin x group
    size = member.sum(axis=1)
    has = member & ~np.isnan(f)[:, :, None]
    count = has.sum(axis=1)
    usable = (count >= min_per_group).all(axis=1)

    means = np.full((len(s), groups), np.nan)
    means[usable] = (has * np.nan_to_num(f)[:, :, None]).sum(axis=1)[usable] / count[usable]
    grouped = (size > 0).all(axis=1)
    both = np.append(False, grouped[1:] & grouped[:-1])
    kept = np.zeros_like(size)
    kept[1:] = (member[1:] & member[:-1]).sum(axis=1)
    turn = np.full((len(s), groups), np.nan)
    turn[both] = 1.0 - kept[both] / size[both]

    def mean(v: NDArray, rows: NDArray[np.bool_]) -> FloatArray:
        return v[rows].mean(axis=0) if rows.any() else np.full(groups, np.nan)

    names = pd.RangeIndex(1, groups + 1, name="group")
    table = pd.DataFrame(
        {"mean_return": mean(means, usable), "turnover": mean(turn, both), "coins": mean(count, usable)}, index=names
    )
    x = means[usable, -1] - means[usable, 0]
    spread = lo = hi = math.nan
    b = 0
    reason = f"no date with {min_per_group} coins in each of {groups} groups (too few coins, ties or a constant signal)"
    if x.size:
        spread = float(x.mean())
        lo, hi, b, reason = _mean_interval(x, horizon, lag, block, n_boot, alpha, seed)
    index = _index(signal)
    return QuantileResult(
        pd.DataFrame(means, index=index, columns=names), pd.DataFrame(turn, index=index, columns=names), table,
        spread, lo, hi, horizon, lag, int(x.size), int(has[usable].any(axis=(0, 2)).sum()), b,
        x.size / b if b else 0.0, reason,
    )
