"""USD-M book sync rule of check.py on synthetic events: python -m pytest research/lab/record/test_check.py"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from check import Book, Rebuild  # noqa: E402


def snap(update_id, bids, asks):
    return {"lastUpdateId": update_id, "bids": bids, "asks": asks}


def diff(first, last, prev, b=(), a=()):
    return {"U": first, "u": last, "pu": prev, "b": list(b), "a": list(a)}


BASE = snap(100, [["10.0", "1"], ["9.9", "2"]], [["10.1", "1"], ["10.2", "2"]])


def test_straddling_diff_then_pu_chain():
    book = Book(BASE)
    book.apply(diff(90, 99, 80, b=[["9.8", "5"]]))  # u < L: already in the snapshot
    assert 9.8 not in book.sides[0]
    book.apply(diff(95, 105, 94, b=[["10.0", "0"]]))  # U <= L <= u
    book.apply(diff(107, 110, 105, a=[["10.05", "3"]]))  # pu == last u, ids may skip
    assert book.update_id == 110
    assert book.top(1) == ([(9.9, 2.0)], [(10.05, 3.0)])


def test_pu_break_drops_the_book():
    book = Book(BASE)
    book.apply(diff(95, 105, 94))
    book.apply(diff(108, 112, 106))  # pu 106 != last u 105
    assert book.sides is None


def test_snapshot_newer_than_first_diff_is_a_gap():
    book = Book(BASE)
    book.apply(diff(102, 104, 101))  # first diff after L must have pu <= L
    assert book.sides is None


def test_snapshot_read_after_its_straddling_diff_matches():
    rb = Rebuild()
    rb.snapshot(BASE, 0, counted=True)  # adopted: no book yet
    rb.diff(diff(95, 105, 94, b=[["10.0", "3"]]))
    rb.diff(diff(106, 120, 105, a=[["10.1", "0"]]))
    # Taken at L = 115, inside the last diff, which was received before the REST answer.
    rb.snapshot(snap(115, [["10.0", "3"], ["9.9", "2"]], [["10.1", "7"], ["10.2", "2"]]), 1, counted=True)
    assert (rb.ok, rb.bad, rb.pending) == (1, 0, None)


def test_snapshot_ahead_of_the_diffs_waits_for_the_straddling_diff():
    rb = Rebuild()
    rb.snapshot(BASE, 0, counted=True)
    rb.diff(diff(95, 105, 94))
    rb.snapshot(snap(110, [["10.0", "1"], ["9.9", "2"]], [["10.1", "5"], ["10.2", "2"]]), 1, counted=True)
    assert rb.pending is not None  # continuous book is at 105, the snapshot at 110
    rb.diff(diff(106, 112, 105, a=[["10.1", "5"]]))
    assert (rb.ok, rb.bad, rb.pending) == (1, 0, None)


def test_snapshot_detects_a_wrong_book():
    rb = Rebuild()
    rb.snapshot(BASE, 0, counted=True)
    rb.diff(diff(95, 105, 94, b=[["10.0", "3"]]))
    rb.diff(diff(106, 120, 105))
    # Exchange snapshot at u = 120 says the best bid is 10.0 x 4: the rebuild has 3.
    rb.snapshot(snap(120, [["10.0", "4"], ["9.9", "2"]], [["10.1", "1"], ["10.2", "2"]]), 1, counted=True)
    assert (rb.ok, rb.bad) == (0, 1)
    rb.snapshot(snap(120, [["10.0", "4"], ["9.9", "2"]], [["10.1", "1"], ["10.2", "2"]]), 2, counted=True)
    assert (rb.ok, rb.bad) == (1, 1)  # after a difference the snapshot's book is kept
