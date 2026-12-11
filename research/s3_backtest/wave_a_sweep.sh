#!/usr/bin/env bash
# S3-B03: wave A (E01 event-driven requote, E02 lead-move pull, E03 lead fair value) in the backtest,
# alone and together, under the optimistic (S2, what the live A/B ran on) and the honest (S4-H01) paper.
#   wave_a_sweep.sh build        build the backtest binary into the mm-t2 volume (same as e02_e03_sweep.sh build)
#   wave_a_sweep.sh run [P]      run the grid with P parallel containers (default 8)
# Results: out/wavea/<profile>_<cfg>/<pair>_<window>_w<warmup>/... ; table: python wave_a_agg.py
set -euo pipefail
cd "$(dirname "$0")"
if [ "${1:-}" = build ]; then exec bash ./e02_e03_sweep.sh build; fi
P="${2:-8}"
# label from to
windows=(
  "e01live 2026-11-27T07:40:00Z 2026-11-27T13:40:00Z"
  "d23a 2026-11-23T03:00:00Z 2026-11-23T09:00:00Z"
  "d23b 2026-11-23T13:30:00Z 2026-11-23T19:30:00Z"
  "d26b 2026-11-26T03:00:00Z 2026-11-26T09:00:00Z"
  "d26a 2026-11-26T10:00:00Z 2026-11-26T16:00:00Z"
  "d27  2026-11-27T08:00:00Z 2026-11-27T14:00:00Z"
  "d06  2026-12-06T08:00:00Z 2026-12-06T14:00:00Z"
  "d07a 2026-12-07T00:00:00Z 2026-12-07T06:00:00Z"
  "d07b 2026-12-07T08:00:00Z 2026-12-07T14:00:00Z"
)
warmups="${WARMUPS:-15 30 45}"
profiles="${PROFILES:-optimistic honest}"
# name|env (best values from E02_E03.md: pull 1 bps, half-life 30 s)
configs=(
  "base|"
  "e01|MM_EVENT_DRIVEN=true"
  "e02|MM_LEAD_PULL=true MM_PULL_MOVE_BPS=1"
  "e03|MM_LEAD_FAIR_VALUE=true MM_BASIS_HALFLIFE_S=30"
  "all|MM_EVENT_DRIVEN=true MM_LEAD_PULL=true MM_PULL_MOVE_BPS=1 MM_LEAD_FAIR_VALUE=true MM_BASIS_HALFLIFE_S=30"
)
only="${ONLY:-}"
jobs_file="$(mktemp)"
for prof in $profiles; do
  for c in "${configs[@]}"; do
    name="${c%%|*}"; env="MM_PAPER_PROFILE=$prof ${c#*|}"
    [ -n "$only" ] && [[ ",$only," != *",$name,"* ]] && continue
    for w in "${windows[@]}"; do
      read -r label from to <<<"$w"
      for pair in eth btc; do
        for wm in $warmups; do
          printf '%s|%s|%s|%s|%s|%s|%s\n' "${prof:0:3}_$name" "$env" "$pair" "$from" "$to" "$wm" "$label" >>"$jobs_file"
        done
      done
    done
  done
done
echo "jobs: $(wc -l <"$jobs_file")"
OUT_ROOT=research/s3_backtest/out/wavea xargs -P "$P" -d '\n' -n1 ./e02_e03_job.sh <"$jobs_file" | tail -n 5
rm -f "$jobs_file"
