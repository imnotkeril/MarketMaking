#!/usr/bin/env bash
# LAT-09: the host's `send` segment against a scratch TimescaleDB, live storage (pg, one commit per step)
# against the F3-30 write-ahead journal. Never touches the main database.
#   [LAT09_MODES='pg journal'] research/latency/lat09/run.sh [reps] [steps] [gap_ms]      -> research/latency/lat09/out/<mode>-gap<gap>-<rep>.log
# Needs: image f332-rust:1.96, volumes mm-cargo-reg + mm-lat09 (cargo target, or $LAT09_VOL). Starts/stops container mm-lat09-db.
set -euo pipefail
reps="${1:-3}"; steps="${2:-1000}"; gap="${3:-60}"
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
win_root="$(cd "$root" && (pwd -W 2>/dev/null || pwd))"
mkdir -p "$here/out"
docker start mm-lat09-db >/dev/null 2>&1 || docker run -d --name mm-lat09-db -e POSTGRES_PASSWORD=lat09 \
  -e POSTGRES_USER=lat09 -e POSTGRES_DB=lat09 timescale/timescaledb:latest-pg16 >/dev/null
until docker exec mm-lat09-db pg_isready -U lat09 -d lat09 >/dev/null 2>&1; do sleep 1; done
for rep in $(seq 1 "$reps"); do
  for mode in ${LAT09_MODES:-pg journal journal-fsync}; do
    log="$here/out/$mode-gap$gap-$rep.log"
    MSYS_NO_PATHCONV=1 docker run --rm --memory 6g --link mm-lat09-db:db -v "$win_root:/w" \
      -v mm-cargo-reg:/usr/local/cargo/registry -v "${LAT09_VOL:-mm-lat09}":/w/target -w /w \
      -e ST_TEST_DATABASE_URL=postgres://lat09:lat09@db/lat09 -e LAT09_MODE="$mode" -e LAT09_STEPS="$steps" -e LAT09_GAP_MS="$gap" \
      f332-rust:1.96 cargo test --offline --release -j 3 -p bot_core --test lat09_send -- --include-ignored --nocapture \
      >"$log.full" 2>&1 || echo "$mode rep $rep: FAILED, see $log.full"
    grep '^LAT09 ' "$log.full" >"$log" || true
    echo "$mode rep $rep: $(wc -l <"$log") report(s)"
  done
done
python "$here/summary.py" "$here"/out/*-gap"$gap"-*.log
