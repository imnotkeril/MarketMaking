#!/usr/bin/env bash
# F3-21: the plugins grid, cvd_div and pairs over the recorded pf_* days, with the committed parameters.
#   run.sh [P]     every instance x segment twice (run1, run2), P runs at a time (default 2, one CPU each)
#   run.sh build   build `replay` from this checkout under its own name
# Then: python research/f3_plugins/check.py
#
# segments.txt holds the windows without a hole of the recording. One run per segment, each with a fresh deposit.
# pairs needs 432 closes before its first trade, so it gets a warmup of 480 min (orders muted) inside the segment;
# segments without 1 h left after it are skipped. grid and cvd_div start cold, as the live host starts them.
# Outputs: research/f3_plugins/out/ (git-ignored). Reads the database only (read-only connection of `replay`).
set -euo pipefail
cd "$(dirname "$0")"
root="$(git rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-t2}"
bin="replay_${TAG:-f321}"
image="${RUST_IMAGE:-f332-rust:1.96}"
rel=research/f3_plugins/out
instances="grid-sol cvd-btc pairs-eth-btc"
pairs_warmup=480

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
      cargo build --offline --release --quiet -j 3 -p bot_core --bin replay
      cp target/release/replay "target/release/$BIN"
      echo "$COMMIT" >"target/release/$BIN.commit"'
}

jobs_of() { # "<run> <instance> <label> <from> <to> <warmup>"
  local run id label from to warm start
  for run in run1 run2; do
    for id in $instances; do
      tr -d '\r' <segments.txt | grep -v '^#' | while read -r label from to; do
        warm=0
        if [ "$id" = pairs-eth-btc ]; then
          warm=$pairs_warmup
          start="$(date -u -d "$from + $warm minutes" +%Y-%m-%dT%H:%M:%SZ)"
          [ $(($(date -d "$to" +%s) - $(date -d "$start" +%s))) -ge 3600 ] || continue
          from="$start"
        fi
        echo "$run $id $label $from $to $warm"
      done
    done
  done
}

run_one() {
  local run id label from to warm dir
  read -r run id label from to warm <<<"$1"
  dir="$rel/$run/${id}_$label"
  rm -rf "${root:?}/$dir"
  mkdir -p "$root/$dir"
  if in_rust --cpus 1 --memory 2g --network marketmaking_default -v "$repo/.env:/run/mm.env:ro" -e BIN="$bin" -- bash -c '
    set -a; . /run/mm.env; set +a
    unset RUST_LOG
    set -e
    "./target/release/$BIN" --db-url "postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}" \
      --instance "config/strategies/$2.yaml" --from "$3" --to "$4" --warmup-mins "$5" --out "$1" >/dev/null
    gzip -1 -f "$1/decisions.log"
  ' x "$dir" "$id" "$from" "$to" "$warm" 2>"$root/$dir/stderr.txt"; then
    echo "$from $to $warm" >"$root/$dir/done"
    echo "ok $run $id $label"
  else
    echo "FAILED $dir: $(tail -1 "$root/$dir/stderr.txt")" >&2
  fi
}

case "${1:-}" in
  build) build ;;
  '' | [1-4])
    in_rust -- test -x "target/release/$bin" || build
    mkdir -p "$root/$rel"
    in_rust -- cat "target/release/$bin.commit" >"$root/$rel/binary_commit.txt"
    git -C "$root" diff --quiet "$(tr -d '\r\n' <"$root/$rel/binary_commit.txt")" HEAD -- crates Cargo.toml Cargo.lock \
      || { echo "$bin was not built from the crates/ of this commit: run.sh build" >&2; exit 1; }
    export -f run_one in_rust
    export root repo vol bin image rel
    jobs_of | xargs -P "${1:-2}" -d '\n' -n1 bash -c 'run_one "$1"' _
    missing="$(jobs_of | while read -r run id label _; do [ -f "out/$run/${id}_$label/done" ] || echo "$run/${id}_$label"; done)"
    [ -z "$missing" ] || { echo "missing: $missing" >&2; exit 1; }
    echo "all $(jobs_of | wc -l) runs done"
    ;;
  *)
    sed -n '2,4p' "$0" >&2
    exit 2
    ;;
esac
