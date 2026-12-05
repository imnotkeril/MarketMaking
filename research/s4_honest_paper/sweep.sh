#!/usr/bin/env bash
# S4-H01 honest-paper backtest grid: paper configs x symbols x the five 6 h windows of
# research/s3_backtest/E02_E03.md x warmups, P jobs in parallel on the prebuilt binary.
#   sweep.sh build        build the backtest binary into the target volume (default mm-t)
#   sweep.sh run [P]      run the grid (default P=8)
# Env: ONLY=cfg1,cfg2 (subset), WARMUPS="15 30 45", BT_TARGET_VOL.
# Results: out/<cfg>/<pair>_<window>_w<warmup>/; aggregate: python agg.py
set -euo pipefail
cd "$(dirname "$0")"
export BT_TARGET_VOL="${BT_TARGET_VOL:-mm-t}"
if [ "${1:-}" = build ]; then
  here="$(git rev-parse --show-toplevel)"
  MSYS_NO_PATHCONV=1 docker run --rm -v "$here:/src" -v mm-cargo-reg:/usr/local/cargo/registry \
    -v "$BT_TARGET_VOL:/src/target" -w /src -e SQLX_OFFLINE=true rust:1-bookworm \
    cargo build --release --quiet --bin backtest
  exit 0
fi
P="${2:-8}"
windows=(
  "d26a 2026-11-26T10:00:00Z 2026-11-26T16:00:00Z"
  "d23a 2026-11-23T03:00:00Z 2026-11-23T09:00:00Z"
  "d23b 2026-11-23T13:30:00Z 2026-11-23T19:30:00Z"
  "d27  2026-11-27T08:00:00Z 2026-11-27T14:00:00Z"
  "d26b 2026-11-26T03:00:00Z 2026-11-26T09:00:00Z"
)
warmups="${WARMUPS:-15 30 45}"
opt="MM_PAPER_PROFILE=optimistic"
fees="MM_PAPER_MAKER_FEES_BPS=binance=7.5,coinbase=25,kraken=40"
# name|env (empty env = config/config.yaml = honest)
configs=(
  "optimistic|$opt"
  "opt_fees|$opt $fees"
  "opt_queue|$opt MM_PAPER_FILL_MODEL=queue"
  "opt_latency|$opt MM_PAPER_ORDER_LATENCY_MS=70 MM_PAPER_MD_LATENCY_MS=70"
  "honest|"
  "honest_nofee|MM_PAPER_MAKER_FEES_BPS=binance=0,coinbase=0,kraken=0"
  "honest_lat20|MM_PAPER_ORDER_LATENCY_MS=10 MM_PAPER_MD_LATENCY_MS=10"
  "honest_lat300|MM_PAPER_ORDER_LATENCY_MS=150 MM_PAPER_MD_LATENCY_MS=150"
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
        echo "$name|$env|$pair|$from|$to|$wm|$label" >>"$jobs_file"
      done
    done
  done
done
echo "jobs: $(wc -l <"$jobs_file")"
OUT_ROOT=research/s4_honest_paper/out xargs -P "$P" -d '\n' -n1 ../s3_backtest/e02_e03_job.sh <"$jobs_file" | tail -n 3
rm -f "$jobs_file"
