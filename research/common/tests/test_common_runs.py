"""common.runs: window directories and summary.json fields, read from the committed synthetic fixtures."""
import math

import pytest

from common import runs as RN


def test_read_summary_derives_net_gross_bps(fixtures):
    w = fixtures / "studies/quoting_q01/out/dev/base_eth_10000/d1"
    s = RN.read_summary(w)
    assert s.net == pytest.approx(s.equity - s.deposit)
    assert s.gross == pytest.approx(s.net + s.fees)
    assert s.gross_bps == pytest.approx(1e4 * s.gross / s.notional)
    assert s.net_bps == pytest.approx(1e4 * s.net / s.notional)
    assert s.fills == int(s.raw["fills"])
    assert s.markout_bps("5") == pytest.approx(float(s.raw["stats"]["markouts"]["5"]["bps"]))
    assert s.markout_bps(5.0) == s.markout_bps("5")
    assert math.isnan(s.markout_bps("99"))


def test_done_windows_sorted_and_only_finished(fixtures, tmp_path):
    cell = tmp_path / "cell"
    for name, done in (("b", True), ("a", True), ("c", False)):
        (cell / name).mkdir(parents=True)
        if done:
            (cell / name / "done").write_text("")
    (cell / "file.txt").write_text("x")
    assert [p.name for p in RN.done_windows(cell)] == ["a", "b"]
    assert RN.done_windows(tmp_path / "missing") == []


def test_read_text_if_exists(tmp_path):
    (tmp_path / "c.txt").write_text(" counters 1 \n")
    assert RN.read_text_if_exists(tmp_path / "c.txt") == "counters 1"
    assert RN.read_text_if_exists(tmp_path / "none.txt") == ""
