"""AL-02: correlation between hypotheses (`lab.validation.correlation`) and its board column. No database needed."""
import numpy as np
import pandas as pd
import pytest

from lab import board
from lab.validation import correlation as co

T0 = pd.Timestamp("2026-01-01", tz="UTC")


def hours(first_day, days):
    return pd.date_range(T0 + pd.Timedelta(days=first_day), periods=24 * days, freq="h")


def planted(rho, n, seed=0):
    """Two series of length n with correlation rho."""
    rng = np.random.default_rng(seed)
    a, e = rng.standard_normal((2, n))
    return a, rho * a + np.sqrt(1 - rho**2) * e


def stored(values, index, period="hour"):
    """Metrics as `lab eval` stores them: cumulative net bps, rounded to 6 decimals."""
    eq = [{"ts": t.isoformat(), "net_bps": round(float(x), 6), "fold": 0} for t, x in zip(index, np.cumsum(values), strict=True)]
    return {"oos_equity": eq, "sharpe_period": period}


def series(values, index, daily=False):
    return co.Series(pd.Series(values, index=index, dtype=float), daily)


def test_stored_equity_gives_back_the_series():
    idx, v = hours(0, 2), np.r_[5.0, np.zeros(46), -2.5]
    got = co.series_of(stored(v, idx))
    assert not got.daily and list(got.values.index) == list(idx)
    np.testing.assert_allclose(got.values, v, atol=1e-6)
    assert (got.values[1:-1] == 0).all()
    assert co.series_of({}) is None and co.series_of({"oos_equity": []}) is None and co.series_of(None) is None


@pytest.mark.parametrize("rho", [0.6, -0.6])
def test_planted_correlation_is_found_and_flagged(rho):
    idx = hours(0, 60)
    a, b = planted(rho, len(idx))
    c = co.correlate(series(a, idx), series(b, idx))
    assert c.days == 60 and c.n == len(idx) and not c.daily
    assert c.r == pytest.approx(rho, abs=0.05) and c.lo < c.r < c.hi and c.hi - c.lo < 0.2 and c.flagged


def test_independent_series_are_not_flagged():
    idx = hours(0, 60)
    a, b = planted(0.0, len(idx), seed=3)
    c = co.correlate(series(a, idx), series(b, idx))
    assert abs(c.r) < 0.1 and c.lo < 0 < c.hi and not c.flagged


def test_only_common_hours_count_and_flat_hours_are_zeros():
    ia = hours(0, 60)
    ib = hours(20, 70)
    ib = ib[(ib < T0 + pd.Timedelta(days=30)) | (ib >= T0 + pd.Timedelta(days=35))]  # a five-day gap
    a, _ = planted(0.0, len(ia), seed=1)
    b, _ = planted(0.0, len(ib), seed=2)
    a[::2] = 0.0  # flat hours
    sa, sb = pd.Series(a, index=ia), pd.Series(b, index=ib)
    common = ia.intersection(ib)
    sb[common] = 0.8 * sa[common] + 0.3 * sb[common]
    sa[sa.index < common[0]] *= 50  # outside the overlap: must not matter
    c = co.correlate(co.Series(sa, False), co.Series(sb, False))
    assert c.days == 35 and c.n == 35 * 24
    assert c.r == pytest.approx(np.corrcoef(sa[common], sb[common])[0, 1])


def test_short_overlap_and_a_flat_series_give_no_number():
    ia = hours(0, 60)
    a, _ = planted(0.0, len(ia))
    short = co.correlate(series(a, ia), series(a[: 29 * 24], ia[: 29 * 24]))
    assert (short.days, short.r, short.lo, short.flagged) == (29, None, None, False)
    assert co.correlate(series(a, ia), series(a[: 30 * 24], ia[: 30 * 24])).r == pytest.approx(1.0)
    assert co.correlate(series(a, ia), series(np.zeros(len(ia)), ia)).r is None


def test_an_hourly_and_a_daily_series_meet_on_daily_sums():
    idx = hours(0, 40)
    a, _ = planted(0.0, len(idx), seed=4)
    days = pd.date_range(T0, periods=40, freq="D")
    daily = a.reshape(40, 24).sum(axis=1)
    c = co.correlate(series(a, idx), series(daily, days, daily=True))
    assert c.daily and (c.days, c.n) == (40, 40) and c.r == pytest.approx(1.0)


def test_largest_names_the_partner_and_marks_versions_of_one_hypothesis():
    idx = hours(0, 45)
    a, b = planted(0.6, len(idx), seed=5)
    _, other = planted(0.0, len(idx), seed=6)
    results = {"H01@v1": stored(a, idx), "H01@v2": stored(a, idx), "H02@v1": stored(b, idx),
               "H03@v1": stored(other, idx), "H04@v1": stored(a[:48], idx[:48]), "S01@v1": {"kind": "scan"}}
    found = co.largest(results)
    assert found["H01@v1"][0] == "H01@v2" and found["H02@v1"][0] in ("H01@v1", "H01@v2")
    assert "H01@v2 (same hypothesis), 45 d, not independent" in co.cell("H01@v1", found)
    assert co.cell("H02@v1", found).endswith("45 d, not independent") and "same hypothesis" not in co.cell("H02@v1", found)
    assert "independent" not in co.cell("H03@v1", found)
    assert co.cell("H04@v1", found) == "not enough data (2 of 30 common days)"
    assert co.cell("S01@v1", found, results["S01@v1"]) == "-"
    assert co.cell("H09@v1", found, {"kind": "event", "oos_equity": []}) == "not enough data (no out-of-sample series)"
    assert co.cell("H09@v1", found, {}) == "-"  # not evaluated
    assert found == co.largest(dict(reversed(results.items())))  # seeded by the pair, not by the order


def test_the_board_shows_it_and_leaves_every_other_cell_alone():
    idx = hours(0, 40)
    a, b = planted(0.7, len(idx), seed=7)
    rows = [("H01", 1, "f", "event", "no evidence", {"dsr": 0.5, **stored(a, idx)}, 4, 9),
            ("H02", 1, "g", "event", "negative", {"dsr": 0.1, **stored(b, idx)}, 4, 9),
            ("H07", 1, "h", "plugin", None, None, 0, 9)]
    head, _, *lines = board.render(rows).splitlines()
    cells = [[c.strip() for c in ln.split("|")[1:-1]] for ln in (head, *lines)]
    assert cells[0][-1] == "largest correlation (info only)" and cells[0][-2] == "verdict"
    assert all(len(c) == len(cells[0]) for c in cells)
    for r, got in zip(sorted(rows, key=board.sort_key), cells[1:], strict=True):
        assert got[:-1] == list(board.row(r))[:-1]
    assert "H02@v1" in cells[1][-1] and cells[1][-1].endswith("not independent") and cells[3][-1] == "-"
