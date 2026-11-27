#!/usr/bin/env bash
# Replays recorded market data through the bot (S3-B01):
#   research/s3_backtest/run.sh <eth|btc> <from> <to> [extra backtest args...]
# e.g. research/s3_backtest/run.sh eth 2026-11-26T10:00:00Z 2026-11-26T16:00:00Z
#
# Runs `cargo run --release --bin backtest` in rust:1-bookworm on the compose
# network (host builds are blocked by the AV, see known-traps), reading the
# main stack's TimescaleDB with a read-only session. Credentials come from the
# main checkout's .env and are never printed. Variant knobs: pass MM_* env
# vars through BT_ENV, e.g. BT_ENV="MM_EVENT_DRIVEN=true".
#
# Env: MM_REPO (main checkout holding .env, default: git common dir parent),
#      BT_TARGET_VOL (cargo target volume, default mm-t2), BT_ENV.
set -euo pipefail
if [ "$#" -lt 3 ]; then
  echo "usage: $0 <eth|btc> <from> <to> [extra args]" >&2
  exit 2
fi
pair="$1"; from="$2"; to="$3"; shift 3
case "$pair" in
  eth) symbol="ETH/USDT" ;;
  btc) symbol="BTC/USDT" ;;
  *) echo "pair must be eth or btc" >&2; exit 2 ;;
esac
here="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
repo="${MM_REPO:-$(dirname "$(git -C "$here" rev-parse --path-format=absolute --git-common-dir)")}"
vol="${BT_TARGET_VOL:-mm-t2}"
envs=()
for kv in ${BT_ENV:-}; do envs+=(-e "$kv"); done
MSYS_NO_PATHCONV=1 docker run --rm --network marketmaking_default \
  -v "$here:/src" -v mm-cargo-reg:/usr/local/cargo/registry -v "$vol:/src/target" \
  -v "$repo/.env:/run/mm.env:ro" -w /src \
  -e SQLX_OFFLINE=true -e MM_SYMBOL="$symbol" "${envs[@]}" \
  rust:1-bookworm bash -c '
    set -a; . /run/mm.env; set +a
    unset RUST_LOG
    export MM_SYMBOL="'"$symbol"'"
    cargo build --release --quiet --bin backtest &&
    ./target/release/backtest --db-url "postgres://${POSTGRES_USER}:${POSTGRES_PASSWORD}@timescaledb:5432/${POSTGRES_DB}" "$@"
  ' backtest --from "$from" --to "$to" "$@"
