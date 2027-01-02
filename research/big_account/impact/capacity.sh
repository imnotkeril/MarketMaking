#!/usr/bin/env bash
# BIG-03 capacity: mm_pro (toxkeep, the BIG-04 chosen set) on ONE venue x pair per run, order size scaled by the deposit,
# own impact off / on, over the 8 golden windows (warmup 15 min, trades exactly [from, to)). Paper / recorded data only.
#   impact/capacity.sh build         build `replay` of this checkout as target/release/replay_big03 (volume $BT_TARGET_VOL)
#   impact/capacity.sh run [P]       every missing run, P parallel (default 4)
# Sizes: deposit 10k / 50k / 250k / 1M; quote = 5 % of the deposit (mm default quote_notional_pct), max order 10 %,
# max position 50 % (the mm-<pair>.yaml ratios). Impact: square-root law a * sqrt(notional / 100k) bps per fill, a from
# impact/prints.py at h = 30 s (out/impact/prints.json); IMPACTS=full VENUES=binance adds the resting term. See REPORT.md. Fees: retail (binance retail_bnb).
# Env: CAP_SET (output set, default capacity), WINDOWS (file), SCHEMA (md schema, default golden).
# Outputs: research/big_account/out/capacity/<venue>_<pair>_<deposit>_<impact>/<label>/ (git-ignored).
set -euo pipefail
cd "$(dirname "$0")/.."
root="$(git rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-build-1}"
bin=replay_big03
image=f332-rust:1.96
rel="research/big_account/out/${CAP_SET:-capacity}"
windows="${WINDOWS:-$root/research/s3_backtest/windows.txt}"
schema="${SCHEMA:-golden}"
DEPOSITS="${DEPOSITS:-10000 50000 250000 1000000}"
VENUES="${VENUES:-binance coinbase kraken}"
IMPACTS="${IMPACTS:-off on}"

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

coef() { # <venue> <pair>: a_bps at $100k, h = 30 s, d = 0.5
  case "$1_$2" in
    binance_btc) echo 0.29 ;; binance_eth) echo 0.74 ;;
    coinbase_btc) echo 13.97 ;; coinbase_eth) echo 12.75 ;;
    kraken_btc) echo 1.37 ;; kraken_eth) echo 7.00 ;;
  esac
}

instance() { # <venue> <pair> <deposit> <impact>: writes the instance file, prints its path
  local v="$1" p="$2" dep="$3" imp="$4" sym inst tier lat f
  local P="${p^^}"
  case "$v" in
    binance) inst="binance_spot:${P}USDT:spot"; tier=retail_bnb; lat=80 ;;
    coinbase) inst="coinbase_spot:${P}-USDT:spot"; tier=retail; lat=50 ;;
    kraken) inst="kraken_spot:${P}/USDT:spot"; tier=retail; lat=60 ;;
  esac
  f="$rel/${v}_${p}_${dep}_${imp}/instance.yaml"
  mkdir -p "$root/$(dirname "$f")"
  {
    echo "id: big03-$v-$p"
    echo "strategy: mm_pro"
    echo "instruments: [\"$inst\"]"
    echo "deposit: \"$dep\""
    echo "fee_tier: { ${v}_spot: $tier }"
    echo "latency: { ${v}_spot: { order_ms: $lat, cancel_ms: $lat, market_data_ms: $lat } }"
    echo "limits: { max_position_usd: $((dep / 2)), max_order_usd: $((dep / 10)), max_open_orders: 40, max_venue_orders: 20,"
    echo "  max_orders_per_sec: 60, order_window: { max_orders: 45, secs: 10 }, collar_bps: 50,"
    echo "  daily_loss_pct: \"0.99\", max_drawdown_pct: \"0.99\" }"
    echo "stale_ms: 2000"
    local flow=40000; [ "$p" = btc ] && flow=100000
    echo "params: { tox_pull: true, tox_window_ms: 2000, tox_flow_usd: \"$flow\", tox_hold_ms: 3000, keep_queue: true }"
    if [ "$imp" = on ]; then echo "paper_impact: { ${v}_spot: { a_bps: \"$(coef "$v" "$p")\", d: \"0.5\" } }"; fi
    # full = prints + resting size (impact/resting.py, Binance only: $100k bucket at 30 s, BTC +0.31, ETH +0.19 bps)
    if [ "$imp" = full ]; then
      local rest=0.31; [ "$p" = eth ] && rest=0.19
      echo "paper_impact: { ${v}_spot: { a_bps: \"$(coef "$v" "$p")\", d: \"0.5\", rest_bps: \"$rest\" } }"
    fi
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
    "./target/release/$BIN" --db-url "$db" --instance "$1" --source md --md-schema "$5" --from "$2" --to "$3" \
      --warmup-mins 15 --out "$4" >/dev/null
    rm -f "$4/decisions.log"
  ' x "$rel/$cell/instance.yaml" "$from" "$to" "$dir" "$schema" 2>"$root/$dir/stderr.txt" \
    && touch "$root/$dir/done" || echo "FAILED $dir: $(tail -1 "$root/$dir/stderr.txt")" >&2
}

jobs_of() {
  for v in $VENUES; do for p in eth btc; do for dep in $DEPOSITS; do for imp in $IMPACTS; do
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
    export root repo vol bin image rel schema
    jobs_of | grep -E "${ONLY:-.}" | xargs -r -P "${2:-4}" -d '\n' -n1 bash -c 'one "$1"' _
    echo "missing after the run: $(jobs_of | wc -l)"
    ;;
  *) sed -n '2,9p' "$0"; exit 1 ;;
esac
