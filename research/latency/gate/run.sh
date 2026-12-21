#!/usr/bin/env bash
# LAT-05 latency map: one strategy instance (`mm`, or `mm_pro` for LAT-05b) over every prepped block (prep_all.sh) at each total latency.
#   run.sh build        build replay/ (lat05_replay) in Docker, offline, target volume mm-lat05
#   run.sh catalog      fetch BTCUSDT / ETHUSDT metadata once (Binance public REST) into work/
#   run.sh [P]          every pair x block x latency, P containers at a time (default 3), skips finished runs
# Then: python analyze.py
# Env: LATS (default "250 50 10 5 2"), TAG (output subfolder, default main), INSTANCE (yaml prefix, default mm:
#      <INSTANCE>-<pair><INSTANCE_SUFFIX>.yaml), INSTANCE_SUFFIX (e.g. -x10), VOL (docker target volume, default mm-lat05),
#      QUEUE (paper queue model, MM-Q1: cancels_behind | pro_rata; default: the instance's, i.e. cancels_behind).
set -euo pipefail
cd "$(dirname "$0")"
root="$(git rev-parse --show-toplevel)"
here="research/latency/gate"
image="${RUST_IMAGE:-f332-rust:1.96}"
lats="${LATS:-250 50 10 5 2}"
tag="${TAG:-main}"
sfx="${INSTANCE_SUFFIX:-}"
inst="${INSTANCE:-mm}"
vol="${VOL:-mm-lat05}"
queue="${QUEUE:+--queue $QUEUE}"
export TAG="$tag" ROOT="$root" IMAGE="$image" HERE="$here" SFX="$sfx" INST="$inst" VOL="$vol" QARG="$queue"

in_rust() { # <docker args...> -- <command...>
  local args=()
  while [ "$1" != -- ]; do args+=("$1"); shift; done
  shift
  MSYS_NO_PATHCONV=1 docker run --rm -v "$root:/src" -v "$vol:/tgt" -e CARGO_TARGET_DIR=/tgt -w /src "${args[@]}" "$image" "$@"
}

case "${1:-}" in
  build)
    in_rust --network none --memory 6g --cpus 3 -v mm-cargo-reg:/usr/local/cargo/registry -e SQLX_OFFLINE=true -e CARGO_INCREMENTAL=0 -- bash -c "
      set -e; cd $here/replay; cp /src/Cargo.lock .
      cargo build --offline --release -j 3 --quiet
      cp /tgt/release/lat05_replay /tgt/release/lat05_replay.bin
      git -C /src rev-parse HEAD > /tgt/release/lat05_replay.commit 2>/dev/null || true"
    ;;
  catalog)
    for p in btc eth; do
      in_rust --cpus 1 --memory 1g -- /tgt/release/lat05_replay.bin --instance "$here/$inst-$p.yaml" --rows /dev/null \
        --from 2026-12-14T00:00:00Z --to 2026-12-14T00:01:00Z --warmup-mins 0 --latency-ms 2 \
        --catalog "$here/work/catalog-$p.json" --out /tmp/x >/dev/null || true
      test -s "work/catalog-$p.json" && echo "catalog $p ok"
    done
    ;;
  '' | [1-9])
    tr -d '\r' <blocks.txt | grep -v '^#' | while read -r label from to; do
      for p in btc eth; do
        [ -f "work/${p}usdt_$label.meta.json" ] || continue
        todo=""
        for l in $lats; do [ -f "out/$tag/${p}_$label/L$l/done" ] || todo="$todo $l"; done
        [ -n "$todo" ] && echo "$p $label $from $to$todo"
      done
    done | xargs -P "${1:-3}" -L 1 bash -c '
      p=$1 label=$2 from=$3 to=$4; shift 4
      for l in "$@"; do
        dir="out/$TAG/${p}_$label/L$l"; mkdir -p "$dir"
        if MSYS_NO_PATHCONV=1 docker run --rm --network none --cpus 1 --memory 2g -v "$ROOT:/src" -v "$VOL:/tgt:ro" -w /src "$IMAGE" \
          bash -c "set -e; /tgt/release/lat05_replay.bin --instance $HERE/$INST-$p$SFX.yaml --rows $HERE/work/${p}usdt_$label.rows.gz \
            --from $from --to $to --warmup-mins 15 --latency-ms $l --catalog $HERE/work/catalog-$p.json --out $HERE/$dir $QARG >/dev/null
            gzip -1 -f $HERE/$dir/decisions.log" 2>"$dir/stderr.txt"; then
          touch "$dir/done"; echo "ok $p $label L$l"
        else
          echo "FAILED $dir: $(tail -1 "$dir/stderr.txt")" >&2
        fi
      done' x
    ;;
  *) echo "usage: run.sh build | catalog | [P]" >&2; exit 2 ;;
esac
