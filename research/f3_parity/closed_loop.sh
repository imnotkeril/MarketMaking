#!/usr/bin/env bash
# L3 closed loop (F3-17): old `backtest` and new `replay` on the golden windows, 8 windows x 2 pairs x 3 warmups.
#   closed_loop.sh [P]                     build the binaries if missing, export the mids, run what is missing
#   closed_loop.sh build                   build the missing binaries from this checkout (own names, commit noted)
#   closed_loop.sh mids                    book mids of every window and pair, for agg.py
#   closed_loop.sh one PAIR LABEL WARMUP   one run of both sides, done again if it exists
#   closed_loop.sh controls [P]            the fill-model controls of the finished runs, what is missing
# Table and verdict: python agg.py --gate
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
new_bin="replay_${NEW_TAG:-f317b}"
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

run_one() { # "<pair> <label> <from> <to> <warmup>": both sides; complete only if <dir>/done exists
  local pair label from to warm dir start symbol=ETH/USDT
  read -r pair label from to warm <<<"$1"
  [ "$pair" = btc ] && symbol=BTC/USDT
  dir="$rel/${pair}_${label}_w$warm"
  start="$(date -u -d "$from - $warm minutes" +%Y-%m-%dT%H:%M:%SZ)"
  rm -rf "${root:?}/$dir"
  mkdir -p "$root/$dir"
  if in_rust --cpus 1 --memory 4g --network marketmaking_default -v "$repo/.env:/run/mm.env:ro" -e SYM="$symbol" -e OLD="$old_bin" -e NEW="$new_bin" \
    -- bash -c '
      set -a; . /run/mm.env; set +a
      unset RUST_LOG
      export MM_SYMBOL="$SYM" MM_PAPER_PROFILE=honest
      db="postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}"
      dir="$1" pair="$2" from="$3" to="$4" warm="$5" start="$6"
      set -e
      t0=$SECONDS
      PGOPTIONS=-csearch_path=golden "./target/release/$OLD" --db-url "$db" --from "$from" --to "$to" \
        --warmup-mins "$warm" --loss-halt off --out "$dir/old" >/dev/null
      told=$((SECONDS - t0))
      # It loads the full symbol list of the venues with a 10 s timeout and no retry: on a slow line that fails at once.
      for try in 1 2 3 4 5 6; do
        t1=$SECONDS
        "./target/release/$NEW" --db-url "$db" --instance "$(dirname "$dir")/mm-$pair.yaml" --source md --md-schema golden \
          --from "$start" --to "$to" --warmup-mins 0 --out "$dir/new" >/dev/null 2>"$dir/replay.err" && break
        cat "$dir/replay.err" >&2
        [ "$try" -lt 6 ] && grep -q "error decoding response body\|error sending request" "$dir/replay.err" || exit 1
        sleep $((try * 15))
      done
      echo "old $told s, new $((SECONDS - t1)) s, tries $try, peak $(($(cat /sys/fs/cgroup/memory.peak) / 1048576)) MiB" >"$dir/time.txt"
      # Of the log only what agg.py needs: it is ~100 MB per run.
      grep -E '"'"'^[^ ]+ (Intent|Refused) |"type":"(ack|reject|cancelled)"'"'"' "$dir/new/decisions.log" | gzip -1 >"$dir/new/orders.log.gz"
      rm "$dir/new/decisions.log"
    ' x "$dir" "$pair" "$from" "$to" "$warm" "$start" 2>"$root/$dir/stderr.txt"; then
    touch "$root/$dir/done"
  else
    echo "FAILED $dir: $(tail -1 "$root/$dir/stderr.txt")" >&2
  fi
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
  done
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
  export -f run_one run_control in_rust
  export root repo vol image rel old_bin new_bin control_bin
  missing "$@" | xargs -r -P "$p" -d '\n' -n1 bash -c "$run"' "$1"' _
  echo "closed loop, $run: $(missing "$@" | wc -l) of $(jobs_of | wc -l) runs missing"
  [ -z "$(missing "$@")" ]
}

controls() { # <P>
  [ "$(missing done | wc -l)" = 0 ] || echo "controls: only of the finished runs" >&2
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
    run_one "$job"
    cat "$out/${2}_${3}_w$4/time.txt"
    ;;
  '' | [1-9])
    have_binaries || build
    instances
    mids
    run_all "${1:-3}" run_one done
    controls "${1:-3}"
    ;;
  controls) controls "${2:-3}" ;;
  *)
    sed -n '2,8p' "$0" >&2
    exit 2
    ;;
esac
