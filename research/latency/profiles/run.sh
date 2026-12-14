#!/usr/bin/env bash
# One backtest run with a named latency profile, on a prebuilt binary (LAT-04). Never builds.
#   PROFILE=<eu|japan> run.sh <cfg> "<ENV=.. ENV=..>" <eth|btc> <from> <to> <warmup-mins> <label>   (or one "a|b|.." argument)
# Same arguments and output layout as research/s3_backtest/e02_e03_job.sh, so the same job lists work.
#   eu      config/config.yaml as committed
#   <name>  config/config.yaml with the paper.latency values of <name>.yaml, written to out/config_<name>.yaml
# Env: BT_BIN        binary in target/release (default backtest_parity, the binary of the recorded hashes)
#      BT_TARGET_VOL volume with the binary (default mm-t2)
#      BT_SCHEMA     golden (default, frozen windows) or public (main tables)
#      LOSS_HALT     on | off (default off)      KEEP_MARKOUTS  1 keeps markouts.csv
#      OUT_ROOT      default research/latency/profiles/out/<profile>      FORCE  1 repeats a finished run
set -euo pipefail
if [ "$#" -eq 1 ]; then IFS="|" read -r cfg benv pair from to warm label <<<"$1"; else cfg="$1"; benv="$2"; pair="$3"; from="$4"; to="$5"; warm="$6"; label="$7"; fi
case "$pair" in eth) symbol="ETH/USDT" ;; btc) symbol="BTC/USDT" ;; *) exit 2 ;; esac
# This model sets its own latencies and would silently undo the profile.
case "$benv" in *MM_PAPER_PROFILE=optimistic*) echo "MM_PAPER_PROFILE=optimistic ignores the latency profile" >&2; exit 2 ;; esac
here="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git -C "$here" rev-parse --path-format=absolute --git-common-dir)")}"
profile="${PROFILE:?set PROFILE=eu or the name of a file in research/latency/profiles}"
dir=research/latency/profiles

config=config/config.yaml
if [ "$profile" != eu ]; then
  config="$dir/out/config_$profile.yaml"
  mkdir -p "$here/$dir/out"
  text="$(tr -d '\r' <"$here/config/config.yaml")"
  keys=0
  while read -r key value; do
    [ "$(grep -cE "^ +$key: [0-9]+$" <<<"$text")" = 1 ] || { echo "$profile: $key is not exactly once in config.yaml" >&2; exit 1; }
    text="$(sed -E "s/^( +$key:) [0-9]+$/\1 $value/" <<<"$text")"
    keys=$((keys + 1))
  done < <(tr -d '\r' <"$here/$dir/$profile.yaml" | sed -nE 's/^ +([a-z_]+_ms): ([0-9]+)( .*)?$/\1 \2/p')
  [ "$keys" = 9 ] || { echo "$profile.yaml: $keys latency values, expected 9" >&2; exit 1; }
  # Parallel runs write the same text; the rename keeps a reader from seeing half a file.
  printf '%s\n' "$text" >"$here/$config.$$" && mv "$here/$config.$$" "$here/$config"
fi

out="${OUT_ROOT:-$dir/out/$profile}/$cfg/${pair}_${label}_w${warm}"
if [ -s "$here/$out/summary.txt" ] && [ -z "${FORCE:-}" ]; then echo "have $profile $cfg $pair $label w$warm"; exit 0; fi
envs=()
for kv in $benv; do envs+=(-e "$kv"); done
MSYS_NO_PATHCONV=1 docker run --rm --network marketmaking_default \
  -v "$here:/src" -v "${BT_TARGET_VOL:-mm-t2}:/src/target:ro" -v "$repo/.env:/run/mm.env:ro" -w /src \
  -e SYM="$symbol" -e BIN="${BT_BIN:-backtest_parity}" -e KEEP="${KEEP_MARKOUTS:-}" -e OUT="$out" \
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
  ' backtest --config "$config" --from "$from" --to "$to" --warmup-mins "$warm" --loss-halt "${LOSS_HALT:-off}" --out "$out"
echo "done $profile $cfg $pair $label w$warm"
