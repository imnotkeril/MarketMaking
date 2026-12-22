"""common.report: the table layout of the studies and the file writers."""
import json

from common import report as R


def test_row_head_sep():
    assert R.md_row(["a", 1, 2.5]) == "| a | 1 | 2.5 |"
    assert R.md_sep("lrr") == "|---|---:|---:|"
    assert R.md_head(["x", "y"]) == ["| x | y |", "|---|---|"]


def test_empty_cells():
    assert R.md_row(["a", None, None, "b"]) == "| a | | | b |"
    assert R.md_row(["a", ""]) == "| a |  |"  # what an f-string row with an empty field printed


def test_table_lines():
    t = R.md_table(["k", "v"], [["a", 1], ["b", 2]], "lr")
    assert t == ["| k | v |", "|---|---:|", "| a | 1 |", "| b | 2 |"]


def test_writers_use_lf_and_create_dirs(tmp_path):
    p = tmp_path / "deep" / "t.md"
    assert R.write_lines(p, ["a", "b"]) == "a\nb"
    assert p.read_bytes() == b"a\nb\n"
    j = tmp_path / "x" / "o.json"
    R.write_json(j, {"a": [1, 2]})
    assert json.loads(j.read_text()) == {"a": [1, 2]}
    assert j.read_bytes() == json.dumps({"a": [1, 2]}, indent=1).encode()
