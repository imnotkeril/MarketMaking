"""F4-13b: the parity setup starts anew at a recorded trades gap, as fbo does (Flow::new)."""
import pandas as pd

from lab.engine import event as ev
from lab.parity import h04_setup


def test_split_at_trades_gaps():
    t = pd.to_datetime(["2026-12-13T04:00:00Z", "2026-12-13T05:00:54Z", "2026-12-13T05:00:56Z", "2026-12-13T06:00:00Z"], utc=True)
    tape = pd.DataFrame({"ts": t, "ts_local": t, "px": [1.0] * 4, "qty": [1.0] * 4, "side": ["buy"] * 4})
    md = ev.MarketData("binance_usdm", "LTCUSDT", tape, pd.DataFrame())
    parts = h04_setup.split(md, "2026-12-13T03:00Z", "2026-12-13T07:00Z", [pd.Timestamp("2026-12-13T05:00:55Z")])
    assert [len(p.tape) for p, _, _ in parts] == [2, 2]
    assert parts[1][1] == pd.Timestamp("2026-12-13T05:00:55Z")


def test_runtime_clock_interpolates_and_keeps_jumps():
    import numpy as np

    from lab.parity.compare import runtime_clock
    t0 = pd.Timestamp("2026-12-13T00:00:00Z")
    ms0 = t0.value // 1_000_000
    clock = (np.array([ms0, ms0 + 1000, ms0 + 2000]), np.array([100, 200, 3000]))
    assert runtime_clock(clock, t0 + pd.Timedelta(milliseconds=500)) == t0 + pd.Timedelta(milliseconds=650)
    # across a jump (> 250 ms): the offset nearer to the exchange time (= local here)
    assert runtime_clock(clock, t0 + pd.Timedelta(milliseconds=1500)) == t0 + pd.Timedelta(milliseconds=1700)
    assert runtime_clock((np.array([], dtype=np.int64), np.array([], dtype=np.int64)), t0) == t0


def test_piece_cache_dir_keyed_by_start_and_end():
    from pathlib import Path

    from lab.parity.compare import piece_dir
    a, b, c = (pd.Timestamp(x) for x in ("2026-12-14T06:03Z", "2026-12-16T00:00Z", "2026-12-16T09:34Z"))
    assert piece_dir(Path("x"), 4, a, b) != piece_dir(Path("x"), 4, a, c)
