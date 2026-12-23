"""AL-04: quality flags on stored bars and coins by date. The last tests need `LAB_TEST_DSN` (scratch TimescaleDB)."""
import os
from pathlib import Path

import numpy as np
import pandas as pd
import pytest

from lab import quality as cmd
from lab.data import db, quality

REPO = Path(__file__).resolve().parents[3]
UP = REPO / "migrations" / "20260101000032_bars.up.sql"
DOWN = REPO / "migrations" / "20260101000032_bars.down.sql"
T0 = pd.Timestamp("2025-01-01", tz="UTC")
H = pd.Timedelta(hours=1)
N = 24 * 60


def market(n=N, *, start=T0, seed=0, vol=0.005):
    """Clean hourly bars: a random walk with about 0.5 % per hour and volume around 100."""
    rng = np.random.default_rng(seed)
    close = 100 * np.exp(np.cumsum(rng.normal(0, vol, n)))
    open_ = np.r_[100.0, close[:-1]]
    return pd.DataFrame({"open_time": pd.date_range(start, periods=n, freq="h"), "open": open_,
                         "high": np.maximum(open_, close) * 1.001, "low": np.minimum(open_, close) * 0.999,
                         "close": close, "volume": 100 * np.exp(rng.normal(0, 0.5, n))})


def reshape(f, i, factor, until=None):
    """Multiply the close of bar i (and of every bar up to `until`) and keep the bars consistent."""
    j = i + 1 if until is None else until
    f.loc[i:j - 1, "close"] *= factor
    f.loc[i + 1:j, "open"] = f["close"].shift().loc[i + 1:j]
    f["high"], f["low"] = f[["open", "close", "high"]].max(axis=1), f[["open", "close", "low"]].min(axis=1)


def at(i):
    return T0 + i * H


def test_clean_bars_give_no_flag():
    for seed in range(5):
        got = quality.check(market(seed=seed), "1h")
        assert got.bars == N and (got.first, got.last) == (T0, at(N - 1)), seed
        assert not (got.holes or got.no_volume or got.tail or got.spikes or got.moves or got.volume_outliers or got.broken), seed


def test_a_spike_a_real_move_and_a_hole_are_told_apart():
    f = market()
    reshape(f, 300, 1.2)  # up 20 % and back in the next bar
    reshape(f, 800, 1.2, until=N)  # up 20 % and stays
    f.loc[1000, "volume"] = 100 * 60.0
    f = f.drop(index=range(1200, 1205)).sample(frac=1, random_state=1)  # a five-hour hole, any row order
    got = quality.check(f, "1h")
    assert got.spikes == [at(300)] and got.moves == [at(800)] and got.volume_outliers == [at(1000)]
    assert got.holes == [(at(1200), at(1204), 5)] and got.missing == 5 and not got.broken and got.no_volume == 0


def test_a_jump_across_a_hole_is_not_judged_and_a_broken_bar_is():
    f = market()
    reshape(f, 500, 1.3, until=N)
    f.loc[700, "high"] = f.loc[700, "low"] * 0.5
    got = quality.check(f.drop(index=499), "1h")
    assert not got.moves and not got.spikes and got.missing == 1 and got.broken == [at(700)]


def test_volume_zero_inside_and_the_flat_tail_of_a_dead_coin():
    f = market()
    f.loc[[100, 101], "volume"] = 0.0
    f.loc[1000:, ["open", "high", "low", "close"]] = f.loc[999, "close"]
    f.loc[1000:, "volume"] = 0.0
    got = quality.check(f, "1h")
    assert got.last == at(999) and got.tail == N - 1000 and got.no_volume == 2 and not got.moves
    never = quality.check(f.assign(volume=0.0), "1h")
    assert never.first is None and never.no_volume == N
    assert quality.check(f.iloc[0:0], "1h").bars == 0


def test_funding_holes():
    t = pd.Series(pd.date_range(T0, periods=10, freq="8h")).drop(index=4)
    assert quality.funding_holes(t, pd.Timedelta(hours=8)) == [(t[3], t[5])]


def store():
    """ALT listed on day 20, DEAD stops trading on day 30, the store runs from day 0 to day 60."""
    spans = {"BTC": (at(0), at(N - 1)), "ALT": (at(24 * 20), at(N - 1)), "DEAD": (at(0), at(24 * 30))}
    return quality.Store("1h", spans, at(0), at(N))


def test_coins_that_traded_at_a_date():
    s = store()
    assert quality.coins_at(s, "2025-01-05") == ["BTC", "DEAD"]
    assert quality.coins_at(s, at(24 * 25)) == ["ALT", "BTC", "DEAD"]
    assert quality.coins_at(s, at(24 * 45)) == ["ALT", "BTC"]
    assert quality.coins_at(s, "2024-01-01") == []


def test_universe_warning_names_late_and_dead_coins_and_states_the_limit():
    s = store()
    out = quality.universe_warning(["btc", "ALT", "DEAD", "NONE"], at(0), at(N), s)
    assert out == ["ALT: listed later, first traded bar 2025-01-21", "DEAD: stopped earlier, last traded bar 2025-01-31",
                   "NONE: no traded bar in the store", quality.LIMIT_NOTE]
    assert quality.universe_warning(["ALT", "DEAD"], at(24 * 22), at(24 * 28), s) == [quality.LIMIT_NOTE]  # inside both
    outside = quality.universe_warning(["BTC"], at(-24 * 30), at(N + 24 * 30), s)
    assert [x.split(":")[0] for x in outside[:-1]] == ["stored bars start at 2025-01-01", "stored bars end at 2025-03-02"]
    assert "not a survivorship-free universe" in outside[-1]
    assert quality.universe_warning(["BTC"], at(0), at(N), quality.Store("1h", {}, None, None))[0].startswith("no stored")


@pytest.fixture
def filled():
    dsn = os.environ.get("LAB_TEST_DSN")
    if not dsn:
        pytest.skip("LAB_TEST_DSN not set (scratch TimescaleDB needed)")
    conn = db.connect(dsn, readonly=False)
    with conn.cursor() as cur:
        cur.execute("SELECT to_regclass('pf_book') IS NOT NULL")
        assert not cur.fetchone()[0], "LAB_TEST_DSN is not a scratch database"
        cur.execute(DOWN.read_text(encoding="utf-8"))
        cur.execute(UP.read_text(encoding="utf-8"))
    conn.commit()
    with conn.cursor() as cur:
        dead = market(seed=2)
        dead.loc[24 * 30:, ["open", "high", "low", "close"]] = dead.loc[24 * 30 - 1, "close"]
        dead.loc[24 * 30:, "volume"] = 0.0
        spiky = market(seed=3)
        reshape(spiky, 300, 1.2)
        frames = {"TESTUSDT": spiky, "DEADUSDT": dead, "LATEUSDT": market(N - 480, start=at(480), seed=4)}
        for symbol, f in frames.items():
            cur.executemany("INSERT INTO bars VALUES ('binance_usdm', %s, '1h', %s, %s, %s, %s, %s, %s, 0, 0, 0)",
                            [(symbol, r.open_time.to_pydatetime(), r.open, r.high, r.low, r.close, r.volume)
                             for r in f.itertuples()])
        cur.executemany("INSERT INTO funding_hist VALUES ('binance_usdm', 'TESTUSDT', %s, 0.0001)",
                        [(at(h).to_pydatetime(),) for h in (0, 8, 16, 40)])
    conn.commit()
    yield dsn
    with conn.cursor() as cur:
        cur.execute(DOWN.read_text(encoding="utf-8"))
    conn.commit()
    conn.close()


def test_the_command_reads_the_store_and_changes_nothing(filled, capsys):
    conn = db.connect(filled)  # read only, as the command opens it
    s = quality.read_store(conn, interval="1h")
    assert s.start == at(0) and s.end == at(N) and s.traded["DEADUSDT"] == (at(0), at(24 * 30 - 1))
    before = db.rows(conn, "SELECT count(*), sum(close), sum(volume) FROM bars")
    assert cmd.main(["--examples", "3"], connect=lambda: db.connect(filled)) == 0
    out = capsys.readouterr().out
    cells = {ln.split("|")[1].strip(): [c.strip() for c in ln.split("|")[1:-1]] for ln in out.splitlines()
             if ln.startswith("| ") and "| 1h |" in ln}
    by = {k: dict(zip(cmd.HEAD, v, strict=True)) for k, v in cells.items()}
    assert (by["TESTUSDT"]["spikes"], by["TESTUSDT"]["listing"]) == ("1", "-")
    assert by["DEADUSDT"]["no volume / flat tail"] == f"0 / {N - 24 * 30}" and by["DEADUSDT"]["listing"].startswith("stopped")
    assert by["LATEUSDT"]["listing"] == "listed later (2025-01-21)" and by["LATEUSDT"]["spikes"] == "0"
    assert "TESTUSDT 1h spikes: 2025-01-13 12:00" in out and "| TESTUSDT | 4 | 2025-01-01 | 2025-01-02 | 1 |" in out
    assert quality.LIMIT_NOTE in out
    assert cmd.main([], connect=lambda: db.connect(filled)) == 0
    assert " 1h spikes: " not in capsys.readouterr().out  # examples only when asked for
    assert db.rows(conn, "SELECT count(*), sum(close), sum(volume) FROM bars") == before
    conn.close()
