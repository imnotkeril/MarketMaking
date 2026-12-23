#!/usr/bin/env bash
# LT-02: mm_pro (research/lt_02/configs/*.yaml) on the MEXC long-tail recording (mdx_book / mdx_trades).
# Paper / recorded data only: read-only DB, `replay --source md --md-tables mdx`. One container at a time, --cpus 2.
#   run.sh ready          continuous coverage per recorded symbol (latest segment, gaps > 10 min break it)
#   run.sh build          build `replay` of this checkout as target/<profile>/replay_lt02 (pool volume $BT_TARGET_VOL)
#   run.sh run            every pick whose latest segment has >= MIN_HOURS (24) + warm-up: dev = first 16 h of the
#                         last 24 full hours, hold-out = last 8 h (fixed before any result), out/<pair>/{dev,hold}/
#   run.sh dry [pairs]    DRY RUN: last 30 min of whatever is recorded, out/dry_run/<pair>/; a major (btc, eth) gets the
#                         LT-02 template with its symbol swapped in. A pipeline check only, never a result.
#   python research/lt_02/agg.py [out/dir]   table per pair and set
# Env: BT_TARGET_VOL (mm-build-3), PROFILE (release; dry uses what is built), MIN_HOURS (24), WARM (10 minutes).
set -euo pipefail
cd "$(dirname "$0")"
root="$(git rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-build-3}"
profile="${PROFILE:-release}"
bin=replay_lt02
image=f332-rust:1.96
rel=research/lt_02/out
warm="${WARM:-10}"
min_hours="${MIN_HOURS:-24}"
db_container="${DB_CONTAINER:-marketmaking-timescaledb-1}"

in_rust() {
  local args=()
  while [ "$1" != -- ]; do args+=("$1"); shift; done
  shift
  MSYS_NO_PATHCONV=1 docker run --rm --cpus 2 -v "$root:/src" -v "$vol:/src/target" -w /src "${args[@]}" "$image" "$@"
}

psql_ro() { # read-only query, CSV without header
  docker exec "$db_container" psql -U mm_bot -d mm_bot -At -F ' ' -v ON_ERROR_STOP=1 \
    -c "SET default_transaction_read_only = on;" -c "$1" | sed 1d
}

segments() { # "<symbol> <seg_from> <seg_to> <hours>": latest continuous segment per symbol, last 3 days
  psql_ro "WITH t AS (SELECT symbol, ts, ts - lag(ts) OVER (PARTITION BY symbol ORDER BY ts) AS gap
                      FROM mdx_book WHERE venue = 'mexc' AND ts > now() - interval '3 days'),
                g AS (SELECT symbol, ts, count(*) FILTER (WHERE gap IS NULL OR gap > interval '10 minutes')
                                         OVER (PARTITION BY symbol ORDER BY ts) AS seg FROM t),
                s AS (SELECT symbol, seg, min(ts) AS a, max(ts) AS b FROM g GROUP BY 1, 2),
                l AS (SELECT DISTINCT ON (symbol) * FROM s ORDER BY symbol, seg DESC)
           SELECT replace(symbol, '/', ''), to_char(a AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'),
                  to_char(b AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'), round(extract(epoch FROM b - a) / 3600, 2)
           FROM l ORDER BY 1"
}

build() {
  git -C "$root" diff --quiet HEAD -- crates Cargo.toml Cargo.lock || { echo "crates/ has uncommitted changes" >&2; exit 1; }
  local flag=""; [ "$profile" = release ] && flag=--release
  in_rust --memory 6g -v mm-cargo-reg:/usr/local/cargo/registry -e SQLX_OFFLINE=true -e CARGO_INCREMENTAL=0 \
    -e CARGO_PROFILE_DEV_DEBUG=0 -e COMMIT="$(git rev-parse HEAD)" -e BIN="$bin" -e P="$profile" -e FLAG="$flag" -- bash -c '
      set -e
      cargo --offline build $FLAG --quiet -j 2 -p bot_core --bin replay
      d=target/$([ "$P" = release ] && echo release || echo debug)
      cp "$d/replay" "$d/$BIN"; echo "$COMMIT" >"$d/$BIN.commit"; echo "built $d/$BIN at $COMMIT"'
}

binary() { # path of the built replay inside the container (release first unless PROFILE says otherwise)
  for d in "$profile" release debug; do
    MSYS_NO_PATHCONV=1 docker run --rm -v "$vol:/t" "$image" test -x "/t/$d/$bin" 2>/dev/null && { echo "target/$d/$bin"; return; }
  done
  echo "no $bin in $vol: run.sh build" >&2; exit 1
}

one() { # <config> <from> <to> <outdir>  (outdir relative to the repo root)
  local cfg="$1" from="$2" to="$3" dir="$4" exe  # replay subtracts the warm-up itself: --from is the first traded instant
  exe="$(binary)"
  rm -rf "${root:?}/$dir"; mkdir -p "$root/$dir"
  in_rust --memory 3g --network marketmaking_default -v "$repo/.env:/run/mm.env:ro" -e EXE="$exe" -- bash -c '
    set -a; . /run/mm.env; set +a
    unset RUST_LOG
    db="postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}"
    set -e
    "./$EXE" --db-url "$db" --instance "$1" --source md --md-tables mdx --from "$2" --to "$3" --warmup-mins "$5" --out "$4" >/dev/null
    grep -h "mm_pro counters" "$4/decisions.log" | tail -1 >"$4/counters.txt" || true
    rm -f "$4/decisions.log"
  ' x "$cfg" "$from" "$to" "$dir" "$warm" 2>"$root/$dir/stderr.txt" \
    && { echo "$from $to" >"$root/$dir/window.txt"; touch "$root/$dir/done"; echo "ok $dir"; } \
    || echo "FAILED $dir: $(tail -1 "$root/$dir/stderr.txt")" >&2
}

hour_floor() { date -u -d "$(date -u -d "$1" +%Y-%m-%dT%H:00:00Z)" +%Y-%m-%dT%H:%M:%SZ; }
plus() { date -u -d "$1 $2" +%Y-%m-%dT%H:%M:%SZ; }

run() {
  local n=0
  while read -r sym a b hours; do
    local low cfg end dev_from split
    low="$(echo "${sym%USDT}" | tr 'A-Z' 'a-z')"; cfg="research/lt_02/configs/mmpro-mexc-$low.yaml"
    [ -f "$root/$cfg" ] || continue
    end="$(hour_floor "$b")"; dev_from="$(plus "$end" "-24 hours")"; split="$(plus "$dev_from" "+16 hours")"
    if [ "$(date -u -d "$(plus "$dev_from" "-$warm minutes")" +%s)" -lt "$(date -u -d "$a" +%s)" ]; then
      echo "skip $sym: latest segment $hours h ($a .. $b) < ${min_hours} h + warm-up"; continue
    fi
    [ -f "$root/$rel/$low/dev/done" ] || one "$cfg" "$dev_from" "$split" "$rel/$low/dev"
    [ -f "$root/$rel/$low/hold/done" ] || one "$cfg" "$split" "$end" "$rel/$low/hold"
    n=$((n + 1))
  done < <(segments)
  echo "pairs run: $n"
}

dry() { # DRY RUN on the last 30 minutes of what is recorded
  local want="${1:-}"
  while read -r sym a b hours; do
    local low cfg from to
    low="$(echo "${sym%USDT}" | tr 'A-Z' 'a-z')"
    [ -z "$want" ] || [[ " $want " == *" $low "* ]] || continue
    to="$(date -u -d "$b - 1 minute" +%Y-%m-%dT%H:%M:%SZ)"; from="$(date -u -d "$to - 30 minutes" +%Y-%m-%dT%H:%M:%SZ)"
    if [ "$(date -u -d "$from - $warm minutes" +%s)" -lt "$(date -u -d "$a" +%s)" ]; then echo "skip $sym: only $hours h"; continue; fi
    cfg="research/lt_02/configs/mmpro-mexc-$low.yaml"
    if [ ! -f "$root/$cfg" ]; then # a major: the LT-02 template (DEP) with its symbol swapped in
      cfg="$rel/dry_run/mmpro-mexc-$low.yaml"; mkdir -p "$root/$rel/dry_run"
      sed -e "s/DEPUSDT/$sym/g" -e "s/^id: .*/id: lt02-dry-$low/" -e "1s/.*/# DRY RUN template on $sym (pipeline check only)/" \
        "$root/research/lt_02/configs/mmpro-mexc-dep.yaml" >"$root/$cfg"
    fi
    one "$cfg" "$from" "$to" "$rel/dry_run/$low"
  done < <(segments)
}

case "${1:-}" in
  ready) segments | awk -v m="$min_hours" '{ printf "%-12s %s .. %s  %6.2f h  %s\n", $1, $2, $3, $4, ($4 >= m + 0.2 ? "READY" : "wait") }' ;;
  build) build ;;
  run) run ;;
  dry) dry "${2:-}" ;;
  *) sed -n '2,12p' "$0"; exit 1 ;;
esac
