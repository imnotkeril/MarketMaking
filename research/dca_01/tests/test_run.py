"""DCA-01 driver on synthetic markets: the whole evaluation, the resampling, the coin rule, holes and the verdict rule."""
import sys
from pathlib import Path

import numpy as np
import pandas as pd
import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))

from dca_01 import data as D  # noqa: E402
from dca_01 import engine as E  # noqa: E402
from dca_01 import run as R  # noqa: E402

DAYS = pd.date_range("2017-08-01", "2022-06-30", freq="D", tz="UTC")
PERIODS = {"train": ("2018-07", "2020-08"), "test": ("2020-09", "2022-06")}


def market(k=4, seed=2, die=None):
    rng = np.random.default_rng(seed)
    T = len(DAYS)
    common, own = rng.normal(0.0002, 0.03, (T, 1)), rng.normal(0, 0.03, (T, k))
    close = 50 * np.exp(np.cumsum(common + own, axis=0))
    open_ = np.vstack([np.full((1, k), 50.0), close[:-1]]) * np.exp(rng.normal(0, 0.001, (T, k)))
    close[:200, 1] = open_[:200, 1] = np.nan  # listed later
    if die:
        close[die:, 2] = open_[die:, 2] = np.nan
    return E.Market(open_, close, np.asarray(DAYS.day == 1))


@pytest.fixture(scope="module")
def result():
    cfg = R.Config(seeds=6, paths=6, chunk=3, block_days=60, workers=2, months=12)
    return R.evaluate(market(die=1500), DAYS, list("ABCD"), PERIODS, cfg)


def test_whole_evaluation_on_a_synthetic_market(result):
    out, ans = result
    t = out["trials"].set_index(["period", "variant"])
    assert len(t) == 2 * 10 and (t["ledger_error"] < 1e-4).all()
    main = t.loc[[(p, R.label(v)) for p in PERIODS for v in R.MAIN]]
    assert main["G_random_p95"].notna().all() and main["beats_random_share"].between(0, 1).all()
    test = t.loc[[("test", R.label(v)) for v in R.MAIN]]
    assert (test["G_paths_lo98"] <= test["G_paths_lo95"]).all() and (test["G_paths_lo95"] < test["G_paths_hi95"]).all()
    # G against plain = G of constant cash + timing
    np.testing.assert_allclose(t["G"], t["G_constant_cash"] + t["timing"], atol=1e-12)
    assert ans["resampled_coins"] == ["A", "B", "D"] and set(ans["versions"]) == set(R.VERSIONS)
    assert set(out["sensitivity"]["case"]) >= {"base", "cash earns 4 %/yr", "slippage 30 bps", "starting capital 100 x"}
    base = out["sensitivity"].query("case == 'base'").set_index(["period", "variant"])["G"]
    np.testing.assert_allclose(base, t.loc[base.index, "G"])


def test_accounts_dates_and_minimum_contributions():
    m = market(die=1400)
    acc = R.accounts(m, DAYS, "2020-09", "2022-06", 12)
    assert DAYS[acc.start.min()] == pd.Timestamp("2020-09-01", tz="UTC") and DAYS[acc.end.max()] == DAYS[-1]
    dead = acc.start[acc.col == 2]
    assert all((m.month_start[s:1400]).sum() >= 3 for s in dead) and len(dead) < (acc.col == 0).sum()
    # coin B has its first bar on day 200 = 2018-02-17: its first account starts later
    early = R.accounts(m, DAYS, "2017-09", "2019-12", 12)
    assert DAYS[early.start[early.col == 1].min()] == pd.Timestamp("2018-03-01", tz="UTC")


def test_resampled_markets_keep_history_and_joint_daily_moves():
    m = market()
    m.close[:200, 1], m.open[:200, 1] = m.close[200, 1], m.close[200, 1]
    t0 = 1000
    r = R.resample(m, t0, 60, 3, np.random.default_rng(0))
    np.testing.assert_array_equal(r.close[:t0], np.tile(m.close[:t0], 3))
    real = np.log(m.close[t0:] / m.close[t0 - 1 : -1])
    fake = np.log(r.close[t0:] / r.close[t0 - 1 : -1])[:, 4:8]
    src = [int(np.argmin(np.abs(real - f).sum(axis=1))) for f in fake[:60]]
    np.testing.assert_allclose(fake[:60], real[src], atol=1e-9)  # same day for all coins, days in sequence
    assert (np.diff(src) % len(real) == 1).all()


def test_irr():
    v = 1000 * sum(1.02**j for j in range(1, 13))
    assert R.irr(np.array([v, 12_000.0]), np.array([12, 12])) == pytest.approx([1.02**12 - 1, 0], abs=1e-6)


def test_coin_rule_uses_listing_date_and_early_volume_only():
    t = pd.DataFrame({"symbol": [f"C{i}" for i in range(15)], "first_bar": ["2018-01-01"] * 14 + ["2018-06-02"],
                      "median_quote_volume": [*range(14), 99]})
    assert D.choose(t) == [f"C{i}" for i in range(13, 1, -1)]
    assert D.is_coin("BTC") and not D.is_coin("TUSD") and not D.is_coin("BTCUP")


def test_short_holes_are_filled_and_long_ones_stop():
    days = pd.date_range("2020-01-01", periods=20, tz="UTC")
    f = pd.DataFrame({"open_time": days[3:15], "open": 1.0, "close": np.arange(12.0) + 1})
    cut, n = D.fill_holes(f.drop(index=[4, 5, 6, 7]), days, "X")  # a few stray bars after a long hole are not traded
    assert n == 0 and cut["close"].last_valid_index() == days[6]
    got, n = D.fill_holes(f.drop(index=[4, 5]), days, "X")
    assert n == 2 and got["close"].iloc[7] == got["open"].iloc[8] == 4.0 and got["close"].iloc[[0, 16]].isna().all()
    days = pd.date_range("2020-01-01", periods=60, tz="UTC")
    f = pd.DataFrame({"open_time": days, "open": 1.0, "close": 2.0})
    with pytest.raises(ValueError, match="hole of 4 days"):
        D.fill_holes(f.drop(index=[4, 5, 6, 7]), days, "X")


def table(g_train=0.02, g=0.03, lo=0.01, hi=0.05, p95=0.01, cc=0.0):
    rows = {(p, R.label(v)): {"G": g_train if p == "train" else g, "G_paths_lo98": lo, "G_paths_hi98": hi, "G_random_p95": p95,
                              "G_constant_cash": cc} for p in ("train", "test") for v in R.MAIN}
    t = pd.DataFrame.from_dict(rows, orient="index")
    t.index = pd.MultiIndex.from_tuples(t.index)
    return t


def coin_rows(share):
    return pd.concat([pd.DataFrame({"period": "test", "variant": R.label(v), "d": [1.0] * share + [-1.0] * (12 - share)}) for v in R.MAIN])


@pytest.mark.parametrize("kw, coins, want", [
    ({}, 8, "yes"),
    ({}, 7, "not enough evidence"),
    ({"g": 0.009}, 12, "not enough evidence"),
    ({"lo": -0.001}, 12, "not enough evidence"),
    ({"p95": 0.031}, 12, "not enough evidence"),
    ({"cc": 0.031}, 12, "not enough evidence"),
    ({"g": -0.01, "lo": -0.05}, 3, "not enough evidence"),
    ({"g": -0.01, "g_train": -0.01, "lo": -0.05}, 3, "no"),
    ({"g": 0.005, "lo": -0.01, "hi": 0.009}, 12, "no"),
])
def test_verdict_rule(kw, coins, want):
    assert R.verdict(table(**kw), coin_rows(coins))["answer"] == want


def test_training_picks_the_variant():
    t = table()
    t.loc[("train", "N1 vol units"), "G"] = 0.5
    v = R.verdict(t, coin_rows(12))["versions"]
    assert v["N1"]["variant"] == "N1 vol units" and v["P"]["variant"] == "P as written"


def test_addendum_puts_100_contributions_in_at_the_start():
    from dca_01 import addendum
    t = addendum.starting_capital(market(), DAYS, {"test": PERIODS["test"]}, 4, months=12)  # asserts the money put in
    assert len(t) == 2 and (t["ledger_error"] < 1e-3).all() and t["cash_share"].between(0, 0.6).all()
