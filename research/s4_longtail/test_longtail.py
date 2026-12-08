#!/usr/bin/env python3
"""Offline tests for the S4-L01 / S4-D01 connectors and the long-tail paper MM (no network, no DB).

usage: python -m unittest research/s4_longtail/test_longtail.py   (or: python test_longtail.py)
"""
import sys
import unittest
from argparse import Namespace
from pathlib import Path

import pandas as pd

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parents[0] / "s4_dex"))
sys.path.insert(0, str(HERE.parents[0] / "common"))
import mmdb  # noqa: E402

mmdb.connect = lambda: None  # recorders open a DB connection in __init__; the tests never flush
import gate_recorder  # noqa: E402
import hl_recorder  # noqa: E402
import paper_mm  # noqa: E402


class GateRecorderTest(unittest.TestCase):
    def test_book_snapshot_dedup_and_symbol(self):
        r = gate_recorder.Recorder(["XTEN_USDT"])
        msg = {"s": "XTEN_USDT", "bids": [["0.10", "5"], ["0.09", "7"]], "asks": [["0.11", "3"]]}
        r.on_book(msg)
        r.on_book(msg)  # identical -> skipped
        self.assertEqual(len(r.books), 1)
        _, _, sym, venue, bp, bs, ap, az = r.books[0]
        self.assertEqual((sym, venue, bp, bs, ap, az), ("XTEN/USDT", "gate", ["0.10", "0.09"], ["5", "7"], ["0.11"], ["3"]))

    def test_trade_side_is_aggressor(self):
        r = gate_recorder.Recorder(["XTEN_USDT"])
        r.on_trade({"create_time_ms": "1796497650036.5", "currency_pair": "XTEN_USDT", "price": "0.1", "amount": "2",
                    "side": "sell", "id": 42})
        self.assertEqual(r.trades[0][2:], ("XTEN/USDT", "gate", "0.1", "2", "SELL", "42"))


class HlRecorderTest(unittest.TestCase):
    def test_bbo_level1_plus_depth_behind_it(self):
        r = hl_recorder.HlRecorder(["BTC"])
        lv = lambda px, sz: {"px": px, "sz": sz, "n": 1}  # noqa: E731
        r.on_book({"coin": "BTC", "time": 0, "levels": [[lv("100", "1"), lv("99", "2"), lv("98", "3")],
                                                        [lv("101", "1"), lv("102", "2")]]})
        self.assertEqual(r.books, [])  # l2Book only refreshes the depth
        r.on_bbo({"coin": "BTC", "time": 1796497650036, "bbo": [lv("99.5", "4"), lv("101", "5")]})
        _, _, sym, venue, bp, bs, ap, az = r.books[0]
        self.assertEqual((sym, venue), ("BTC/USD", "hyperliquid"))
        self.assertEqual((bp, bs), (["99.5", "99", "98"], ["4", "2", "3"]))
        self.assertEqual((ap, az), (["101", "102"], ["5", "2"]))


def _args(**kw):
    a = dict(fee_bps=0.0, latency_ms=0, cycle_ms=100, quote_usd=10.0, max_inv_usd=1e9, skew=0.0, improve=False)
    a.update(kw)
    return Namespace(**a)


def _frames(books, trades):
    b = pd.DataFrame(books, columns=["ms", "bp", "bs", "ap", "az"])
    b["ts"] = pd.to_datetime(b.ms, unit="ms", utc=True).dt.as_unit("us")  # pandas 3 reads timestamps as us
    t = pd.DataFrame(trades, columns=["ms", "px", "sz", "side"])
    t["ts"] = pd.to_datetime(t.ms, unit="ms", utc=True).dt.as_unit("us")
    return b, t


class PaperMmTest(unittest.TestCase):
    BOOK = ([10.0], [5.0], [11.0], [5.0])

    def test_queue_ahead_is_eaten_first(self):
        books, trades = _frames([(0, *self.BOOK), (1000, *self.BOOK)],
                                [(500, 10.0, 4.0, "SELL"), (600, 10.0, 4.0, "SELL")])
        r = paper_mm.run(books, trades, 1.0, 0.0, _args())
        # we joined behind 5 at the bid: 4 + 1 of the queue eaten, then 3 of the second print fill our ~1 unit
        self.assertEqual(r["fills"], 1)
        self.assertAlmostEqual(r["notional_usd"], 10, delta=1)

    def test_print_smaller_than_queue_does_not_fill(self):
        books, trades = _frames([(0, *self.BOOK), (1000, *self.BOOK)], [(500, 10.0, 4.0, "SELL")])
        self.assertEqual(paper_mm.run(books, trades, 1.0, 0.0, _args())["fills"], 0)

    def test_trade_through_fills_in_full(self):
        books, trades = _frames([(0, *self.BOOK), (1000, *self.BOOK)], [(500, 9.0, 0.1, "SELL")])
        r = paper_mm.run(books, trades, 1.0, 0.0, _args())
        self.assertEqual(r["fills"], 1)

    def test_hours_use_milliseconds(self):
        books, trades = _frames([(0, *self.BOOK), (3_600_000, *self.BOOK)], [])
        trades = trades.iloc[0:0]
        r = paper_mm.run(books, trades, 1.0, 0.0, _args(cycle_ms=600_000))
        self.assertEqual(r["hours"], 1.0)


if __name__ == "__main__":
    unittest.main()
