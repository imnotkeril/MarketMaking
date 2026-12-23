"""`python -m lab run <H> --from T --to T [--fold N] [--params JSON] [--jobs N] [--dry-run]`: run a registered hypothesis, one
`lab_runs` row per parameter set (F4-04). `--dry-run` is a smoke test only (one set, <= 2 h, outcome not printed; F4-16).

Dispatch by the spec's `kind` through `RUNNERS` ("module:function"). F4-05 adds `"plugin": "lab.engine.replay_runner:run"`.
A runner is called as `runner(spec, params, window=(start, end), fold=fold, conn=data_conn, **options)` and returns
`{engine, status, metrics, digest, config_hash, output_path}`; this module adds the build commit and writes the row. A runner
that raises is stored as a `failed` run (its error in `metrics.error`), so failures count as trials.

Event and bars hypotheses need a Python implementation: module `lab.setups.<id lower>` with `HYPOTHESIS` (an
`lab.engine.event.EventHypothesis` or `lab.engine.bars.BarsHypothesis`), or `--module pkg.mod`.

Kind `bars`: --from / --to is cut into whole test blocks of `walk_forward.test_days`, one run per (block, set), fold = block
number on the grid that starts at `data_spec.from`.

`--jobs N` (1 to 4) replays the instruments and pieces of one kind `plugin` run in parallel; same digest as with 1. The other
kinds run one at a time and refuse more.

Kind `scan` has no runner here: `python -m lab scan` computes all candidates at once and stores them with `record_scan`, one
run per candidate, so each one counts as a trial. `lab.eval` never gives a scan the verdict `evidence`.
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
    "bars": "lab.engine.bars:run",
}
SCAN = "scan"
MAX_JOBS = 4  # one replay is one container; the owner's PC takes no more
SCAN_METRICS = ("p", "q", "beta", "half_life_bars", "hurst", "net_edge_bps", "n_bars")


def resolve(kind):
    if kind not in RUNNERS:
        raise registry.RegistryError(f"no runner for kind {kind!r}; known: {', '.join(sorted(RUNNERS))}")
    mod, fn = RUNNERS[kind].split(":")
    return getattr(importlib.import_module(mod), fn)


def param_sets(spec):
    """Full product of the grid axes in file order, first axis slowest (hypotheses/README.md). An axis `{pairs_of: [A, B, C]}`
    (scans) stands for every unordered pair: "A/B", "A/C", "B/C"."""
    axes = (spec.get("grid") or {}).get("axes") or {}
    names = list(axes)

    def values(a):
        if isinstance(a, dict) and "pairs_of" in a:
            return ["/".join(p) for p in itertools.combinations(a["pairs_of"], 2)]
        return a["values"] if isinstance(a, dict) else a

    vals = [values(axes[n]) for n in names]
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
    if spec.get("kind") not in ("event", "bars"):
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


def record_scan(spec, rows, *, window, config_hash=None, digest=None, write=None):
    """Store a scan: `rows` = [(params, metrics)], one per candidate, each written as one run (one trial). Returns the outputs.

    The rows must be exactly the declared grid, once each: a candidate left out would be a hidden trial. One that could not be
    computed carries `{"error": "..."}` and is stored as `failed`; it still counts. The others carry `SCAN_METRICS`."""
    if spec.get("kind") != SCAN:
        raise registry.RegistryError(f"{spec['id']}: record_scan stores kind `scan` only, not {spec.get('kind')!r}")
    rows = list(rows)
    want = {registry.params_hash(p) for p in param_sets(spec)}
    got = [registry.params_hash(p) for p, _ in rows]
    declared = (spec.get("grid") or {}).get("sets")
    if declared != len(want):
        raise registry.RegistryError(f"{spec['id']}: grid.sets = {declared}, but the axes give {len(want)} candidates")
    if len(got) != len(set(got)) or set(got) != want:
        raise registry.RegistryError(f"{spec['id']}: {len(want)} candidates are declared, the scan returned {len(got)} rows:"
                                     f" {len(want - set(got))} missing, {len(set(got) - want)} unknown,"
                                     f" {len(got) - len(set(got))} repeated")
    for p, m in rows:
        lacking = [k for k in SCAN_METRICS if k not in m]
        if "error" not in m and lacking:
            raise registry.RegistryError(f"{spec['id']} {p}: scan metrics missing: {', '.join(lacking)}")
    commit, outs = build_commit(), []
    for p, m in rows:
        out = {"engine": SCAN, "status": "failed" if "error" in m else "ok", "metrics": dict(m), "digest": digest,
               "config_hash": config_hash, "output_path": None, "build_commit": commit}
        if write is not None:
            out["run_id"] = write(spec, p, out, window=window, fold=None)
        outs.append(out)
    return outs


DRY_RUN_MAX_H = 2
DRY_RUN_MAX_BARS = 48


def _utc(s):
    t = datetime.fromisoformat(str(s).replace("Z", "+00:00"))
    return t if t.tzinfo else t.replace(tzinfo=timezone.utc)


def dry_run_sets(sets, start, end, spec=None):
    """A dry run is a smoke test (F4-15 R-03): one parameter set on at most DRY_RUN_MAX_H hours (kind `bars`: at most
    DRY_RUN_MAX_BARS bars, two hours would hold two of them). It writes no `lab_runs` row, so it must not be a way to try the
    grid and look at outcomes before registering: longer windows are refused."""
    hours = (_utc(end) - _utc(start)).total_seconds() / 3600
    if spec is not None and spec.get("kind") == "bars":
        from lab.engine import bars  # noqa: PLC0415

        n = hours * 3600 / bars.plan(spec).step.total_seconds()
        if n > DRY_RUN_MAX_BARS:
            raise registry.RegistryError(f"a dry run covers at most {DRY_RUN_MAX_BARS} bars (asked {n:g}); register the"
                                         " hypothesis and run it for real: every run is logged")
        return sets[:1]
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


def run_windows(spec, start, end, fold=None, *, dry=False):
    """[(fold, (start, end))] of one `lab run` call: the window as given, or its whole test blocks for kind `bars`."""
    if spec.get("kind") != "bars" or dry:
        return [(fold, (start, end))]
    from lab.engine import bars  # noqa: PLC0415

    out = bars.blocks(spec, start, end)
    if fold is not None and [k for k, _ in out] != [fold]:
        raise registry.RegistryError(f"--fold {fold}: the window holds block(s) {', '.join(str(k) for k, _ in out)}")
    return out


def main(argv):
    ap = argparse.ArgumentParser(prog="python -m lab run")
    ap.add_argument("hypothesis", help="id (hypotheses/<id>.yaml) or a yaml path")
    ap.add_argument("--from", dest="start", required=True)
    ap.add_argument("--to", dest="end", required=True)
    ap.add_argument("--fold", type=int)
    ap.add_argument("--params", help="one parameter set as JSON (default: every set of the grid)")
    ap.add_argument("--module", help="EventHypothesis module (default lab.setups.<id>)")
    ap.add_argument("--out", help="directory for the trades CSV")
    ap.add_argument("--jobs", type=int, default=1, help=f"parallel replays, 1 to {MAX_JOBS} (kind plugin only; default 1)")
    ap.add_argument("--dry-run", action="store_true",
                    help=f"smoke test: first set only, <= {DRY_RUN_MAX_H} h (kind bars: <= {DRY_RUN_MAX_BARS} bars),"
                         " no lab_runs row, outcome not shown")
    a = ap.parse_args(argv)
    p = Path(a.hypothesis)
    path = p if p.suffix in (".yaml", ".yml") else registry.HYPOTHESES_DIR / f"{a.hypothesis}.yaml"
    spec = registry.load_spec(path)
    if spec.get("kind") == SCAN:
        print(f"{spec['id']}@v{spec['version']}: a scan is run by `python -m lab scan`, not `lab run`", file=sys.stderr)
        return 2
    refused = None
    if not 1 <= a.jobs <= MAX_JOBS:
        refused = f"--jobs {a.jobs}: 1 to {MAX_JOBS}"
    elif a.jobs > 1 and spec.get("kind") != "plugin":
        refused = f"--jobs {a.jobs}: kind {spec.get('kind', 'event')} runs one at a time, only kind plugin has parallel runs"
    if refused:
        print(f"{spec['id']}@v{spec['version']}: {refused}", file=sys.stderr)
        return 2
    is_bars = spec.get("kind") == "bars"
    sets = [json.loads(a.params)] if a.params else param_sets(spec)
    try:
        if a.dry_run:
            sets = dry_run_sets(sets, a.start, a.end, spec)
        windows = run_windows(spec, a.start, a.end, a.fold, dry=a.dry_run)
    except (registry.RegistryError, ValueError) as e:
        print(f"{spec['id']}@v{spec['version']}: {e}", file=sys.stderr)
        return 2
    from lab.data.db import connect as data_connect  # noqa: PLC0415

    data_conn = None if is_bars else data_connect()  # bars: only after the registry check, right before the first run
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
    if spec.get("kind") == "plugin":
        opts["jobs"] = a.jobs
    if is_bars:
        from lab.engine import bars  # noqa: PLC0415

        data_conn = data_connect()
        opts["loader"] = bars.Cached(*bars.data_span(bars.plan(spec), windows[0][1][0], windows[-1][1][1]))
        if not a.dry_run and bars._utc(a.end) > windows[-1][1][1]:
            print(f"{spec['id']}: the rest after {windows[-1][1][1].isoformat()} is shorter than one test block, not run")
    rc = 0
    for (fold, window), params in itertools.product(windows, sets):
        out = execute(spec, params, window=window, fold=fold, conn=data_conn, write=write, options=opts)
        print(report_line(spec, params, out, dry=a.dry_run))
        rc = rc or (out["status"] != "ok")
    return int(rc)
