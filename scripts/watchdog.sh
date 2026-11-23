#!/bin/sh
# Heartbeat watchdog (S2-O07 / PROPOSALS O-07). Runs in the `watchdog` compose
# service (timescaledb image: busybox wget + psql; PG* come from its env).
#
# Polls each bot's /api/health. When a target is unreachable (no HTTP 200) for
# longer than WATCHDOG_THRESHOLD_S it writes ONE CRITICAL row into `alerts`
# (kind System) per outage, and ONE INFO row when it answers again. The row is
# written with the dead bot's symbol and mirrored under the other targets'
# symbols, because the dashboard filters alerts by the symbol of the bot it is
# talking to (a dead bot cannot show its own outage).
#
# Targets: WATCHDOG_TARGETS = space-separated "name|http-base|Host-header|symbol".
# The Host header must be on the bot's allowed_hosts list (default has
# localhost:8080 / localhost:8081).
#
# Notifier hook: if WATCHDOG_NOTIFY_CMD is set, it is run as
#   $WATCHDOG_NOTIFY_CMD <SEVERITY> <target-name> <message>
# after the DB write. Default is log-only. A Telegram notifier (F-01) plugs in
# here: mount a script, point WATCHDOG_NOTIFY_CMD at it, and read the token
# from the environment inside that script. This file never touches tokens.
set -u
INTERVAL="${WATCHDOG_INTERVAL_S:-15}"
THRESHOLD="${WATCHDOG_THRESHOLD_S:-180}"
TARGETS="${WATCHDOG_TARGETS:-eth|http://bot:8080|localhost:8080|ETH/USDT btc|http://bot-btc:8080|localhost:8081|BTC/USDT}"
NOTIFY="${WATCHDOG_NOTIFY_CMD:-}"
STATE_DIR="${WATCHDOG_STATE_DIR:-/tmp/watchdog}"
mkdir -p "$STATE_DIR"

log() { echo "$(date -u +%Y-%m-%dT%H:%M:%SZ) watchdog: $*"; }

# 0 = healthy (HTTP 200 from /api/health), 1 = unreachable / not 200.
probe() { # base host
  wget -q -T 5 -O /dev/null --header "Host: $2" "$1/api/health" 2>/dev/null
}

sql_escape() { printf '%s' "$1" | sed "s/'/''/g"; }

# insert_alert <severity> <message> <own-symbol> <other-symbols>
insert_alert() {
  sev="$1"; msg="$(sql_escape "$2")"; own="$3"; others="$4"
  for sym in $own $others; do
    psql -v ON_ERROR_STOP=1 -qAt -c "INSERT INTO alerts (severity, kind, venue, message, ts, symbol) VALUES ('$sev', 'System', NULL, '$msg', now(), '$sym')" >/dev/null 2>&1 \
      || log "WARN: alert insert failed for symbol $sym (DB unreachable?)"
  done
}

notify() { # severity name message
  log "$1 [$2] $3"
  if [ -n "$NOTIFY" ]; then
    # shellcheck disable=SC2086
    $NOTIFY "$1" "$2" "$3" || log "WARN: notifier failed"
  fi
}

ALL_SYMBOLS=""
for t in $TARGETS; do
  s="${t##*|}"; ALL_SYMBOLS="$ALL_SYMBOLS $s"
done

log "started: threshold=${THRESHOLD}s interval=${INTERVAL}s targets=$TARGETS"
while :; do
  now=$(date +%s)
  for t in $TARGETS; do
    name="${t%%|*}"; rest="${t#*|}"
    base="${rest%%|*}"; rest="${rest#*|}"
    host="${rest%%|*}"; sym="${rest#*|}"
    down="$STATE_DIR/$name.down"     # file holds epoch of first failure
    fired="$STATE_DIR/$name.alerted" # exists while the outage is already alerted
    others=""
    for s in $ALL_SYMBOLS; do [ "$s" != "$sym" ] && others="$others $s"; done

    if probe "$base" "$host"; then
      if [ -f "$fired" ]; then
        since=$(cat "$down" 2>/dev/null || echo "$now")
        msg="Watchdog: $name bot ($sym) is reachable again after $((now - since))s outage"
        insert_alert INFO "$msg" "$sym" "$others"
        notify INFO "$name" "$msg"
      fi
      for f in "$down" "$fired"; do [ -f "$f" ] && unlink "$f"; done
    else
      [ -f "$down" ] || { echo "$now" > "$down"; log "WARN: $name unreachable, counting"; }
      since=$(cat "$down")
      if [ $((now - since)) -ge "$THRESHOLD" ] && [ ! -f "$fired" ]; then
        msg="Watchdog: $name bot ($sym) health unreachable for $((now - since))s (> ${THRESHOLD}s); process or host may be dead"
        # Mark first so a failing DB cannot cause a retry storm of duplicates.
        : > "$fired"
        insert_alert CRITICAL "$msg" "$sym" "$others"
        notify CRITICAL "$name" "$msg"
      fi
    fi
  done
  sleep "$INTERVAL"
done
