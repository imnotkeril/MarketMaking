#!/usr/bin/env bash
# BIG-04: each part of mm_pro against mm on the same windows, with `replay` over recorded data (paper only).
#   ab.sh build                      build `replay` of this checkout as target/release/replay_big04 (volume mm-big04), commit noted
#   ab.sh run CONFIGS [P]            every config x window x pair x warmup that is missing, P parallel runs (default 3)
#   ab.sh one NAME PAIR LABEL WARM   one run again
# CONFIGS: lines `name|strategy|params` (params = YAML map entries, may be empty); WINDOWS (default the 8 golden windows of
# research/s3_backtest/windows.txt, schema golden) and SCHEMA=public for the hold-out / hedge windows. WARMUPS default "15 45".
# Each run passes `--from from --warmup-mins warmup`: replay itself reads data from from - warmup and mutes orders until
# `from`, so every run trades exactly [from, to) and the replicates differ only in the history the signals and the regime
# saw. (Runs before 2026-12-23 moved --from back too and traded one warm-up early, see REPORT.md.) Same instance for every config:
# config/strategies/mm-<pair>.yaml, loss limits out of reach (as closed_loop.sh), open-order caps raised for the ladder.
# Outputs: research/big_account/mm_pro/out/<config>/<pair>_<label>_w<warm>/ (git-ignored); agg.py reads summary.json and markouts.csv.
# Reads the database only (read-only connection); `replay` asks the venues' public REST endpoints for ticks and lots, no keys.
set -euo pipefail
cd "$(dirname "$0")"
root="$(git rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-big04}"
bin="replay_${TAG:-big04}"
image=f332-rust:1.96
windows="${WINDOWS:-../../s3_backtest/windows.txt}"
schema="${SCHEMA:-golden}"
warmups="${WARMUPS:-15 45}"
rel=research/big_account/mm_pro/out

in_rust() { # <docker args...> -- <command...>
  local args=()
  while [ "$1" != -- ]; do args+=("$1"); shift; done
  shift
  MSYS_NO_PATHCONV=1 docker run --rm -v "$root:/src" -v "$vol:/src/target" -w /src "${args[@]}" "$image" "$@"
}

build() {
  git -C "$root" diff --quiet HEAD -- crates Cargo.toml Cargo.lock || { echo "crates/ has uncommitted changes" >&2; exit 1; }
  in_rust --memory 6g --cpus 3 -v mm-cargo-reg:/usr/local/cargo/registry -e SQLX_OFFLINE=true -e CARGO_INCREMENTAL=0 \
    -e COMMIT="$(git rev-parse HEAD)" -e BIN="$bin" -- bash -c '
      set -e
      cargo --offline build --release --quiet -j 3 -p bot_core --bin replay
      cp target/release/replay "target/release/$BIN"
      echo "$COMMIT" >"target/release/$BIN.commit"
      echo "built $BIN at $COMMIT"'
}

instance() { # <config name> <strategy> <params> <pair>: the instance file of a config, written once
  local f="$root/$rel/$1/mm-$4.yaml"
  [ -s "$f" ] && return 0
  mkdir -p "$(dirname "$f")"
  sed -E -e 's/^( *(daily_loss_pct|max_drawdown_pct)): .*/\1: "0.99"/' -e "s/^strategy: .*/strategy: $2/" \
    -e 's/^( *max_open_orders): .*/\1: 40/' -e 's/^( *max_venue_orders): .*/\1: 20/' -e "s/^id: .*/id: $1-$4/" \
    "$root/config/strategies/mm-$4.yaml" >"$f.tmp"
  [ "$(grep -c '"0.99"' "$f.tmp")" = 2 ] || { echo "mm-$4.yaml: loss limits not found" >&2; exit 1; }
  local params="$3" pick='\1'
  [ "$4" = btc ] && pick='\2'
  params="$(sed -E "s#\\{([^/}]*)/([^}]*)\\}#$pick#g" <<<"$params")"
  if [ -n "$params" ]; then echo "params: { $params }" >>"$f.tmp"; fi
  mv "$f.tmp" "$f"
}

one() { # "<name> <strategy> <pair> <label> <from> <to> <warm>" (params in $PARAMS_<name>)
  local name strategy pair label from to warm dir  # replay subtracts the warm-up itself: --from is the first traded instant
  read -r name strategy pair label from to warm <<<"$1"
  dir="$rel/$name/${pair}_${label}_w$warm"
  rm -rf "${root:?}/$dir"
  mkdir -p "$root/$dir"
  in_rust --cpus 1 --memory "${RUN_MEM:-3g}" --network marketmaking_default -v "$repo/.env:/run/mm.env:ro" -e BIN="$bin" -- bash -c '
    set -a; . /run/mm.env; set +a
    unset RUST_LOG
    db="postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}"
    set -e
    "./target/release/$BIN" --db-url "$db" --instance "$1" --source md --md-schema "$2" --from "$3" --to "$4" \
      --warmup-mins "$5" --out "$6" >/dev/null
    grep -h "mm_pro counters" "$6/decisions.log" | tail -1 >"$6/counters.txt" || true
    rm -f "$6/decisions.log"
  ' x "$rel/$name/mm-$pair.yaml" "$schema" "$from" "$to" "$warm" "$dir" 2>"$root/$dir/stderr.txt" \
    && touch "$root/$dir/done" || echo "FAILED $dir: $(tail -1 "$root/$dir/stderr.txt")" >&2
}

jobs_of() { # <configs file>
  local name strategy params label from to warm pair
  tr -d '\r' <"$1" | grep -v '^#' | grep -v '^$' | while IFS='|' read -r name strategy params; do
    tr -d '\r' <"$windows" | grep -v '^#' | while read -r label from to; do
      for warm in $warmups; do
        for pair in eth btc; do
          [ -f "$root/$rel/$name/${pair}_${label}_w$warm/done" ] || echo "$name $strategy $pair $label $from $to $warm"
        done
      done
    done
  done | grep -E "${ONLY:-.}" || true
}

run() { # <configs file> [P]
  local name strategy params pair
  tr -d '\r' <"$1" | grep -v '^#' | grep -v '^$' | while IFS='|' read -r name strategy params; do
    for pair in eth btc; do instance "$name" "$strategy" "$params" "$pair"; done
  done
  export -f one in_rust
  export root repo vol bin image schema rel
  jobs_of "$1" | xargs -r -P "${2:-3}" -d '\n' -n1 bash -c 'one "$1"' _
  echo "missing after the run: $(jobs_of "$1" | wc -l)"
}

case "${1:-}" in
  build) build ;;
  run) run "$2" "${3:-3}" ;;
  one) export root repo vol bin image schema rel; tr -d '\r' <"$windows" | grep "^$4 " | { read -r label from to; one "$2 x $3 $label $from $to $5"; } ;;
  *) sed -n '2,12p' "$0"; exit 1 ;;
esac
