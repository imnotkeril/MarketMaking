#!/usr/bin/env bash
# F4-12: every parameter set of one plugin hypothesis, one `lab run` per UTC day fold (F4-06 note: eval uses day-sized runs only).
#   run_days.sh H05            # days 2026-12-07 .. 2026-12-15 that have recorded book (0 h days are skipped)
# Env (set by the caller): PYTHONPATH=research, LAB_DSN=<run writes: scratch DB now, the live DB for the orchestrator>,
#   LAB_REPLAY_VOLUME=mm-f412. Market data (pf_*) is read from the DB of the repo .env (live, read-only) via LAB_DATA_DSN / .env.
set -euo pipefail
H=${1:?hypothesis id}
PY=${PY:-E:/Main/Dev/venvs/mm-lab/Scripts/python.exe}
# day number (fold) -> date; days with no pf_book at all (12-09, 12-10) are left out: they would store only aborted runs
for d in "1 2026-12-07 2026-12-08" "2 2026-12-08 2026-12-09" "5 2026-12-11 2026-12-12" "6 2026-12-12 2026-12-13" \
         "7 2026-12-13 2026-12-14" "8 2026-12-14 2026-12-15" "9 2026-12-15 2026-12-16"; do
  set -- $d
  fold=$1; from=$2T00:00:00Z; to=$3T00:00:00Z
  # day 1 starts at the first recorded minute, as F3-21 (segment A starts 01:49)
  [ "$fold" = 1 ] && from=2026-12-07T01:49:00Z
  echo "== $H fold $fold $from -> $to"
  "$PY" -m lab run "$H" --from "$from" --to "$to" --fold "$fold" || echo "!! $H fold $fold rc=$?"
done
