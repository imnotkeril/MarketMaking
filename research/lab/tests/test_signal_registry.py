"""Signal registry: the committed file matches the code; a broken copy fails with a message naming the entry;
publishing writes one row, only with `--publish`.

The database test needs `LAB_TEST_DSN` (a scratch TimescaleDB, see `conftest.py`) and is skipped without it."""
import copy
import json

import pytest
import yaml
from conftest import REPO, apply_sql, assert_scratch

from lab import signals

MIGRATION = next((REPO / "migrations").glob("*_research_results.up.sql"))


@pytest.fixture(scope="module")
def entries():
    return signals.load()


def _entry(entries, name):
    return next(e for e in entries if e["name"] == name)


def _problems_after(entries, tmp_path, name, change):
    """Break one entry in a temporary copy of the registry and check the copy."""
    broken = copy.deepcopy(entries)
    change(_entry(broken, name))
    path = tmp_path / "signals.yaml"
    path.write_text(yaml.safe_dump({"signals": broken}, sort_keys=False), encoding="utf-8")
    return signals.problems(signals.load(path))


def test_registry_matches_the_code(entries):
    assert signals.problems(entries) == []


def test_registry_lists_the_existing_signals(entries):
    names = {e["name"] for e in entries}
    assert {
        "cum_delta", "ofi", "momentum", "vol_accel", "realized_vol", "spread_bps", "vpin", "large_print_tail",
        "regime", "as_sigma2", "toxicity", "cvd", "footprint", "profile", "density", "iceberg", "cluster_search",
        "levels", "consolidation", "natr", "tape_acceleration", "density_lab", "footprint_lab", "absorption",
        "false_breakout", "vol_close_to_close", "vol_parkinson", "vol_garman_klass",
    } <= names


def test_every_signal_file_is_registered(entries):
    listed = {i["path"] for e in entries for i in e["impl"]}
    for folder, pattern in (
        ("crates/bot_core/src/signals", "*.rs"),
        ("crates/bot_core/src/regime", "*.rs"),
        ("crates/bot_core/src/platform/indicators", "*.rs"),
        ("research/lab/features", "*.py"),
    ):
        for path in (REPO / folder).glob(pattern):
            rel = path.relative_to(REPO).as_posix()
            # not signals: module roots, shared input shapes, the regime feature vector
            if path.name in ("mod.rs", "features.rs", "__init__.py", "_common.py"):
                continue
            assert rel in listed, f"{rel} has no registry entry"


def test_the_sampling_assumption_of_realised_volatility_is_recorded(entries):
    e = _entry(entries, "realized_vol")
    assert "1.0 s" in e["sampling"]["assumed_interval"] and "per book update" in e["notes"]


@pytest.mark.parametrize(
    ("name", "change", "message"),
    [
        ("cum_delta", lambda e: e["impl"][0].update(path="crates/bot_core/src/signals/gone.rs"), "does not exist"),
        ("ofi", lambda e: e["impl"][0].update(symbol="OrderFlowImbalanced"), "is not defined"),
        ("levels", lambda e: e["impl"][0].update(symbol="swing_lows"), "is not defined"),
        ("realized_vol", lambda e: e["impl"][1].update(symbol="SignalEngine::observe"), "is not defined"),
        ("vpin", lambda e: e["impl"][0].update(language="python"), "does not match"),
        ("vpin", lambda e: e["impl"][0].update(stage="paper"), "stage"),
        ("vpin", lambda e: e.update(impl=[]), "non-empty"),
        ("momentum", lambda e: e.pop("causality_test"), "misses `causality_test`"),
        ("momentum", lambda e: e.update(causality_test={"none": " "}), "{none:"),
        ("momentum", lambda e: e.update(causality_test="none"), "path::test_function"),
        ("levels", lambda e: e.update(causality_test="research/lab/tests/gone.py::test_x"), "does not exist"),
        ("levels", lambda e: e.update(causality_test="research/lab/tests/test_features.py::test_x"), "not a test"),
        ("cvd", lambda e: e.update(consumers=["crates/gone.rs"]), "consumer 'crates/gone.rs'"),
        ("cvd", lambda e: e.update(consumers=["../outside.rs"]), "does not exist"),
        ("iceberg", lambda e: e.update(colour="red"), "unknown field `colour`"),
        ("iceberg", lambda e: e["output"].pop("unit"), "output misses `unit`"),
        ("iceberg", lambda e: e["inputs"].update(stream=["news"]), "inputs.stream"),
        ("iceberg", lambda e: e["sampling"].update(kind="sometimes"), "sampling.kind"),
        ("iceberg", lambda e: e["params"][0].pop("bounds"), "params[0] misses `bounds`"),
        ("iceberg", lambda e: e.update(deterministic="mostly"), "deterministic"),
        ("iceberg", lambda e: e.update(version="1"), "version"),
    ],
)
def test_a_broken_copy_fails_and_names_the_entry(entries, tmp_path, name, change, message):
    found = _problems_after(entries, tmp_path, name, change)
    assert len(found) == 1, found
    assert found[0].startswith(f"{name} v") and message in found[0]


def test_name_and_version_are_unique(entries):
    twice = [*entries, copy.deepcopy(entries[0])]
    assert signals.problems(twice) == ["cum_delta v1: name + version repeated"]
    twice[-1]["version"] = 2
    assert signals.problems(twice) == []


def test_a_symbol_in_a_comment_or_a_call_is_not_a_definition(tmp_path):
    rs = tmp_path / "a.rs"
    rs.write_text("// fn ghost()\n/* struct Ghost; */\nfn real() { other(); }\nimpl<T> Show for Thing<T> {\n"
                  "    pub fn run(&self) { if true { } }\n}\nfn outside() {}\n", encoding="utf-8")
    assert signals.defines(rs, "real") and signals.defines(rs, "Thing::run")
    for symbol in ("ghost", "Ghost", "other", "Thing::outside", "Show::run"):
        assert not signals.defines(rs, symbol), symbol
    py = tmp_path / "a.py"
    py.write_text("# def ghost():\nclass A:\n    def m(self):\n        inner()\n", encoding="utf-8")
    assert signals.defines(py, "A") and signals.defines(py, "A.m")
    assert not signals.defines(py, "inner") and not signals.defines(py, "m")


@pytest.mark.parametrize("text", ["signals: []", "other: 1", "signals:\n  - 3", "signals:\n  - {name: a, name: b}", "["])
def test_unreadable_registry(tmp_path, capsys, text):
    path = tmp_path / "signals.yaml"
    path.write_text(text, encoding="utf-8")
    with pytest.raises(ValueError):
        signals.load(path)
    assert signals.main(["--file", str(path)]) == 1
    assert "signals:" in capsys.readouterr().err


class FakeConn:
    """Records what `mmdb.publish` sends."""

    def __init__(self):
        self.sent = []
        self.commits = 0
        self.closed = False

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        self.commits += exc[0] is None
        return False

    def cursor(self):
        conn = self

        class Cursor:
            def __enter__(self):
                return self

            def __exit__(self, *exc):
                return False

            def execute(self, sql, args):
                conn.sent.append((sql, args))

        return Cursor()

    def close(self):
        self.closed = True


def test_publish_writes_one_row_of_kind_signals(entries):
    conn = FakeConn()
    signals.publish(entries, conn=conn)
    ((sql, (kind, _, text)),) = conn.sent
    assert "INSERT INTO research_results" in sql and kind == "signals"
    assert conn.commits == 1 and not conn.closed, "the caller's connection stays open"
    body = json.loads(text)
    assert body["count"] == len(entries) == len(body["signals"])
    assert body["unknown_fields"] == signals.count_unknown(entries) > 0
    one = next(s for s in body["signals"] if s["name"] == "levels")
    assert one["stage"] == "lab" and one["causality_test"].endswith("::test_level_map_is_causal")
    assert one["no_test_reason"] is None and one["impl"][0].endswith("levels.py::LevelMap")
    assert len(text) < 100_000


def test_main_publishes_only_with_the_flag(monkeypatch, capsys, entries, tmp_path):
    calls = []
    monkeypatch.setattr(signals, "publish", lambda e, conn=None: calls.append(len(e)))
    assert signals.main([]) == 0 and calls == []
    out = capsys.readouterr().out
    assert "cum_delta" in out and f"{len(entries)} signals" in out and "published" not in out
    assert signals.main(["--publish"]) == 0 and calls == [len(entries)]
    path = tmp_path / "signals.yaml"
    path.write_text(yaml.safe_dump({"signals": [{"name": "x", "version": 1}]}), encoding="utf-8")
    assert signals.main(["--publish", "--file", str(path)]) == 1 and len(calls) == 1
    assert "x v1: misses `impl`" in capsys.readouterr().err


def test_publish_into_a_scratch_database(lab_dsn, entries):
    import psycopg2

    conn = psycopg2.connect(lab_dsn)
    try:
        assert conn.info.port != 5434, "5434 is the stack database"
        assert_scratch(conn)
        apply_sql(conn, MIGRATION)
        signals.publish(entries, conn=conn)
        signals.publish(entries, conn=conn)
        with conn, conn.cursor() as cur:
            cur.execute("SELECT payload FROM research_results WHERE kind = 'signals'")
            rows = cur.fetchall()
        assert len(rows) == 1 and json.loads(rows[0][0])["count"] == len(entries)
    finally:
        conn.close()
