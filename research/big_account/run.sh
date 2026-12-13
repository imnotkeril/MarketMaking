#!/usr/bin/env bash
# Deposit x fee tier table of one instance over a recorded window (BIG-02):
#   research/big_account/run.sh <instance.yaml> <from> <to> [extra replay args...]
# e.g. research/big_account/run.sh instances/probe_bybit_linear.yaml 2026-12-12T09:10:00Z 2026-12-12T12:10:00Z \
#        --scale-params order_usd
#
# Any strategy of the registry works: name its money-valued parameters in --scale-params, limits scale by themselves.
# Output: out/<instance>/scenarios.{md,json} plus fills.csv / decisions.log / summary.json per cell (git-ignored).
# Reads the main stack's TimescaleDB in a read-only session; credentials come from the main checkout's .env and are
# never printed. Env: MM_REPO (checkout holding .env), BIG_TARGET_VOL (cargo target volume, default mm_test_target).
set -euo pipefail
if [ "$#" -lt 3 ]; then
  sed -n '2,5p' "$0" >&2
  exit 2
fi
cd "$(dirname "$0")"
instance="$1"; from="$2"; to="$3"; shift 3
[ -f "$instance" ] || { echo "no such file: $instance" >&2; exit 2; }
root="$(git rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")}"
MSYS_NO_PATHCONV=1 docker run --rm --memory 6g --network marketmaking_default \
  -v "$root:/w" -v "${BIG_TARGET_VOL:-mm_test_target}:/t" -v mm-cargo-reg:/usr/local/cargo/registry \
  -v "$repo/.env:/run/mm.env:ro" -w /w -e CARGO_TARGET_DIR=/t -e CARGO_INCREMENTAL=0 -e SQLX_OFFLINE=true \
  rust:1-bookworm bash -c '
    set -a; . /run/mm.env; set +a
    unset RUST_LOG
    cargo build --release --quiet -j 4 -p bot_core --bin replay
    export DATABASE_URL="postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}"
    /t/release/replay "$@"
  ' replay --instance "research/big_account/$instance" --from "$from" --to "$to" \
  --scenarios config/fees/scenarios --out "research/big_account/out/$(basename "$instance" .yaml)" "$@"
