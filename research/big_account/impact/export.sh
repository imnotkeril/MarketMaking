#!/usr/bin/env bash
# BIG-03: export md_trades and best quotes of md_book (spot, 3 venues, BTC/ETH) for the impact study, read-only.
#   impact/export.sh <from> <to>     -> out/impact/{trades,bbo}.csv.gz (git-ignored)
# Runs psql inside the timescaledb container with its own credentials (never printed); READ ONLY transaction.
set -euo pipefail
cd "$(dirname "$0")/.."
from="$1"; to="$2"; mkdir -p out/impact
q() { docker exec -i marketmaking-timescaledb-1 sh -c 'PGOPTIONS="-c default_transaction_read_only=on" psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -Atq' ; }
echo "\\copy (select extract(epoch from ts)::float8, venue, symbol, price, size, side from md_trades where ts >= '$from' and ts < '$to' order by ts) to stdout csv" | q | gzip >out/impact/trades.csv.gz
echo "\\copy (select extract(epoch from ts)::float8, venue, symbol, bid_px[1], ask_px[1], bid_sz[1], ask_sz[1] from md_book where ts >= '$from' and ts < '$to' order by ts) to stdout csv" | q | gzip >out/impact/bbo.csv.gz
ls -la out/impact
