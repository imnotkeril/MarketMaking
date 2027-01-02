"""INT-P03: `python -m lab scan` end to end on a scratch database: every pair becomes one `lab_runs` row."""
import itertools

import numpy as np
import pandas as pd
import pytest
import yaml
from conftest import LAB_DOWN, LAB_UP, REPO, apply_sql

from lab import registry, scan
from lab.data import quality

COINS = ["TPSCAN_A", "TPSCAN_B", "TPSCAN_C", "TPSCAN_D"]
BARS_UP = REPO / "migrations" / "20260101000032_bars.up.sql"
HOURS = 24 * 120


def clear_bars(conn):
    with conn, conn.cursor() as cur:
        cur.execute("DELETE FROM bars WHERE symbol = ANY(%s)", (COINS,))
        cur.execute("DELETE FROM funding_hist WHERE symbol = ANY(%s)", (COINS,))


def fill_bars(conn):
    """B is a random walk, A follows it, C and D are walks of their own. D stops trading after 100 days (flat bars)."""
    rng = np.random.default_rng(11)
    walk = {c: np.cumsum(rng.normal(0, 0.01, HOURS)) for c in COINS[1:]}
    walk[COINS[0]] = walk[COINS[1]] + rng.normal(0, 0.004, HOURS)
    hours = pd.date_range("2024-01-01", periods=HOURS, freq="h", tz="UTC")
    with conn, conn.cursor() as cur:
        for coin in COINS:
            close = pd.Series(100 * np.exp(walk[coin]), index=hours)
            volume = pd.Series(1.0, index=hours)
            if coin == COINS[3]:
                close.iloc[2400:], volume.iloc[2400:] = close.iloc[2399], 0.0
            for interval, c, v in (("1h", close, volume), ("1d", close.resample("D").last(), volume.resample("D").sum())):
                cur.executemany(
                    "INSERT INTO bars VALUES ('binance_usdm', %s, %s, %s, %s, %s, %s, %s, %s, 0, 0, 0)",
                    [(coin, interval, t.to_pydatetime(), x, x, x, x, n) for t, x, n in zip(c.index, c.tolist(), v.tolist())])
            cur.executemany("INSERT INTO funding_hist VALUES ('binance_usdm', %s, %s, 0.0001)",
                            [(coin, t.to_pydatetime()) for t in hours[8::8]])


def small_spec(path):
    spec = yaml.safe_load(scan.SPEC.read_text(encoding="utf-8"))
    spec["id"] = "S01T"
    spec["data_spec"]["instruments"] = COINS
    spec["grid"]["axes"]["pair"] = {"pairs_of": COINS}
    spec["grid"]["sets"] = 12
    spec["engine"]["min_bars"] = {"1h": 500, "1d": 60}
    file = path / "S01T.yaml"
    file.write_text(yaml.safe_dump(spec, sort_keys=False), encoding="utf-8")
    return file


@pytest.fixture
def scratch(db, lab_dsn, monkeypatch):
    apply_sql(db, BARS_UP)
    clear_bars(db)
    fill_bars(db)
    monkeypatch.setenv("LAB_DSN", lab_dsn)
    monkeypatch.setenv("LAB_DATA_DSN", lab_dsn)
    yield db
    db.rollback()
    clear_bars(db)
    apply_sql(db, LAB_DOWN)  # the scan's runs would make the next session refuse this database as not scratch
    apply_sql(db, LAB_UP)


def test_every_pair_is_one_run(scratch, tmp_path, capsys):
    args = [str(small_spec(tmp_path)), "--to", "2024-05-01"]
    assert scan.main(args) == 0
    out = capsys.readouterr().out
    assert "family size 6 = 4*3/2 per interval" in out
    assert all(word in out for word in ("p ", " q", "beta", "half-life", "net bps"))

    with scratch.cursor() as cur:
        cur.execute("SELECT params, metrics, status FROM lab_runs WHERE hypothesis_id = 'S01T'")
        rows = cur.fetchall()
        cur.execute("SELECT verdict, trials, metrics FROM lab_results WHERE hypothesis_id = 'S01T'")
        verdict, trials, meta = cur.fetchone()

    want = {("/".join(p), i) for p in itertools.combinations(COINS, 2) for i in ("1h", "1d")}
    assert {(p["pair"], p["interval"]) for p, _, _ in rows} == want and len(rows) == 12
    # LAB_DSN is a scratch registry: the runs are trials, never evidence
    assert {s for _, _, s in rows} == {"aborted"} and {m["aux_status"] for _, m, _ in rows} == {"ok"}
    for _, m, _ in rows:
        assert {"p", "q", "q_all", "beta", "half_life_bars", "hurst", "net_edge_bps", "n_bars"} <= set(m)
    by = {(p["pair"], p["interval"]): m for p, m, _ in rows}
    assert by["TPSCAN_A/TPSCAN_B", "1h"]["q"] <= 0.05
    assert by["TPSCAN_A/TPSCAN_D", "1h"]["n_bars"] == 2400  # cut at D's last traded bar
    assert (verdict, trials, meta["family_size"], meta["candidates"]) == ("no evidence", 12, 6, 12)
    # D is flat after 100 days: named in the output and in the stored summary, still in the pairs
    gone = "TPSCAN_D: stopped earlier, last traded bar 2024-04-09"
    assert out.count(f"universe: {gone}") == 1 and out.index("universe: ") < out.index("family size 6, computed")
    assert meta["universe_warning"].count(gone) == 1 and meta["universe_warning"][-1] == quality.LIMIT_NOTE


def test_a_coin_without_bars_stops_the_scan(scratch, tmp_path, capsys):
    with scratch, scratch.cursor() as cur:
        cur.execute("DELETE FROM bars WHERE symbol = %s", (COINS[2],))
    assert scan.main([str(small_spec(tmp_path)), "--to", "2024-05-01"]) == 1
    assert "backfill" in capsys.readouterr().err
    with scratch.cursor() as cur:
        cur.execute("SELECT count(*) FROM lab_runs")
        assert cur.fetchone()[0] == 0


def test_dry_run_stores_nothing(scratch, tmp_path):
    assert scan.main([str(small_spec(tmp_path)), "--to", "2024-05-01", "--dry-run"]) == 0
    with scratch.cursor() as cur:
        cur.execute("SELECT count(*) FROM lab_runs")
        assert cur.fetchone()[0] == 0


def test_no_write_credentials_stops_the_scan_before_it_computes(scratch, tmp_path, monkeypatch, capsys):
    def refuse(*_a, **_k):
        raise RuntimeError("no database password: looked in nowhere")

    monkeypatch.setattr(registry, "connect", refuse)
    monkeypatch.setattr(scan, "compute", lambda *_a, **_k: pytest.fail("computed before the write check"))
    assert scan.main([str(small_spec(tmp_path)), "--to", "2024-05-01"]) == 1
    assert "no database password" in capsys.readouterr().err
