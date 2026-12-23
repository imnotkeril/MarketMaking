"""DCA-01 on synthetic prices only: ledger, hand-worked path, controls, planted dips, no gain on noise, no look-ahead."""
import sys
from pathlib import Path

import numpy as np
import pandas as pd
import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from dca_01 import engine as E  # noqa: E402
from dca_01 import signals as S  # noqa: E402

K = 4  # coins per market


def market(ret, gap=None, start="2019-01-01", p0=100.0):
    """Prices from daily close-to-close log returns [T, N]; open = previous close x exp(gap)."""
    close = p0 * np.exp(np.cumsum(ret, axis=0))
    prev = np.vstack([np.full((1, ret.shape[1]), p0), close[:-1]])
    open_ = prev * np.exp(gap if gap is not None else 0.0)
    days = pd.date_range(start, periods=len(ret), freq="D")
    return E.Market(open_, close, np.asarray(days.day == 1))


def noise(T=1100, n=8, sd=0.04, seed=1, drift=0.0):
    """Log returns whose simple return has mean `drift`."""
    r = np.random.default_rng(seed).normal(0, sd, (T, n))
    return r - sd**2 / 2 + np.log1p(drift)


def accounts(mkt, first=1, months=24):
    ms = np.flatnonzero(mkt.month_start)
    s = [m for i, m in enumerate(ms[:-months]) if i >= first]
    e = [ms[list(ms).index(m) + months] - 1 for m in s]
    n = mkt.close.shape[1]
    return E.Accounts(np.tile(np.arange(n), len(s)), np.repeat(s, n), np.repeat(e, n))


def strategies(close, k=K):
    out = {}
    for unit in (False, True):
        i = S.indicators(close, k, unit)
        out |= {("P", unit): E.P(i), ("N1", unit): E.Smart(S.n1(i)), ("N2", unit): E.Smart(S.n2(i)),
                ("P-tpz", unit): E.P(i, "z"), ("P-tpma", unit): E.P(i, "ma")}
    return out


@pytest.fixture(scope="module")
def mkt():
    g = np.random.default_rng(9).normal(0, 0.002, (1100, 8))
    return market(noise(sd=0.05, drift=0.0005), g)


# --- ledger --------------------------------------------------------------------------------------------------------------

def test_ledger_identity_and_no_negative_reserve_on_every_day_for_every_strategy(mkt):
    acc = accounts(mkt)
    for name, strat in strategies(mkt.close).items():
        r = E.simulate(mkt, acc, strat, apr=0.04)  # `check` runs every day and raises
        assert r.ledger_error < 1e-4, name
        assert (r.contributed == 24_000).all() and r.buys.sum() > 0, name


def test_ledger_check_catches_money_counted_twice():
    """The notebooks' defect: the reserve part is added to the reserve and also stays in cash."""
    class Doubled(E.Ledger):
        def contribute(self, amount, split):
            now = super().contribute(amount, split)
            self.idle += amount * (split[1] + split[2])
            return now

    split = np.array(S.SPLIT_P)[:, None]
    for cls, ok in ((E.Ledger, True), (Doubled, False)):
        led = cls(1)
        led.buy(led.contribute(np.array([1000.0]), split), np.array([50.0]))
        if ok:
            led.check(led.value(np.array([50.0])))
        else:
            with pytest.raises(AssertionError, match="ledger broken"):
                led.check(led.value(np.array([50.0])))


def test_ledger_check_catches_an_overspent_reserve():
    led = E.Ledger(1)
    led.buy(led.contribute(np.array([1000.0]), np.array(S.SPLIT_P)[:, None]), np.array([50.0]))
    led.buy(led.take(np.array([200.0]), np.array([0.0])), np.array([50.0]))
    with pytest.raises(AssertionError, match="lowest balance -50"):
        led.check(led.value(np.array([50.0])))


def test_plain_equals_closed_form(mkt):
    acc = accounts(mkt)
    v, c = E.plain_value(mkt, acc)
    r = E.simulate(mkt, acc, E.Plain())
    np.testing.assert_allclose(r.value, v, rtol=1e-12)
    np.testing.assert_array_equal(r.contributed, c)


# --- a path worked out by hand -------------------------------------------------------------------------------------------

def test_hand_worked_path_of_p():
    """Price 100 to 31 Jan, 1 Feb contribution at 100, close of 3 Feb 75 (-25 %), 4 Feb 75, 5 Feb 75, then 100.

    Fee 0, slippage 0. Feb: 700 at 100 = 7 coins; dip 150, Z 100, idle 50. Signal at the close of 3 Feb: -25 % reaches
    -20 % first: 25 % of 150 = 37.5 at the open of 4 Feb (75) = 0.5 coins, dip 112.5. Signal at the close of 4 Feb: -10 %
    step: 15 % of 112.5 = 16.875 at 75 = 0.225 coins, dip 95.625. No Z yet (fewer than 200 bars).
    End 28 Feb at 100: 7.725 x 100 + 95.625 + 100 + 50 = 1018.125."""
    days = pd.date_range("2019-01-01", "2019-02-28")
    close = np.full(len(days), 100.0)
    i = days.get_loc(pd.Timestamp("2019-02-03"))
    close[i : i + 3] = 75.0
    open_ = np.r_[100.0, close[:-1]]
    m = E.Market(open_[:, None], close[:, None], np.asarray(days.day == 1))
    acc = E.Accounts(np.array([0]), np.array([31]), np.array([len(days) - 1]))
    r = E.simulate(m, acc, E.P(S.indicators(m.close, 1)), fee=0, slip=0, record=True)
    assert r.value[0] == pytest.approx(1018.125, abs=1e-9)
    assert list(np.flatnonzero(r.plan[:, 0])) == [i + 1, i + 2] and r.buys[0] == 2
    assert E.simulate(m, acc, E.Plain(), fee=0, slip=0).value[0] == pytest.approx(1000.0)
    # with costs: 1000 / 1.001 / (100 x 1.001) coins
    assert E.simulate(m, acc, E.Plain()).value[0] == pytest.approx(1000 / 1.001**2, abs=1e-9)


def test_p_steps_rearm_only_above_minus_5():
    close = np.r_[np.full(40, 100.0), 85, 85, 93, 85, 97, 85, 85].reshape(-1, 1)
    m = E.Market(np.vstack([close[:1], close[:-1]]), close, np.asarray(pd.date_range("2019-01-01", periods=len(close)).day == 1))
    acc = E.Accounts(np.array([0]), np.array([31]), np.array([len(close) - 1]))
    r = E.simulate(m, acc, E.P(S.indicators(close, 1)), record=True)
    assert list(np.flatnonzero(r.plan[:, 0])) == [41, 46]  # the -7 % day does not re-arm, the -3 % day does


def test_take_profit_step_sells_once_and_pays_the_dip_reserve():
    p = E.P(S.Indicators(*[None] * 10), "z")
    p.ind.z = np.array([[1.6], [1.7], [2.6], [2.1], [1.4], [1.6]])
    p.bind(E.Accounts(np.array([0]), np.array([1]), np.array([9])))
    assert [float(p.sell_share(y, np.array([True]))[0]) for y in range(6)] == [0.3, 0, 0.5, 0, 0, 0.3]
    led = E.Ledger(1)
    led.buy(led.contribute(np.array([1000.0]), np.array(S.SPLIT_P)[:, None]), np.array([50.0]))
    led.sell(led.units * 0.5, np.array([50.0]))
    led.check(led.value(np.array([50.0])))
    # 700 bought 700 / 1.001^2 worth of coins; half of them sold at 0.999^2 of the price
    assert led.dip[0] == pytest.approx(150 + 350 / 1.001**2 * 0.999**2, abs=1e-9)


# --- controls ------------------------------------------------------------------------------------------------------------

def test_thresholds_that_never_trigger_equal_the_constant_cash_control(mkt):
    acc = accounts(mkt)
    i = S.indicators(mkt.close, K)
    i.dd, i.z = np.zeros_like(i.dd), np.zeros_like(i.z)
    never = E.simulate(mkt, acc, E.P(i))
    plain = E.simulate(mkt, acc, E.Plain(), record=True)
    c = E.constant_cash_share(plain, E.money_in(mkt, acc), never.cash_share)
    np.testing.assert_allclose(c, 0.30, atol=1e-9)
    ctl = E.simulate(mkt, acc, E.ConstantCash(c))
    np.testing.assert_allclose(ctl.value, never.value, rtol=1e-9)
    # the same for the notebooks' rules with a fixed split
    s = S.n1(S.indicators(mkt.close, K))
    s.go = np.zeros_like(s.go)
    n = E.simulate(mkt, acc, E.Smart(s, (0.6, 0.2, 0.2, 0.0)))
    np.testing.assert_allclose(n.value, E.simulate(mkt, acc, E.ConstantCash(0.4)).value, rtol=1e-9)


def test_constant_cash_has_the_cash_share_of_the_version(mkt):
    acc = accounts(mkt)
    plain = E.simulate(mkt, acc, E.Plain(), record=True)
    for name, strat in strategies(mkt.close).items():
        r = E.simulate(mkt, acc, strat)
        c = E.constant_cash_share(plain, E.money_in(mkt, acc), r.cash_share)
        np.testing.assert_allclose(E.simulate(mkt, acc, E.ConstantCash(c)).cash_share, r.cash_share, atol=1e-6, err_msg=str(name))


def test_random_days_keep_number_and_shares_of_the_buys(mkt):
    acc = accounts(mkt)
    strat = E.Smart(S.n2(S.indicators(mkt.close, K)))
    r = E.simulate(mkt, acc, strat, record=True)
    plan = E.random_plan(r.plan, acc, acc.end, np.random.default_rng(0))
    for a in range(len(acc)):
        f, g = r.plan[r.plan[:, a] > 0, a], plan[plan[:, a] > 0, a]
        np.testing.assert_array_equal(f, g)
    out = E.simulate(mkt, acc, E.RandomDays(strat, plan))
    # a drawn day on which the reserve is empty (all of it spent earlier that month) buys nothing
    assert (out.buys <= r.buys).all() and (r.plan > 0.999).any()
    # P never empties its reserve: every account makes exactly as many buys on the random days
    p = E.P(S.indicators(mkt.close, K))
    rp = E.simulate(mkt, acc, p, record=True)
    assert (rp.plan < 0.999).all() and (rp.buys > 0).all()
    drawn = E.random_plan(rp.plan, acc, acc.end, np.random.default_rng(1))
    assert not np.array_equal(drawn, rp.plan)
    np.testing.assert_array_equal(E.simulate(mkt, acc, E.RandomDays(p, drawn)).buys, rp.buys)
    # the version's own days give the version back
    same = E.simulate(mkt, acc, E.RandomDays(strat, r.plan))
    np.testing.assert_allclose(same.value, r.value, rtol=0.02)


# --- signal versus noise -------------------------------------------------------------------------------------------------

def gain(mkt, acc, strat):
    v, c = E.plain_value(mkt, acc)
    return (E.simulate(mkt, acc, strat).value - v) / c


def dips(T=1100, n=4, every=60, depth=0.35):
    """Flat price with a crash of `depth` over 5 days every `every` days that is recovered in the next 10 days."""
    r = np.random.default_rng(3).normal(0, 0.004, (T, n))
    for s in range(250, T - 20, every):
        r[s : s + 5] += np.log(1 - depth) / 5
        r[s + 5 : s + 15] -= np.log(1 - depth) / 10
    return r


def test_planted_dips_are_bought_and_pay():
    m = market(dips())
    acc = accounts(m, first=8)
    plain_c = E.simulate(m, acc, E.Plain(), record=True)
    for name, strat in strategies(m.close).items():
        if "tp" in name[0]:
            continue
        r = E.simulate(m, acc, strat, record=True)
        # every planted crash that an account lives through (from its second month on) is bought within its 15 days
        hit = [(r.plan[s + 1 : s + 16, a] > 0).any() for s in range(250, len(m.close) - 20, 60)
               for a in range(len(acc)) if acc.start[a] + 31 <= s and s + 16 <= acc.end[a]]
        # N1 in volatility units is exempt: for a coin that crashes every 60 days, -35 % is not always 40 points deep
        assert len(hit) > 100 and np.mean(hit) > (0.3 if name == ("N1", True) else 0.95), (name, np.mean(hit))
        c = E.constant_cash_share(plain_c, E.money_in(m, acc), r.cash_share)
        assert (r.value - E.simulate(m, acc, E.ConstantCash(c)).value).mean() / 24_000 > 0.005, name


def test_no_gain_on_a_price_without_drift():
    """600 independent coins, simple returns with mean zero: G must be zero within noise, up to the costs saved."""
    n = 600
    m = market(noise(T=1000, n=n, sd=0.03, seed=11))
    ms = np.flatnonzero(m.month_start)
    acc = E.Accounts(np.arange(n), np.full(n, ms[8]), np.full(n, ms[32] - 1))
    for name, strat in strategies(m.close).items():
        d = gain(m, acc, strat)
        assert abs(d.mean() - 0.0005) < 3.5 * d.std() / np.sqrt(n), (name, d.mean(), d.std() / np.sqrt(n))


def test_log_ratio_would_reward_idle_cash_on_the_same_price():
    """Why PREREG does not use the ratio: cash alone, without any timing, 'wins' on a price without drift."""
    n = 600
    m = market(noise(T=1000, n=n, sd=0.04, seed=12))
    ms = np.flatnonzero(m.month_start)
    acc = E.Accounts(np.arange(n), np.full(n, ms[8]), np.full(n, ms[32] - 1))
    v, _ = E.plain_value(m, acc)
    x = np.log(E.simulate(m, acc, E.ConstantCash(0.3)).value / v)
    assert x.mean() > 5 * x.std() / np.sqrt(n)


# --- no look-ahead -------------------------------------------------------------------------------------------------------

def spy(strat):
    """Logs {signal row: copy of the answer} of the monthly split and of the take-profit sells."""
    log = {"split": {}, "sell_share": {}}

    def wrap(name, f):
        def call(y, *a):
            out = f(y, *a)
            log[name][y] = None if out is None else np.array(out)
            return out
        setattr(strat, name, call)

    for name in log:
        if hasattr(strat, name):
            wrap(name, getattr(strat, name))
    return log


def test_future_prices_never_change_past_buys():
    """Two markets that part at the close of `cut`, the first day of a month: everything traded at the open of `cut` and
    before (contribution split, reserve buys, take-profit sells) must be the same, and must differ later."""
    r1 = noise(sd=0.05, drift=0.0005)
    r1[620:680, :4] += 0.02  # a rally before the cut, so that every take-profit variant sells
    g = np.random.default_rng(9).normal(0, 0.002, (1100, 8))
    mkt = market(r1, g)
    cut = int(np.flatnonzero(mkt.month_start)[27])
    r2 = r1.copy()
    r2[cut:] = noise(seed=77, sd=0.09)[cut:]
    other = market(r2, g)
    np.testing.assert_array_equal(other.close[:cut], mkt.close[:cut])
    np.testing.assert_array_equal(other.open[: cut + 1], mkt.open[: cut + 1])
    acc = accounts(mkt)
    for (name, a), b in zip(strategies(mkt.close).items(), strategies(other.close).values()):
        la, lb = spy(a), spy(b)
        ra, rb = E.simulate(mkt, acc, a, record=True), E.simulate(other, acc, b, record=True)
        # the buy at the open of `cut` still uses only the closes before it
        np.testing.assert_array_equal(ra.plan[: cut + 1], rb.plan[: cut + 1], err_msg=str(name))
        np.testing.assert_array_equal(ra.daily[:cut], rb.daily[:cut])
        assert not np.array_equal(ra.plan[cut + 1 :], rb.plan[cut + 1 :]), name
        assert cut - 1 in la["split"], "the cut day must be a contribution day"
        for part in la:  # signal row y is traded at the open of y + 1, so rows up to cut - 1 are common
            for y in (y for y in la[part] if y < cut and la[part][y] is not None):
                np.testing.assert_array_equal(la[part][y], lb[part][y], err_msg=f"{name} {part} row {y}")
        if "tp" in name[0]:
            assert sum(v.sum() for y, v in la["sell_share"].items() if y < cut) > 0, name
            assert any(not np.array_equal(v, lb["sell_share"][y]) for y, v in la["sell_share"].items() if y >= cut), name
        if name[0].startswith("N"):
            assert len({x for y, v in la["split"].items() if y < cut for x in v[0]}) > 1, "more than one regime"
            assert any(not np.array_equal(v, lb["split"][y]) for y, v in la["split"].items() if y >= cut), name


def test_separate_plain_python_calculation_gives_the_same_values(mkt):
    from dca_01.tests import naive
    days, ms = pd.date_range("2019-01-01", periods=1100), np.flatnonzero(mkt.month_start)
    cases = [(f"coin {j}", j, ms[a], ms[a + 24] - 1) for j in (0, 5) for a in (7, 11)]  # from day 200 on
    assert naive.compare(mkt, days, cases) < 1e-6


def test_rank_uses_past_values_only_and_a_minimum():
    x = np.r_[np.arange(100.0), 5.5][:, None]
    k = S.past_rank(x)
    assert np.isnan(k[:59]).all() and (k[59:100] == 100).all()
    assert k[100, 0] == pytest.approx(100 * 7 / 101)


# --- score tables against the source -------------------------------------------------------------------------------------

def ind(dd=0.0, z=0.0, rsi=50.0, rank=50.0, speed=0.0, reversal=False, stress=1.0):
    a = {k: np.array([[float(v)]]) for k, v in dict(dd=dd, z=z, rsi=rsi, vol_rank=rank, speed=speed, stress=stress).items()}
    return S.Indicators(np.array([[1.0]]), None, a["dd"], a["z"], a["z"], a["rsi"], a["vol_rank"], a["speed"],
                        np.array([[reversal]]), a["stress"])


@pytest.mark.parametrize("kw, score, go, size", [
    (dict(dd=-45, z=-3, rsi=15, rank=99, speed=-4), 100, True, 900 * 2.5),
    (dict(dd=-25, z=-1.6, rsi=35, rank=80, speed=-1.5), 50, False, 300 * 1.25),
    (dict(dd=-25, z=-1.6, rsi=35, rank=80, speed=-1.5, reversal=True, stress=2.0), 50, True, 300 * 1.25 * 2),
    (dict(dd=-45, z=-3, rsi=15, rank=99, speed=-0.4), 100, False, 900 * 0.5),
    (dict(dd=-45, z=-3, rsi=np.nan, rank=99, speed=-4), 0, False, 0),
])
def test_n1_table(kw, score, go, size):
    i = ind(**kw)
    b = S.n1(i)
    assert S.n1_score(i)[0, 0] == score and b.go[0, 0] == go and (b.base * b.mult)[0, 0] == pytest.approx(size)


@pytest.mark.parametrize("rank, dd, want", [(85, -25, 2), (85, -10, 1), (50, -16, 1), (50, -10, 0), (np.nan, -5, 0)])
def test_regime(rank, dd, want):
    assert S.regime(ind(dd=dd, rank=rank))[0, 0] == want


def test_n2_score_matches_a_literal_port_of_the_notebook(mkt):
    """Row by row against the notebook's own if-chains (notebook copy, cell 16), as written thresholds."""
    c = pd.Series(mkt.close[:, 0])
    i = S.indicators(mkt.close, K)
    dd, raw, _ = S.n2_parts(i)
    high = pd.concat([c.rolling(90).max(), c.rolling(180).max()], axis=1).max(axis=1)
    rel = (c - high) / high * 100
    rel = rel.fillna((c / c.cummax() - 1) * 100)
    delta = c.diff()
    rsi = 100 - 100 / (1 + delta.clip(lower=0).rolling(14).mean() / (-delta.clip(upper=0)).rolling(14).mean())
    z = ((c - c.rolling(200).mean()) / c.rolling(200).std()).fillna(0)
    macd = c.ewm(span=12, adjust=False).mean() - c.ewm(span=26, adjust=False).mean()
    hist = macd - macd.ewm(span=9, adjust=False).mean()
    sup = (c / c.rolling(20).min() - 1) * 100
    for t in range(300, 1100, 7):
        s = next((p for lim, p in ((-20, 30), (-15, 25), (-10, 20), (-7, 15), (-5, 10), (-3, 5)) if rel[t] <= lim), 0)
        s += next((p for lim, p in ((20, 20), (30, 15), (40, 10), (45, 5)) if rsi[t] < lim), 0)
        s += next((p for lim, p in ((-2, 15), (-1.5, 12), (-1, 8), (-0.7, 5)) if z[t] <= lim), 0)
        s += 15 if sup[t] < 5 else 10 if sup[t] < 10 else 0
        s += 10 if hist[t] > 0 and rsi[t] < 50 else 5 if hist[t] > 0 else 0
        s += next((p for lim, p in ((90, 10), (75, 7), (60, 4)) if i.vol_rank[t, 0] >= lim), 0)
        assert raw[t, 0] == s and dd[t, 0] == pytest.approx(rel[t]), t


def test_volatility_units():
    assert S.scaled(np.array([-0.4]), np.array([5.0]))[0] == pytest.approx(0.6 ** 0.2 - 1)
    rng = np.random.default_rng(5)
    m = S.vol_unit(np.exp(np.cumsum(rng.normal(0, 0.8 / np.sqrt(365), (2000, 1)), axis=0)))
    assert np.isnan(m[:90]).all() and m[-1, 0] == pytest.approx(5, rel=0.1)
    assert S.vol_unit(np.exp(np.cumsum(rng.normal(0, 0.001, (400, 1)), axis=0)))[-1, 0] == 1.0


def test_smart_cooldown_and_forced_buy():
    T = 200
    flat = lambda v: np.full((T, 1), v, float)  # noqa: E731
    go = np.zeros((T, 1), bool)
    go[40:75] = True
    dd = flat(-10)
    dd[50:] = -21  # more than 10 deeper: overrides the 30 days once
    sig = S.SmartBuys(go, flat(100), flat(1), dd, np.zeros((T, 1), bool), np.zeros((T, 1), np.int8), 30, 10.0)
    m = market(np.zeros((T, 1)))
    acc = E.Accounts(np.array([0]), np.array([31]), np.array([T - 1]))
    r = E.simulate(m, acc, E.Smart(sig), record=True)
    assert list(np.flatnonzero(r.plan[:, 0])) == [41, 51]
    sig.force_after, sig.force_base = 90, flat(200)
    r = E.simulate(m, acc, E.Smart(sig), record=True)
    assert list(np.flatnonzero(r.plan[:, 0])) == [41, 51, 142]


def test_a_delisted_coin_ends_its_account_at_the_last_close():
    m = market(noise(T=500, n=2))
    m.open[300:, 1] = m.close[300:, 1] = np.nan
    ms = np.flatnonzero(m.month_start)
    acc = E.Accounts(np.array([0, 1]), np.array([ms[5]] * 2), np.array([499] * 2))
    r = E.simulate(m, acc, E.P(S.indicators(m.close, 2)))
    assert r.months[1] == ((ms >= ms[5]) & (ms < 300)).sum() < r.months[0]
    v, c = E.plain_value(m, acc)
    np.testing.assert_allclose(E.simulate(m, acc, E.Plain()).value, v)
