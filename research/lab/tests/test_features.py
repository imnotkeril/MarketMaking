"""F4-10 setup features: a causality test per feature (perturb rows after t, nothing up to t may change; a prefix
gives the same rows) and synthetic known answers (a level touched 3 times, a density that ages and is eaten, an
absorption bar, a stab-and-close)."""
import numpy as np
import pytest

from lab.features._common import Prints, bucket
from lab.features.absorption import absorption_series, absorptions
from lab.features.consolidation import consolidation, is_consolidation, natr
from lab.features.density import DensityTracker, density_series
from lab.features.false_breakout import false_breakout_series, false_breakouts
from lab.features.footprint import footprint_bars
from lab.features.levels import Level, LevelMap, TimedLevels, level_features, round_distance_bps, round_step
from lab.features.tape import tape_acceleration
from lab.validation.causality import assert_causal

M = 60_000
BAR = 5 * M


# -- synthetic data ---------------------------------------------------------------------------------------------------

def _klines(n=200, seed=1):
    rng = np.random.default_rng(seed)
    c = 100 * np.exp(np.cumsum(rng.normal(0, 0.003, n)))
    o = np.r_[c[0], c[:-1]]
    h = np.maximum(o, c) * (1 + rng.random(n) * 0.002)
    lo = np.minimum(o, c) * (1 - rng.random(n) * 0.002)
    return np.column_stack([h, lo, c])


def _tape(n=3000, seed=2, span_ms=4 * 3_600_000):
    """Columns ts (ms from 0), px, qty, buy: a random walk with bursts of one-sided volume."""
    rng = np.random.default_rng(seed)
    ts = np.sort(rng.integers(0, span_ms, n))
    px = np.round(100 * np.exp(np.cumsum(rng.normal(0, 0.0004, n))), 2)
    qty = rng.exponential(1.0, n) * np.where(rng.random(n) < 0.05, 20, 1)
    buy = rng.random(n) < 0.5
    return np.column_stack([ts, px, qty, buy.astype(float)])


def _prints(x):
    """Turn a (possibly perturbed) array back into valid prints: time sorted, positive price and size."""
    x = np.asarray(x, float)
    ts = np.maximum.accumulate(np.abs(x[:, 0])).astype(np.int64)
    return Prints.of(ts, np.abs(x[:, 1]) + 1e-6, np.abs(x[:, 2]), x[:, 3] > 0.5)


def _assert_prefix(fn, data, cuts=(37, 400, 1201)):
    full = fn(data)
    for n in cuts:
        if n < len(data):
            np.testing.assert_array_equal(fn(data[:n]), full[:n])


def _assert_causal_at(fn, data, cuts, seed=0):
    """``assert_causal`` with chosen cuts (rows inside signal bars, where random cuts rarely land): rows after each cut
    get the same noise as ``lab.validation.causality``; rows up to the cut must not change."""
    x = np.asarray(data, float)
    base = fn(x)
    rng = np.random.default_rng(seed)
    scale = float(np.nanstd(x)) or 1.0
    for cut in cuts:
        xp = x.copy()
        xp[cut + 1:] = (xp[cut + 1:] + rng.standard_normal(xp[cut + 1:].shape) * 10 * scale) * (1 + rng.random())
        np.testing.assert_array_equal(fn(xp)[:cut + 1], base[:cut + 1], err_msg=f"look-ahead at cut {cut}")


def _rows_in_signal_bars(p, signal_bars, bar_ms=BAR):
    """Every row of the given bars except their last one."""
    bars = footprint_bars(p, bar_ms=bar_ms, bucket_bps=2.0)
    return [r for i in signal_bars for r in range(bars[i].first_row, bars[i].last_row)]


# -- causality --------------------------------------------------------------------------------------------------------

def test_level_map_is_causal():
    k = _klines()
    fn = lambda x: level_features(x[:, 0], x[:, 1], x[:, 2], lookback=30, tol_pct=0.3)  # noqa: E731
    assert np.isfinite(fn(k)[:, 0]).sum() > 20, "the walk must give levels, else the test proves nothing"
    assert_causal(fn, k)
    _assert_prefix(fn, k, cuts=(17, 120))


def test_round_distance_is_causal():
    k = _klines()
    assert_causal(lambda x: round_distance_bps(np.abs(x[:, 2]) + 1e-6), k)


def test_consolidation_is_causal():
    k = _klines()
    fn = lambda x: consolidation(x[:, 0], x[:, 1], x[:, 2], window=24)  # noqa: E731
    assert_causal(fn, k)
    _assert_prefix(fn, k, cuts=(30, 150))


def test_tape_acceleration_is_causal():
    d = _tape()
    fn = lambda x: tape_acceleration(_prints(x), window_ms=60_000, base_ms=1_800_000)  # noqa: E731
    assert np.isfinite(fn(d)[:, 1]).sum() > 1000
    assert_causal(fn, d)
    _assert_prefix(fn, d)


def test_absorption_is_causal():
    d = _tape(n=6000, span_ms=8 * 3_600_000)
    kw = dict(bar_ms=BAR, bucket_bps=2.0, cluster_share=0.05, imbalance_min=0.5, activity_bars=6, activity_x=0.8)
    fn = lambda x: absorption_series(_prints(x), **kw)  # noqa: E731
    assert (fn(d) != 0).any() & np.isfinite(fn(d)).any(), "random tape must give some absorptions"
    assert_causal(fn, d, n_cuts=40)
    _assert_prefix(fn, d)
    p = _prints(d)
    sig = [a.bar for a in absorptions(p, footprint_bars(p, bar_ms=BAR, bucket_bps=2.0), **{
        k: v for k, v in kw.items() if k not in ("bar_ms", "bucket_bps")})]
    assert len(sig) >= 3
    _assert_causal_at(fn, d, _rows_in_signal_bars(p, sig)[::2])


def _levels_from_prints(p, interval=15 * M, **kw):
    """Klines built from the prints themselves (complete bars only) -> TimedLevels.at_ms."""
    bars = [b for b in footprint_bars(p, bar_ms=interval, step=1.0) if b.known_row is not None]
    if not bars:
        return lambda t: []
    tl = TimedLevels([b.open_ms for b in bars], interval, [b.high for b in bars], [b.low for b in bars],
                     [b.close for b in bars], **kw)
    return tl.at_ms


def _stab_tape(blocks=24, seed=5):
    """Blocks of 12 quiet bars and one stab bar at the 100 level (closing back inside or beyond, heavy or light),
    with price noise: many false breakouts, a few look-alikes."""
    rng = np.random.default_rng(seed)
    rows = []
    for k in range(blocks):
        close = 99.70 if rng.random() < 0.7 else 100.02
        heavy = 10.0 if rng.random() < 0.8 else 1.0
        for t, px, q, b in _stab_rows(close=close, heavy=heavy):
            rows.append((t + k * 13 * BAR, px + rng.normal(0, 0.005), q * (1 + rng.random() * 0.1), float(b)))
    rows = sorted(rows)
    return np.array(rows, float)


def test_false_breakout_is_causal():
    d = _stab_tape()

    def fn(x):
        p = _prints(x)
        timed = _levels_from_prints(p, lookback=48, tol_pct=0.2, break_tol_pct=0.0)
        return false_breakout_series(p, lambda t: [LEVEL, *timed(t)], bar_ms=BAR, stab_min_bps=5.0, volume_bars=12,
                                     volume_x=1.5)

    base = fn(d)
    assert len(np.flatnonzero(np.diff(base) != 0)) >= 20, "the tape must give many false breakouts"
    assert_causal(fn, d, n_cuts=40)
    _assert_prefix(fn, d, cuts=(400, 1500, 2500))
    p = _prints(d)
    bars = footprint_bars(p, bar_ms=BAR, bucket_bps=2.0)
    sig = sorted({e.bar for e in false_breakouts(bars, lambda t: [LEVEL], stab_min_bps=5.0, volume_bars=12,
                                                  volume_x=1.5)})
    _assert_causal_at(fn, d, _rows_in_signal_bars(p, sig[:6]))


def _book_events(seed=3, n=4000, span_ms=3 * 3_600_000):
    """Prints around 100 plus level updates on a 0.01 grid, some of them big."""
    rng = np.random.default_rng(seed)
    ts = np.sort(rng.integers(0, span_ms, n))
    kind = (rng.random(n) < 0.6).astype(float)
    px = np.round(100 + rng.normal(0, 0.15, n), 2)
    q = np.where(kind == 1, rng.exponential(1.0, n), rng.exponential(5.0, n) * np.where(rng.random(n) < 0.1, 40, 1))
    q[(kind == 0) & (rng.random(n) < 0.2)] = 0.0
    flag = np.where(kind == 1, rng.random(n) < 0.5, px < 100).astype(float)
    return np.column_stack([ts, kind, px, q, flag])


def _events(x):
    x = np.asarray(x, float)
    out = np.empty_like(x)
    out[:, 0] = np.maximum.accumulate(np.abs(x[:, 0])).astype(np.int64)
    out[:, 1] = (x[:, 1] > 0.5).astype(float)
    out[:, 2] = np.round(np.abs(x[:, 2]), 2) + 0.01
    out[:, 3] = np.abs(x[:, 3])
    out[:, 4] = (x[:, 4] > 0.5).astype(float)
    return out


def test_density_is_causal():
    d = _book_events()
    fn = lambda x: density_series(_events(x), k=2.0, vol_bars=3)  # noqa: E731
    assert np.nanmax(fn(d)[:, 0]) >= 1, "the book must hold densities, else the test proves nothing"
    assert_causal(fn, d)
    _assert_prefix(fn, d)


# -- known answers: levels and round numbers -------------------------------------------------------------------------

def _three_touch_klines():
    h = np.full(20, 99.0)
    h[[3, 8, 13]] = [100.00, 100.05, 99.98]
    return h, np.full(20, 98.0), np.full(20, 98.5)


def test_level_touched_three_times():
    h, lo, c = _three_touch_klines()
    m = LevelMap(h, lo, c, left=2, right=2, tol_pct=0.15, lookback=48)
    # The third swing (bar 13) is confirmed at the close of bar 15, not before.
    before = [lv for lv in m.at(14) if lv.resistance]
    assert [(lv.price, lv.touches) for lv in before] == [(100.05, 2)]
    after = [lv for lv in m.at(15) if lv.resistance]
    assert [(lv.price, lv.touches, lv.swing_bars) for lv in after] == [(100.05, 3, (3, 8, 13))]
    f = level_features(h, lo, c, tol_pct=0.15)
    assert (f[15, 0], f[15, 1]) == (100.05, 3)
    assert np.isnan(f[4, 0]) and f[5, 1] == 1


def test_level_breaks_on_a_close_beyond_it_and_leaves_the_lookback():
    h, lo, c = _three_touch_klines()
    h2, lo2, c2 = np.r_[h, 100.4], np.r_[lo, 99.9], np.r_[c, 100.3]
    assert not [lv for lv in LevelMap(h2, lo2, c2).at(20) if lv.resistance], "close 100.3 > 100.05 x 1.0015"
    # H04 style (break tolerance 0): a close of 100.10 breaks it, with H02's 0.15 % it does not.
    c3 = np.r_[c, 100.10]
    assert [lv.touches for lv in LevelMap(h2, lo2, c3).at(20) if lv.resistance] == [3]
    assert not [lv for lv in LevelMap(h2, lo2, c3, break_tol_pct=0.0).at(20) if lv.resistance]
    # Lookback 10 bars at t = 15 keeps only the swings at bars 8 and 13.
    assert [lv.touches for lv in LevelMap(h, lo, c, lookback=10).at(15) if lv.resistance] == [2]


def test_timed_levels_wait_for_the_kline_close():
    h, lo, c = _three_touch_klines()
    opens = np.arange(20) * 15 * M
    tl = TimedLevels(opens, 15 * M, h, lo, c)
    close_15 = 16 * 15 * M
    assert [lv.touches for lv in tl.at_ms(close_15 - 1) if lv.resistance] == [2]
    assert [lv.touches for lv in tl.at_ms(close_15) if lv.resistance] == [3]


def test_round_numbers():
    assert (round_step(90_050), round_step(150.0), round_step(0.31)) == (1000.0, 10.0, 0.01)
    np.testing.assert_allclose(round_distance_bps([90_050, 150.0, 0.305]), [50 / 90_050 * 1e4, 0.0, 0.005 / 0.305 * 1e4])
    np.testing.assert_allclose(round_distance_bps(100.3, step=0.5), [0.2 / 100.3 * 1e4])


# -- known answers: consolidation and tape ----------------------------------------------------------------------------

def test_consolidation_width_against_natr():
    n = 30
    h, lo, c = np.full(n, 101.0), np.full(n, 99.0), np.full(n, 100.0)
    f = consolidation(h, lo, c, window=12, natr_n=14)
    assert np.isnan(f[12, 3]) and np.isnan(f[10, 2])
    np.testing.assert_allclose(f[13], [101.0, 99.0, 2.0, 2.0, 1.0])
    np.testing.assert_allclose(natr(h, lo, c, 14)[20], 2.0)
    # A 3 % spike leaves the window 12 bars later.
    h[15] = 104.0
    f = consolidation(h, lo, c, window=12)
    assert f[26, 2] == pytest.approx(5.0) and f[27, 2] == pytest.approx(2.0)
    ok = is_consolidation(h, lo, c, window=12, max_width_pct=2.5)
    assert not ok[10] and ok[11] and not ok[20] and ok[27]
    assert not is_consolidation(h, lo, c, window=12, max_width_pct=2.5, max_ratio=2.0)[11], "NATR(14) not known yet"


def test_tape_acceleration_triples():
    # 1 print / s of size 1 for 30 min, then 3 prints / s for 60 s.
    slow = np.arange(0, 1_800_000, 1000)
    fast = 1_800_000 + np.arange(0, 60_000, 1000 / 3).round().astype(np.int64)
    ts = np.r_[slow, fast]
    buy = np.r_[np.zeros(len(slow), bool), np.ones(len(fast), bool)]
    f = tape_acceleration(Prints.of(ts, np.full(len(ts), 100.0), np.ones(len(ts)), buy))
    assert np.isnan(f[len(slow) - 2, 1]), "base not covered yet"
    last = f[-1]
    # Window (ts - 60 s, ts] holds the 180 fast prints; base (ts - 30 min, ts - 60 s] holds 1 print / s.
    assert last[0] == 180
    assert last[1] == pytest.approx(180 / ((1_800_000 - 60_000) / 1000 / 29), rel=0.02)
    assert last[2] == pytest.approx(last[1])
    assert last[3] == 1.0


# -- known answers: density --------------------------------------------------------------------------------------------

def _baseline(tr, until_ms, every_ms=10_000, px=100.5, start=0):
    """One print of size 1 every 10 s (30 per 5-minute slot) at 100.5, alternating sides."""
    for i, t in enumerate(range(start, until_ms, every_ms)):
        tr.on_print(t, px, 1.0, i % 2 == 0)


def test_density_ages_is_touched_and_eaten():
    tr = DensityTracker(k=2.0, vol_bars=6, near_bps=5.0, away_bps=20.0)
    tr.on_level(0, 99.0, 1000.0, True)  # big, but before any baseline
    _baseline(tr, 20 * M)
    assert tr.densities() == [], "no baseline before 6 complete slots: nothing is a density yet"
    tr.on_level(20 * M, 99.0, 5.0, True)
    _baseline(tr, 30 * M, start=20 * M)
    born = 30 * M + 1000
    tr.on_level(born, 99.0, 90.0, True)  # 90 >= 2 x 30
    (d,) = tr.densities()
    assert (d.price, d.bid, d.born_ms, d.level_since_ms) == (99.0, True, born, 0)
    assert tr.avg5m() == 30.0 and d.size / tr.avg5m() == 3.0
    for t in range(born + 9000, 50 * M, 10_000):
        tr.on_print(t, 100.5, 1.0, t % 20_000 == 0)
    assert d.age_ms(50 * M) == 20 * M - 1000 and d.touches == 0
    tr.on_print(50 * M + 100, 99.04, 1.0, False)  # 4 bps from the density, coming from 150 bps away
    assert d.touches == 1 and d.traded == 0.0
    t1 = 51 * M
    tr.on_print(t1, 99.0, 30.0, False)
    tr.on_level(t1 + 50, 99.0, 60.0, True)  # still >= 60: alive
    assert tr.densities() == [d] and d.eaten_share == pytest.approx(1 / 3)
    tr.on_print(t1 + 500, 99.0, 30.0, False)
    tr.on_level(t1 + 550, 99.0, 30.0, True)  # below 60: gone, the 60 it lost was printed
    assert tr.densities() == [] and tr.ended == [d]
    assert (d.reason, d.end_ms, d.traded, d.hits, d.touches) == ("eaten", t1 + 550, 60.0, 1, 1)
    assert d.age_ms(10**12) == t1 + 550 - born


def test_density_pulled_and_threshold_end():
    tr = DensityTracker(k=2.0, vol_bars=6)
    _baseline(tr, 30 * M)
    tr.on_level(30 * M + 1, 102.0, 90.0, False)
    tr.on_print(30 * M + 2, 102.0, 5.0, True)  # 5 printed, 90 disappear
    tr.on_level(30 * M + 3, 102.0, 0.0, False)
    assert tr.ended[-1].reason == "pulled" and tr.ended[-1].hits == 1
    # A level of 70 stops being a density when the baseline rises to ~45 (threshold ~90) without a size change.
    tr.on_level(30 * M + 4, 98.0, 70.0, True)
    for t in range(30 * M + 10_000, 35 * M, 2500):
        tr.on_print(t, 100.5, 1.0, True)  # slot 7: 5 + 116 printed
    tr.on_print(35 * M, 100.5, 1.0, True)
    assert tr.avg5m() == pytest.approx((5 * 30 + 121) / 6)
    assert tr.ended[-1].price == 98.0 and tr.ended[-1].reason == "threshold"


def test_density_series_and_snapshots():
    tr = DensityTracker(k=2.0, vol_bars=6)
    _baseline(tr, 30 * M)
    tr.on_book(30 * M + 1, [(99.0, 90.0), (99.5, 3.0)], [(101.0, 2.0)])
    tr.on_book(30 * M + 1001, [(99.0, 95.0), (99.5, 3.0)], [(101.0, 2.0)])
    (d,) = tr.densities()
    assert (d.size, d.peak, d.born_ms) == (95.0, 95.0, 30 * M + 1)
    tr.on_book(30 * M + 2001, [(99.5, 3.0)], [(101.0, 2.0)])  # 99 missing from the snapshot = removed
    assert tr.densities() == [] and tr.ended[-1].reason == "pulled"
    ev = [(t, 1, 100.5, 1.0, t // 10_000 % 2) for t in range(0, 30 * M, 10_000)]
    ev += [(30 * M + 1, 0, 99.0, 90.0, 1), (31 * M, 1, 100.5, 1.0, 1)]
    f = density_series(np.array(ev, float), k=2.0, vol_bars=6)
    assert np.isnan(f[-3, 1]) and f[-3, 0] == 0
    np.testing.assert_allclose(f[-1], [1, 3.0, M - 1, 0, 0.0])


# -- known answers: footprint, absorption, false breakout -------------------------------------------------------------

def _quiet_bars(n, px=100.0, start=0):
    """n bars of 5 min, 10 prints of size 1 each, alternating sides within +/- 0.04."""
    rows = []
    for b in range(n):
        for j in range(10):
            rows.append((start + b * BAR + j * 30_000, px + (0.04 if j % 2 else -0.04), 1.0, j % 2 == 0))
    return rows


def _p(rows):
    a = np.array(rows, dtype=object)
    return Prints.of(a[:, 0].astype(np.int64), a[:, 1].astype(float), a[:, 2].astype(float), a[:, 3].astype(bool))


def _absorption_rows(extra_low=None):
    t0 = 12 * BAR
    sig = [(t0, 100.00, 1.0, True), (t0 + 10_000, 99.90, 1.0, False),
           (t0 + 20_000, 99.80, 10.0, False), (t0 + 21_000, 99.81, 1.0, True), (t0 + 22_000, 99.80, 10.0, False)]
    if extra_low is not None:
        sig.append((t0 + 30_000, extra_low, 1.0, False))
    sig += [(t0 + 60_000, 99.95, 1.0, True), (t0 + 120_000, 100.03, 1.0, True), (t0 + 200_000, 100.05, 1.0, True),
            (13 * BAR + 1000, 100.05, 1.0, True)]  # the next bar's first print closes bar 12
    return _quiet_bars(12) + sig


def test_footprint_matches_rust_rules():
    p = _p(_absorption_rows())
    bars = footprint_bars(p, bar_ms=BAR, bucket_bps=2.0)
    assert len(bars) == 13, "the forming 14th bar is not complete"
    b = bars[12]
    assert (b.open_ms, b.open, b.high, b.low, b.close) == (12 * BAR, 100.0, 100.05, 99.8, 100.05)
    assert b.step == pytest.approx(0.02) and b.known_row == len(p) - 1
    c = b.cells[bucket(99.80, b.step)]
    assert (c.bid, c.ask, c.volume, c.delta) == (20.0, 1.0, 21.0, -19.0)
    assert b.volume == 26.0 and b.delta == pytest.approx(5 - 21)
    assert b.poc == bucket(99.80, b.step)
    assert len(footprint_bars(p, bar_ms=BAR, step=0.01, end_ms=14 * BAR)) == 14


def test_absorption_bar():
    p = _p(_absorption_rows())
    bars = footprint_bars(p, bar_ms=BAR, bucket_bps=2.0)
    (a,) = absorptions(p, bars)
    assert (a.bar, a.side, a.cell, a.volume, a.bar_volume, a.refilled, a.known_ms) == (
        12, 1, bucket(99.80, bars[12].step), 21.0, 26.0, None, 13 * BAR)
    assert a.imbalance == pytest.approx(-19 / 21)
    s = absorption_series(p)
    assert (np.nan_to_num(s[:-1]) == 0).all() and s[-1] == 1.0
    # The passive side: 50 resting before the first print, 40 at the bar end -> refilled; 10 -> not.
    sizes = {True: (50.0, 40.0), False: (50.0, 10.0)}
    for ok, (before, after) in sizes.items():
        (a,) = absorptions(p, bars, book_size=lambda t, px, bid: before if t < 12 * BAR + 20_000 else after)
        assert a.refilled is ok


def test_absorption_needs_held_price_size_and_activity():
    p = _p(_absorption_rows(extra_low=99.79))  # a print under the cell after it: not held
    assert absorptions(p, footprint_bars(p, bar_ms=BAR, bucket_bps=2.0)) == []
    p = _p(_absorption_rows())
    bars = footprint_bars(p, bar_ms=BAR, bucket_bps=2.0)
    assert absorptions(p, bars, cluster_share=0.9) == []
    assert absorptions(p, bars, activity_x=3.0) == [], "26 < 3 x 10"
    assert absorptions(p, bars, imbalance_min=0.95) == []


def _stab_rows(close=99.70, heavy=10.0):
    t0 = 12 * BAR
    sig = [(t0, 99.60, 1.0, True), (t0 + 10_000, 99.90, 1.0, True), (t0 + 20_000, 100.07, heavy, True),
           (t0 + 25_000, 100.10, 1.0, True), (t0 + 30_000, 100.07, heavy, False), (t0 + 90_000, 99.80, 1.0, False),
           (t0 + 200_000, close, 1.0, False), (13 * BAR + 1000, 99.70, 1.0, True)]
    return _quiet_bars(12, px=99.5) + sig


LEVEL = Level(100.0, True, 2, 0, 5, (0, 5))


def test_stab_and_close_back_inside():
    p = _p(_stab_rows())
    bars = footprint_bars(p, bar_ms=BAR, bucket_bps=2.0)
    (e,) = false_breakouts(bars, lambda t: [LEVEL], stab_min_bps=5.0, volume_bars=12, volume_x=1.5)
    assert (e.bar, e.side, e.level, e.touches, e.extreme, e.known_ms) == (12, -1, 100.0, 2, 100.10, 13 * BAR)
    assert e.stab_bps == pytest.approx(10.0) and e.volume_ratio == pytest.approx(25 / 10)
    assert e.poc == bucket(100.07, bars[12].step)
    s = false_breakout_series(p, lambda t: [LEVEL], stab_min_bps=5.0, volume_bars=12, volume_x=1.5)
    assert s[-1] == -1.0 and not (s[:-1] == -1).any()
    # Mirror: a support stabbed from above.
    sup = Level(100.0, False, 1, 0, 0, (0,))
    rows = [(t, 200.0 - px, q, not b) for t, px, q, b in _stab_rows()]
    (e,) = false_breakouts(footprint_bars(_p(rows), bar_ms=BAR, bucket_bps=2.0), lambda t: [sup])
    assert (e.side, e.extreme) == (1, pytest.approx(99.90))


def test_stab_needs_close_inside_volume_and_cluster_beyond():
    fb = lambda rows, **kw: false_breakouts(  # noqa: E731
        footprint_bars(_p(rows), bar_ms=BAR, bucket_bps=2.0), lambda t: [LEVEL], **kw)
    assert fb(_stab_rows(close=100.02)) == [], "closed beyond the level: a breakout, not a false one"
    assert fb(_stab_rows(heavy=1.0)) == [], "volume 9 < 1.5 x 10"
    assert fb(_stab_rows(), stab_min_bps=15.0) == [], "10 bps stab < 15"
    # The heavy volume below the level: POC inside -> no signal.
    rows = _stab_rows()
    rows[-3] = (rows[-3][0], 99.80, 30.0, False)
    assert fb(rows) == []
    # A level that only appears after the bar opened is not used.
    assert false_breakouts(footprint_bars(_p(_stab_rows()), bar_ms=BAR, bucket_bps=2.0),
                           lambda t: [LEVEL] if t > 12 * BAR else []) == []
