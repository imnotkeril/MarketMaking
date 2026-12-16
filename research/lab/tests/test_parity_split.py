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
