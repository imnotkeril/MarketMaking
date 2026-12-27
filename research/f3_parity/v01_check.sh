#!/usr/bin/env bash
# F3-V01: acceptance of the live strategy host (slice A) on two equal `probe` instances. Read-only: SQL runs in a
# read-only session, captures are mounted read-only and replayed in a container without network. Starts and stops nothing.
#   v01_check.sh              exit 0 = every check passed, 1 = at least one failed
# Checks, per generation (one start of the host; part of every client order id):
#   capture    the replay of the live capture ends with the digest the live core wrote into it
#   hour       the capture of HOUR_GEN covers at least MIN_MINS minutes
#   stop       STOP_GEN ended by a clean stop inside its capture: st_events `stop` holds the same digest, no open order
#   db = replay  the fills and the number of orders in the database are those of the replay
#   A/A        both instances have the same orders, events and fills (only the instance in the client id differs)
#   write-ahead  every engine event has a `tm_orders` row older than its first event. `terminal::store::record` only
#              UPDATEs tm_orders, so a row that was missing at that moment would also still be `pending`
# and once: `platform`, `bot`, `bot-btc` still run since before the first start of the host.
# The digest depends on the code: captures are replayed by the image that made them (MM_REPLAY_IMAGE, default: the image
# of the running strategy-host container). A capture whose header names another commit than the image is not replayed.
set -euo pipefail

HOUR_GEN="${HOUR_GEN:-1}"
STOP_GEN="${STOP_GEN:-2}"
MIN_MINS="${MIN_MINS:-60}"
project="${COMPOSE_PROJECT_NAME:-marketmaking}"
image="${MM_REPLAY_IMAGE:-$(docker inspect -f '{{.Image}}' "$project-strategy-host-1")}"
# As the host writes it: without the variable the commit is `unknown`.
commit="$(docker image inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$image" | sed -n 's/^GIT_SHA=//p')"
commit="${commit:-unknown}"
# Start times before the first deploy of strategy-host (F3-06, 2026-12-12 22:23:01Z).
started="platform 2026-12-12T21:36:43.276963049Z
bot 2026-12-12T21:36:43.051348923Z
bot-btc 2026-12-12T21:36:43.065320401Z"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
failed=0

verdict() { # <0 = ok> <text>
  if [ "$1" -eq 0 ]; then echo "ok    $2"; else echo "FAIL  $2"; failed=1; fi
}

equal() { # <text> <a> <b>
  if [ "$2" = "$3" ]; then verdict 0 "$1: $2"; else verdict 1 "$1: ${2:-nothing} != ${3:-nothing}"; fi
}

same_file() { # <text> <a> <b>: equal and not empty
  local n
  n="$(wc -l <"$2")"
  if [ "$n" -gt 0 ] && cmp -s "$2" "$3"; then
    verdict 0 "$1: $n rows equal"
  else
    verdict 1 "$1: $n and $(wc -l <"$3") rows, first differences:"
    diff "$2" "$3" | head -6 || true
  fi
}

sql() { # stdin: one query; unaligned rows, comma separated
  docker exec -i -e PGOPTIONS='-c default_transaction_read_only=on' "$project-timescaledb-1" \
    sh -c 'psql -X -q -At -F, -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB"' | tr -d '\r'
}

# With the archive of OPS-03 (scripts/ops/history) finished orders older than 2 days are not in tm_orders any more.
all_orders="$(sql <<<"SELECT CASE WHEN to_regclass('tm_orders_all') IS NULL THEN 'tm_orders' ELSE 'tm_orders_all' END")"

field() { # <summary file> <key>: a top-level text or number
  sed -n "s/^  \"$2\": \"\{0,1\}\([^\",]*\)\"\{0,1\},\{0,1\}\$/\1/p" "$1"
}

replay() { # <instance> <generation>: $tmp/<instance>-g<generation>.{json,fills}
  local name="$1-g$2"
  MSYS_NO_PATHCONV=1 docker run --rm --network none -v "${project}_strategy_captures:/captures:ro" "$image" bash -c '
    # msgpack: the key, the length of the text, the text.
    export LC_ALL=C
    if [ "${#2}" -lt 32 ]; then len="$(printf "\\\\x%x" $((160 + ${#2})))"; else len="$(printf "\\\\xd9\\\\x%x" "${#2}")"; fi
    if ! head -c 1048576 "/captures/$1.mmcap" | grep -aqF "$(printf "git_sha$len%s" "$2")"; then
      echo "not made by the build $2 of this image: set MM_REPLAY_IMAGE to the one that made it" >&2
      exit 3
    fi
    replay --capture "/captures/$1.mmcap" --out /tmp/out >&2; code=$?
    cat /tmp/out/fills.csv; exit $code' x "$name" "$commit" >"$tmp/$name.csv" 2>"$tmp/$name.json"
}

check_generation() { # <generation>
  local gen="$1" i name live digest to orders
  for i in probe-a probe-b; do
    name="$i-g$gen"
    if ! replay "$i" "$gen"; then
      verdict 1 "$name capture: replay failed: $(tail -n1 "$tmp/$name.json")"
      continue
    fi
    digest="$(field "$tmp/$name.json" digest)"
    live="$(field "$tmp/$name.json" live_digest)"
    if [ -z "$digest" ]; then verdict 1 "$name capture: no digest"; continue; fi
    equal "$name capture: replay digest = live digest" "$digest" "$live"

    to="$(field "$tmp/$name.json" to)"
    local mins=$((($(date -d "$to" +%s) - $(date -d "$(field "$tmp/$name.json" from)" +%s)) / 60))
    if [ "$gen" = "$HOUR_GEN" ]; then
      verdict "$((mins < MIN_MINS))" "$name hour: $mins min captured, at least $MIN_MINS wanted"
    fi
    if [ "$gen" = "$STOP_GEN" ]; then
      equal "$name stop: digest and open orders in st_events" "$digest 0" "$(sql <<<"
        SELECT detail->>'digest' || ' ' || (detail->>'open_orders') FROM st_events
        WHERE instance = '$i' AND generation = $gen AND kind = 'stop'")"
    fi

    # The database stores microseconds and no `remaining`; the summary has no refused orders for a probe.
    tail -n +2 "$tmp/$name.csv" | tr -d '\r' | cut -d, -f1-8 >"$tmp/$name.replay"
    sql >"$tmp/$name.db" <<<"
      SELECT to_char(ts AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"'), client_id, instrument, lower(side),
             trim_scale(price), trim_scale(qty), lower(role), trim_scale(fee)
      FROM tm_fills WHERE account = 'st:$i' AND client_id ~ '^$i-$gen-[0-9]+\$' AND ts <= '$to' ORDER BY id"
    same_file "$name db = replay, fills" "$tmp/$name.db" "$tmp/$name.replay"
    orders="$(sql <<<"SELECT count(*) FROM $all_orders
      WHERE account = 'st:$i' AND client_id ~ '^$i-$gen-[0-9]+\$' AND created_at <= '$to'")"
    equal "$name db = replay, orders" "$orders" "$(field "$tmp/$name.json" orders)"
  done
}

# Rows of one instance older than <cut>, without its name, so that A and B can be compared.
aa_rows() { # <instance> <table> <cut>
  local id="replace(client_id, '$1', 'probe')"
  case "$2" in
    orders) echo "SELECT $id, instrument, side, replace(request::text, '$1', 'probe'), created_at
      FROM $all_orders WHERE account = 'st:$1' AND created_at < '$3' ORDER BY created_at, client_id" ;;
    events) echo "SELECT $id, ts, kind, replace(detail::text, '$1', 'probe')
      FROM tm_events WHERE account = 'st:$1' AND ts < '$3' ORDER BY id" ;;
    fills) echo "SELECT $id, ts, instrument, side, price, qty, role, fee
      FROM tm_fills WHERE account = 'st:$1' AND ts < '$3' ORDER BY id" ;;
  esac | sql
}

check_aa() {
  local t cut
  # The pair may be running: compare up to the newest event that both have stored, read once for all lists.
  cut="$(sql <<<"SELECT min(t) FROM (SELECT max(ts) AS t FROM tm_events
    WHERE account IN ('st:probe-a', 'st:probe-b') AND client_id IS NOT NULL GROUP BY account) x")"
  for t in orders events fills; do
    aa_rows probe-a "$t" "$cut" >"$tmp/a.$t"
    aa_rows probe-b "$t" "$cut" >"$tmp/b.$t"
    same_file "A/A $t, all generations, before $cut" "$tmp/a.$t" "$tmp/b.$t"
  done
}

check_write_ahead() {
  local events no_row late pending gap
  IFS=, read -r events no_row late pending gap < <(sql <<<"
    WITH first AS (
      SELECT account, client_id, min(ts) AS ts FROM tm_events
      WHERE account IN ('st:probe-a', 'st:probe-b') AND client_id IS NOT NULL AND kind <> 'risk_reject' GROUP BY 1, 2)
    SELECT count(*), count(*) FILTER (WHERE o.client_id IS NULL), count(*) FILTER (WHERE o.created_at >= f.ts),
           count(*) FILTER (WHERE o.status = 'pending'),
           extract(epoch FROM min(f.ts - o.created_at)) * 1000
    FROM first f LEFT JOIN $all_orders o USING (account, client_id)")
  verdict "$((${events:-0} == 0))" "write-ahead: ${events:-0} orders with events"
  equal "write-ahead: no row / row not older than the first event / row missed by it" "$no_row/$late/$pending" 0/0/0
  echo "      shortest time between row and first event: ${gap} ms (runtime clock)"
}

check_start_times() {
  local name at
  while read -r name at; do
    equal "$name started and restarts" "$(docker inspect -f '{{.State.StartedAt}} {{.RestartCount}}' "$project-$name-1")" "$at 0"
  done <<<"$started"
}

echo "image $image, commit $commit"
check_generation "$HOUR_GEN"
[ "$STOP_GEN" = "$HOUR_GEN" ] || check_generation "$STOP_GEN"
check_aa
check_write_ahead
check_start_times
if [ "$failed" -eq 0 ]; then echo "PASS"; else echo "FAILED"; fi
exit "$failed"
