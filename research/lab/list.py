"""`python -m lab list [--family F] [--json]`: registered hypotheses with runs, trials and frozen state, plus counts."""
import argparse
import json

from lab import registry


def main(argv=None):
    ap = argparse.ArgumentParser(prog="python -m lab list", description=__doc__.splitlines()[0])
    ap.add_argument("--family")
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--dsn", help="libpq DSN (default: LAB_DSN, else the stack database)")
    a = ap.parse_args(argv)
    conn = registry.connect(a.dsn)
    try:
        rows = registry.list_hypotheses(conn, a.family)
        fam = sorted({r["family"] for r in rows})
        counts = {"global": registry.trial_count(conn), "family": {f: registry.trial_count(conn, family=f) for f in fam}}
    finally:
        conn.close()
    if a.json:
        print(json.dumps({"hypotheses": rows, "trials": counts}, default=str, indent=2))
        return 0
    print(f"{'id':<14}{'ver':>4}  {'family':<16}{'runs':>6}{'trials':>8}  frozen  hash          statement")
    for r in rows:
        st = r["statement"].strip().splitlines()[0] if r["statement"].strip() else ""
        print(f"{r['id']:<14}{r['version']:>4}  {r['family']:<16}{r['runs']:>6}{r['trials']:>8}  "
              f"{'yes' if r['frozen'] else 'no':<6}  {r['spec_hash'][:12]}  {st[:60]}")
    print(f"trials: global {counts['global']}" + "".join(f", {f} {n}" for f, n in counts["family"].items()))
    return 0
