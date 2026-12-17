"""F4-13c: H04 setup definitions as in the Rust `fbo` plug-in (used-up only by a plan, short first, range window from
the bar open, exact Decimal cells and POC ties)."""
import numpy as np
import pandas as pd

from lab.features import _common
from lab.setups import _perp as P
from lab.setups import h04

T0 = int(pd.Timestamp("2026-12-13T00:00:00Z").value // 1_000_000)
MIN = 60_000
PARAMS = {"bar_min": 5, "volume_x": 1.5, "target": "r3"}


def _klines(n=22, swing_low_14=None, swing_low_7=99.2):
    rows = []
    for i in range(n):
        hi, lo = 100.5, 99.5
        if i == 5:
            hi = 101.0
        if i == 7:
            lo = swing_low_7
        if i == 14 and swing_low_14 is not None:
            lo = swing_low_14
        rows.append((T0 + i * 15 * MIN, hi, lo, 100.0))
    return pd.DataFrame(rows, columns=["open_ms", "high", "low", "close"])


def _data(stabs, kl=None):
    """Quiet 5-minute bars (volume 1) from T0; `stabs` = {bar index: (cluster price, qty, close)}."""
    rows = []
    last = 60
    for b in range(last):
        o = T0 + b * 5 * MIN
        if b in stabs:
            hi, q, close = stabs[b]
            rows += [(o, 100.0, 1.0), (o + 1000, hi, q), (o + 2000, close, 0.1)]
        else:
            rows += [(o, 100.0, 0.5), (o + 1000, 100.0, 0.5)]
    t = pd.to_datetime([r[0] for r in rows], unit="ms", utc=True)
    tape = pd.DataFrame({"ts": t, "ts_local": t, "px": [r[1] for r in rows], "qty": [r[2] for r in rows], "side": "buy"})
    end = T0 + last * 5 * MIN
    return P.FeatData("binance_usdm", "XYZUSDT", tape, pd.DataFrame(), hist=tape.iloc[0:0], segments=((T0 - 3_600_000, end),),
                      kl=_klines() if kl is None else kl, start_ms=T0 + 1, end_ms=end)


def test_level_used_up_only_when_a_plan_is_made():
    # bar 48: stab to 103 -> risk > 100 bps, no plan; bar 50: stab to 101.5 at the same level -> plan
    data = _data({48: (103.0, 8.0, 100.9), 50: (101.5, 8.0, 100.9)})
    sig = h04.HYPOTHESIS.signals(data, PARAMS)
    assert [s.t.value // 1_000_000 for s in sig] == [T0 + 51 * 5 * MIN]
    assert sig[0].side == -1


def test_one_plan_per_bar_short_first(monkeypatch):
    data = _data({48: (101.5, 8.0, 100.9)})
    real = h04.false_breakouts

    def both(bars, levels_at, **kw):
        out = real(bars, levels_at, **kw)
        return out + [type(e)(e.bar, 1, 99.0, 1, 98.0, 10.0, e.poc, e.volume_ratio, e.known_ms) for e in out]

    monkeypatch.setattr(h04, "false_breakouts", both)
    sig = h04.HYPOTHESIS.signals(data, PARAMS)
    assert [s.side for s in sig] == [-1]


def test_range_target_window_counts_from_the_bar_open():
    # bar 50 is the last slot of kline 16; the swing low of kline 14 needs klines 15 and 16, and 16 closes with the bar:
    # fbo (klines closed at or before the bar open) does not know it, so the 99.2 swing is the far side (< 3 risks) -> no trade
    data = _data({50: (101.5, 8.0, 100.9)}, kl=_klines(swing_low_14=98.0))
    assert h04.HYPOTHESIS.signals(data, {**PARAMS, "target": "range"}) == []
    # without that swing the far side is 99.2, still too near: same
    # a swing low of kline 12 (known at the bar open) is a valid far side
    kl = _klines()
    kl.loc[12, "low"] = 98.0
    sig = h04.HYPOTHESIS.signals(_data({50: (101.5, 8.0, 100.9)}, kl=kl), {**PARAMS, "target": "range"})
    assert len(sig) == 1 and sig[0].target_px == 98.0


def test_bucket_is_exact_decimal():
    # 0.29 / 0.01 = 28.999999999999996 in float: the exact cell is 0.29, not 0.28
    assert _common.bucket(0.29, 0.01) == 0.29
    assert _common.bucket(100.0, 0.01) == 100.0
    assert _common.bucket(1.1, 0.1) == 1.1
    assert _common.bucket(1.19999, 0.1) == 1.1
    # no epsilon: 1.0999999999 / 0.1 is 10.999999999 -> cell 1.0 (the +1e-9 of the float version gave 1.1)
    assert _common.bucket(1.0999999999, 0.1) == 1.0


def test_poc_tie_uses_the_lowest_cell_after_rounding():
    from lab.features.footprint import Bar, Cell
    cells = {1.0: Cell(bid=0.1 + 0.2), 2.0: Cell(bid=0.3)}  # equal in exact arithmetic
    bar = Bar(0, 1, 1.0, 1.0, 2.0, 1.0, 2.0, 0, 1, cells=cells)
    assert bar.poc == 1.0
