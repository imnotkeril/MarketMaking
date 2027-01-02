"""Loader call sites of the studies (alpha_01.data.fetch, lead_01.data.load) answer exactly as before the move to common.loaders."""
import importlib.util
from pathlib import Path

import numpy as np
import pytest

from common.tests.fakes import CopyConn, PlainConn

RESEARCH = Path(__file__).resolve().parents[2]


def load_module(name, rel):
    spec = importlib.util.spec_from_file_location(name, RESEARCH / rel)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def book_csv(levels=10, n=3):
    out = []
    for i in range(n):
        vals = [1_000_000.0 + i * 0.25]
        for lv in range(levels):
            vals += [100.0 - 0.01 * lv, 1.0 + lv * 0.1, 100.01 + 0.01 * lv, 2.0 + lv * 0.1]
        cells = [repr(v) for v in vals]
        if i == 2:
            cells[-1] = ""  # a NULL ask size on the deepest level
        out.append(",".join(cells))
    return "\n".join(out) + "\n"


def test_alpha01_fetch_book_and_trades():
    from alpha_01 import data as D
    conn = CopyConn(book_csv())
    b = D.fetch(conn, "golden", "binance", "eth", 1_000_000.0, 1_000_600.0, "book")
    assert set(b) == {"t", "bp", "bs", "ap", "as"}
    assert b["t"].tolist() == [1_000_000.0, 1_000_000.25, 1_000_000.5]
    assert b["bp"].shape == (3, 10) and b["bp"][0, 0] == 100.0 and b["ap"][1, 3] == pytest.approx(100.04)
    assert b["bs"][0, 9] == pytest.approx(1.9) and b["as"][0, 2] == pytest.approx(2.2)
    assert np.isnan(b["as"][2, 9]) and not np.isnan(b["as"][1, 9])
    sql = conn.sql[0]
    assert "FROM golden.md_book" in sql and "symbol" in sql and "ETH/USDT" in sql and "'binance'" in sql

    conn = CopyConn("1000.5,100.0,0.2,1\n1001.5,100.1,0.3,0\n")
    t = D.fetch(conn, "public", "binance", "btc", 1_000_000.0, 1_000_600.0, "trades")
    assert set(t) == {"t", "px", "sz", "buy"}
    assert t["buy"].tolist() == [1.0, 0.0] and t["px"].tolist() == [100.0, 100.1]
    assert "FROM public.md_trades" in conn.sql[0] and "BTC/USDT" in conn.sql[0]


def test_lead01_load_rows_cache_and_filter(tmp_path, monkeypatch):
    data = load_module("lead01_data", "lead_01/data.py")
    monkeypatch.setattr(data, "WORK", tmp_path)
    rows = [(1000.0, 1001.0, 50.0), (2000.0, 2002.0, float("nan")), (3000.0, 3001.0, -1.0), (4000.0, 4004.0, 51.0)]
    conn = PlainConn(rows)
    monkeypatch.setattr(data, "connect", lambda: conn)
    out = data.load("spot_trades", "BTC", "2026-12-07T08:00:00Z", "2026-12-07T09:00:00Z")
    assert out["t_ex"].tolist() == [1000.0, 4000.0] and out["t_loc"].tolist() == [1001.0, 4004.0] and out["px"].tolist() == [50.0, 51.0]
    sql, params = conn.calls[0]
    assert "from md_trades" in sql.lower() and "order by" in sql.lower()
    assert list(params) == ["binance", "BTC/USDT", "2026-12-07T08:00:00Z", "2026-12-07T09:00:00Z"]
    # second call is answered from the npz cache: no new query
    monkeypatch.setattr(data, "connect", lambda: pytest.fail("cache miss"))
    again = data.load("spot_trades", "BTC", "2026-12-07T08:00:00Z", "2026-12-07T09:00:00Z")
    assert again["px"].tolist() == [50.0, 51.0]


@pytest.mark.parametrize("stream,table,venue,symbol,px", [
    ("perp_trades", "pf_trades", "binance_usdm", "ETHUSDT", "px"),
    ("perp_bbo", "pf_bbo", "binance_usdm", "ETHUSDT", "(bid+ask)/2"),
    ("spot_book", "md_book", "binance", "ETH/USDT", "((bid_px[1]+ask_px[1])/2)::float8"),
    ("mexc_trades", "mdx_trades", "mexc", "ETH/USDT", "price::float8"),
    ("mexc_book", "mdx_book", "mexc", "ETH/USDT", "((bid_px[1]+ask_px[1])/2)::float8"),
])
def test_lead01_streams_query_the_right_table(tmp_path, monkeypatch, stream, table, venue, symbol, px):
    data = load_module("lead01_data2", "lead_01/data.py")
    monkeypatch.setattr(data, "WORK", tmp_path)
    conn = PlainConn([(1.0, 2.0, 3.0)])
    monkeypatch.setattr(data, "connect", lambda: conn)
    data.load(stream, "ETH", "t0", "t1")
    sql, params = conn.calls[0]
    assert f" from {table} " in sql.lower() and px in sql
    assert list(params) == [venue, symbol, "t0", "t1"]


def test_alpha01_load_fills_and_headline_numbers(tmp_path, monkeypatch):
    """Gross $ and bps of a replay window and the quote-price rounding, from a hand-made run directory."""
    import json

    from alpha_01 import data as D
    run = tmp_path / "base_eth_10000" / "d23a"
    run.mkdir(parents=True)
    (run / "fills.csv").write_text("ts,side,price,qty\n"
                                   "2026-12-01T10:00:02.500000Z,sell,2000.00,0.5\n"
                                   "2026-12-01T10:00:01.000000Z,buy,2000.014,0.25\n"
                                   "2026-12-01T10:00:03.000000Z,Buy,1999.99,1.0\n")
    (run / "summary.json").write_text(json.dumps({
        "from": "2026-12-01T10:00:00Z", "to": "2026-12-01T10:10:00Z", "deposit": "10000", "equity": "10003.5", "fees": "1.25",
        "notional": "3499.0", "fills": 3, "stats": {"markouts": {"5": {"bps": "0.4"}}}}))
    monkeypatch.setenv("ALPHA01_RUNS_DEV", str(tmp_path))
    f, meta = D.load_fills("d23a", "eth")
    assert list(f.columns) == ["t", "side", "price", "qty", "notional", "quote_px", "label", "pair"]
    assert f["t"].tolist() == pytest.approx([1_796_119_201.0, 1_796_119_202.5, 1_796_119_203.0])  # sorted by time
    assert f["side"].tolist() == [1, -1, 1] and f["notional"].tolist() == pytest.approx([500.0035, 1000.0, 1999.99])
    assert f["quote_px"].tolist() == pytest.approx([2000.01, 2000.00, 1999.99])
    assert meta["gross_usd"] == pytest.approx(4.75) and meta["notional"] == 3499.0 and meta["fills"] == 3
    assert meta["markout5_bps"] == 0.4 and meta["to"] - meta["from"] == 600.0
    assert meta["gross_usd"] / meta["notional"] * 1e4 == pytest.approx(13.575, abs=1e-3)
