"""`python -m f4_18 <cmd>` (PYTHONPATH=research): see harness.py and README.md."""
import argparse
import json
import sys
from pathlib import Path

from f4_18 import harness as h
from lab.data import perps_rec


def main(argv=None):
    ap = argparse.ArgumentParser(prog="python -m f4_18", description=__doc__)
    ap.add_argument("cmd", choices=["verify", "freeze", "ready", "dry-run", "dev", "holdout", "run"])
    ap.add_argument("--root", help="recorder data folder (default: PERPS_DATA or D:/mm-record-perps/data)")
    ap.add_argument("--out", default=str(h.OUT), help="output folder (git-ignored)")
    ap.add_argument("--cache", help="per instrument-day cache folder (default research/lab/data/.cache/h01v2)")
    ap.add_argument("--jobs", type=int, default=4, help="processes for rebuilding the book")
    ap.add_argument("--until", help="dry run only: stop before this UTC day (default today)")
    a = ap.parse_args(argv)
    root = Path(a.root) if a.root else perps_rec.data_dir()
    cache = Path(a.cache) if a.cache else None
    try:
        if a.cmd in ("dry-run", "dev", "holdout", "run"):
            raise h.HarnessError(h.CLOSED)
        spec = h.load_spec()
        if a.cmd == "verify":
            bad = h.verify()
            print("frozen: OK" if not bad else "NOT FROZEN / CHANGED:\n  " + "\n  ".join(bad))
            return int(bool(bad))
        if a.cmd == "freeze":
            if h.FROZEN_PATH.exists():
                print("FROZEN.sha256 exists; a re-freeze is an amendment: delete it in a commit that says why", file=sys.stderr)
                return 2
            h.FROZEN_PATH.write_text("\n".join(h.freeze_lines()) + "\n", encoding="utf-8", newline="\n")
            print(f"wrote {h.FROZEN_PATH}")
            return 0
        if a.cmd == "ready":
            rd = h.readiness(spec, root)
            print(json.dumps(rd, indent=1))
            return int(not rd["ready"])
        if a.cmd == "dry-run":
            h.stage_dev(spec, root, a.out, cache, a.jobs, dry=True, until=h._d(a.until) if a.until else None)
        elif a.cmd == "dev":
            bad = h.verify()
            if bad:
                raise h.HarnessError("config is not frozen: " + "; ".join(bad))
            h.require_ready(h.readiness(spec, root))
            h.stage_dev(spec, root, a.out, cache, a.jobs)
        elif a.cmd == "holdout":
            if h.verify():
                raise h.HarnessError("config is not frozen")
            h.stage_holdout(spec, root, a.out, cache, a.jobs)
        else:
            h.run_all(spec, root, a.out, cache, a.jobs)
    except h.HarnessError as e:
        print(f"f4_18: {e}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
