"""PM-02 tests: rewards scoring and the crowd bounds, the replay's quote / fill arithmetic, the censoring rules.
Synthetic data only, no database."""
import math
import sys
from pathlib import Path

import numpy as np
import pandas as pd
import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from pm_02 import policy as P  # noqa: E402
from pm_02 import replay as R  # noqa: E402
from pm_02 import scoring as S  # noqa: E402


# ---- scoring ---------------------------------------------------------------------------------------------------

def test_order_score_matches_the_docs_worked_example():
    # docs.polymarket.com/programs/liquidity-rewards: mid 0.50, v = 3 c; 100 @ 1 c, 200 @ 2 c, 100 @ 1 c.
    q = S.order_score([1.0, 2.0, 1.0], [100, 200, 100], 3.0).sum()
    assert q == pytest.approx((2 / 3) ** 2 * 100 + (1 / 3) ** 2 * 200 + (2 / 3) ** 2 * 100)


def test_order_score_band_edges():
    assert S.order_score(0.0, 100, 3.0) == pytest.approx(100)
    assert S.order_score(3.0, 100, 3.0) == 0.0  # at v: nothing
    assert S.order_score(-0.5, 100, 3.0) == 0.0  # wrong side of the mid
    assert S.order_score(-1e-12, 100, 3.0) == pytest.approx(100)  # rounding guard


def test_qmin_two_sided_rule_and_band():
    assert S.qmin(90, 30, 0.5) == pytest.approx(30)  # min wins
    assert S.qmin(90, 10, 0.5) == pytest.approx(30)  # one-sided third wins
    assert S.qmin(90, 0, 0.5) == pytest.approx(30)
    assert S.qmin(90, 0, 0.95) == 0.0  # out of [0.10, 0.90]: must be two-sided
    assert S.qmin(90, 40, 0.05) == pytest.approx(40)


def test_side_scores_padded_levels():
    px = np.array([[0.49, 0.48, np.nan]])
    sz = np.array([[100, 200, np.nan]])
    got = S.side_scores(px, sz, np.array([0.50]), np.array([3.0]), bid=True)
    assert got[0] == pytest.approx((2 / 3) ** 2 * 100 + (1 / 3) ** 2 * 200)


def test_crowd_bounds_contain_every_split():
    """Any split of the aggregated (A, B) into makers scores between crowd_lo and crowd_hi; both are attained."""
    rng = np.random.default_rng(7)
    for _ in range(300):
        n = rng.integers(1, 6)
        a = rng.exponential(100, n) * (rng.random(n) < 0.8)
        b = rng.exponential(100, n) * (rng.random(n) < 0.8)
        mid = rng.choice([0.05, 0.5, 0.95])
        total = S.qmin(a, b, mid).sum()
        lo, hi = S.crowd_lo(a.sum(), b.sum(), mid), S.crowd_hi(a.sum(), b.sum(), mid)
        assert lo - 1e-9 <= total <= hi + 1e-9
    # attained: balanced + one-sided maker hits the top, 3:1 makers hit the bottom
    assert S.qmin(np.array([100, 200]), np.array([100, 0]), 0.5).sum() == pytest.approx(S.crowd_hi(300, 100, 0.5))
    assert S.qmin(np.array([75, 25]), np.array([25, 75]), 0.5).sum() == pytest.approx(S.crowd_lo(100, 100, 0.5))


def test_crowd_one_is_not_a_bound():
    # pm_bot's crowd-as-one-maker can be below the real crowd (so our share is NOT a lower bound) ...
    assert S.crowd_one(400, 100, 0.5) < S.qmin(np.array([100, 300]), np.array([100, 0]), 0.5).sum()
    # ... and above it.
    assert S.crowd_one(100, 100, 0.5) > S.qmin(np.array([100, 0]), np.array([0, 100]), 0.5).sum()


def test_share_and_adj_mid():
    assert S.share(1.0, 3.0) == pytest.approx(0.25)
    assert S.share(0.0, 0.0) == 0.0
    bp, bs = np.array([[0.48, 0.47]]), np.array([[10.0, 500.0]])
    ap, az = np.array([[0.52, 0.55]]), np.array([[500.0, 500.0]])
    # the 10-share bid is below the cutoff: adjusted mid uses 0.47
    assert S.adj_mid(bp, bs, ap, az, np.array([100.0]))[0] == pytest.approx((0.47 + 0.52) / 2)


# ---- replay arithmetic ------------------------------------------------------------------------------------------

def test_quote_prices_round_away_and_stay_in_band():
    bid, ask = R.quote_prices(0.505, 0.50, 0.51, 0.01, 1.0, 3.5)
    assert (bid, ask) == (pytest.approx(0.49), pytest.approx(0.52))
    # never at or through the touch
    bid, ask = R.quote_prices(0.50, 0.495, 0.50 + 0.001, 0.001, 0.0, 3.5)
    assert bid <= 0.50 and ask >= 0.496
    # offset beyond the band -> no quote
    bid, ask = R.quote_prices(0.50, 0.49, 0.51, 0.01, 4.0, 3.5)
    assert math.isnan(bid) and math.isnan(ask)


def test_apply_fill_cost_basis():
    inv, cash, cost = R.apply_fill(0.0, 0.0, 0.0, "bid", 0.40, 100)
    assert (inv, cash, cost) == (pytest.approx(100), pytest.approx(-40), pytest.approx(40))
    inv, cash, cost = R.apply_fill(inv, cash, cost, "ask", 0.50, 50)  # half closed
    assert (inv, cash, cost) == (pytest.approx(50), pytest.approx(-15), pytest.approx(20))
    inv, cash, cost = R.apply_fill(inv, cash, cost, "ask", 0.60, 80)  # flip to long NO 30 @ 0.40
    assert inv == pytest.approx(-30) and cost == pytest.approx(30 * 0.40) and cash == pytest.approx(33)


def test_worst_rule_lets_a_short_grow_as_the_price_rises():
    """pm_bot's cap is the resolution loss at the CURRENT mark: a short YES looks safer the more it has lost."""
    p = R.Params(cap_usd=300.0)
    size = 200.0
    assert not R.allowed("ask", -1000.0, 0.0, 0.60, size, p)  # 1200 x 0.40 = 480 > 300
    assert R.allowed("ask", -1000.0, 0.0, 0.85, size, p)  # 1200 x 0.15 = 180 <= 300: keeps selling into the rise


# ---- censoring rules --------------------------------------------------------------------------------------------

def test_side_allowed_rules():
    r = P.Rule(inv_rule="shares", cap_k=2)
    assert P.side_allowed("bid", 100, 0, 0.5, 100, r)  # 200 <= 2 x 100
    assert not P.side_allowed("bid", 150, 0, 0.5, 100, r)
    assert P.side_allowed("ask", 250, 0, 0.5, 100, r)  # reducing side always quotes
    c = P.Rule(inv_rule="cost", cap_usd=100)
    assert P.side_allowed("ask", -100, 30, 0.5, 100, c)  # 30 + 100 x 0.5 = 80
    assert not P.side_allowed("ask", -100, 60, 0.5, 100, c)
    t = P.Rule(trend_c=5, trend_h=6)
    assert not P.side_allowed("ask", 0, 0, 0.7, 100, t, move_c=8)  # selling into a rise
    assert P.side_allowed("bid", 0, 0, 0.7, 100, t, move_c=8)  # buying with it
    assert P.side_allowed("ask", 300, 0, 0.7, 100, t, move_c=8)  # reducing a long is fine


def _synthetic():
    t0 = pd.Timestamp("2026-12-10", tz="UTC")
    ts = [t0 + pd.Timedelta(minutes=i) for i in range(600)]
    mid = np.linspace(0.50, 0.80, 600)  # 30 c rise over 10 h
    rw = pd.DataFrame({"ts": ts, "run_id": "r1", "condition_id": "c", "adj_mid": mid, "our_q": 10.0,
                       "crowd_q": 30.0, "share": 0.25, "usd": 100 * 0.25 / 1440, "rate": 100.0})
    book = pd.DataFrame({"ts": ts, "condition_id": "c", "bid_px": [np.array([m - 0.005]) for m in mid],
                         "bid_sz": [np.array([500.0])] * 600, "ask_px": [np.array([m + 0.005]) for m in mid],
                         "ask_sz": [np.array([500.0])] * 600})
    # our ask is lifted every 30 min into the rise
    fi = list(range(15, 600, 30))
    fills = pd.DataFrame({"ts": [ts[i] for i in fi], "run_id": "r1", "condition_id": "c", "side": "ask",
                          "price": [mid[i] + 0.01 for i in fi], "size": 100.0, "through": True, "mid": [mid[i] for i in fi]})
    pnl = pd.DataFrame({"ts": [ts[-1]], "run_id": "r1", "condition_id": "c", "mid": [mid[-1]], "inventory": [0.0],
                        "cash": [0.0], "trade_pnl": [0.0], "rewards_usd": [0.0], "worst_loss": [0.0]})
    markets = pd.DataFrame({"condition_id": ["c"], "question": ["q"], "min_size": [100.0], "min_order_size": [5.0],
                            "max_spread_c": [3.5], "tick": [0.01], "rate_per_day": [100.0]})
    return {"book": book, "pnl": pnl, "markets": markets}, rw, fills


def test_evaluate_base_keeps_all_fills_and_marks_them():
    d, rw, fills = _synthetic()
    res, kf, rew = P.evaluate(d, rw, fills, P.Rule(cap_usd=1e9))
    assert res.kept.sum() == len(fills)
    expect = float(((fills.price - 0.80) * fills["size"]).sum())  # short YES marked at the last mid
    assert res.trade.sum() == pytest.approx(expect)
    assert res.rewards.sum() == pytest.approx(rw.usd.sum())
    day = P.daily(rew)
    assert day.trade.sum() == pytest.approx(rew.groupby(["run_id", "condition_id"]).mtm.last().sum())


def test_evaluate_trend_rule_stops_selling_into_the_rise():
    d, rw, fills = _synthetic()
    base, _, _ = P.evaluate(d, rw, fills, P.Rule(cap_usd=1e9))
    trend, kf, _ = P.evaluate(d, rw, fills, P.Rule(cap_usd=1e9, trend_c=5, trend_h=2))
    assert 0 < trend.kept.sum() < base.kept.sum()
    assert trend.trade.sum() > base.trade.sum()  # fewer shorts into the rise lose less
    assert trend.rewards.sum() < base.rewards.sum()  # the blocked side costs reward (one-sided / c)
    # once the trend guard blocks the ask, the rest of the samples score one-sided
    assert trend.rewards.sum() > base.rewards.sum() / S.C * 0.5


def test_evaluate_stop_cuts_everything_after_the_stop():
    d, rw, fills = _synthetic()
    res, kf, rew = P.evaluate(d, rw, fills, P.Rule(cap_usd=1e9, stop_usd=5))
    assert bool(res.stopped.iloc[0])
    stop_t = kf.t.max()
    assert (rew[rew.t > stop_t].usd == 0).all()
