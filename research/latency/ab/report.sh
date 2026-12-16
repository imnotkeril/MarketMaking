#!/usr/bin/env bash
# F3-31 A/B report: mm-eth / mm-btc (A) against mm-eth-fast / mm-btc-fast (B) over a UTC window.
#   research/latency/ab/report.sh <from> <to>      e.g. 2026-12-16T00:00:00Z 2026-12-16T06:00:00Z
# Read only (default_transaction_read_only): one psql session in the timescaledb container, queries in report.sql.
set -euo pipefail
if [ "$#" -ne 2 ]; then
  echo "usage: $0 <from> <to>   (UTC, YYYY-MM-DDTHH:MM:SSZ)" >&2
  exit 2
fi
iso_re='^[0-9]{4}-(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])T([01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9]Z$'
for v in "$1" "$2"; do
  [[ "$v" =~ $iso_re ]] || { echo "error: '$v' is not YYYY-MM-DDTHH:MM:SSZ" >&2; exit 2; }
done
here="$(cd "$(dirname "$0")" && pwd)"
db="${AB_DB_CONTAINER:-marketmaking-timescaledb-1}"
docker exec -i -e PGOPTIONS="-c default_transaction_read_only=on" "$db" sh -c \
  'psql -U "$POSTGRES_USER" -d "${POSTGRES_DB:-$POSTGRES_USER}" -v ON_ERROR_STOP=1 -v from="$0" -v to="$1" -f -' \
  "$1" "$2" <"$here/report.sql"
