"""FUND-01 tests: funding timing, delta neutrality, costs, rebalance, liquidation, reverse leg, causal signal,
hysteresis, statistics, alt ranking. Synthetic data only: no network, no database."""
import sys
from pathlib import Path

import numpy as np
import pandas as pd
import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from fund_01 import sim as S  # noqa: E402
from fund_01 import stats as T  # noqa: E402
from fund_01 import universe as U  # noqa: E402

T0 = pd.Timestamp("2024-01-01", tz="UTC")
ZERO = S.Costs(0, 0, 0, 0)


def candles(close, hi=None, lo=None, start=T0):
    close = np.asarray(close, float)
    idx = pd.date_range(start, periods=len(close), freq="h", tz="UTC")
    return pd.DataFrame({"open": close, "high": close if hi is None else hi, "low": close if lo is None else lo,
                         "close": close, "qvol": 1.0}, index=idx)


def fund_every_8h(n_hours, rate, start=T0):
    ts = pd.date_range(start, periods=n_hours, freq="h", tz="UTC")
    ts = ts[ts.hour % 8 == 0]
    return pd.DataFrame({"ts": ts, "rate": rate})


def make(n=48, spot=100.0, perp=100.0, rate=0.0001, **kw):
    sp = np.full(n, spot) if np.isscalar(spot) else np.asarray(spot, float)
    pp = np.full(n, perp) if np.isscalar(perp) else np.asarray(perp, float)
    return S.build_pair(candles(sp), candles(pp, kw.get("hi"), kw.get("lo")), fund_every_8h(n + 24, rate),
                        kw.get("borrow"))


def test_print_at_close_time_is_booked_on_that_bar():
    p = make(n=24)
    # bar i closes at T0 + (i+1)h; prints at 08:00 and 16:00 -> bars 7 and 15 (00:00 of day 2 -> bar 23)
    assert np.flatnonzero(p.fund).tolist() == [7, 15, 23]
    assert p.t[7] == T0 + pd.Timedelta(hours=8)


def test_open_at_print_time_misses_it_close_at_print_time_gets_it():
    p = make(n=24, rate=0.001)
    d = np.zeros(24, dtype=np.int8)
    d[7:15] = 1          # open at close of bar 7 (08:00), close at bar 15 (16:00)
    h, c = S.simulate(p, d, ZERO, S.Params(idle_apr=0.0))
    n = 1 / (1 + 1 / 3)
    assert h["funding"].sum() == pytest.approx(0.001 * n)   # only the 16:00 print
    assert h["funding"].iloc[15] == pytest.approx(0.001 * n)
    assert c["trips"] == 1


def test_always_on_flat_prices_funding_minus_costs():
    n = 72
    p = make(n=n, rate=0.0002)
    costs = S.Costs(12.0, 6.0, 12.0, 6.0)
    h, c = S.simulate(p, S.desired_always(n), costs, S.Params(idle_apr=0.0))
    N = 0.75
    prints = int(p.fund[1:].astype(bool).sum())   # opened at bar 0, all later prints received
    assert h["funding"].sum() == pytest.approx(prints * 0.0002 * N)
    assert h["cost"].sum() == pytest.approx(-2 * N * (12 + 6) / 1e4)
    assert h["price"].sum() == pytest.approx(0.0)


def test_delta_neutral_when_spot_and_perp_move_together_with_rebalance():
    path = np.concatenate([np.linspace(100, 180, 60), np.linspace(180, 70, 60)])
    p = make(n=len(path), spot=path, perp=path, rate=0.0)
    h, c = S.simulate(p, S.desired_always(len(path)), S.Costs(0, 0, 10, 5), S.Params(idle_apr=0.0))
    assert h["price"].sum() == pytest.approx(0.0, abs=1e-12)
    assert c["rebal"] >= 4
    assert c["liq"] == 0
    assert h["rebal"].sum() < 0


def test_basis_widening_loses_on_positive_carry():
    n = 10
    spot = np.full(n, 100.0)
    perp = np.full(n, 100.0)
    perp[5:] = 100.5     # perp goes to +50 bps premium while short perp
    p = make(n=n, spot=spot, perp=perp, rate=0.0)
    h, _ = S.simulate(p, S.desired_always(n), ZERO, S.Params(idle_apr=0.0))
    assert h["price"].sum() == pytest.approx(-0.75 / 100 * 0.5)


def test_liquidation_on_spike_through_margin():
    n = 6
    px = np.full(n, 100.0)
    hi = px.copy()
    hi[3] = 140.0        # +40 % intrabar on a 3x short perp
    p = make(n=n, spot=px, perp=px, rate=0.0, hi=hi)
    h, c = S.simulate(p, S.desired_always(n), S.Costs(10, 5, 10, 5), S.Params(idle_apr=0.0))
    assert c["liq"] == 1
    assert h["liq"].sum() == pytest.approx(-0.01 * 0.75 * 1.4)
    assert h["price"].iloc[3] == pytest.approx(-0.75 * 0.4)


def test_reverse_leg_pays_borrow_and_receives_negative_funding():
    n = 25
    borrow = pd.Series(0.0876, index=pd.date_range(T0, periods=n, freq="h", tz="UTC"))
    p = make(n=n, rate=-0.001, borrow=borrow)
    d = np.full(n, -1, dtype=np.int8)
    d[-1] = 0
    h, c = S.simulate(p, d, ZERO, S.Params(idle_apr=0.0))
    N = 0.75
    assert h["funding"].sum() == pytest.approx(3 * 0.001 * N)
    assert h["borrow"].sum() == pytest.approx(-N * 0.0876 * 24 / 8760)
    assert c["hours_short"] == pytest.approx(24)


def test_idle_yield_only_while_flat():
    n = 49
    p = make(n=n)
    d = np.zeros(n, dtype=np.int8)
    h, _ = S.simulate(p, d, ZERO, S.Params(idle_apr=0.0876))
    assert h["idle"].sum() == pytest.approx(0.0876 * 48 / 8760)
    h2, _ = S.simulate(p, S.desired_always(n), ZERO, S.Params(idle_apr=0.0876))
    assert h2["idle"].sum() == pytest.approx(0.0)


def test_signal_is_causal_and_annualised():
    p = make(n=24 * 10, rate=0.0001)
    sig = S.signal_apr(p, 3)
    assert sig[-1] == pytest.approx(9 * 0.0001 / 3 * 365)
    k = 100
    f2 = p.fund_rate.copy()
    later = p.fund_ts > p.t[k].value
    f2[later] = 0.05
    p2 = S.PairData(**{**p.__dict__, "fund_rate": f2})
    assert S.signal_apr(p2, 3)[k] == pytest.approx(sig[k])
    assert S.signal_apr(p2, 3)[k + 8] != pytest.approx(sig[k + 8])


def test_switch_hysteresis_and_reverse():
    sig = np.array([0.0, 0.12, 0.08, 0.04, -0.01, -0.15, -0.06, -0.04, 0.2, 0.2])
    d = S.desired_switch(sig, 0.10, 0.05)
    assert d.tolist() == [0, 1, 1, 0, 0, 0, 0, 0, 1, 0]
    d2 = S.desired_switch(sig, 0.10, 0.05, reverse=True)
    assert d2.tolist() == [0, 1, 1, 0, 0, -1, -1, 0, 1, 0]


def test_window_keeps_signal_history():
    p = make(n=24 * 10, rate=0.0001)
    w = S.window(p, T0 + pd.Timedelta(days=5), T0 + pd.Timedelta(days=8))
    assert len(w.t) == 72
    full = S.signal_apr(p, 3)
    k = np.flatnonzero(p.t == w.t[0])[0]
    assert S.signal_apr(w, 3)[0] == pytest.approx(full[k])


def test_daily_groups_by_bar_open_date():
    p = make(n=48)
    h, _ = S.simulate(p, np.zeros(48, dtype=np.int8), ZERO, S.Params(idle_apr=0.0876))
    d = S.daily(h)
    assert len(d) == 2
    assert d["with_yield"].sum() == pytest.approx(h["idle"].sum())


def test_newey_west_equals_iid_se_at_lag_zero_and_grows_with_autocorrelation():
    rng = np.random.default_rng(0)
    x = rng.normal(size=2000)
    assert T.nw_se_mean(x, lag=0) == pytest.approx(x.std() / np.sqrt(len(x)))
    ar = np.zeros(2000)
    for i in range(1, 2000):
        ar[i] = 0.9 * ar[i - 1] + x[i]
    assert T.nw_se_mean(ar, lag=30) > 2 * T.nw_se_mean(ar, lag=0)


def test_max_drawdown_and_summary():
    assert T.max_drawdown([0.01, -0.02, -0.01, 0.05]) == pytest.approx(0.03)
    s = T.summarise(np.full(365, 0.0001))
    assert s["ann"] == pytest.approx(0.0365)
    assert s["mdd"] == 0


def test_pooled_averages_live_pairs():
    a = pd.Series([1.0, 1.0], index=[0, 1])
    b = pd.Series([3.0], index=[1])
    assert T.pooled({"a": a, "b": b}).tolist() == [1.0, 2.0]


def test_rank_filters_volume_then_takes_highest_funding():
    st = pd.DataFrame({"coin": list("ABCDEFG"), "mean_rate": [5, 4, 9, 3, 2, 1, 6],
                       "med_qvol": [2e8, 2e8, 1e7, 2e8, 2e8, 2e8, 2e8]})
    assert U.rank(st, n=5) == ["G", "A", "B", "D", "E"]


def test_candidates_exclude_majors_late_listings_and_no_spot():
    u = pd.DataFrame({"coin": ["BTC", "ADA", "NEW", "NOSPOT", "USDC"],
                      "onboard": pd.to_datetime(["2019-09-01", "2020-01-31", "2022-01-01", "2020-01-01", "2020-01-01"],
                                                utc=True),
                      "spot": [True, True, True, False, True]})
    assert U.candidates(u) == ["ADA"]


def test_costs_half_spread_floor_and_maker_variant():
    from fund_01 import run as R
    c = R.costs("binance", "BTC")
    assert (c.spot_bps, c.perp_bps) == (10.5, 5.5)
    assert R.half_spread("ADA") == pytest.approx(3.8)
    assert R.half_spread("UNKNOWN") == 2.0
    m = R.costs("bybit", "SOL", maker=True)
    assert (m.spot_bps, m.perp_bps) == (10.0, 2.0)
    assert m.rebal_perp_bps == pytest.approx(5.5 + 0.9)


def test_evaluate_pools_pairs_and_excess_is_yield_adjusted():
    from fund_01 import run as R
    n = 24 * 40
    ps = {("binance", "BTC"): make(n=n, rate=0.0003), ("bybit", "ETH"): make(n=n, rate=-0.0003)}
    w0, w1 = T0 + pd.Timedelta(days=5), T0 + pd.Timedelta(days=35)
    rows, s, pdf = R.evaluate(ps, ("V1", 3, 0.10, 0.0), w0, w1)
    assert s["pairs"] == 2
    btc = rows.set_index("pair").loc["binance:BTC"]
    eth = rows.set_index("pair").loc["bybit:ETH"]
    assert btc["funding_ann"] == pytest.approx(0.0003 * 3 * 365 * 0.75, rel=0.05)
    assert eth["in_pos"] == 0 and eth["excess_ann"] == pytest.approx(0.0, abs=2e-3)   # flat all along earns y
    assert s["excess"]["ann"] == pytest.approx((btc["excess_ann"] + eth["excess_ann"]) / 2, rel=1e-6, abs=1e-6)


def test_evaluate_counts_calendar_days_across_missing_bars():
    from fund_01 import run as R
    n = 24 * 20
    keep = np.ones(n, bool)
    keep[24 * 8:24 * 12] = False          # four days of missing bars, position held across the hole
    idx = pd.date_range(T0, periods=n, freq="h", tz="UTC")[keep]
    k = candles(np.full(keep.sum(), 100.0))
    k.index = idx
    p = S.build_pair(k, k.copy(), fund_every_8h(n + 24, 0.0003))
    assert p.fund.sum() == pytest.approx(0.0003 * 60, rel=0.05)   # prints in the hole land on the next bar
    rows, _, _ = R.evaluate({("binance", "BTC"): p}, ("V0",), T0, T0 + pd.Timedelta(days=30))
    r = rows.iloc[0]
    assert r["days"] == 20
    assert r["funding_ann"] == pytest.approx(0.0003 * 3 * 365 * 0.75, rel=0.08)
