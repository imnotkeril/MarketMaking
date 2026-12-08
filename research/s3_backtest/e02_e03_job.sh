#!/usr/bin/env bash
# One backtest run on the prebuilt binary (S3-E02/E03 sweep). The binary is built once by
# `e02_e03_sweep.sh build` into the mm-t2 volume; this does not touch cargo.
#   e02_e03_job.sh <cfg> "<ENV=.. ENV=..>" <eth|btc> <from> <to> <warmup-mins> <label>
set -euo pipefail
if [ "$#" -eq 1 ]; then IFS="|" read -r cfg benv pair from to warm label <<<"$1"; else cfg="$1"; benv="$2"; pair="$3"; from="$4"; to="$5"; warm="$6"; label="$7"; fi
case "$pair" in eth) symbol="ETH/USDT" ;; btc) symbol="BTC/USDT" ;; *) exit 2 ;; esac
here="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git -C "$here" rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-t2}"
out="${OUT_ROOT:-research/s3_backtest/out/e02e03}/$cfg/${pair}_${label}_w${warm}"
envs=()
for kv in $benv; do envs+=(-e "$kv"); done
MSYS_NO_PATHCONV=1 docker run --rm --network marketmaking_default \
  -v "$here:/src" -v "$vol:/src/target" -v "$repo/.env:/run/mm.env:ro" -w /src \
  -e SQLX_OFFLINE=true -e MM_SYMBOL="$symbol" "${envs[@]}" \
  rust:1-bookworm bash -c '
    set -a; . /run/mm.env; set +a
    unset RUST_LOG
    export MM_SYMBOL="'"$symbol"'"
    ./target/release/backtest --db-url "postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}" "$@" >/dev/null
  ' backtest --from "$from" --to "$to" --warmup-mins "$warm" --out "/src/$out" 2>&1 | tail -3
echo "done $cfg $pair $label w$warm"
