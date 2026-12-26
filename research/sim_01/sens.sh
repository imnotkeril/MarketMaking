#!/usr/bin/env bash
# SIM-01 sensitivity of the BIG-05 headline cells to the paper fill model. Paper / recorded data only.
#   sim_01/sens.sh build        build `replay` of this checkout as target/release/replay_sim01 (volume $BT_TARGET_VOL)
#   sim_01/sens.sh run [P]      every missing run, P parallel (default 4)
# Cell = BIG-03 capacity instance (mm_pro toxkeep, Binance spot, impact `full`, retail_bnb) with one fill-model variant:
#   base      the BIG-05 model: cancels_behind, latency 80/80/80 ms (order + market data = 160 ms to the venue)
#   prorata   paper_queue pro_rata            front    paper_queue front (optimistic bound)
#   through   paper_queue through_only (pessimistic bound)
#   lat50 / lat125 / lat250   order = cancel = market data = L/2 ms (decision -> venue = L)
#   cross     base + paper_cross_fill         opt      front + lat50       optcross  front + lat50 + cross
#   prx50     pro_rata + lat50 + cross (most optimistic model this report calls credible)
# Env: VARIANTS, PAIRS (btc eth), DEPOSITS (10000), WINDOWS (file), SCHEMA (golden), CAP_SET (out set, default sens).
# Outputs: research/sim_01/out/<set>/<pair>_<deposit>_<variant>/<label>/ (git-ignored).
set -euo pipefail
cd "$(dirname "$0")"
root="$(git rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-build-2}"
bin=replay_sim01
image=f332-rust:1.96
rel="research/sim_01/out/${CAP_SET:-sens}"
windows="${WINDOWS:-$root/research/s3_backtest/windows.txt}"
schema="${SCHEMA:-golden}"
VARIANTS="${VARIANTS:-base prorata front through lat50 lat125 lat250 cross opt optcross prx50}"
PAIRS="${PAIRS:-btc eth}"
DEPOSITS="${DEPOSITS:-10000}"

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

instance() { # <pair> <deposit> <variant>: writes the instance file
  local p="$1" dep="$2" var="$3" P="${1^^}" q=cancels_behind lat=80 cross=false
  case "$var" in
    base) ;;
    prorata) q=pro_rata ;;
    front) q=front ;;
    through) q=through_only ;;
    lat50) lat=25 ;;
    lat125) lat=62 ;;
    lat250) lat=125 ;;
    cross) cross=true ;;
    opt) q=front; lat=25 ;;
    optcross) q=front; lat=25; cross=true ;;
    prx50) q=pro_rata; lat=25; cross=true ;;
    *) echo "unknown variant $var" >&2; exit 2 ;;
  esac
  local md="$lat"; [ "$var" = lat125 ] && md=63
  local f="$rel/${p}_${dep}_${var}/instance.yaml" flow=40000 rest=0.19 a=0.74
  [ "$p" = btc ] && { flow=100000; rest=0.31; a=0.29; }
  mkdir -p "$root/$(dirname "$f")"
  {
    echo "id: big03-binance-$p"
    echo "strategy: mm_pro"
    echo "instruments: [\"binance_spot:${P}USDT:spot\"]"
    echo "deposit: \"$dep\""
    echo "fee_tier: { binance_spot: retail_bnb }"
    echo "latency: { binance_spot: { order_ms: $lat, cancel_ms: $lat, market_data_ms: $md } }"
    echo "limits: { max_position_usd: $((dep / 2)), max_order_usd: $((dep / 10)), max_open_orders: 40, max_venue_orders: 20,"
    echo "  max_orders_per_sec: 60, order_window: { max_orders: 45, secs: 10 }, collar_bps: 50,"
    echo "  daily_loss_pct: \"0.99\", max_drawdown_pct: \"0.99\" }"
    echo "stale_ms: 2000"
    echo "params: { tox_pull: true, tox_window_ms: 2000, tox_flow_usd: \"$flow\", tox_hold_ms: 3000, keep_queue: true }"
    echo "paper_impact: { binance_spot: { a_bps: \"$a\", d: \"0.5\", rest_bps: \"$rest\" } }"
    [ "$q" = cancels_behind ] || echo "paper_queue: $q"
    [ "$cross" = false ] || echo "paper_cross_fill: true"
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
    rm -f "$4/decisions.log"
  ' x "$rel/$cell/instance.yaml" "$from" "$to" "$dir" "$schema" 2>"$root/$dir/stderr.txt" \
    && touch "$root/$dir/done" || echo "FAILED $dir: $(tail -1 "$root/$dir/stderr.txt")" >&2
}

jobs_of() {
  for p in $PAIRS; do for dep in $DEPOSITS; do for var in $VARIANTS; do
    instance "$p" "$dep" "$var"
    tr -d '\r' <"$windows" | grep -v '^#' | while read -r label from to; do
      [ -f "$root/$rel/${p}_${dep}_${var}/$label/done" ] || echo "${p}_${dep}_${var} $label $from $to"
    done
  done; done; done
}

case "${1:-}" in
  build) build ;;
  run)
    export -f one in_rust
    export root repo vol bin image rel schema
    jobs_of | grep -E "${ONLY:-.}" | xargs -r -P "${2:-4}" -d '\n' -n1 bash -c 'one "$1"' _
    echo "missing after the run: $(jobs_of | wc -l)"
    ;;
  *) sed -n '2,13p' "$0"; exit 1 ;;
esac
