"""common.loaders: query builders and the row -> array conversion, with fake connections (no database)."""
from datetime import datetime, timezone

import numpy as np
import pytest

from common import loaders as L
from common.tests.fakes import CopyConn, PlainConn

T0, T1 = 1_700_000_000.0, 1_700_000_600.0


def test_to_datetime():
    assert L.to_datetime(T0) == datetime.fromtimestamp(T0, tz=timezone.utc)
    assert L.to_datetime("2026-12-07T08:00:00Z") == "2026-12-07T08:00:00Z"
    d = datetime(2026, 1, 1, tzinfo=timezone.utc)
    assert L.to_datetime(d) is d


def test_every_recorded_table_has_a_spec_and_unknown_is_refused():
    assert set(L.SPECS) == {"md_book", "mdx_book", "pf_book", "md_trades", "mdx_trades", "pf_trades", "pf_bbo"}
    with pytest.raises(ValueError, match="unknown market-data table"):
        L.qualified("lab_runs")
    assert L.qualified("md_book", "golden") == "golden.md_book"


def test_book_query_filters_and_columns():
    sql, params = L.book_query("md_book", "ETH/USDT", T0, T1, venue="binance", levels=2, schema="golden")
    assert "FROM golden.md_book" in sql and sql.endswith("ORDER BY ts")
    assert "venue = %s AND symbol = %s AND ts >= %s AND ts < %s" in sql
    assert "bid_px[1]::float8, bid_sz[1]::float8, ask_px[1]::float8, ask_sz[1]::float8, bid_px[2]" in sql and "[3]" not in sql
    assert params[:2] == ["binance", "ETH/USDT"] and params[2] == L.to_datetime(T0) and params[3] == L.to_datetime(T1)
    sql2, params2 = L.book_query("pf_book", "BTCUSDT", T0, T1)  # venue optional
    assert "venue" not in sql2 and params2[0] == "BTCUSDT"
    with pytest.raises(ValueError):
        L.book_query("md_trades", "x", T0, T1)


def test_trades_query_uses_each_tables_columns_and_side_spelling():
    sql, _ = L.trades_query("md_trades", "ETH/USDT", T0, T1, venue="binance")
    assert "price::float8, size::float8, (side = 'BUY')::int FROM md_trades" in sql
    sql, _ = L.trades_query("pf_trades", "ETHUSDT", T0, T1, venue="binance_usdm")
    assert "px::float8, qty::float8, (side = 'buy')::int FROM pf_trades" in sql
    sql, _ = L.trades_query("mdx_trades", "BTC/USDT", T0, T1, venue="mexc")
    assert "FROM mdx_trades" in sql
    with pytest.raises(ValueError):
        L.trades_query("md_book", "x", T0, T1)


@pytest.mark.parametrize("table,expect_px", [("pf_trades", "px"), ("md_trades", "price::float8"), ("mdx_trades", "price::float8"),
                                             ("pf_bbo", "(bid+ask)/2"), ("md_book", "((bid_px[1]+ask_px[1])/2)::float8"),
                                             ("mdx_book", "((bid_px[1]+ask_px[1])/2)::float8")])
def test_price_query(table, expect_px):
    sql, params = L.price_query(table, "BTC", "2026-12-07T08:00:00Z", "2026-12-07T09:00:00Z", venue="v")
    assert sql.startswith("SELECT (extract(epoch from ts)*1000)::float8, (extract(epoch from ")
    assert f", {expect_px} FROM {table} WHERE venue = %s AND symbol = %s AND ts >= %s AND ts < %s ORDER BY ts" in sql
    assert params == ["v", "BTC", "2026-12-07T08:00:00Z", "2026-12-07T09:00:00Z"]
    loc = L.SPECS[table].local_col
    assert f"extract(epoch from {loc})" in sql


def book_csv(n=3, levels=2, null_at=None):
    rows = []
    for i in range(n):
        vals = [1000.0 + i]
        for lv in range(levels):
            vals += [100.0 - lv, 1.0 + lv, 100.5 + lv, 2.0 + lv]  # bid_px, bid_sz, ask_px, ask_sz
        cells = [repr(v) for v in vals]
        if null_at is not None and i == 1:
            cells[null_at] = ""
        rows.append(",".join(cells))
    return "\n".join(rows) + "\n"


def check_book(b, n=3, levels=2):
    assert b.t.shape == (n,) and b.bp.shape == (n, levels)
    assert list(b.t) == [1000.0 + i for i in range(n)]
    assert b.bp[0, 1] == 99.0 and b.bs[0, 1] == 2.0 and b.ap[0, 0] == 100.5 and b.as_[0, 1] == 3.0
    assert set(b.as_dict()) == {"t", "bp", "bs", "ap", "as"}
    np.testing.assert_allclose(b.mid, (b.bp[:, 0] + b.ap[:, 0]) / 2)


def test_fetch_book_through_copy_with_null_level():
    conn = CopyConn(book_csv(null_at=5))  # bid_px of level 2 of row 1 is NULL
    b = L.fetch_book(conn, "md_book", "ETH/USDT", T0, T1, venue="binance", levels=2, schema="golden")
    check_book(b)
    assert np.isnan(b.bp[1, 1]) and not np.isnan(b.bp[0, 1])
    assert conn.sql[0].startswith("COPY (SELECT extract(epoch FROM ts)::float8") and conn.sql[0].endswith("TO STDOUT WITH CSV")


def test_fetch_book_through_fetchall():
    rows = [tuple(float(x) for x in line.split(",")) for line in book_csv().strip().split("\n")]
    check_book(L.fetch_book(PlainConn(rows), "pf_book", "ETHUSDT", T0, T1, venue="binance_usdm", levels=2))


@pytest.mark.parametrize("conn", [CopyConn(""), PlainConn([])])
def test_empty_results(conn):
    b = L.fetch_book(conn, "md_book", "X", T0, T1, levels=3)
    assert b.t.shape == (0,) and b.bp.shape == (0, 3)
    t = L.fetch_trades(conn, "md_trades", "X", T0, T1)
    assert t.t.shape == (0,)


def test_fetch_trades_and_prices():
    t = L.fetch_trades(CopyConn("1000.5,100.0,0.2,1\n1001.5,100.1,0.3,0\n"), "md_trades", "ETH/USDT", T0, T1, venue="binance")
    assert list(t.t) == [1000.5, 1001.5] and list(t.px) == [100.0, 100.1] and list(t.sz) == [0.2, 0.3] and list(t.buy) == [1.0, 0.0]
    assert set(t.as_dict()) == {"t", "px", "sz", "buy"}
    rows = [(1000.0, 1001.0, 50.0), (2000.0, 2002.0, float("nan")), (3000.0, 3001.0, -1.0), (4000.0, 4004.0, 51.0)]
    p = L.fetch_prices(PlainConn(rows), "md_trades", "BTC/USDT", "a", "b", venue="binance")
    assert list(p.t_ex) == [1000.0, 4000.0] and list(p.t_loc) == [1001.0, 4004.0] and list(p.px) == [50.0, 51.0]
    assert list(p.as_dict()) == ["t_ex", "t_loc", "px"]
