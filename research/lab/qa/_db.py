"""Read-only connection for the F4-V01 checker: its own .env reader, no import from the lab package (independence)."""
import os
from pathlib import Path

import psycopg2


def _find_env():
    if os.environ.get("MM_ENV_FILE"):
        return Path(os.environ["MM_ENV_FILE"])
    here = Path(__file__).resolve()
    for p in here.parents:
        if (p / ".env").exists():
            return p / ".env"
    # a git worktree keeps no .env: the main checkout is three levels above .claude/worktrees/<name>
    for p in here.parents:
        if p.parent.name == "worktrees" and (p.parent.parent.parent / ".env").exists():
            return p.parent.parent.parent / ".env"
    raise SystemExit("no .env found (set MM_ENV_FILE)")


def connect():
    env = {}
    for line in _find_env().read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if line and not line.startswith("#") and "=" in line:
            k, v = line.split("=", 1)
            env[k.strip()] = v.strip().strip('"').strip("'")
    env.update({k: v for k, v in os.environ.items() if k.startswith(("POSTGRES_", "MM_TSDB"))})
    c = psycopg2.connect(host=env.get("MM_TSDB_HOST", "127.0.0.1"), port=int(env.get("MM_TSDB_PORT", "5434")),
                         user=env.get("POSTGRES_USER", "mm_bot"), password=env["POSTGRES_PASSWORD"],
                         dbname=env.get("POSTGRES_DB", "mm_bot"))
    c.set_session(readonly=True, autocommit=True)
    return c
