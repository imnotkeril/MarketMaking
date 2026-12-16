#!/usr/bin/env bash
# L2 decision parity (F3-16): old engine and `mm` plug-in on the same golden rows with the same scripted fills.
#   decision.sh [P]               build mm_parity, run all windows x pairs, print the table (exit 0 only if every run passes)
#   decision.sh build             build only (volume mm-t, own binary name)
#   decision.sh run [P] [ARGS]    the runs without the build; ARGS go to mm_parity, e.g. --old-clock ms
#   decision.sh one LABEL PAIR [ARGS]   one run, e.g. the negative control: one d23a eth --param 'requote_threshold_bps="1.5"'
#   decision.sh table             the table of the last run again
# Env: BT_TARGET_VOL (target volume), BT_BIN (binary name), BT_IMAGE (build and run image, default rust:1-bookworm).
# A run passes with >= 99.9 % identical commands and no unexplained mismatch (exit code of mm_parity, see its module docs).
# Outputs: research/s3_backtest/out/decision/<pair>_<label>/ (git-ignored). P = parallel runs, default 2: a run holds all
# rows of its window in memory. Reads the database only.
set -euo pipefail
cd "$(dirname "$0")"
root="$(git rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-t}"
bin="${BT_BIN:-mm_parity_f316}"
img="${BT_IMAGE:-rust:1-bookworm}" # f332-rust:1.96 has the toolchain of rust-toolchain.toml
windows=../s3_backtest/windows.txt
rel=research/s3_backtest/out/decision
out="$root/$rel"

build() {
  MSYS_NO_PATHCONV=1 docker run --rm --memory 6g -v "$root:/src" -v mm-cargo-reg:/usr/local/cargo/registry -v "$vol:/src/target" \
    -w /src -e SQLX_OFFLINE=true -e CARGO_INCREMENTAL=0 -e BIN="$bin" "$img" \
    bash -c 'cargo build --release --quiet -j 3 -p bot_core --bin mm_parity && cp target/release/mm_parity "target/release/$BIN"'
}

run_one() { # "<pair> <label> <from> <to>" <dir> [args]: exit code of mm_parity, also in <dir>/exit
  local pair label from to dir="$2" code=0
  read -r pair label from to <<<"$1"
  shift 2
  local symbol=ETH/USDT
  [ "$pair" = btc ] && symbol=BTC/USDT
  rm -rf "${root:?}/$dir"
  mkdir -p "$root/$dir"
  MSYS_NO_PATHCONV=1 docker run --rm --memory 6g --network marketmaking_default -v "$root:/src" -v "$vol:/src/target" \
    -v "$repo/.env:/run/mm.env:ro" -w /src -e SYM="$symbol" -e BIN="$bin" "$img" bash -c '
      set -a; . /run/mm.env; set +a
      unset RUST_LOG
      export MM_SYMBOL="$SYM"
      "./target/release/$BIN" --db-url "postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}" "$@"
      code=$?
      echo "peak memory MiB: $(($(cat /sys/fs/cgroup/memory.peak) / 1048576))" >&2
      exit $code
    ' x --instance "config/strategies/mm-$pair.yaml" --from "$from" --to "$to" --warmup-mins 30 --out "$dir" "$@" \
    >/dev/null 2>"$root/$dir/stderr.txt" || code=$?
  echo "$code" >"$root/$dir/exit"
  return "$code"
}

jobs_of() {
  tr -d '\r' <"$windows" | grep -v '^#' | while read -r label from to; do
    for pair in eth btc; do echo "$pair $label $from $to"; done
  done
}

run_all() { # <P> [args]; failed runs show in the table
  local p="$1"
  shift
  rm -rf "$out"
  export -f run_one
  export root repo vol bin rel img
  jobs_of | xargs -P "$p" -d '\n' -n1 bash -c '
    job="${*: -1}"
    read -r pair label _ <<<"$job"
    run_one "$job" "$rel/${pair}_$label" "${@:1:$#-1}" || true' _ "$@"
}

table() { # exit 0 only if every run of windows.txt is there and passed
  jobs_of | python -I -c '
import json, pathlib, sys
out, ok = pathlib.Path(sys.argv[1]), True
cols = "run compared orders fills match% control% same_tick follows unexpl foreign refused old/plugin stale exit".split()
widths = [9, 9, 8, 7, 9, 9, 9, 8, 7, 8, 8, 10, 6, 5]
line = lambda cells: print(" ".join(str(c).rjust(w) for c, w in zip(cells, widths)))
line(cols)
compared = bad = 0
for job in sys.stdin.read().split("\n"):
    if not job.strip():
        continue
    pair, label = job.split()[:2]
    d = out / f"{pair}_{label}"
    code = (d / "exit").read_text().strip() if (d / "exit").is_file() else "none"
    ok &= code == "0"
    if not (d / "summary.json").is_file():
        line([d.name] + ["-"] * 12 + [code])
        continue
    s = json.loads((d / "summary.json").read_text())
    m = s["mismatches"]
    compared += s["compared"]
    bad += sum(m.values())
    line([d.name, s["compared"], s["old_orders"], s["fills"], "%.4f" % s["matched_pct"], "%.4f" % s["control_matched_pct"],
          m.get("same_tick", 0), m.get("follows_same_tick", 0), m.get("unexplained", 0), s["foreign_fills"],
          sum(s["old_refused"].values()), sum(s["plugin_held_back"].values()), s["stale_events"], code])
if compared:
    print(f"all: {bad} of {compared} commands differ, {100 - 100 * bad / compared:.4f} % identical")
print("L2 decision parity: " + ("PASSED" if ok else "NOT PASSED"))
sys.exit(0 if ok else 1)
' "$out"
}

mode="${1:-}"
case "$mode" in
  build) build ;;
  run)
    shift
    run_all "${1:-2}" "${@:2}"
    table
    ;;
  one)
    job="$(jobs_of | grep "^${3:?pair} ${2:?label} ")"
    dir="$rel/../decision_one/${3}_$2"
    shift 3
    code=0
    run_one "$job" "$dir" "$@" || code=$?
    cat "$root/$dir/stderr.txt" "$root/$dir/summary.json"
    exit "$code"
    ;;
  table) table ;;
  '' | [1-9])
    build
    run_all "${mode:-2}"
    table
    ;;
  *)
    sed -n '2,10p' "$0" >&2
    exit 2
    ;;
esac
