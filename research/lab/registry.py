"""Hypothesis registry (F4-02, ADR-P8): hypotheses, append-only runs, trial counts.

Database rules live in `migrations/20260101000025_lab.up.sql` (frozen hypotheses, append-only runs). This module only
hashes and inserts; it never updates or deletes a run.

Trial = one distinct (hypothesis id, version, params_hash). Running the same params again (another fold, a re-run,
a failed attempt) adds a run but not a trial. Every status counts, so failed and aborted attempts are never hidden.

Connection: `LAB_DSN` (libpq DSN) if set, else the main stack's database through `research/common/mmdb.py`.
"""
import hashlib
import json
import math
import os
from pathlib import Path

import psycopg2
import psycopg2.extras
import yaml

HYPOTHESES_DIR = Path(__file__).resolve().parent / "hypotheses"
REQUIRED = ("id", "version", "family", "statement", "data_spec", "grid", "objective", "exposure")
STATUSES = ("ok", "failed", "aborted")


class RegistryError(Exception):
    pass


def scratch_dsn():
    """True when `LAB_DSN` redirects the registry away from the main database (a scratch one). Results computed there must not
    become evidence for a registered id (F4-15 R-08): such runs are stored as aux (`as_aux`)."""
    return bool(os.environ.get("LAB_DSN"))


def as_aux(status, metrics):
    """(status, metrics) of an aux run: stored as `aborted` (a trial, never data: eval pools `ok` rows only) with the marker
    and the real outcome kept, so nothing needs a new status in the database."""
    return "aborted", {**(metrics or {}), "aux": "scratch", "aux_status": status}


def connect(dsn=None):
    dsn = dsn or os.environ.get("LAB_DSN")
    if dsn:
        return psycopg2.connect(dsn)
    import sys

    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from common import mmdb  # noqa: PLC0415

    return mmdb.connect()


def _normalise(v):
    """JSON-ready value with one spelling per meaning: integral floats become ints, tuples lists, keys strings."""
    if isinstance(v, bool) or v is None or isinstance(v, str):
        return v
    if isinstance(v, int):
        return v
    if isinstance(v, float):
        if not math.isfinite(v):
            raise RegistryError(f"non-finite number {v!r} cannot be hashed")
        return int(v) if v.is_integer() else v
    if isinstance(v, dict):
        return {str(k): _normalise(x) for k, x in v.items()}
    if isinstance(v, (list, tuple)):
        return [_normalise(x) for x in v]
    if hasattr(v, "isoformat"):
        return v.isoformat()
    raise RegistryError(f"cannot hash value of type {type(v).__name__}")


def canonical_json(v):
    return json.dumps(_normalise(v), sort_keys=True, separators=(",", ":"), ensure_ascii=False)


def sha256(v):
    return hashlib.sha256(canonical_json(v).encode("utf-8")).hexdigest()


def params_hash(params):
    return sha256(params)


def spec_hash(spec):
    return sha256(spec)


def load_spec(path):
    path = Path(path)
    spec = yaml.safe_load(path.read_text(encoding="utf-8"))
    validate_spec(spec, str(path))
    return _normalise(spec)


def validate_spec(spec, where="spec"):
    if not isinstance(spec, dict):
        raise RegistryError(f"{where}: top level must be a mapping")
    missing = [k for k in REQUIRED if k not in spec or spec[k] in (None, "")]
    if missing:
        raise RegistryError(f"{where}: missing {', '.join(missing)}")
    if not isinstance(spec["version"], int) or isinstance(spec["version"], bool) or spec["version"] < 1:
        raise RegistryError(f"{where}: version must be an integer >= 1")
    for k in ("id", "family", "statement", "objective"):
        if not isinstance(spec[k], str):
            raise RegistryError(f"{where}: {k} must be a string")


def is_frozen(conn, hid, version):
    with conn.cursor() as cur:
        cur.execute("SELECT EXISTS (SELECT 1 FROM lab_runs WHERE hypothesis_id = %s AND hypothesis_version = %s)",
                    (hid, version))
        return cur.fetchone()[0]


def register(conn, spec):
    """Insert a hypothesis version. Returns 'inserted', 'unchanged' or 'updated' (only while it has no runs).

    A changed spec of a frozen version raises: register it as version + 1 (a new version counts its own trials).
    """
    validate_spec(spec)
    spec = _normalise(spec)
    h = spec_hash(spec)
    hid, ver = spec["id"], spec["version"]
    cols = (spec["family"], spec["statement"], json.dumps(spec["data_spec"]), json.dumps(spec["grid"]),
            spec["objective"], json.dumps(spec["exposure"]), json.dumps(spec), h)
    with conn, conn.cursor() as cur:
        cur.execute("SELECT spec_hash FROM lab_hypotheses WHERE id = %s AND version = %s FOR UPDATE", (hid, ver))
        row = cur.fetchone()
        if row is None:
            cur.execute(
                "INSERT INTO lab_hypotheses (id, version, family, statement, data_spec, grid, objective, exposure,"
                " spec, spec_hash) VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s, %s)", (hid, ver, *cols))
            return "inserted"
        if row[0] == h:
            return "unchanged"
        if is_frozen(conn, hid, ver):
            raise RegistryError(f"{hid}@v{ver} is frozen (it has runs) and its spec changed; register version {ver + 1}")
        cur.execute(
            "UPDATE lab_hypotheses SET family = %s, statement = %s, data_spec = %s, grid = %s, objective = %s,"
            " exposure = %s, spec = %s, spec_hash = %s, created_at = now() WHERE id = %s AND version = %s", (*cols, hid, ver))
        return "updated"


def record_run(conn, hid, version, params, *, engine, status, fold=None, window=None, build_commit=None,
               config_hash=None, digest=None, metrics=None, output_path=None):
    """Append one run (final status only; runs are never updated). Returns the run id."""
    if status not in STATUSES:
        raise RegistryError(f"status must be one of {STATUSES}, not {status!r}")
    ws, we = window if window else (None, None)
    with conn, conn.cursor() as cur:
        cur.execute(
            "INSERT INTO lab_runs (hypothesis_id, hypothesis_version, params_hash, params, fold, window_start,"
            " window_end, engine, build_commit, config_hash, digest, status, metrics, output_path)"
            " VALUES (%s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s, %s) RETURNING id",
            (hid, version, params_hash(params), canonical_json(params), fold, ws, we, engine, build_commit,
             config_hash, digest, status, canonical_json(metrics or {}), output_path))
        return cur.fetchone()[0]


def trial_count(conn, hid=None, version=None, family=None):
    """Trials of one hypothesis version, of a family, or global (no arguments)."""
    if hid is not None:
        if version is None:
            raise RegistryError("trial_count(hid=...) needs version")
        scope, key = "hypothesis", f"{hid}@v{version}"
    elif family is not None:
        scope, key = "family", family
    else:
        scope, key = "global", "*"
    with conn.cursor() as cur:
        cur.execute("SELECT trials FROM lab_trial_counts WHERE scope = %s AND key = %s", (scope, key))
        row = cur.fetchone()
        return int(row[0]) if row else 0


def save_result(conn, hid, version, *, verdict=None, metrics=None):
    """Store the latest evaluation of a hypothesis version, with the trial count read from the runs."""
    trials = trial_count(conn, hid, version)
    with conn, conn.cursor() as cur:
        cur.execute(
            "INSERT INTO lab_results (hypothesis_id, hypothesis_version, trials, verdict, metrics)"
            " VALUES (%s, %s, %s, %s, %s) ON CONFLICT (hypothesis_id, hypothesis_version) DO UPDATE SET"
            " evaluated_at = now(), trials = EXCLUDED.trials, verdict = EXCLUDED.verdict, metrics = EXCLUDED.metrics",
            (hid, version, trials, verdict, canonical_json(metrics or {})))
    return trials


def list_hypotheses(conn, family=None):
    sql = (
        "SELECT h.id, h.version, h.family, h.spec_hash, h.created_at,"
        " (SELECT count(*) FROM lab_runs r WHERE r.hypothesis_id = h.id AND r.hypothesis_version = h.version) AS runs,"
        " COALESCE(t.trials, 0) AS trials, h.statement"
        " FROM lab_hypotheses h LEFT JOIN lab_trial_counts t"
        "   ON t.scope = 'hypothesis' AND t.key = h.id || '@v' || h.version"
    )
    args = ()
    if family is not None:
        sql += " WHERE h.family = %s"
        args = (family,)
    sql += " ORDER BY h.family, h.id, h.version"
    with conn.cursor(cursor_factory=psycopg2.extras.RealDictCursor) as cur:
        cur.execute(sql, args)
        rows = [dict(r) for r in cur.fetchall()]
    for r in rows:
        r["frozen"] = r["runs"] > 0
    return rows


def spec_files(paths=None):
    if paths:
        out = []
        for p in map(Path, paths):
            out.extend(sorted(p.glob("*.yaml")) if p.is_dir() else [p])
        return out
    return sorted(HYPOTHESES_DIR.glob("*.yaml"))
