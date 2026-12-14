#!/usr/bin/env bash
# L3 closed loop (F3-17): old `backtest` and new `replay` on the golden windows, 8 windows x 2 pairs x 3 warmups.
#   closed_loop.sh [P]                     build the binaries if missing, export the mids, run what is missing
#   closed_loop.sh build                   build the missing binaries from this checkout (own names, commit noted)
#   closed_loop.sh mids                    book mids of every window and pair, for agg.py
#   closed_loop.sh one PAIR LABEL WARMUP   one run of both sides, done again if it exists
#   closed_loop.sh controls [P]            the fill-model controls of the finished runs, what is missing
# Table and verdict: python agg.py --gate
# ONLY='eth d23a|btc d23b' limits every mode to these pairs and windows. A new build of `replay` (NEW_TAG) runs again on its own:
# the old side and the controls stay, the runs of the build before are kept in <run>/new_<tag>.
#
# Same conditions on both sides: honest paper profile, recorded regimes, loss limits out of reach, trading from the first
# minute of the warmup. `replay` mutes orders in its own warmup while `backtest` trades through it, so `replay` starts at
# from - warmup with warmup 0; agg.py measures [from, to) on both sides.
# Controls: `backtest --control shadow|closed` with the arguments of the old side (REPORT.md). The shadow run counts only if its
# own fills are those of the old side.
# Outputs: research/s3_backtest/out/closed_loop/ (git-ignored). P = parallel runs, default 3, one CPU each.
# Reads the database only. `replay` asks the venues' public REST endpoints for ticks and lots, no keys.
set -euo pipefail
cd "$(dirname "$0")"
root="$(git rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-t2}"
# One name per binary: a side keeps its build for all 48 runs.
old_bin="backtest_${OLD_TAG:-f317}"
new_bin="replay_${NEW_TAG:-f334}"
control_bin="backtest_${CONTROL_TAG:-f317c}"
image="${RUST_IMAGE:-$(docker image inspect f332-rust:1.96 >/dev/null 2>&1 && echo f332-rust:1.96 || echo rust:1-bookworm)}"
windows=../s3_backtest/windows.txt
warmups="${WARMUPS:-15 30 45}"
rel=research/s3_backtest/out/closed_loop
out="$root/$rel"

in_rust() { # <docker args...> -- <command...>
  local args=()
  while [ "$1" != -- ]; do args+=("$1"); shift; done
  shift
  MSYS_NO_PATHCONV=1 docker run --rm -v "$root:/src" -v "$vol:/src/target" -w /src "${args[@]}" "$image" "$@"
}

build() {
  git -C "$root" diff --quiet HEAD -- crates Cargo.toml Cargo.lock || { echo "crates/ has uncommitted changes" >&2; exit 1; }
  in_rust --memory 6g --cpus 3 -v mm-cargo-reg:/usr/local/cargo/registry -e SQLX_OFFLINE=true -e CARGO_INCREMENTAL=0 \
    -e CARGO_NET_OFFLINE="${CARGO_NET_OFFLINE:-false}" -e COMMIT="$(git rev-parse HEAD)" -- bash -c '
      set -e
      cargo build --release --quiet -j 3 -p bot_core --bin backtest --bin replay
      cd target/release
      for b in "$@"; do
        [ -x "$b" ] && continue
        cp "${b%%_*}" "$b"
        echo "$COMMIT" >"$b.commit"
      done' x "$old_bin" "$new_bin" "$control_bin"
}

have_binaries() {
  in_rust -- bash -c 'cd target/release && for b in "$@"; do test -x "$b" && echo "$b $(cat "$b.commit")" || exit 1; done' \
    x "$old_bin" "$new_bin" "$control_bin"
}

# Loss limits out of reach, as `backtest --loss-halt off`; the config wants fractions below 1.
instances() {
  mkdir -p "$out"
  for pair in eth btc; do
    sed -E 's/^( *(daily_loss_pct|max_drawdown_pct)): .*/\1: "0.99"/' "$root/config/strategies/mm-$pair.yaml" >"$out/mm-$pair.yaml"
    [ "$(grep -c '"0.99"' "$out/mm-$pair.yaml")" = 2 ] || { echo "mm-$pair.yaml: loss limits not found" >&2; exit 1; }
  done
}

paper_run() { # <dir> <script> <args...>: in the dir of the checkout, with the database; stderr to <dir>/stderr.txt
  local dir="$1" script="$2"
  shift 2
  in_rust --cpus 1 --memory 4g --network marketmaking_default -v "$repo/.env:/run/mm.env:ro" -e OLD="$old_bin" -e NEW="$new_bin" -- bash -c '
    set -a; . /run/mm.env; set +a
    unset RUST_LOG
    db="postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}"
    set -e
    '"$script" x "$dir" "$@" 2>"$root/$dir/stderr.txt" || { echo "FAILED $dir: $(tail -1 "$root/$dir/stderr.txt")" >&2; return 1; }
}

run_old() { # "<pair> <label> <from> <to> <warmup>": complete only if <dir>/done exists
  local pair label from to warm dir symbol=ETH/USDT
  read -r pair label from to warm <<<"$1"
  [ "$pair" = btc ] && symbol=BTC/USDT
  dir="$rel/${pair}_${label}_w$warm"
  rm -rf "${root:?}/$dir"
  mkdir -p "$root/$dir"
  paper_run "$dir" '
    export MM_SYMBOL="$2" MM_PAPER_PROFILE=honest PGOPTIONS=-csearch_path=golden
    "./target/release/$OLD" --db-url "$db" --from "$3" --to "$4" --warmup-mins "$5" --loss-halt off --out "$1/old" >/dev/null
  ' "$symbol" "$from" "$to" "$warm" && touch "$root/$dir/done"
}

run_new() { # the same for `replay`: complete only if <dir>/new/<binary>.done exists
  local pair label from to warm dir start before
  read -r pair label from to warm <<<"$1"
  dir="$rel/${pair}_${label}_w$warm"
  [ -f "$root/$dir/done" ] || return 0
  start="$(date -u -d "$from - $warm minutes" +%Y-%m-%dT%H:%M:%SZ)"
  before="$(cd "$root/$dir" && ls new/*.done 2>/dev/null | head -1)"
  if [ -n "$before" ]; then
    before="$(basename "$before" .done)"
    rm -rf "${root:?}/$dir/new_${before#replay_}"
    mv "$root/$dir/new" "$root/$dir/new_${before#replay_}"
  fi
  rm -rf "${root:?}/$dir/new"
  if [ -f "$root/$dir/new_${new_bin#replay_}/$new_bin.done" ]; then
    mv "$root/$dir/new_${new_bin#replay_}" "$root/$dir/new"
    return 0
  fi
  # Of the log only what agg.py needs: it is ~100 MB per run.
  paper_run "$dir" '
    "./target/release/$NEW" --db-url "$db" --instance "$(dirname "$1")/mm-$2.yaml" --source md --md-schema golden \
      --from "$3" --to "$4" --warmup-mins 0 --out "$1/new" >/dev/null
    grep -E "^[^ ]+ (Intent|Refused) |\"type\":\"(ack|reject|cancelled)\"" "$1/new/decisions.log" | gzip -1 >"$1/new/orders.log.gz"
    rm "$1/new/decisions.log"
  ' "$pair" "$start" "$to" && touch "$root/$dir/new/$new_bin.done"
}

run_control() { # "<pair> <label> <from> <to> <warmup>": shadow and closed of a finished run, each complete only with its own done
  local pair label from to warm dir kind symbol=ETH/USDT
  read -r pair label from to warm <<<"$1"
  [ "$pair" = btc ] && symbol=BTC/USDT
  dir="$rel/${pair}_${label}_w$warm"
  [ -f "$root/$dir/done" ] || return 0
  for kind in shadow closed; do
    [ -f "$root/$dir/$kind/done" ] && continue
    rm -rf "${root:?}/$dir/$kind"
    mkdir -p "$root/$dir/$kind"
    if ! in_rust --cpus 1 --memory 4g --network marketmaking_default -v "$repo/.env:/run/mm.env:ro" -e SYM="$symbol" -e BIN="$control_bin" \
      -- bash -c '
        set -a; . /run/mm.env; set +a
        unset RUST_LOG
        export MM_SYMBOL="$SYM" MM_PAPER_PROFILE=honest PGOPTIONS=-csearch_path=golden
        dir="$1" pair="$2" from="$3" to="$4" warm="$5" kind="$6"
        exec "./target/release/$BIN" --db-url "postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}" \
          --from "$from" --to "$to" --warmup-mins "$warm" --loss-halt off --out "$dir/$kind" \
          --control "$kind" --instance "$(dirname "$dir")/mm-$pair.yaml" --catalog "$(dirname "$dir")/catalog-$pair.json" >/dev/null
      ' x "$dir" "$pair" "$from" "$to" "$warm" "$kind" 2>"$root/$dir/$kind.err"; then
      echo "FAILED $dir $kind: $(tail -1 "$root/$dir/$kind.err")" >&2
    elif [ "$kind" = shadow ] && ! cmp -s <(cut -d, -f2- "$root/$dir/old/fills.csv") <(cut -d, -f2- "$root/$dir/shadow/fills.csv"); then
      echo "FAILED $dir: the shadow changed the fills of the old side" >&2
    else
      touch "$root/$dir/$kind/done"
    fi
  done
}

jobs_of() {
  local label from to pair warm
  tr -d '\r' <"$windows" | grep -v '^#' | while read -r label from to; do
    for warm in $warmups; do
      for pair in eth btc; do echo "$pair $label $from $to $warm"; done
    done
  done | grep -E "^(${ONLY:-.*}) "
}

missing() { # <marker...>: the runs without one of these files
  local pair label from to warm marker
  jobs_of | while read -r pair label from to warm; do
    for marker in "$@"; do
      [ -f "$out/${pair}_${label}_w$warm/$marker" ] || { echo "$pair $label $from $to $warm"; break; }
    done
  done
}

run_all() { # <P> <function> <marker...>: what is missing; fails if something still is
  local p="$1" run="$2"
  shift 2
  export -f run_old run_new run_control paper_run in_rust
  export root repo vol image rel old_bin new_bin control_bin
  missing "$@" | xargs -r -P "$p" -d '\n' -n1 bash -c "$run"' "$1"' _
  echo "closed loop, $run: $(missing "$@" | wc -l) of $(jobs_of | wc -l) runs missing"
  [ -z "$(missing "$@")" ]
}

controls() { # <P>
  [ -z "$(missing done)" ] || echo "controls: only of the finished runs" >&2
  # The first run of a pair asks the venues for ticks and lots and keeps them, so it goes alone.
  local pair
  for pair in eth btc; do
    [ -s "$out/catalog-$pair.json" ] || run_control "$(jobs_of | grep "^$pair " | head -1)"
  done
  run_all "$1" run_control done shadow/done closed/done
}

mids() { # ts in us, venue, mid; from 60 min before the window, as the golden rows
  mkdir -p "$out/mids"
  tr -d '\r' <"$windows" | grep -v '^#' | while read -r label from to; do
    for pair in eth btc; do
      local f="$out/mids/${pair}_$label.csv.gz" symbol=ETH/USDT
      [ "$pair" = btc ] && symbol=BTC/USDT
      [ -s "$f" ] && continue
      MSYS_NO_PATHCONV=1 docker exec -i -e PGOPTIONS='-c default_transaction_read_only=on' marketmaking-timescaledb-1 \
        sh -c 'exec psql -X -q -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB"' <<SQL | gzip -1 >"$f.tmp"
COPY (SELECT (extract(epoch FROM ts) * 1000000)::bigint, venue, (bid_px[1] + ask_px[1]) / 2 FROM golden.md_book
      WHERE symbol = '$symbol' AND ts >= '$from'::timestamptz - interval '60 min' AND ts < '$to' ORDER BY ts, venue)
TO STDOUT WITH (FORMAT csv);
SQL
      mv "$f.tmp" "$f"
    done
  done
}

case "${1:-}" in
  build) build ;;
  mids) mids ;;
  one)
    instances
    job="$(jobs_of | grep "^${2:?pair} ${3:?label} .* ${4:?warmup}$")"
    run_old "$job" && run_new "$job"
    ;;
  '' | [1-9])
    have_binaries || build
    instances
    mids
    run_all "${1:-3}" run_old done
    run_all "${1:-3}" run_new "new/$new_bin.done"
    controls "${1:-3}"
    ;;
  controls) controls "${2:-3}" ;;
  *)
    sed -n '2,8p' "$0" >&2
    exit 2
    ;;
esac
