"""F4 review R-06 / R-12 for H02 and H03: a plan is made from what is known at the decision (bar close / trigger print), a
recording hole is not known to the signal (the engine closes at the first print after it)."""
import pandas as pd
import pytest

from lab.features.absorption import Absorption
from lab.setups import _perp as P
from lab.setups import h02, h03

T0 = int(pd.Timestamp("2026-12-13T00:00:00Z").value // 1_000_000)
MIN = 60_000


@pytest.fixture(autouse=True)
def _fresh():
    h03._FP_CACHE.clear()


def _feat(rows, segments=None, kl=None, start=None, end=None):
    """rows: (ts ms, px, qty, side). Tape in recorded order."""
    t = pd.to_datetime([r[0] for r in rows], unit="ms", utc=True)
    tape = pd.DataFrame({"ts": t, "ts_local": t, "px": [r[1] for r in rows], "qty": [r[2] for r in rows],
                         "side": [r[3] for r in rows]})
    end = end or rows[-1][0] + 1
    return P.FeatData("binance_usdm", "XYZUSDT", tape, pd.DataFrame(), hist=tape.iloc[0:0],
                      segments=segments or ((T0 - 3_600_000, end),),
                      kl=kl if kl is not None else pd.DataFrame(), start_ms=start or T0 + 1, end_ms=end)


def _h03_rows(action_px=100.5, last_bar=60):
    rows = []
    for b in range(last_bar):
        o = T0 + b * 5 * MIN
        rows += [(o, 100.0, 0.5, "buy"), (o + 1000, 100.0, 0.5, "buy")]
        if b == 49:  # the first print after the bar-48 close is the decision print; the next one is the action print
            rows[-1] = (o + 1000, action_px, 0.5, "buy")
    return rows


def _fake_absorption(monkeypatch, bar=48):
    monkeypatch.setattr(h03, "absorptions", lambda p, bars, **kw: [Absorption(bar, 1, 99.9, 1.0, 0.7, 2.0, None, 0)])


H03_PARAMS = {"cluster_share": 0.4, "entry_mode": "market", "target_r": 2.0}


def test_r12_h03_market_plan_is_made_from_the_bar_close(monkeypatch):
    _fake_absorption(monkeypatch)
    sig = h03.HYPOTHESIS.signals(_feat(_h03_rows(action_px=100.5)), H03_PARAMS)
    assert len(sig) == 1
    risk = max((100.0 - 99.9 * (1 - h03.STOP_BEYOND)) / 100.0, h03.MIN_RISK)  # from the bar close 100.0, not the action print
    assert sig[0].stop_px == pytest.approx(100.0 * (1 - risk))
    assert sig[0].target_px == pytest.approx(100.0 * (1 + 2.0 * risk))
    other = h03.HYPOTHESIS.signals(_feat(_h03_rows(action_px=101.3)), H03_PARAMS)
    assert other == sig


def test_r06_h03_recording_hole_is_not_known_to_the_signal(monkeypatch):
    _fake_absorption(monkeypatch)
    t = T0 + 49 * 5 * MIN
    rows = _h03_rows()
    segs = ((T0 - 3_600_000, t + 10_000), (t + 20 * MIN, rows[-1][0] + 1))
    sig = h03.HYPOTHESIS.signals(_feat(rows, segments=segs), H03_PARAMS)
    assert len(sig) == 1
    assert sig[0].time_exit_s == h03.TIME_EXIT_S and sig[0].hole_exit_ms == t + 20 * MIN


H02_PARAMS = {"consolidation_h": 1, "stop": "tight", "target_r": 2.0}


def _h02_world(later_px=101.0, segments=None):
    """Quiet 100.0 tape for 3 h, a resistance 101.05 (two swing highs), a buy burst through it at T0 + 2 h + 30 s."""
    k0 = T0 - 25 * 60 * MIN
    rows_kl = []
    for i in range(112):
        hi = 100.5
        if i == 94:
            hi = 101.0
        if i == 98:
            hi = 101.05
        rows_kl.append((k0 + i * 15 * MIN, hi, 99.5, 100.0, 1e7))
    kl = pd.DataFrame(rows_kl, columns=["open_ms", "high", "low", "close", "quote_volume"])
    rows = []
    for b in range(36):
        o = T0 + b * 5 * MIN
        rows += [(o, 100.0, 0.5, "buy"), (o + 1000, 100.0, 0.5, "sell")]
        if b == 24:
            rows += [(o + 30_000, 101.2, 5.0, "buy"), (o + 30_100, 101.3, 1.0, "buy"), (o + 60_000, later_px, 1.0, "buy")]
    rows.sort(key=lambda r: r[0])
    return _feat(rows, kl=kl, start=T0 + 60 * MIN, segments=segments)


def test_r12_h02_plan_is_made_from_the_trigger_print_and_impulse_goes_to_the_engine():
    a = h02.HYPOTHESIS.signals(_h02_world(later_px=101.0), H02_PARAMS)
    assert len(a) == 1
    s = a[0]
    assert s.stop_px == pytest.approx(101.2 * (1 - 0.0020)) and s.target_px == pytest.approx(101.2 * (1 + 2.0 * 0.0020))
    assert s.time_exit_s == h02.TIME_EXIT_S and s.impulse_s == h02.IMPULSE_S and s.impulse_min == pytest.approx(0.5 * 0.0020 * 101.2)
    assert h02.HYPOTHESIS.signals(_h02_world(later_px=105.0), H02_PARAMS) == a  # nothing after the action print is read


def test_r06_h02_recording_hole_is_not_known_to_the_signal():
    t = T0 + 24 * 5 * MIN + 30_000
    end = T0 + 36 * 5 * MIN
    sig = h02.HYPOTHESIS.signals(_h02_world(segments=((T0 - 3_600_000, t + 10_000), (t + 20 * MIN, end))), H02_PARAMS)
    assert len(sig) == 1 and sig[0].hole_exit_ms == t + 20 * MIN and sig[0].time_exit_s == h02.TIME_EXIT_S


def test_r06_h01_recording_hole_is_not_known_to_the_signal():
    from lab.setups import h01

    t = T0 + 30 * MIN
    hole = t + 30 * MIN
    ts = pd.to_datetime([t - 40 * MIN, t - 20 * MIN, t + MIN], unit="ms", utc=True)
    tape = pd.DataFrame({"ts": ts, "ts_local": ts, "px": [110.0, 110.0, 110.0], "qty": [1.0] * 3, "side": ["buy"] * 3})
    data = h01._Data("binance_spot", "BTCUSDT", tape, pd.DataFrame(), cands={(1.5, 10): [(t, True, 100.0, 5.0, hole)]},
                     holes=(hole,))
    sig = h01.HYPOTHESIS.signals(data, {"density_min_x_vol5m": 1.5, "entry_offset_bps": 10, "target_bps": 5})
    assert len(sig) == 1  # the order (cancelled by the hole) and the trade are kept; nothing is cut before the hole
    assert sig[0].order_life_s == 1800.0 and sig[0].time_exit_s == h01.TIME_EXIT_S and sig[0].hole_exit_ms == hole
