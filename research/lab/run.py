"""`python -m lab run <H> --from T --to T [--fold N] [--params JSON] [--dry-run]`: run a registered hypothesis, one
`lab_runs` row per parameter set (F4-04). `--dry-run` is a smoke test only (one set, <= 2 h, outcome not printed; F4-16).

Dispatch by the spec's `kind` through `RUNNERS` ("module:function"). F4-05 adds `"plugin": "lab.engine.replay_runner:run"`.
A runner is called as `runner(spec, params, window=(start, end), fold=fold, conn=data_conn, **options)` and returns
`{engine, status, metrics, digest, config_hash, output_path}`; this module adds the build commit and writes the row. A runner
that raises is stored as a `failed` run (its error in `metrics.error`), so failures count as trials.

Event hypotheses need a Python implementation: module `lab.setups.<id lower>` with `HYPOTHESIS` (an
`lab.engine.event.EventHypothesis`), or `--module pkg.mod`.
"""
import argparse
import hashlib
import importlib
import itertools
import json
import subprocess
import sys
import traceback
from datetime import datetime, timezone
from pathlib import Path

from lab import registry

RUNNERS = {
    "event": "lab.engine.event:run",
    "plugin": "lab.engine.replay_runner:run",
}


def resolve(kind):
    if kind not in RUNNERS:
        raise registry.RegistryError(f"no runner for kind {kind!r}; known: {', '.join(sorted(RUNNERS))}")
    mod, fn = RUNNERS[kind].split(":")
    return getattr(importlib.import_module(mod), fn)


def param_sets(spec):
    """Full product of the grid axes in file order, first axis slowest (hypotheses/README.md)."""
    axes = (spec.get("grid") or {}).get("axes") or {}
    names = list(axes)
    vals = [axes[n]["values"] if isinstance(axes[n], dict) else axes[n] for n in names]
    return [dict(zip(names, combo, strict=True)) for combo in itertools.product(*vals)]


def build_commit():
    try:
        out = subprocess.run(["git", "rev-parse", "HEAD"], capture_output=True, text=True, check=True,
                             cwd=Path(__file__).resolve().parent)
        dirty = subprocess.run(["git", "status", "--porcelain", "--", "research/lab"], capture_output=True, text=True,
                               cwd=Path(__file__).resolve().parents[2]).stdout.strip()
        return out.stdout.strip() + ("-dirty" if dirty else "")
    except (OSError, subprocess.CalledProcessError):
        return None


def code_blob(hypothesis):
    """Git blob hash of the setup module that implements `hypothesis` (R-07: the spec hash covers the YAML only, the code that
    decides the trades is pinned by this hash in the run's `config_hash` and metrics). None without an implementation."""
    if hypothesis is None:
        return None
    try:
        path = Path(sys.modules[type(hypothesis).__module__].__file__)
        return subprocess.run(["git", "hash-object", str(path)], capture_output=True, text=True, check=True).stdout.strip()
    except (OSError, KeyError, AttributeError, subprocess.CalledProcessError):
        return None


def hypothesis_impl(spec, module=None):
    if spec.get("kind") != "event":
        return None
    name = module or f"lab.setups.{spec['id'].lower()}"
    return importlib.import_module(name).HYPOTHESIS


def execute(spec, params, *, window, fold=None, conn=None, write=None, options=None):
    """Run one (params, fold) and record it. `write(spec, params, out)` stores the row (default: none). Returns the output."""
    runner = resolve(spec.get("kind", "event"))
    try:
        out = runner(spec, params, window=window, fold=fold, conn=conn, **(options or {}))
    except Exception as e:  # noqa: BLE001 - every failure is stored as a failed trial
        out = {"engine": spec.get("kind", "event"), "status": "failed", "digest": None, "config_hash": None,
               "output_path": None, "metrics": {"error": f"{type(e).__name__}: {e}",
                                                "traceback": traceback.format_exc(limit=5)}}
    out["build_commit"] = build_commit()
    blob = code_blob((options or {}).get("hypothesis"))
    if blob:
        out["metrics"] = {**(out.get("metrics") or {}), "code_blob": blob}
        out["config_hash"] = hashlib.sha256(f"{out.get('config_hash')}|code:{blob}".encode()).hexdigest()
    if write is not None:
        out["run_id"] = write(spec, params, out, window=window, fold=fold)
    return out


def db_writer(conn, aux=None):
    """Row writer. `aux` (default: `registry.scratch_dsn()`, i.e. `LAB_DSN` set) stores the run as aux: counted as a trial,
    never pooled by eval (F4-15 R-08: a scratch run of a registered id is not evidence)."""
    def write(spec, params, out, *, window, fold):
        status, metrics = out["status"], out["metrics"]
        if registry.scratch_dsn() if aux is None else aux:
            status, metrics = registry.as_aux(status, metrics)
        return registry.record_run(conn, spec["id"], spec["version"], params, engine=out["engine"], status=status,
                                   fold=fold, window=window, build_commit=out["build_commit"],
                                   config_hash=out["config_hash"], digest=out["digest"], metrics=metrics,
                                   output_path=out["output_path"])
    return write


DRY_RUN_MAX_H = 2


def _utc(s):
    t = datetime.fromisoformat(str(s).replace("Z", "+00:00"))
    return t if t.tzinfo else t.replace(tzinfo=timezone.utc)


def dry_run_sets(sets, start, end):
    """A dry run is a smoke test (F4-15 R-03): one parameter set on at most DRY_RUN_MAX_H hours. It writes no `lab_runs`
    row, so it must not be a way to try the grid and look at outcomes before registering: longer windows are refused."""
    hours = (_utc(end) - _utc(start)).total_seconds() / 3600
    if hours > DRY_RUN_MAX_H:
        raise registry.RegistryError(f"a dry run covers at most {DRY_RUN_MAX_H} h (asked {hours:g} h); register the"
                                     " hypothesis and run it for real: every run is logged")
    return sets[:1]


def report_line(spec, params, out, *, dry):
    """One line per run. A dry run shows status, digest and error only: no trades, P&L or other outcome (R-03)."""
    head = f"{spec['id']} {json.dumps(params, sort_keys=True)} {out['status']}"
    if dry:
        err = (out.get("metrics") or {}).get("error")
        return f"{head} digest={(out.get('digest') or '')[:12]} (dry run: no row, outcome hidden)" + (f" error={err}" if err else "")
    m = out["metrics"]
    return f"{head} trades={m.get('trades')} digest={(out['digest'] or '')[:12]} run={out.get('run_id')}"


def main(argv):
    ap = argparse.ArgumentParser(prog="python -m lab run")
    ap.add_argument("hypothesis", help="id (hypotheses/<id>.yaml) or a yaml path")
    ap.add_argument("--from", dest="start", required=True)
    ap.add_argument("--to", dest="end", required=True)
    ap.add_argument("--fold", type=int)
    ap.add_argument("--params", help="one parameter set as JSON (default: every set of the grid)")
    ap.add_argument("--module", help="EventHypothesis module (default lab.setups.<id>)")
    ap.add_argument("--out", help="directory for the trades CSV")
    ap.add_argument("--dry-run", action="store_true",
                    help=f"smoke test: first set only, <= {DRY_RUN_MAX_H} h, no lab_runs row, outcome not shown")
    a = ap.parse_args(argv)
    p = Path(a.hypothesis)
    path = p if p.suffix in (".yaml", ".yml") else registry.HYPOTHESES_DIR / f"{a.hypothesis}.yaml"
    spec = registry.load_spec(path)
    sets = [json.loads(a.params)] if a.params else param_sets(spec)
    if a.dry_run:
        try:
            sets = dry_run_sets(sets, a.start, a.end)
        except registry.RegistryError as e:
            print(f"{spec['id']}@v{spec['version']}: {e}", file=sys.stderr)
            return 2
    from lab.data.db import connect as data_connect  # noqa: PLC0415

    data_conn = data_connect()
    write = None
    if not a.dry_run:
        reg = registry.connect()
        with reg.cursor() as cur:
            cur.execute("SELECT spec_hash FROM lab_hypotheses WHERE id = %s AND version = %s", (spec["id"], spec["version"]))
            row = cur.fetchone()
        if row is None or row[0] != registry.spec_hash(spec):
            print(f"{spec['id']}@v{spec['version']}: not registered or spec changed; run `python -m lab new` first",
                  file=sys.stderr)
            return 2
        write = db_writer(reg)
    opts = {"hypothesis": hypothesis_impl(spec, a.module), "out_dir": a.out}
    rc = 0
    for params in sets:
        out = execute(spec, params, window=(a.start, a.end), fold=a.fold, conn=data_conn, write=write, options=opts)
        print(report_line(spec, params, out, dry=a.dry_run))
        rc = rc or (out["status"] != "ok")
    return int(rc)
