"""LAB-01: `common.mmdb` finds the `.env` of the main checkout from a git worktree. No database, no real `.env`."""
import os

import pytest

from common import mmdb


@pytest.fixture
def worktree(tmp_path, monkeypatch):
    """(worktree, main checkout): `.git` of the first is a file that points into the second."""
    main, tree = tmp_path / "main", tmp_path / "tree"
    gitdir = main / ".git" / "worktrees" / "tree"
    gitdir.mkdir(parents=True)
    tree.mkdir()
    (tree / ".git").write_text(f"gitdir: {gitdir.as_posix()}\n", encoding="utf-8")
    monkeypatch.setattr(mmdb, "REPO", tree)
    for key in [k for k in os.environ if k.startswith(("POSTGRES_", "MM_TSDB"))]:
        monkeypatch.delenv(key)
    sent = []
    monkeypatch.setattr(mmdb.psycopg2, "connect", lambda **kw: sent.append(kw))
    return tree, main, sent


def test_the_main_checkout_env_serves_the_worktree(worktree):
    _, main, sent = worktree
    (main / ".env").write_text('POSTGRES_PASSWORD="dummy-main"\nMM_TSDB_PORT=6000\n', encoding="utf-8")
    mmdb.connect()
    assert (sent[0]["password"], sent[0]["port"]) == ("dummy-main", 6000)


def test_own_env_beats_main_and_the_variable_beats_both(worktree, monkeypatch):
    tree, main, sent = worktree
    (main / ".env").write_text("POSTGRES_PASSWORD=dummy-main\n", encoding="utf-8")
    (tree / ".env").write_text("POSTGRES_PASSWORD=dummy-tree\n", encoding="utf-8")
    mmdb.connect()
    monkeypatch.setenv("POSTGRES_PASSWORD", "dummy-variable")
    mmdb.connect()
    assert [kw["password"] for kw in sent] == ["dummy-tree", "dummy-variable"]


def test_no_password_names_the_places_and_no_value(worktree):
    tree, main, sent = worktree
    (main / ".env").write_text("POSTGRES_USER=dummy-user\n", encoding="utf-8")
    with pytest.raises(RuntimeError) as error:
        mmdb.connect()
    text = str(error.value)
    assert str(tree / ".env") in text and str(main / ".env") in text and "POSTGRES_PASSWORD" in text
    assert "dummy-user" not in text and not sent
