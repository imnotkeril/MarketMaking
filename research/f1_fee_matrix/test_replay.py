"""Parity with the fill-rule tests of crates/bot_core/src/screener/metrics.rs. Run: python test_replay.py"""
import unittest

from replay import markouts, simulate


def run(books, trades, latency_ms=0):
    bt = [b[0] for b in books]
    cols = [[b[k] for b in books] for k in (1, 2, 3, 4)]
    tr = [[t[k] for t in trades] for k in range(4)]
    return simulate(bt, cols[0], cols[1], cols[2], cols[3], tr[0], tr[1], tr[2], tr[3], 1000.0, 1.0, latency_ms)


class Rules(unittest.TestCase):
    def test_print_at_our_price_eats_the_queue_first(self):
        books = [(0, 100, 5, 102, 5), (1000, 100, 5, 102, 5), (10_000, 100, 5, 102, 5)]
        f = run(books, [(500, 100, 3, 0), (600, 100, 4, 0)])
        self.assertEqual(len(f), 1)
        self.assertEqual((f[0][1], f[0][2], f[0][3], f[0][4]), (1, 100, 2, 101))

    def test_through_print_is_capped_and_full_fill_waits_for_requote(self):
        books = [(0, 100, 50, 102, 50), (5000, 100, 50, 102, 50)]
        f = run(books, [(100, 103, 3, 1)])
        self.assertEqual((f[0][1], f[0][2], f[0][3]), (-1, 102, 3))
        f = run(books, [(100, 99, 1e6, 0), (200, 99, 1e6, 0)])
        self.assertEqual(len(f), 1)
        self.assertAlmostEqual(f[0][3], 10.0)
        self.assertEqual(run(books, [(100, 101, 5, 0), (150, 101, 5, 1)]), [])

    def test_queue_shrinks_and_resets_on_a_new_touch(self):
        books = [(0, 100, 50, 102, 50), (1000, 100, 4, 102, 50), (2000, 100.5, 7, 102, 50), (30_000, 100.5, 7, 102, 50)]
        f = run(books, [(1500, 100, 6, 0), (2500, 100.5, 8, 0)])
        self.assertEqual([(x[2], x[3]) for x in f], [(100, 2), (100.5, 1)])

    def test_no_fill_before_first_book_or_on_a_crossed_book(self):
        books = [(1000, 100, 1, 102, 1), (2000, 103, 1, 102, 1), (9000, 100, 1, 102, 1)]
        self.assertEqual(run(books, [(500, 99, 5, 0), (2500, 99, 5, 0)]), [])

    def test_latency_keeps_the_old_order_until_effective(self):
        books = [(0, 100, 0, 102, 0), (1000, 99, 0, 101, 0), (5000, 99, 0, 101, 0)]
        # 100 ms after the new snapshot the old 100 bid is still live; 400 ms after it is replaced by 99
        self.assertEqual(run(books, [(1100, 100, 1, 0)], latency_ms=250)[0][2], 100)
        self.assertEqual(run(books, [(1400, 100, 1, 0)], latency_ms=250), [])

    def test_markout_sign_and_horizon_drop(self):
        fills = [(1000, 1, 100, 1, 101.0, 0), (1000, -1, 102, 1, 101.0, 0)]
        m = markouts(fills, [0, 1000, 6000], [101.0, 101.0, 100.5])
        self.assertAlmostEqual(m[0][0], (100.5 - 101) / 101 * 1e4)
        self.assertAlmostEqual(m[1][0], -m[0][0])
        self.assertNotEqual(m[0][1], m[0][1])  # 30 s horizon ends after the segment


if __name__ == "__main__":
    unittest.main()
