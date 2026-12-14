#!/usr/bin/env bash
# Generic backtest grid (S3-T01 / S3-B04): configs file x profiles x windows x pairs x warmups.
#   sweep.sh <name> <configs-file> [P]
# configs-file: one "name|ENV=.. ENV=.." per line (# comments ok). Each config runs under every profile in
# PROFILES (default "honest"; MM_PAPER_PROFILE). Windows: WINDOWS_FILE (default windows.txt, "label from to").
# Results: out/<name>/<prof3>_<cfg>/<pair>_<window>_w<warmup>/... (prebuilt binary, see e02_e03_sweep.sh build).
set -euo pipefail
cd "$(dirname "$0")"
name="$1"; cfile="$2"; P="${3:-8}"
warmups="${WARMUPS:-15 30 45}"
profiles="${PROFILES:-honest}"
pairs="${PAIRS:-eth btc}"
wfile="${WINDOWS_FILE:-windows.txt}"
jobs_file="$(mktemp)"
while IFS= read -r c; do
  [[ -z "$c" || "$c" == \#* ]] && continue
  cname="${c%%|*}"; cenv="${c#*|}"
  for prof in $profiles; do
    while read -r label from to; do
      [[ -z "$label" || "$label" == \#* ]] && continue
      for pair in $pairs; do
        for wm in $warmups; do
          printf '%s|%s|%s|%s|%s|%s|%s\n' "${prof:0:3}_$cname" "MM_PAPER_PROFILE=$prof $cenv" "$pair" "$from" "$to" "$wm" "$label" >>"$jobs_file"
        done
      done
    done <"$wfile"
  done
done <"$cfile"
echo "jobs: $(wc -l <"$jobs_file")"
OUT_ROOT="research/s3_backtest/out/$name" xargs -P "$P" -d '\n' -n1 ./e02_e03_job.sh <"$jobs_file" | tail -n 3
rm -f "$jobs_file"
