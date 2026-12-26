"""Shared helpers for the research tools: DB connection from the repo's .env (never printed; in a git worktree without
one, the main checkout's) and publishing a result to the dashboard's `research_results` table.

The DB is the main stack's TimescaleDB on 127.0.0.1:${MM_TSDB_PORT:-5434}.
"""
from __future__ import annotations

import json
import os
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import psycopg2

REPO = Path(__file__).resolve().parents[2]


def main_checkout(repo: Path) -> Path:
    """The main checkout of a git worktree (`.git` is a file there), else `repo` itself. Same rule as
    `lab.data.db.main_checkout`, copied because `common` must not import `lab`."""
    git = repo / ".git"
    if not git.is_file():
        return repo
    gitdir = Path(git.read_text(encoding="utf-8").split(":", 1)[1].strip())
    if not gitdir.is_absolute():
        gitdir = (repo / gitdir).resolve()
    return gitdir.parents[2]  # <main>/.git/worktrees/<name>


def _env_files() -> list[Path]:
    """Where `.env` is looked for, in order: this checkout, then the main checkout of a worktree."""
    return list(dict.fromkeys(root / ".env" for root in (REPO, main_checkout(REPO))))


def _env() -> dict[str, str]:
    """The first `.env` of `_env_files()` overlaid with the POSTGRES_* / MM_TSDB* environment variables (never printed)."""
    env: dict[str, str] = {}
    for p in _env_files():
        if p.exists():
            for line in p.read_text(encoding="utf-8").splitlines():
                line = line.strip()
                if line and not line.startswith("#") and "=" in line:
                    k, v = line.split("=", 1)
                    env[k.strip()] = v.strip().strip('"').strip("'")
            break
    env.update({k: v for k, v in os.environ.items() if k.startswith(("POSTGRES_", "MM_TSDB"))})
    return env


def connect() -> Any:
    """Open a psycopg2 connection to the stack TimescaleDB (read-write: use `lab.data.db.connect()` for read-only research reads)."""
    e = _env()
    if not e.get("POSTGRES_PASSWORD"):
        looked = ", ".join(str(p) for p in _env_files())
        raise RuntimeError(f"no database password: POSTGRES_PASSWORD is not set in the environment or in {looked}")
    return psycopg2.connect(
        host=e.get("MM_TSDB_HOST", "127.0.0.1"),
        port=int(e.get("MM_TSDB_PORT", "5434")),
        user=e.get("POSTGRES_USER", "mm_bot"),
        password=e["POSTGRES_PASSWORD"],
        dbname=e.get("POSTGRES_DB", "mm_bot"),
    )


def publish(kind: str, payload: Any, conn: Any = None) -> None:
    """Upserts the latest result of a research tool (`kind`) for the dashboard."""
    own = conn is None
    conn = conn or connect()
    try:
        with conn, conn.cursor() as cur:
            cur.execute(
                "INSERT INTO research_results (kind, created_at, payload) VALUES (%s, %s, %s) "
                "ON CONFLICT (kind) DO UPDATE SET created_at = EXCLUDED.created_at, payload = EXCLUDED.payload",
                (kind, datetime.now(timezone.utc), json.dumps(payload, default=str, allow_nan=False)),
            )
    finally:
        if own:
            conn.close()
