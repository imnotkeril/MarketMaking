#!/usr/bin/env bash
# MM-X01: mm_pro (BIG-04 toxkeep set, research/venue_v01/mmpro-mexc-{btc,eth}.yaml) on the MEXC spot recording
# (tables mdx_book / mdx_trades, `replay --source md --md-tables mdx`). Paper / recorded data only, read-only DB access.
#   run.sh build            build `replay` of this checkout as target/release/replay_x01 (pool volume $BT_TARGET_VOL)
#   run.sh run [P]          every missing run, P parallel (default 3)
# touch: true is switched off (the md source has no bbo stream, only book + trades: replay check_streams).
# Cells: pair (btc eth) x deposit (10000 50000). 10k = the venue_v01 yaml as is; 50k = deposit, max_position_usd and
# max_order_usd x5 (quote_notional_pct stays 0.1), loss limits out of reach. WINDOWS (default windows.txt), WARM (10 min).
# Outputs: research/mexc_mm/out/<pair>_<deposit>/<label>/ (git-ignored). No impact model exists for MEXC: gross is optimistic.
set -euo pipefail
cd "$(dirname "$0")"
root="$(git rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-build-2}"
bin=replay_x01
image=f332-rust:1.96
rel="${REL:-research/mexc_mm/out}"   # REL + TOX_FLOW: sensitivity runs, see REPORT.md
windows="${WINDOWS:-$root/research/mexc_mm/windows.txt}"
warm="${WARM:-10}"
DEPOSITS="${DEPOSITS:-10000 50000}"
PAIRS="${PAIRS:-btc eth}"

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

instance() { # <pair> <deposit>: instance file = venue_v01 yaml with scaled deposit / limits
  local p="$1" dep="$2" f="$rel/${1}_${2}/instance.yaml" k=$(( $2 / 10000 ))
  mkdir -p "$root/$(dirname "$f")"
  sed -E -e "s/^deposit: .*/deposit: \"$dep\"/" \
    -e "s/^( *max_position_usd): .*/\1: $((5000 * k))/" -e "s/^( *max_order_usd): .*/\1: $((1000 * k))/" \
    -e 's/^( *(daily_loss_pct|max_drawdown_pct)): .*/\1: "0.99"/' -e "s/^id: .*/id: x01-$p-$dep/" ${TOX_FLOW:+-e "s/^( *tox_flow_usd): .*/\1: \"$TOX_FLOW\"/"} -e "s/^( *touch): true/\1: false/" \
    "$root/research/venue_v01/mmpro-mexc-$p.yaml" >"$root/$f"
}

one() { # "<cell> <label> <from> <to>"
  local cell label from to dir start
  read -r cell label from to <<<"$1"
  dir="$rel/$cell/$label"
  start="$(date -u -d "$from - $warm minutes" +%Y-%m-%dT%H:%M:%SZ)"
  rm -rf "${root:?}/$dir"; mkdir -p "$root/$dir"
  in_rust --cpus 1 --memory 3g --network marketmaking_default -v "$repo/.env:/run/mm.env:ro" -e BIN="$bin" -- bash -c '
    set -a; . /run/mm.env; set +a
    unset RUST_LOG
    db="postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}"
    set -e
    "./target/release/$BIN" --db-url "$db" --instance "$1" --source md --md-tables mdx --from "$2" --to "$3" \
      --warmup-mins "$5" --out "$4" >/dev/null
    grep -h "mm_pro counters" "$4/decisions.log" | tail -1 >"$4/counters.txt" || true
    rm -f "$4/decisions.log"
  ' x "$rel/$cell/instance.yaml" "$start" "$to" "$dir" "$warm" 2>"$root/$dir/stderr.txt" \
    && touch "$root/$dir/done" || echo "FAILED $dir: $(tail -1 "$root/$dir/stderr.txt")" >&2
}

jobs_of() {
  for p in $PAIRS; do for dep in $DEPOSITS; do
    instance "$p" "$dep"
    tr -d '\r' <"$windows" | grep -v '^#' | grep -v '^$' | while read -r label from to; do
      [ -f "$root/$rel/${p}_${dep}/$label/done" ] || echo "${p}_${dep} $label $from $to"
    done
  done; done
}

case "${1:-}" in
  build) build ;;
  run)
    export -f one in_rust
    export root repo vol bin image rel warm
    jobs_of | xargs -r -P "${2:-3}" -d '\n' -n1 bash -c 'one "$1"' _
    echo "missing after the run: $(jobs_of | wc -l)"
    ;;
  *) sed -n '2,9p' "$0"; exit 1 ;;
esac
