#!/usr/bin/env bash
# MM-Q01: mm_pro quoting candidates against the BIG-04 toxkeep base on Binance spot, own impact `full` (as BIG-03/05 cells).
# Paper / recorded data only, read-only database session, public REST for ticks and lots, no keys.
#   run.sh build                 build `replay` of this checkout as target/release/replay_q01 (volume $BT_TARGET_VOL, default mm-build-2)
#   run.sh run CONFIGS [P]       every missing config x pair x window (P parallel, default 3)
# Env: SET (output set, default dev), WINDOWS (file, default research/s3_backtest/windows.txt), SCHEMA (md schema, default golden),
#      DEPOSIT (default 10000: quote 5 %, max order 10 %, max position 50 %), ONLY (grep filter on the job lines).
# Outputs: research/quoting_q01/out/<SET>/<config>_<pair>_<deposit>/<label>/ (git-ignored). Warmup 15 min, each run trades exactly [from, to).
set -euo pipefail
cd "$(dirname "$0")"
root="$(git rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-build-2}"
bin=replay_q01
image=f332-rust:1.96
set_="${SET:-dev}"
dep="${DEPOSIT:-10000}"
rel="research/quoting_q01/out/$set_"
windows="${WINDOWS:-$root/research/s3_backtest/windows.txt}"
schema="${SCHEMA:-golden}"
# BIG-03 Binance coefficients at $100k: a_bps (prints) and rest_bps (resting size).
coef() { case "$1" in btc) echo "0.29 0.31" ;; eth) echo "0.74 0.19" ;; esac; }

in_rust() {
  local args=()
  while [ "$1" != -- ]; do args+=("$1"); shift; done
  shift
  MSYS_NO_PATHCONV=1 docker run --rm -v "$root:/src" -v "$vol:/src/target" -w /src "${args[@]}" "$image" "$@"
}

build() {
  git -C "$root" diff --quiet HEAD -- crates Cargo.toml Cargo.lock || { echo "crates/ has uncommitted changes" >&2; exit 1; }
  in_rust --name mm-q01-build --memory 6g --cpus 3 -v mm-cargo-reg:/usr/local/cargo/registry -e SQLX_OFFLINE=true -e CARGO_INCREMENTAL=0 \
    -e COMMIT="$(git rev-parse HEAD)" -e BIN="$bin" -- bash -c '
      set -e
      cargo --offline build --release --quiet -j 3 -p bot_core --bin replay
      cp target/release/replay "target/release/$BIN"
      echo "$COMMIT" >"target/release/$BIN.commit"
      echo "built $BIN at $COMMIT"'
}

instance() { # <config> <params> <pair>: writes the instance file, prints its path
  local name="$1" params="$2" p="$3" P="${3^^}" pick='\1' f a r
  [ "$p" = btc ] && pick='\2'
  params="$(sed -E "s#\\{([^/}]*)/([^}]*)\\}#$pick#g" <<<"$params")"
  read -r a r <<<"$(coef "$p")"
  local flow=40000; [ "$p" = btc ] && flow=100000
  f="$rel/${name}_${p}_${dep}/instance.yaml"
  mkdir -p "$root/$(dirname "$f")"
  {
    echo "id: q01-$name-$p"
    echo "strategy: mm_pro"
    echo "instruments: [\"binance_spot:${P}USDT:spot\"]"
    echo "deposit: \"$dep\""
    echo "fee_tier: { binance_spot: retail_bnb }"
    echo "latency: { binance_spot: { order_ms: 80, cancel_ms: 80, market_data_ms: 80 } }"
    echo "limits: { max_position_usd: $((dep / 2)), max_order_usd: $((dep / 10)), max_open_orders: 40, max_venue_orders: 20,"
    echo "  max_orders_per_sec: 60, order_window: { max_orders: 45, secs: 10 }, collar_bps: 50,"
    echo "  daily_loss_pct: \"0.99\", max_drawdown_pct: \"0.99\" }"
    echo "stale_ms: 2000"
    echo "params: { tox_pull: true, tox_window_ms: 2000, tox_flow_usd: \"$flow\", tox_hold_ms: 3000, keep_queue: true${params:+, $params} }"
    echo "paper_impact: { binance_spot: { a_bps: \"$a\", d: \"0.5\", rest_bps: \"$r\" } }"
  } >"$root/$f"
}

one() { # "<cell> <label> <from> <to>"
  local cell label from to dir  # replay subtracts the warm-up itself: --from is the first traded instant
  read -r cell label from to <<<"$1"
  dir="$rel/$cell/$label"
  rm -rf "${root:?}/$dir"; mkdir -p "$root/$dir"
  in_rust --cpus 1 --memory 3g --network marketmaking_default -v "$repo/.env:/run/mm.env:ro" -e BIN="$bin" -- bash -c '
    set -a; . /run/mm.env; set +a
    unset RUST_LOG
    db="postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}"
    set -e
    "./target/release/$BIN" --db-url "$db" --instance "$1" --source md --md-schema "$5" --from "$2" --to "$3" \
      --warmup-mins 15 --out "$4" >/dev/null
    grep -h "mm_pro counters" "$4/decisions.log" | tail -1 >"$4/counters.txt" || true
    rm -f "$4/decisions.log"
  ' x "$rel/$cell/instance.yaml" "$from" "$to" "$dir" "$schema" 2>"$root/$dir/stderr.txt" \
    && touch "$root/$dir/done" || echo "FAILED $dir: $(tail -1 "$root/$dir/stderr.txt")" >&2
}

jobs_of() { # <configs file>
  local name params p label from to
  tr -d '\r' <"$1" | grep -v '^#' | grep -v '^$' | while IFS='|' read -r name params; do
    for p in eth btc; do
      instance "$name" "$params" "$p"
      tr -d '\r' <"$windows" | grep -v '^#' | while read -r label from to; do
        [ -f "$root/$rel/${name}_${p}_${dep}/$label/done" ] || echo "${name}_${p}_${dep} $label $from $to"
      done
    done
  done | grep -E "${ONLY:-.}" || true
}

case "${1:-}" in
  build) build ;;
  run)
    export -f one in_rust
    export root repo vol bin image rel schema
    jobs_of "$2" | xargs -r -P "${3:-3}" -d '\n' -n1 bash -c 'one "$1"' _
    echo "missing after the run: $(jobs_of "$2" | wc -l)"
    ;;
  *) sed -n '2,8p' "$0"; exit 1 ;;
esac
