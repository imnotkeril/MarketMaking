"""`python -m lab status [H [candidate|paper|retired]] [--version N] [--note TEXT]`: the status of a hypothesis version
(AL-07, table `lab_status`, migration 033). Without a status it lists (all versions, or those of H); with one it appends a
row for the latest registered version of H (`--version` for another). The newest row counts; no row = `candidate`. A status
never changes a verdict, and no code sets one by itself. On a database without the table the list shows `-`.
"""
import argparse
from datetime import timezone

from lab import registry

STATUSES = ("candidate", "paper", "retired")
DEFAULT = "candidate"
MIGRATION = "migrations/20260101000033_lab_status.up.sql"


def latest(conn):
    """{(id, version): {"status", "note", "set_at"}} of the newest rows; None when the database has no `lab_status`."""
    with conn.cursor() as cur:
        cur.execute("SELECT to_regclass('lab_status') IS NOT NULL")
        if not cur.fetchone()[0]:
            return None
        cur.execute("SELECT DISTINCT ON (hypothesis_id, hypothesis_version) hypothesis_id, hypothesis_version, status, note,"
                    " set_at FROM lab_status ORDER BY hypothesis_id, hypothesis_version, id DESC")
        return {(h, v): {"status": s, "note": n, "set_at": t} for h, v, s, n, t in cur.fetchall()}


def set_status(conn, hid, version, value, note=None):
    """Append one row; returns the version it was written for."""
    with conn, conn.cursor() as cur:
        cur.execute("SELECT max(version) FROM lab_hypotheses WHERE id = %s AND (%s::int IS NULL OR version = %s)",
                    (hid, version, version))
        found = cur.fetchone()[0]
        if found is None:
            raise registry.RegistryError(f"{hid}{'' if version is None else f'@v{version}'} is not registered")
        cur.execute("INSERT INTO lab_status (hypothesis_id, hypothesis_version, status, note) VALUES (%s, %s, %s, %s)",
                    (hid, found, value, note))
    return found


def _listing(conn, hid=None, version=None):
    with conn.cursor() as cur:
        cur.execute("SELECT id, version FROM lab_hypotheses ORDER BY id, version")
        keys = [(h, v) for h, v in cur.fetchall() if hid in (None, h) and version in (None, v)]
    if hid is not None and not keys:
        raise registry.RegistryError(f"{hid}{'' if version is None else f'@v{version}'} is not registered")
    found = latest(conn)
    lines = ["| hypothesis | status | set at (UTC) | note |", "|---|---|---|---|"]
    for key in keys:
        row = (found or {}).get(key)
        value = "-" if found is None else (row["status"] if row else DEFAULT)
        at = row["set_at"].astimezone(timezone.utc).strftime("%Y-%m-%d %H:%M") if row else "-"
        note = " ".join(((row or {}).get("note") or "-").replace("|", "/").split())  # one table cell
        lines.append(f"| {key[0]}@v{key[1]} | {value} | {at} | {note} |")
    if found is None:
        lines.append(f"\n(no lab_status table: apply {MIGRATION} to record a status)")
    return "\n".join(lines)


def main(argv):
    ap = argparse.ArgumentParser(prog="python -m lab status")
    ap.add_argument("hypothesis", nargs="?")
    ap.add_argument("status", nargs="?", choices=STATUSES)
    ap.add_argument("--version", type=int, help="default: the latest registered version (when setting)")
    ap.add_argument("--note", help="why; stored with the status")
    a = ap.parse_args(argv)
    if a.note is not None and a.status is None:
        ap.error("--note goes with a status")
    conn = registry.connect()
    try:
        if a.status is None:
            print(_listing(conn, a.hypothesis, a.version))
            return 0
        if latest(conn) is None:
            raise registry.RegistryError(f"table lab_status is missing: apply {MIGRATION} first")
        ver = set_status(conn, a.hypothesis, a.version, a.status, a.note)
    except registry.RegistryError as e:
        print(f"lab status: {e}")
        return 1
    print(f"{a.hypothesis}@v{ver} {a.status}")
    return 0
