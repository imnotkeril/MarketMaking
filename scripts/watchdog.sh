#!/bin/sh
# Heartbeat watchdog (S2-O07 / PROPOSALS O-07, OPS-01). Runs in the `watchdog`
# compose service (timescaledb image: busybox wget + psql; PG* come from its env).
#
# Three checks per poll; each outage writes ONE CRITICAL row into `alerts` (kind
# System) and ONE INFO row when it is over:
#  1. the database answers (WATCHDOG_THRESHOLD_S);
#  2. every service answers /api/health with HTTP 200 (WATCHDOG_THRESHOLD_S). A
#     service without its database answers 503;
#  3. every recording service still stores rows: its table has a row younger
#     than the limit in WATCHDOG_ROWS. The alert goes out once that has been
#     seen for WATCHDOG_STALE_DELAY_S, so a restart after a pause is not one.
# The dashboard filters alerts by the symbol of the bot it is talking to, so
# each alert is written under every bot symbol (a dead bot cannot show its own
# outage).
#
# WATCHDOG_TARGETS = space-separated "name|http-base|Host-header|symbol"; the
# Host header must be on the service's allowed_hosts list, symbol "-" = none.
# WATCHDOG_ROWS = space-separated "name|table|symbol|max-age-s"; `table` has a
# time column `ts`, symbol "-" = any row. The screener stores one row per 600 s
# window, so 5 minutes without a row is normal there.
#
# Notifier hook: if WATCHDOG_NOTIFY_CMD is set, it is run as
#   $WATCHDOG_NOTIFY_CMD <SEVERITY> <name> <message>
# before the DB write. Default is log-only. A Telegram notifier (F-01) plugs in
# here: mount a script, point WATCHDOG_NOTIFY_CMD at it, and read the token
# from the environment inside that script. This file never touches tokens.
#
# Test: scripts/tests/watchdog_test.sh
set -u
INTERVAL="${WATCHDOG_INTERVAL_S:-15}"
THRESHOLD="${WATCHDOG_THRESHOLD_S:-180}"
STALE_DELAY="${WATCHDOG_STALE_DELAY_S:-60}"
TARGETS="${WATCHDOG_TARGETS:-eth|http://bot:8080|localhost:8080|ETH/USDT btc|http://bot-btc:8080|localhost:8081|BTC/USDT pm-bot|http://pm-bot:8082|localhost:8082|- arb-bot|http://arb-bot:8083|localhost:8083|- screener|http://screener:8084|localhost:8084|- platform|http://platform:8085|localhost:8085|-}"
ROWS="${WATCHDOG_ROWS:-eth-book|md_book|ETH/USDT|300 eth-pnl|pnl_snapshots|ETH/USDT|300 btc-book|md_book|BTC/USDT|300 btc-pnl|pnl_snapshots|BTC/USDT|300 pm-bot|pm_pnl|-|300 arb-bot|arb_route_minute|-|300 platform|pf_book|-|300 screener|scr_samples|-|1500}"
NOTIFY="${WATCHDOG_NOTIFY_CMD:-}"
STATE_DIR="${WATCHDOG_STATE_DIR:-/tmp/watchdog}"
POLLS="${WATCHDOG_POLLS:-0}" # stop after n polls (tests); 0 = run forever
# A hung database must not stop the other checks.
export PGCONNECT_TIMEOUT=5 PGOPTIONS="-c statement_timeout=10000"
mkdir -p "$STATE_DIR"

log() { echo "$(date -u +%Y-%m-%dT%H:%M:%SZ) watchdog: $*"; }

# 0 = healthy (HTTP 200 from /api/health), 1 = unreachable / not 200.
probe() { # base host
  wget -q -T 5 -O /dev/null --header "Host: $2" "$1/api/health" 2>/dev/null
}

sql() { psql -v ON_ERROR_STOP=1 -qAt -c "$1" 2>/dev/null; }

sql_escape() { printf '%s' "$1" | sed "s/'/''/g"; }

# A symbol goes into SQL text, so only [A-Z0-9/]+ is accepted (S2R-11).
valid_symbol() {
  case "$1" in
    "" | *[!A-Z0-9/]*) return 1 ;;
    *) return 0 ;;
  esac
}

# A WATCHDOG_ROWS entry goes into SQL text as well.
valid_rows() { # table symbol max-age
  case "$1" in "" | *[!a-z0-9_]*) return 1 ;; esac
  case "$3" in "" | *[!0-9]*) return 1 ;; esac
  [ "$2" = "-" ] || valid_symbol "$2"
}

# 0 = the table has a row younger than the limit. A failing query counts as
# stale: the database was just seen to answer, so the table is not usable.
rows_fresh() { # table symbol max-age
  and=""; [ "$2" = "-" ] || and=" AND symbol = '$2'"
  [ "$(sql "SELECT EXISTS(SELECT 1 FROM $1 WHERE ts > now() - interval '$3 seconds'$and)")" = "t" ]
}

# insert_alert <severity> <message> [marker-prefix]
# One row per bot symbol. Returns 0 when every row is written, 1 when any insert
# failed. With a marker prefix, each written symbol leaves a "<prefix>.<symbol>"
# marker so a retry on the next poll only writes the rows still missing (S2R-11).
insert_alert() {
  sev="$1"; msg="$(sql_escape "$2")"; prefix="${3:-}"
  rc=0
  for sym in $ALL_SYMBOLS; do
    mark=""
    if [ -n "$prefix" ]; then
      mark="$prefix.$(printf '%s' "$sym" | tr '/' '_')"
      [ -f "$mark" ] && continue
    fi
    if sql "INSERT INTO alerts (severity, kind, venue, message, ts, symbol) VALUES ('$sev', 'System', NULL, '$msg', now(), '$sym')" >/dev/null; then
      [ -n "$mark" ] && : > "$mark"
    else
      log "WARN: alert insert failed for symbol $sym (DB unreachable?), will retry"
      rc=1
    fi
  done
  return $rc
}

notify() { # severity name message
  log "$1 [$2] $3"
  if [ -n "$NOTIFY" ]; then
    # shellcheck disable=SC2086
    $NOTIFY "$1" "$2" "$3" || log "WARN: notifier failed"
  fi
}

# State of one outage, files "$STATE_DIR/<key>.*": .down = epoch of the first
# failure, .notified = the alert text once the notifier ran, .written.<symbol> =
# row stored, .alerted = all rows stored.
# failing <key> <name> <delay-s> <what is wrong>
failing() {
  f="$STATE_DIR/$1"
  [ -f "$f.down" ] || { echo "$now" > "$f.down"; log "WARN: $2: $4, counting"; }
  since=$(cat "$f.down")
  [ $((now - since)) -ge "$3" ] || return 0
  [ -f "$f.alerted" ] && return 0
  if [ ! -f "$f.notified" ]; then
    echo "Watchdog: $2: $4 (seen since $(date -u -d "@$since" +%Y-%m-%dT%H:%M:%SZ))" > "$f.notified"
    notify CRITICAL "$2" "$(cat "$f.notified")"
  fi
  insert_alert CRITICAL "$(cat "$f.notified")" "$f.written" && : > "$f.alerted"
  return 0
}

# passing <key> <name> <what is fine again>
passing() {
  f="$STATE_DIR/$1"
  [ -f "$f.down" ] || return 0
  if [ -f "$f.notified" ]; then
    # An outage of the database itself: its CRITICAL rows could not be stored.
    [ -f "$f.alerted" ] || insert_alert CRITICAL "$(cat "$f.notified")" "$f.written" || return 0
    text="Watchdog: $2: $3 after $((now - $(cat "$f.down")))s"
    insert_alert INFO "$text"
    notify INFO "$2" "$text"
  fi
  for x in "$f.down" "$f.notified" "$f.alerted" "$f.written".*; do [ -f "$x" ] && unlink "$x"; done
  return 0
}

ALL_SYMBOLS=""
for t in $TARGETS; do
  s="${t##*|}"
  [ "$s" = "-" ] && continue
  valid_symbol "$s" || { log "WARN: ignoring target with invalid symbol: ${t%%|*}"; continue; }
  case " $ALL_SYMBOLS " in *" $s "*) ;; *) ALL_SYMBOLS="$ALL_SYMBOLS $s" ;; esac
done
[ -n "$ALL_SYMBOLS" ] || log "WARN: no target has a symbol, alerts are only logged"

log "started: threshold=${THRESHOLD}s stale_delay=${STALE_DELAY}s interval=${INTERVAL}s targets=$TARGETS rows=$ROWS"
n=0
while :; do
  now=$(date +%s)
  db=down
  if sql "SELECT 1" >/dev/null; then
    db=up
    passing database database "answers again"
  else
    failing database database "$THRESHOLD" "does not answer, nothing is stored"
  fi

  for t in $TARGETS; do
    name="${t%%|*}"; rest="${t#*|}"
    base="${rest%%|*}"; rest="${rest#*|}"
    host="${rest%%|*}"; sym="${rest#*|}"
    [ "$sym" = "-" ] || valid_symbol "$sym" || continue
    if probe "$base" "$host"; then
      passing "$name" "$name" "healthy again"
    else
      failing "$name" "$name" "$THRESHOLD" "/api/health is not 200; process dead or its database missing"
    fi
  done

  # Without the database every row check would only repeat its alert.
  if [ "$db" = up ]; then
    for t in $ROWS; do
      name="${t%%|*}"; rest="${t#*|}"
      table="${rest%%|*}"; rest="${rest#*|}"
      sym="${rest%%|*}"; age="${rest#*|}"
      valid_rows "$table" "$sym" "$age" || { log "WARN: ignoring invalid rows entry: $name"; continue; }
      if rows_fresh "$table" "$sym" "$age"; then
        passing "rows-$name" "$name" "stores rows in $table again"
      else
        failing "rows-$name" "$name" "$STALE_DELAY" "no new row in $table for more than ${age}s"
      fi
    done
  fi

  n=$((n + 1))
  [ "$POLLS" -gt 0 ] && [ "$n" -ge "$POLLS" ] && exit 0
  sleep "$INTERVAL"
done
