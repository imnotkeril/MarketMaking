#!/usr/bin/env bash
# L1 parity baseline (F3-01): the honest backtest on the frozen windows, one hash of fills.csv per run.
#   baseline.sh build         build the backtest of the current checkout (volume mm-t2, own binary name)
#   baseline.sh record [P]    run all windows x pairs and write baseline_hashes.txt
#   baseline.sh verify [P]    golden rows against the manifest, then run them again and compare the hashes (exit 1 on a
#                             difference)
#   baseline.sh check  [P]    the hash comparison only
# The hash leaves out fill_id (random) only. Runs: honest paper profile, warmup 30 min, loss halt off so every run covers
# its whole window. Outputs: research/s3_backtest/out/parity_<record|check>/ (git-ignored). P = parallel runs, default 4.
set -euo pipefail
cd "$(dirname "$0")"
root="$(git rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-t2}"
bin="${BT_BIN:-backtest_parity}"
windows=../s3_backtest/windows.txt
mode="${1:-}"

run_one() { # "<set> <pair> <label> <from> <to>"
  local set pair label from to
  read -r set pair label from to <<<"$1"
  local symbol=ETH/USDT
  [ "$pair" = btc ] && symbol=BTC/USDT
  MSYS_NO_PATHCONV=1 docker run --rm --network marketmaking_default -v "$root:/src" -v "$vol:/src/target" \
    -v "$repo/.env:/run/mm.env:ro" -w /src -e SYM="$symbol" -e BIN="$bin" rust:1-bookworm bash -c '
      set -a; . /run/mm.env; set +a
      unset RUST_LOG
      export MM_SYMBOL="$SYM" MM_PAPER_PROFILE=honest PGOPTIONS=-csearch_path=golden
      "./target/release/$BIN" --db-url "postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}" "$@" >/dev/null
    ' x --from "$from" --to "$to" --warmup-mins 30 --loss-halt off \
    --out "research/s3_backtest/out/parity_$set/${pair}_$label"
}

run_all() { # <set> <P>: prints "<pair>_<label> <fills> <sha256>" per run, in a fixed order
  local set="$1" jobs
  rm -rf "$root/research/s3_backtest/out/parity_$set"
  jobs="$(tr -d '\r' <"$windows" | grep -v '^#' | while read -r label from to; do
    for pair in eth btc; do echo "$set $pair $label $from $to"; done
  done)"
  export -f run_one
  export root repo vol bin
  xargs -P "$2" -d '\n' -n1 bash -c 'run_one "$1"' _ <<<"$jobs" >&2
  while read -r _ pair label _; do
    local f="$root/research/s3_backtest/out/parity_$set/${pair}_$label/fills.csv"
    printf '%s %s %s\n' "${pair}_$label" "$(($(wc -l <"$f") - 1))" "$(cut -d, -f2- "$f" | sha256sum | cut -d' ' -f1)"
  done <<<"$jobs"
}

case "$mode" in
  build)
    MSYS_NO_PATHCONV=1 docker run --rm -v "$root:/src" -v mm-cargo-reg:/usr/local/cargo/registry -v "$vol:/src/target" \
      -w /src -e SQLX_OFFLINE=true -e BIN="$bin" rust:1-bookworm \
      bash -c 'cargo build --release --quiet --bin backtest && cp target/release/backtest "target/release/$BIN"'
    ;;
  record)
    lines="$(run_all record "${2:-4}")"
    {
      echo "# run fills sha256(fills.csv without fill_id); baseline.sh record"
      echo "# commit $(git rev-parse HEAD) | config.yaml $(tr -d '\r' <"$root/config/config.yaml" | sha256sum | cut -c1-16)"
      echo "$lines"
    } >baseline_hashes.txt
    cat baseline_hashes.txt
    ;;
  verify | check)
    [ "$mode" = check ] || bash ./freeze.sh verify
    if diff <(tr -d '\r' <baseline_hashes.txt | grep -v '^#') <(run_all check "${2:-4}"); then
      echo "baseline: all runs identical"
    else
      echo "baseline: DIFFERENT (< recorded, > now)" >&2
      exit 1
    fi
    ;;
  *)
    sed -n '2,9p' "$0" >&2
    exit 2
    ;;
esac
