#!/usr/bin/env bash
# SIM-01: export recorded prints and best quotes of one pair on Binance spot for the fill analysis, read-only.
#   sim_01/export.sh <label> <from> <to> <schema public|golden> <BTC|ETH>  -> out/md/<label>_<pair>.{trades,bbo}.csv.gz
# Runs psql inside the timescaledb container with its own credentials (never printed); READ ONLY transaction.
# Times are the replay arrival times: a print at recv_ts, a book at ts (source_md.rs).
set -euo pipefail
cd "$(dirname "$0")"
label="$1"; from="$2"; to="$3"; schema="$4"; pair="$5"; sym="${pair}/USDT"
out="out/md/${label}_${pair,,}"; mkdir -p out/md
[ -s "$out.bbo.csv.gz" ] && exit 0
q() { docker exec -i marketmaking-timescaledb-1 sh -c 'PGOPTIONS="-c default_transaction_read_only=on" psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -Atq' ; }
echo "\\copy (select extract(epoch from recv_ts)::float8, price, size, side from $schema.md_trades where venue = 'binance' and symbol = '$sym' and ts >= '$from' and ts < '$to' order by recv_ts) to stdout csv" | q | gzip >"$out.trades.csv.gz"
echo "\\copy (select extract(epoch from ts)::float8, bid_px[1], ask_px[1], bid_sz[1], ask_sz[1] from $schema.md_book where venue = 'binance' and symbol = '$sym' and ts >= '$from' and ts < '$to' order by ts) to stdout csv" | q | gzip >"$out.bbo.csv.gz"
