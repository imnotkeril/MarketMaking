"""`python -m lab run <H> --from T --to T [--fold N] [--params JSON] [--dry-run]`: run a registered hypothesis, one
`lab_runs` row per parameter set (F4-04).

Dispatch by the spec's `kind` through `RUNNERS` ("module:function"). F4-05 adds `"plugin": "lab.engine.replay_runner:run"`.
A runner is called as `runner(spec, params, window=(start, end), fold=fold, conn=data_conn, **options)` and returns
`{engine, status, metrics, digest, config_hash, output_path}`; this module adds the build commit and writes the row. A runner
that raises is stored as a `failed` run (its error in `metrics.error`), so failures count as trials.

Event hypotheses need a Python implementation: module `lab.setups.<id lower>` with `HYPOTHESIS` (an
`lab.engine.event.EventHypothesis`), or `--module pkg.mod`.
"""
import argparse
import importlib
import itertools
import json
import subprocess
import sys
import traceback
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
    if write is not None:
        out["run_id"] = write(spec, params, out, window=window, fold=fold)
    return out


def db_writer(conn):
    def write(spec, params, out, *, window, fold):
        return registry.record_run(conn, spec["id"], spec["version"], params, engine=out["engine"], status=out["status"],
                                   fold=fold, window=window, build_commit=out["build_commit"],
                                   config_hash=out["config_hash"], digest=out["digest"], metrics=out["metrics"],
                                   output_path=out["output_path"])
    return write


def main(argv):
    ap = argparse.ArgumentParser(prog="python -m lab run")
    ap.add_argument("hypothesis", help="id (hypotheses/<id>.yaml) or a yaml path")
    ap.add_argument("--from", dest="start", required=True)
    ap.add_argument("--to", dest="end", required=True)
    ap.add_argument("--fold", type=int)
    ap.add_argument("--params", help="one parameter set as JSON (default: every set of the grid)")
    ap.add_argument("--module", help="EventHypothesis module (default lab.setups.<id>)")
    ap.add_argument("--out", help="directory for the trades CSV")
    ap.add_argument("--dry-run", action="store_true", help="run and print, write no lab_runs row")
    a = ap.parse_args(argv)
    p = Path(a.hypothesis)
    path = p if p.suffix in (".yaml", ".yml") else registry.HYPOTHESES_DIR / f"{a.hypothesis}.yaml"
    spec = registry.load_spec(path)
    sets = [json.loads(a.params)] if a.params else param_sets(spec)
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
        m = out["metrics"]
        print(f"{spec['id']} {json.dumps(params, sort_keys=True)} {out['status']} trades={m.get('trades')} "
              f"digest={(out['digest'] or '')[:12]} run={out.get('run_id')}")
        rc = rc or (out["status"] != "ok")
    return int(rc)
