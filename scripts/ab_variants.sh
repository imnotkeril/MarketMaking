#!/usr/bin/env bash
# Multi-variant paper A/B (deploy/docker-compose.ab.yml). Controls are the main
# stack's `bot` (ETH) and `bot-btc` (BTC); variants run beside them on the
# same symbols, each with its own database.
#   bash scripts/ab_variants.sh up [svc...]        # create DBs, start variants (or only svc)
#   bash scripts/ab_variants.sh status             # health of every variant
#   bash scripts/ab_variants.sh report <from> <to> # control + variants, UTC ISO
#   bash scripts/ab_variants.sh down               # stop variants (DBs kept)
set -euo pipefail
cd "$(dirname "$0")/.."
DBS="mm_ab_eth_b mm_ab_eth_c mm_ab_eth_d mm_ab_eth_e mm_ab_btc_b mm_ab_btc_c mm_ab_btc_d mm_ab_btc_e mm_ab_eth_o mm_ab_btc_o"
AB="docker compose --project-directory . -f deploy/docker-compose.ab.yml"

psql_main() {
  docker compose exec -T timescaledb sh -c 'psql -U "$POSTGRES_USER" -d "${POSTGRES_DB:-$POSTGRES_USER}" -v ON_ERROR_STOP=1 -qAt'
}

case "${1:-}" in
  up)
    for db in $DBS; do
      if [ -z "$(echo "SELECT 1 FROM pg_database WHERE datname = '$db';" | psql_main)" ]; then
        echo "CREATE DATABASE $db;" | psql_main
        echo "created $db"
      fi
      docker compose exec -T -e DB="$db" timescaledb sh -c \
        'psql -U "$POSTGRES_USER" -d "$DB" -qAt -c "CREATE EXTENSION IF NOT EXISTS timescaledb;"' >/dev/null
    done
    $AB up -d "${@:2}"   # optional service names: start only those
    ;;
  status)
    for port in 8090 8091 8092 8093 8094 8095 8096 8097 8098 8099; do
      printf '%s ' "$port"; curl -s -H 'Host: localhost:8080' "localhost:$port/api/health" || printf 'down'; echo
    done
    ;;
  report)
    [ "$#" -eq 3 ] || { echo "usage: $0 report <from> <to>" >&2; exit 2; }
    echo "== control (main DB: bot = ETH, bot-btc = BTC)"
    bash scripts/ab_attribution.sh "$2" "$3"
    for db in $DBS; do
      echo "== $db"
      AB_DB="$db" bash scripts/ab_attribution.sh "$2" "$3"
    done
    ;;
  down)
    $AB down
    ;;
  *)
    echo "usage: $0 up|status|report <from> <to>|down" >&2
    exit 2
    ;;
esac
