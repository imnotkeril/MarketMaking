#!/usr/bin/env bash
# One backtest run on a prebuilt binary (grids: sweep.sh, e02_e03_sweep.sh, wave_a_sweep.sh, s4 sweep.sh).
# It does not touch cargo.
#   e02_e03_job.sh <cfg> "<ENV=.. ENV=..>" <eth|btc> <from> <to> <warmup-mins> <label>   (or one "a|b|.." argument)
# Env: BT_BIN        binary name in target/release (default backtest; a copy lets others rebuild meanwhile)
#      BT_SCHEMA     schema with the recorded data: golden (default, frozen windows) or public (main tables)
#      LOSS_HALT     on | off (default off: a research run must cover its whole window, S3R-01)
#      KEEP_MARKOUTS 1 keeps markouts.csv (large; attribution.csv already holds the 5 s figures)
set -euo pipefail
if [ "$#" -eq 1 ]; then IFS="|" read -r cfg benv pair from to warm label <<<"$1"; else cfg="$1"; benv="$2"; pair="$3"; from="$4"; to="$5"; warm="$6"; label="$7"; fi
case "$pair" in eth) symbol="ETH/USDT" ;; btc) symbol="BTC/USDT" ;; *) exit 2 ;; esac
here="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git -C "$here" rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-t2}"
out="${OUT_ROOT:-research/s3_backtest/out/e02e03}/$cfg/${pair}_${label}_w${warm}"
# run.csv is written last but one: a finished run is not repeated after an interruption.
if [ -s "$here/$out/summary.txt" ] && [ -z "${FORCE:-}" ]; then echo "have $cfg $pair $label w$warm"; exit 0; fi
envs=()
for kv in $benv; do envs+=(-e "$kv"); done
MSYS_NO_PATHCONV=1 docker run --rm --network marketmaking_default \
  -v "$here:/src" -v "$vol:/src/target" -v "$repo/.env:/run/mm.env:ro" -w /src \
  -e SYM="$symbol" -e BIN="${BT_BIN:-backtest}" -e KEEP="${KEEP_MARKOUTS:-}" -e OUT="$out" \
  -e PGOPTIONS="-csearch_path=${BT_SCHEMA:-golden}" "${envs[@]}" \
  rust:1-bookworm bash -c '
    set -e
    given="$(env | grep "^MM_" || true)"
    set -a; . /run/mm.env; set +a
    # The variant wins over the .env of the live stack.
    while IFS= read -r kv; do [ -n "$kv" ] && export "$kv"; done <<<"$given"
    unset RUST_LOG
    export MM_SYMBOL="$SYM"
    "./target/release/$BIN" --db-url "postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}" "$@" >/dev/null
    [ -n "$KEEP" ] || rm -f "/src/$OUT/markouts.csv"
  ' backtest --from "$from" --to "$to" --warmup-mins "$warm" --loss-halt "${LOSS_HALT:-off}" --out "/src/$out" 2>&1 | tail -3
echo "done $cfg $pair $label w$warm"
