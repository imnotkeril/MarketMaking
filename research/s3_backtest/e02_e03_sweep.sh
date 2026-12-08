#!/usr/bin/env bash
# S3-E02/E03 backtest sweep: configs x symbols x 6 h windows x warmups, 8 jobs in parallel.
#   e02_e03_sweep.sh build                 build the backtest binary into the mm-t2 volume
#   e02_e03_sweep.sh run [P]               run the whole grid (default P=8 parallel containers)
# Results: out/e02e03/<cfg>/<pair>_<window>_w<warmup>/{summary.txt,attribution.csv,...}
# Aggregate with: python e02_e03_agg.py
set -euo pipefail
cd "$(dirname "$0")"
job="$PWD/e02_e03_job.sh"
if [ "${1:-}" = build ]; then
  here="$(git rev-parse --show-toplevel)"
  MSYS_NO_PATHCONV=1 docker run --rm -v "$here:/src" -v mm-cargo-reg:/usr/local/cargo/registry \
    -v "${BT_TARGET_VOL:-mm-t2}:/src/target" -w /src -e SQLX_OFFLINE=true rust:1-bookworm \
    cargo build --release --quiet --bin backtest
  exit 0
fi
P="${2:-8}"
# label from to
windows=(
  "d26a 2026-11-26T10:00:00Z 2026-11-26T16:00:00Z"
  "d23a 2026-11-23T03:00:00Z 2026-11-23T09:00:00Z"
  "d23b 2026-11-23T13:30:00Z 2026-11-23T19:30:00Z"
  "d27  2026-11-27T08:00:00Z 2026-11-27T14:00:00Z"
  "d26b 2026-11-26T03:00:00Z 2026-11-26T09:00:00Z"
)
warmups="${WARMUPS:-15 30 45}"
# name|env
configs=(
  "base|"
  "e03_h5|MM_LEAD_FAIR_VALUE=true MM_BASIS_HALFLIFE_S=5"
  "e03_h30|MM_LEAD_FAIR_VALUE=true MM_BASIS_HALFLIFE_S=30"
  "e03_h120|MM_LEAD_FAIR_VALUE=true MM_BASIS_HALFLIFE_S=120"
  "e02_m1|MM_LEAD_PULL=true MM_PULL_MOVE_BPS=1"
  "e02_m2|MM_LEAD_PULL=true MM_PULL_MOVE_BPS=2"
  "e02_m4|MM_LEAD_PULL=true MM_PULL_MOVE_BPS=4"
  "${EXTRA_CONFIGS:-both_m2_h30|MM_LEAD_PULL=true MM_PULL_MOVE_BPS=2 MM_LEAD_FAIR_VALUE=true MM_BASIS_HALFLIFE_S=30}"
)
only="${ONLY:-}"
jobs_file="$(mktemp)"
for c in "${configs[@]}"; do
  name="${c%%|*}"; env="${c#*|}"
  [ -n "$only" ] && [[ ",$only," != *",$name,"* ]] && continue
  for w in "${windows[@]}"; do
    read -r label from to <<<"$w"
    for pair in eth btc; do
      for wm in $warmups; do
        printf '%s|%s|%s|%s|%s|%s|%s
' "$name" "$env" "$pair" "$from" "$to" "$wm" "$label" >>"$jobs_file"
      done
    done
  done
done
echo "jobs: $(wc -l <"$jobs_file")"
xargs -P "$P" -d '
' -n1 "$job" <"$jobs_file" | tail -n 5
rm -f "$jobs_file"
