#!/usr/bin/env bash
# MM-P01: mm_pro (toxkeep, the BIG-04 chosen set) quoting ONE perp on its own, replayed over the recorded perps book
# (pf_book / pf_trades, --source pf), order size scaled by the deposit as in BIG-03 (quote 5 % of deposit, max order 10 %,
# max position 50 %). Paper / recorded data only; reads the DB through a read-only session.
#   research/perps_mm/run.sh build          build `replay` of this checkout as target/release/replay_mmp01 (volume $BT_TARGET_VOL)
#   research/perps_mm/run.sh run [P]        every missing run, P parallel (default 3)
# Env: VENUES (default "binance_usdm bybit_linear"), SYMS (default "BTC ETH SOL XRP DOGE"), DEPOSITS, IMPACTS (off|on),
#      WINDOWS (file), SET (output set, default main), ONLY (grep on the job line).
# Outputs: research/perps_mm/out/<set>/<venue>_<sym>_<deposit>_<impact>/<label>/ (git-ignored).
set -euo pipefail
cd "$(dirname "$0")"
root="$(git rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-build-1}"
bin=replay_mmp01
image=f332-rust:1.96
rel="research/perps_mm/out/${SET:-main}"
windows="${WINDOWS:-$root/research/perps_mm/windows.txt}"
DEPOSITS="${DEPOSITS:-10000 50000 250000 1000000}"
VENUES="${VENUES:-binance_usdm bybit_linear}"
SYMS="${SYMS:-BTC ETH SOL XRP DOGE}"
IMPACTS="${IMPACTS:-off}"

in_rust() {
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

symbol() { # <venue> <sym>
  case "$1" in okx_swap) echo "$2-USDT-SWAP" ;; *) echo "${2}USDT" ;; esac
}

coef() { # Binance spot a_bps at $100k (BIG-03 prints, h = 30 s) used as a proxy for the perp of the same coin
  case "$1" in BTC) echo 0.29 ;; ETH) echo 0.74 ;; *) echo 1.5 ;; esac
}

instance() { # <venue> <sym> <deposit> <impact>: writes the instance file, prints its path
  local v="$1" p="$2" dep="$3" imp="$4" inst f flow=40000
  inst="$v:$(symbol "$v" "$p"):perp"
  [ "$p" = BTC ] && flow=100000
  f="$rel/${v}_${p}_${dep}_${imp}/instance.yaml"
  mkdir -p "$root/$(dirname "$f")"
  {
    echo "id: mp-${v//_/-}-${p,,}"
    echo "strategy: mm_pro"
    echo "instruments: [\"$inst\"]"
    echo "deposit: \"$dep\""
    echo "fee_tier: { $v: retail }"
    echo "latency: { $v: { order_ms: 80, cancel_ms: 80, market_data_ms: 80 } }"
    echo "limits: { max_position_usd: $((dep / 2)), max_order_usd: $((dep / 10)), max_open_orders: 40, max_venue_orders: 20,"
    echo "  max_orders_per_sec: 60, order_window: { max_orders: 45, secs: 10 }, collar_bps: 50,"
    echo "  daily_loss_pct: \"0.99\", max_drawdown_pct: \"0.99\" }"
    echo "stale_ms: 2000"
    echo "params: { tox_pull: true, tox_window_ms: 2000, tox_flow_usd: \"$flow\", tox_hold_ms: 3000, keep_queue: true }"
    if [ "$imp" = on ]; then echo "paper_impact: { $v: { a_bps: \"$(coef "$p")\", d: \"0.5\" } }"; fi
  } >"$root/$f"
  echo "$f"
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
    "./target/release/$BIN" --db-url "$db" --instance "$1" --source pf --from "$2" --to "$3" \
      --warmup-mins 15 --out "$4" >/dev/null
    rm -f "$4/decisions.log"
  ' x "$rel/$cell/instance.yaml" "$from" "$to" "$dir" 2>"$root/$dir/stderr.txt" \
    && touch "$root/$dir/done" || echo "FAILED $dir: $(tail -1 "$root/$dir/stderr.txt")" >&2
}

jobs_of() {
  for v in $VENUES; do for p in $SYMS; do for dep in $DEPOSITS; do for imp in $IMPACTS; do
    instance "$v" "$p" "$dep" "$imp" >/dev/null
    tr -d '\r' <"$windows" | grep -v '^#' | while read -r label from to; do
      [ -f "$root/$rel/${v}_${p}_${dep}_${imp}/$label/done" ] || echo "${v}_${p}_${dep}_${imp} $label $from $to"
    done
  done; done; done; done
}

case "${1:-}" in
  build) build ;;
  run)
    export -f one in_rust
    export root repo vol bin image rel
    jobs_of | grep -E "${ONLY:-.}" | xargs -r -P "${2:-3}" -d '\n' -n1 bash -c 'one "$1"' _
    echo "missing after the run: $(jobs_of | wc -l)"
    ;;
  *) sed -n '2,9p' "$0"; exit 1 ;;
esac
