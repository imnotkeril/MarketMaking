#!/usr/bin/env bash
# LEAD-01 step 3: mm_pro with and without the leader part on recorded data (paper only, read-only DB).
#   run.sh run [P] [FILTER]   every missing run (cell x window), P parallel (default 3); FILTER = grep -E on "cell label"
# Binary: target/release/replay_lead01 in pool volume $BT_TARGET_VOL (default mm-build-1), built from this checkout.
# Cells: python instances.py (venue x pair x variants.txt). Windows: windows.txt (venue label from to).
# mexc: --source md --md-tables mdx, warm-up 10 min; bin: --source md --md-schema golden (h14*: public), warm-up 15 min.
# Lead variants add --lead-source pf (the perp leader from pf_trades, runtime clock). Outputs: out/<cell>/<label>/.
set -euo pipefail
cd "$(dirname "$0")"
root="$(git rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-build-1}"
image=f332-rust:1.96
rel=research/lead_01/out

one() { # "<cell> <label> <from> <to>"
  local cell label from to dir start warm args venue
  read -r cell label from to <<<"$1"
  venue="${cell%%_*}"
  dir="$rel/$cell/$label"
  if [ "$venue" = mexc ]; then
    warm=10; args="--md-tables mdx"
  else
    warm=15; args="--md-schema golden"; case "$label" in h14*) args="--md-schema public" ;; esac
  fi
  case "$cell" in *_base) ;; *) args="$args --lead-source pf" ;; esac
  start="$(date -u -d "$from - $warm minutes" +%Y-%m-%dT%H:%M:%SZ)"
  rm -rf "${root:?}/$dir"; mkdir -p "$root/$dir"
  MSYS_NO_PATHCONV=1 docker run --rm --cpus 1 --memory 3g --network marketmaking_default -v "$root:/src" -v "$vol:/src/target" \
    -w /src -v "$repo/.env:/run/mm.env:ro" "$image" bash -c '
    set -a; . /run/mm.env; set +a
    unset RUST_LOG
    db="postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}"
    set -e
    ./target/release/replay_lead01 --db-url "$db" --instance "$1" --source md $6 --from "$2" --to "$3" \
      --warmup-mins "$5" --out "$4" >/dev/null
    grep -h "mm_pro counters" "$4/decisions.log" | tail -1 >"$4/counters.txt" || true
    rm -f "$4/decisions.log"
  ' x "$rel/$cell/instance.yaml" "$start" "$to" "$dir" "$warm" "$args" 2>"$root/$dir/stderr.txt" \
    && touch "$root/$dir/done" || echo "FAILED $dir: $(tail -1 "$root/$dir/stderr.txt")" >&2
}

jobs_of() {
  python instances.py >/dev/null 2>&1 || "${PY:-python}" instances.py >/dev/null
  for cell in $(ls out | grep -E '^(mexc|bin)_'); do
    tr -d '\r' <windows.txt | grep -v '^#' | grep -v '^$' | while read -r venue label from to; do
      [ "$venue" = "${cell%%_*}" ] || continue
      [ -f "out/$cell/$label/done" ] || echo "$cell $label $from $to"
    done
  done | grep -E "${FILTER:-.}" || true
}

case "${1:-}" in
  run)
    FILTER="${3:-.}"
    export -f one
    export root repo vol image rel
    jobs_of | xargs -r -P "${2:-3}" -d '\n' -n1 bash -c 'one "$1"' _
    echo "missing after the run: $(jobs_of | wc -l)"
    ;;
  jobs) FILTER="${2:-.}"; jobs_of ;;
  *) sed -n '2,7p' "$0"; exit 1 ;;
esac
