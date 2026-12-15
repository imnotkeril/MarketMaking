"""`python -m lab new [file.yaml | dir ...]`: register hypothesis specs (default: every `research/lab/hypotheses/*.yaml`).

Each file is one hypothesis version. Unchanged files are a no-op; a changed file of a version that already has runs is
refused (bump `version`). Exit code 1 if any file failed.
"""
import argparse
import sys

from lab import registry


def main(argv=None):
    ap = argparse.ArgumentParser(prog="python -m lab new", description=__doc__.splitlines()[0])
    ap.add_argument("paths", nargs="*", help="spec files or directories (default: research/lab/hypotheses)")
    ap.add_argument("--dsn", help="libpq DSN (default: LAB_DSN, else the stack database)")
    a = ap.parse_args(argv)
    files = registry.spec_files(a.paths)
    if not files:
        print("lab new: no spec files found", file=sys.stderr)
        return 1
    conn = registry.connect(a.dsn)
    bad = 0
    try:
        for f in files:
            try:
                spec = registry.load_spec(f)
                outcome = registry.register(conn, spec)
                print(f"{outcome:9} {spec['id']}@v{spec['version']}  {registry.spec_hash(spec)[:12]}  {f.name}")
            except (registry.RegistryError, OSError, ValueError) as e:
                bad += 1
                print(f"{'error':9} {f}: {e}", file=sys.stderr)
    finally:
        conn.close()
    return 1 if bad else 0
