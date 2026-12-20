"""F4-13f: the parity file keeps one record per hypothesis version (R-02) and `eval.parity_record` reads each."""
import json

from lab import eval as ev
from lab.parity import compare


def test_write_record_keeps_other_hypotheses_and_moves_a_bare_record(tmp_path):
    f = tmp_path / "result.json"
    f.write_text(json.dumps({"status": "passed", "hypothesis": "H04 v1", "sets": {}}), encoding="utf-8")
    compare.write_record(f, "H03@v1", {"status": "failed", "hypothesis": "H03 v1"})
    data = json.loads(f.read_text(encoding="utf-8"))
    assert set(data["hypotheses"]) == {"H04@v1", "H03@v1"}
    assert ev.parity_record("H04", 1, f)[0] == "passed" and ev.parity_record("H03", 1, f)[0] == "failed"
    assert ev.parity_record("H02", 1, f) == ("pending", None)
    compare.write_record(f, "H03@v1", {"status": "passed", "hypothesis": "H03 v1"})
    assert ev.parity_record("H03", 1, f)[0] == "passed" and ev.parity_record("H04", 1, f)[0] == "passed"
