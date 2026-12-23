"""INT-P14 checks: rule logic, gaps, costs, causality, planted continuation found, random walk gives nothing."""
import numpy as np
import pandas as pd

from lab.movers import data as D
from lab.movers import rules as R
from lab.movers import stats as S
from lab.movers import study
from lab.validation.causality import assert_causal

NAN = np.nan


def flat(n, value=100.0):
    return np.full(n, value)


def test_short_history_is_not_a_full_window():
    price = flat(20)
    price[3:] = 103.0
    price[1] = NAN  # the window of step 3 (steps 0..3) touches this gap
    ev = R.detect(price, 3, 0.02, 100)
    assert ev.index.tolist() == [5]  # steps 3 and 4 touch the gap; step 5 has a full window
    assert ev.dropped_window == 1
    assert R.detect(np.array([100.0, 103.0]), 5, 0.02, 1).index.size == 0  # history shorter than the window


def test_long_window_is_not_cut():
    n = 20000  # the donor capped its history at 4096 samples
    price = flat(n)
    price[-1] = 103.0
    price[n - 1 - 9000] = 100.0
    assert R.detect(price, 9000, 0.02, 1).index.tolist() == [n - 1]


def test_cooldown_direction_and_volume_floor():
    price = flat(40)
    price[10:] = 102.0
    price[30:] = 99.0
    ev = R.detect(price, 2, 0.01, 1)
    assert ev.index.tolist() == [10, 11, 30, 31] and ev.side.tolist() == [1, 1, -1, -1]
    assert R.detect(price, 2, 0.01, 5).index.tolist() == [10, 30]
    volume = np.full(40, 1e6)
    volume[:20] = NAN
    ev = R.detect(price, 2, 0.01, 5, volume=volume, floor=5e5)
    assert ev.index.tolist() == [30] and ev.below_volume == 1


def test_entry_one_step_later_at_ask_and_exit_at_bid():
    bid = np.array([100.0, 101.0, 102.0, 103.0, 104.0])
    ask = bid + 0.5
    ev = R.Events(np.array([0]), np.array([1], np.int8), np.array([0.01]), 0, 0)
    long_ = R.outcomes(ev, ask, bid, 2)
    assert long_.gross[0] == (103.0 / 101.5 - 1) * 1e4
    short = R.outcomes(R.Events(ev.index, -ev.side, ev.move, 0, 0), ask, bid, 2)
    assert short.gross[0] == (1 - 103.5 / 101.0) * 1e4


def test_horizon_that_touches_a_gap_or_the_end_is_dropped():
    bid = flat(10)
    bid[4] = NAN
    ev = R.Events(np.array([0, 2, 5, 8]), np.ones(4, np.int8), np.zeros(4), 0, 0)
    out = R.outcomes(ev, bid, bid, 2)
    assert out.keep.tolist() == [True, False, True, False] and out.dropped_gap == 2


def test_quote_grid_carries_a_quote_16_seconds_only_and_refuses_a_crossed_one():
    s = np.array([0, 40, 41])
    bid, ask = D.bbo_grid({0: (s, np.array([10.0, 11.0, 13.0]), np.array([10.1, 11.1, 12.0]))}, 1)
    assert bid[16] == 10.0 and np.isnan(bid[17]) and bid[40] == 11.0
    assert bid[41] == 11.0  # crossed quote ignored, the previous one stays


def test_future_prices_never_change_past_events():
    price = 100.0 * np.exp(np.cumsum(np.random.default_rng(1).normal(0, 0.004, 3000)))

    def feature(x):
        ev = R.detect(x, 5, 0.01, 30)
        out = np.zeros(x.size)
        out[ev.index] = ev.side
        return out

    assert np.abs(feature(price)).sum() > 10
    assert_causal(feature, price, n_cuts=30)


def planted(drift, *, n_days=10, seed=3):
    """1 s mid with a few 2 % jumps a day, each followed by `drift` (a fraction) spread over the next 60 s."""
    rng = np.random.default_rng(seed)
    n = n_days * 86400
    steps = rng.normal(0, 0.00003, n)
    for start in range(3600, n - 2000, 7200):
        side = rng.choice((-1.0, 1.0))
        steps[start] += side * 0.02
        steps[start + 1:start + 61] += side * drift / 60
    return 100.0 * np.exp(np.cumsum(steps)), np.arange(n) // 86400


def run(price, day_of, trial):
    bags = {t: study.Bag() for t in [trial]}
    ev = R.detect(price, trial[0], trial[1], study.COOLDOWN_S)
    out = R.outcomes(ev, price * 1.00005, price * 0.99995, trial[2])
    bags[trial].add(ev, out, out, study.FEE_BPS, day_of)
    net, _, day, _ = bags[trial].arrays()
    return S.summarize(net, day, n_boot=2000)


def test_planted_continuation_is_found_and_its_absence_is_not():
    trial = (30, 0.01, 60)
    found = run(*planted(0.005), trial)
    assert found.enough and found.lo > 0 and found.p < 0.01
    assert 20 < found.mean < 45  # about 50 bps planted, less the second of delay, spread and fees
    nothing = run(*planted(0.0), trial)
    assert nothing.enough and nothing.mean < 0


def test_random_walk_gives_nothing_beyond_noise():
    rng = np.random.default_rng(7)
    n = 10 * 86400
    price = 100.0 * np.exp(np.cumsum(rng.standard_t(3, n) * 0.0002))
    ev = R.detect(price, 60, 0.005, study.COOLDOWN_S)
    out = R.outcomes(ev, price, price, 300)
    s = S.summarize(out.gross[out.keep], (np.arange(n) // 86400)[ev.index[out.keep]], n_boot=2000)
    assert s.enough and s.lo < 0 < s.hi


def test_days_stay_together_in_the_bootstrap():
    net = np.r_[np.full(100, 10.0), np.full(100, -10.0)]
    two_days = S.summarize(net, np.r_[np.zeros(100), np.ones(100)], n_boot=2000)
    assert two_days.lo == -10.0 and two_days.hi == 10.0  # whole days, not single events
    assert S.summarize(net[:5], np.zeros(5)).p == 1.0 and S.summarize([], []).n == 0


def summary(n, days, mean, p):
    return S.Summary(n, days, mean, 0.5, mean - 1, mean + 1, p)


def test_verdict_rule():
    keys = [(60, 0.01, 60), (30, 0.01, 60)]
    good, bad, few = summary(100, 6, 5.0, 0.0001), summary(100, 6, -12.0, 0.99), summary(3, 1, 50.0, 1.0)
    both = lambda a, b: dict(zip(keys, (a, b)))
    assert S.verdict(keys, both(good, bad), both(good, bad), both(good, bad), {})[0] == "yes"
    # the longer sample disagrees, or the train period does
    assert S.verdict(keys, both(good, bad), both(good, bad), both(good, bad), {keys[0]: bad})[0] != "yes"
    assert S.verdict(keys, both(bad, bad), both(good, bad), both(bad, bad), {})[0] == "no"
    assert S.verdict(keys, both(bad, bad), both(bad, bad), both(good, bad), {})[0] == "not enough evidence"
    assert S.verdict(keys, both(few, few), both(few, few), both(few, few), {})[0] == "not enough evidence"


def test_volume_needs_a_full_day():
    frame = pd.DataFrame({"quote_volume": np.ones(2000)})
    v = D.volume_24h(frame)
    assert np.isnan(v[1438]) and v[1439] == 1440.0
