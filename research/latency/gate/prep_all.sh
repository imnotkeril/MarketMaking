#!/usr/bin/env bash
# LAT-05: prep every block of blocks.txt for both pairs, P at a time (default 3). Outputs work/ (git-ignored).
set -euo pipefail
cd "$(dirname "$0")"
repo="${MM_REPO:-$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")}"
data="${LAT02_DATA:-$repo/research/latency/record/data}"
mkdir -p work
tr -d '\r' <blocks.txt | grep -v '^#' | while read -r label from to; do
  for sym in btcusdt ethusdt; do
    [ -f "work/${sym}_$label.meta.json" ] || echo "$sym $label $from $to"
  done
done | xargs -P "${1:-3}" -L 1 bash -c 'python prep.py "$0" "$1" "$3" "$4" "work/$1_$2" 2>"work/$1_$2.prep.log" && echo "ok $1 $2" || echo "FAILED $1 $2"' "$data"
