#!/usr/bin/env bash
# F3-V02: kill and restart drills of the strategy host, with `probe` instances on live public market data, PAPER ONLY.
# Everything is its own: a scratch TimescaleDB, one strategy_host container per drill (own database, config, kill file,
# journal, test PIN, random port on 127.0.0.1). It never touches the running strategy-host, the main database or
# config/KILL. All it creates (containers, volumes, network, temp dir; names mm-scratch-f3v02*) is removed at the end,
# also on failure. The image is the one the running strategy-host uses (read only), so the drills test what runs.
#
#   v02_drills.sh                     all drills; exit 0 = all PASS, 1 = a FAIL, 2 = the drills could not run
#   V02_ONLY='killfile db_down' ...   some of: breach restart_killed killfile restart_open db_down
#   V02_BREAK=killfile ...            the kill file is written where nobody looks: the drill must FAIL (proof it can)
#   MM_ST_IMAGE=<image> ...           another build
#   V02_KEEP_LOGS=<dir> ...           copy the host logs there
# Takes about 6 minutes; needs Docker, curl, openssl and Python (standard library only).
set -uo pipefail
cd "$(dirname "$0")"

PY="${MM_PY:-E:/Main/Dev/venvs/mm-lab/Scripts/python.exe}"
[ -x "$PY" ] || PY="$(command -v python3 || command -v python)"
P=mm-scratch-f3v02
DB="$P-db"
NET="$P-net"
ALL="breach restart_killed killfile restart_open db_down"
ONLY="${V02_ONLY:-$ALL}"
BREAK="${V02_BREAK:-}"
JWT_SECRET="f3v02-scratch-$(openssl rand -hex 24)"
PIN=739154 # test PIN of the scratch hosts only
export MSYS_NO_PATHCONV=1

die() { echo "cannot run the drills: $*" >&2; exit 2; }

for d in $ONLY; do case " $ALL " in *" $d "*) ;; *) die "unknown drill $d" ;; esac; done

IMAGE="${MM_ST_IMAGE:-$(docker inspect -f '{{.Image}}' marketmaking-strategy-host-1 2>/dev/null || echo marketmaking-strategy-host)}"
docker image inspect "$IMAGE" >/dev/null 2>&1 || die "no image $IMAGE"
[ -z "$(docker ps -aq --filter "name=$P")" ] || die "containers $P* exist already"

work="$(mktemp -d)"
command -v cygpath >/dev/null && work="$(cygpath -m "$work")"

cleanup() {
  local ids
  if [ -n "${V02_KEEP_LOGS:-}" ]; then
    mkdir -p "$V02_KEEP_LOGS"
    for id in $(docker ps -a --filter "name=$P-h-" --format '{{.Names}}'); do docker logs "$id" >"$V02_KEEP_LOGS/$id.log" 2>&1; done
    cp "$work"/*.out "$work/sql.err" "$V02_KEEP_LOGS"/ 2>/dev/null
  fi
  ids="$(docker ps -aq --filter "name=$P")"
  # shellcheck disable=SC2086
  [ -z "$ids" ] || docker rm -fv $ids >/dev/null 2>&1
  for v in $(docker volume ls -q --filter "name=$P-"); do docker volume rm "$v" >/dev/null 2>&1; done
  docker network rm "$NET" >/dev/null 2>&1
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 2' INT TERM

# ------------------------------------------------------------------ helpers

sql() { # <database> <query>: rows as a|b|c; errors go to sql.err, shown when a drill fails
  docker exec -i "$DB" psql -X -q -At -v ON_ERROR_STOP=1 -U mm -d "$1" -c "$2" 2>>"$work/sql.err" | tr -d '\r'
}

db_start() { # Each host takes up to 10 connections; the 25 the image picks for 2 GB are used up by two hosts.
  docker network create "$NET" >/dev/null || die "no network"
  docker run -d --name "$DB" --network "$NET" --cpus 2 --memory 2g -e POSTGRES_USER=mm -e POSTGRES_PASSWORD=scratch \
    -e POSTGRES_DB=mm timescale/timescaledb:latest-pg16 postgres -c max_connections=100 >/dev/null || die "no scratch database"
  db_wait 90 || die "the scratch database does not answer"
}

db_wait() { # <seconds>: the image restarts itself once while it initialises, so ask over TCP
  local i
  for ((i = 0; i < $1; i++)); do
    docker exec "$DB" psql -h 127.0.0.1 -U mm -d mm -c 'select 1' >/dev/null 2>&1 && return 0
    sleep 1
  done
  return 1
}

new_database() { # <name>: empty, with the `alerts` table the host does not create itself
  sql mm "CREATE DATABASE $1" >/dev/null || die "cannot create database $1"
  cat ../../migrations/20260101000005_alerts.up.sql | docker exec -i "$DB" psql -X -q -v ON_ERROR_STOP=1 -U mm -d "$1" >/dev/null 2>&1 ||
    die "no alerts table in $1"
  sql "$1" "ALTER TABLE alerts ADD COLUMN IF NOT EXISTS symbol TEXT" >/dev/null || die "no alerts.symbol in $1"
}

instance() { # <drill> <id> <every_secs> <cancel_after_secs> <latency_ms> [limits yaml]
  cat >"$work/$1/instances/$2.yaml" <<EOF
id: $2
strategy: probe
params: { every_secs: $3, cancel_after_secs: $4, order_usd: "500" }
instruments: ["binance_usdm:BTCUSDT:perp"]
fee_tier: { binance_usdm: retail }
latency: { binance_usdm: { order_ms: $5, cancel_ms: $5 } }
${6:+limits: $6}
EOF
}

prepare() { # <drill>: config of its host; the caller adds instances
  local d="$work/$1"
  mkdir -p "$d/instances" "$d/flags"
  : >"$d/flags/notify.log"
  printf '#!/bin/sh\necho "$@" >>/drill/flags/notify.log\n' >"$d/flags/notify.sh"
  cat >"$d/strategies.yaml" <<'EOF'
execution: { mode: paper }
api: { host: 0.0.0.0, port: 8087, allowed_origins: ["http://localhost:3300"], allowed_hosts: ["localhost:8087"] }
instances_dir: /drill/instances
fees_dir: config/fees
queue: 8192
risk: { max_gross_usd: 1000000, daily_loss_pct: 0.5, kill_file: /drill/flags/KILL }
journal: { dir: /journal }
EOF
  new_database "v02_$1"
}

host_start() { # <drill>
  docker run -d --name "$P-h-$1" --network "$NET" --cpus 1 --memory 1g --restart unless-stopped -p 127.0.0.1::8087 \
    -v "$work/$1:/drill" -v "$P-j-$1:/journal" \
    -e DATABASE_URL="postgres://mm:scratch@$DB:5432/v02_$1" -e ST_CONFIG_PATH=/drill/strategies.yaml -e RUST_LOG=info \
    -e JWT_SECRET="$JWT_SECRET" -e CONTROL_PIN="$PIN" -e ST_NOTIFY_CMD="sh /drill/flags/notify.sh" \
    "$IMAGE" strategy_host >/dev/null || { echo "FAIL  $1: the host container did not start"; return 1; }
}

b64() { openssl base64 -A | tr '+/' '-_' | tr -d '='; }

token() {
  local now head body
  now="$(date +%s)"
  head="$(printf '{"alg":"HS256","typ":"JWT"}' | b64)"
  body="$(printf '{"sub":"dashboard","iat":%s,"exp":%s}' "$now" $((now + 3600)) | b64)"
  printf '%s.%s.%s' "$head" "$body" "$(printf '%s.%s' "$head" "$body" | openssl dgst -sha256 -hmac "$JWT_SECRET" -binary | b64)"
}

api() { # <drill> <method> <path> [json body]: prints "<status> <body>"
  local port
  port="$(docker port "$P-h-$1" 8087 2>/dev/null | head -n1 | sed 's/.*://' | tr -d '\r')"
  curl -s -m 5 -X "$2" -H 'Host: localhost:8087' -H "Authorization: Bearer $(token)" -H 'Content-Type: application/json' \
    ${4:+--data "$4"} -w '\n%{http_code}' "http://127.0.0.1:${port:-1}$3" 2>/dev/null |
    "$PY" -I -c 'import sys; t = sys.stdin.read().rsplit("\n", 1); print(t[-1] if len(t) > 1 else "000", t[0].strip())'
}

state() { # <drill> <id> -> "state|open_orders|open positions|reason"; "host" -> "kill_reason"
  api "$1" GET /api/st/state | "$PY" -I -c '
import json, sys
code, _, body = sys.stdin.read().partition(" ")
if code != "200":
    print("down|||"); sys.exit()
s = json.loads(body)
if sys.argv[1] == "host":
    print(s["host"]["kill_reason"] or ""); sys.exit()
for i in s["instances"]:
    if i["id"] == sys.argv[1]:
        held = sum(1 for p in i["positions"] if p["qty"] != 0)
        print("%s|%s|%s|%s" % (i["state"], i["open_orders"], held, i["reason"] or ""))
' "$2"
}

wait_for() { # <seconds> <command...>: until it succeeds
  local end=$((SECONDS + $1))
  shift
  while ((SECONDS < end)); do
    "$@" && return 0
    sleep 1
  done
  return 1
}

verdict() { # <0 = ok> <drill> <text>
  if [ "$1" -eq 0 ]; then echo "PASS  $2: $3"; else echo "FAIL  $2: $3"; fi
}

is() { # <drill> <what> <observed> <expected>
  [ "$3" = "$4" ]
  verdict $? "$1" "$2: observed '$3', expected '$4'"
}

orders() { sql "v02_$1" "SELECT count(*) FROM tm_orders WHERE account = 'st:$2'"; }
fills() { sql "v02_$1" "SELECT count(*) FROM tm_fills WHERE account = 'st:$2'"; }
open_ids() { sql "v02_$1" "SELECT string_agg(client_id, ',' ORDER BY client_id) FROM tm_orders WHERE account = 'st:$2' AND status NOT IN ('filled','cancelled','rejected')"; }
position() { sql "v02_$1" "SELECT trim_scale(coalesce(sum(qty), 0)) FROM tm_positions WHERE account = 'st:$2'"; }
fill_sum() { sql "v02_$1" "SELECT trim_scale(coalesce(sum(CASE side WHEN 'BUY' THEN qty ELSE -qty END), 0)) FROM tm_fills WHERE account = 'st:$2'"; }
killed() { sql "v02_$1" "SELECT killed FROM st_instances WHERE id = '$2'"; }
# Orders whose fill rows do not add up to filled_qty. Identical rows alone are normal: equal prints of one millisecond.
off_fills() { sql "v02_$1" "SELECT count(*) FROM tm_orders o LEFT JOIN (SELECT client_id, sum(qty) AS q FROM tm_fills WHERE account = 'st:$2' GROUP BY 1) f USING (client_id) WHERE o.account = 'st:$2' AND coalesce(f.q, 0) <> o.filled_qty"; }
alerts() { sql "v02_$1" "SELECT count(*) FROM alerts WHERE severity = 'CRITICAL' AND symbol = '$2'"; }
told() { grep -c -- "$2" "$work/$1/flags/notify.log" || true; }

running() { [ "$(state "$1" "$2" | cut -d'|' -f1)" = running ]; }
answers() { [ "$(state "$1" "$2" | cut -d'|' -f1)" != down ]; }
closed_by() { [ "$(sql "v02_$1" "SELECT count(*) FROM tm_fills WHERE account = 'st:$2' AND client_id LIKE '$2-$3-%' AND side = 'SELL'")" -gt 0 ] 2>/dev/null; }
has_orders() { [ "$(orders "$1" "$2")" -gt "${3:-0}" ] 2>/dev/null; }
has_fills() { [ "$(fills "$1" "$2")" -gt 0 ] 2>/dev/null; }
is_killed() { [ "$(killed "$1" "$2")" = t ]; }
flat() { [ "$(state "$1" "$2" | cut -d'|' -f2,3)" = '0|0' ] && [ "$(position "$1" "$2")" = 0 ] && [ -z "$(open_ids "$1" "$2")" ]; }
host_killed() { [ -n "$(state "$1" host)" ] && [ "$(state "$1" host)" != 'down|||' ]; }

started() { # <drill> <id...>: every instance running, else FAIL
  local d="$1" i
  shift
  for i in "$@"; do
    wait_for 120 running "$d" "$i" || { verdict 1 "$d" "$i did not reach running: $(state "$d" "$i")"; return 1; }
    wait_for 60 has_orders "$d" "$i" || { verdict 1 "$d" "$i sent no order in 60 s"; return 1; }
  done
}

frozen() { # <drill> <id> <seconds>: no new order in that time
  local a b
  a="$(orders "$1" "$2")"
  sleep "$3"
  b="$(orders "$1" "$2")"
  [ "$a" = "$b" ]
  verdict $? "$1" "$2 sends nothing for $3 s: $a orders before, $b after"
}

books() { # <drill> <id>: stored position = sum of fills, no fill stored twice
  is "$1" "$2 stored position = sum of fills" "$(position "$1" "$2")" "$(fill_sum "$1" "$2")"
  is "$1" "$2 orders whose fills differ from filled_qty" "$(off_fills "$1" "$2")" 0
}

# ------------------------------------------------------------------ drills

drill_breach() {
  local d=breach reason
  prepare $d
  # Drawdown limit 0.001 % of 10,000 = 0.10: the fees of the first fill and its exit break it.
  instance $d v-breach 3 2 50 '{ max_drawdown_pct: "0.00001" }'
  instance $d v-other 3 2 50
  host_start $d || return
  wait_for 120 running $d v-other || { verdict 1 $d "host did not start: $(docker logs --tail 3 $P-h-$d 2>&1)"; return; }
  if ! wait_for 240 is_killed $d v-breach; then
    verdict 1 $d "no kill in 240 s: $(state $d v-breach), $(fills $d v-breach) fills"
    return
  fi
  reason="$(sql v02_$d "SELECT kill_reason FROM st_instances WHERE id = 'v-breach'")"
  echo "$reason" | grep -qi drawdown
  verdict $? $d "killed by the breach, reason '$reason'"
  wait_for 30 flat $d v-breach
  verdict $? $d "position closed, no open order: $(state $d v-breach), position $(position $d v-breach)"
  frozen $d v-breach 15
  is $d "v-other not killed" "$(killed $d v-other)" f
  wait_for 30 has_orders $d v-other "$(orders $d v-other)"
  verdict $? $d "v-other keeps trading ($(orders $d v-other) orders)"
  is $d "critical alerts of v-breach" "$(alerts $d v-breach)" 1
  is $d "notify command calls for v-breach" "$(told $d v-breach)" 1
  books $d v-breach
}

drill_restart_killed() {
  local d=restart_killed code n
  prepare $d
  instance $d v-rk 3 2 50
  host_start $d || return
  started $d v-rk || return
  wait_for 120 has_fills $d v-rk
  code="$(api $d POST /api/st/instances/v-rk/kill '{"reason":"v02 drill"}' | cut -d' ' -f1)"
  is $d "kill over the API" "$code" 200
  wait_for 30 is_killed $d v-rk && wait_for 30 flat $d v-rk
  verdict $? $d "killed and flat before the restart: $(state $d v-rk)"
  n="$(orders $d v-rk)"
  docker restart -t 30 $P-h-$d >/dev/null
  wait_for 90 answers $d v-rk
  sleep 15
  is $d "still killed after the restart" "$(killed $d v-rk)" t
  state $d v-rk | grep -q 'kill switch'
  verdict $? $d "state after the restart: $(state $d v-rk)"
  is $d "orders after the restart" "$(orders $d v-rk)" "$n"
  is $d "clear_kill without a PIN" "$(api $d POST /api/st/instances/v-rk/clear_kill '{}' | cut -d' ' -f1)" 400
  is $d "clear_kill with a wrong PIN" "$(api $d POST /api/st/instances/v-rk/clear_kill '{"pin":"000111"}' | cut -d' ' -f1)" 403
  code="$(api $d POST /api/st/instances/v-rk/clear_kill "{\"pin\":\"$PIN\"}")"
  is $d "clear_kill with the PIN" "${code%% *}" 200
  echo "      answer: ${code#* }"
  docker restart -t 30 $P-h-$d >/dev/null
  wait_for 120 running $d v-rk && wait_for 60 has_orders $d v-rk "$n"
  verdict $? $d "trades again after the clear and a restart: $(state $d v-rk), $(orders $d v-rk) orders (was $n)"
  is $d "killed after the clear" "$(killed $d v-rk)" f
  books $d v-rk
}

drill_killfile() {
  local d=killfile i n file code
  prepare $d
  instance $d v-kf1 3 2 50
  instance $d v-kf2 3 2 50
  host_start $d || return
  started $d v-kf1 v-kf2 || return
  wait_for 120 has_fills $d v-kf1
  file="$work/$d/flags/KILL"
  [ "$BREAK" = killfile ] && file="$work/$d/flags/KILL.not-watched"
  echo "v02 drill" >"$file"
  if ! wait_for 10 host_killed $d; then
    verdict 1 $d "no host kill 10 s after the kill file: v-kf1 $(state $d v-kf1)"
    return
  fi
  state $d host | grep -q 'kill file: v02 drill'
  verdict $? $d "host killed within 10 s, reason '$(state $d host)'"
  for i in v-kf1 v-kf2; do
    wait_for 30 flat $d $i
    verdict $? $d "$i cancelled and flat: $(state $d $i), position $(position $d $i)"
  done
  frozen $d v-kf1 12
  is $d "critical alerts of the host" "$(alerts $d HOST)" 1
  is $d "notify command calls for the host" "$(told $d strategy-host)" 1
  code="$(api $d POST /api/st/clear_kill_all "{\"pin\":\"$PIN\"}")"
  is $d "clear while the file is there" "${code%% *}" 409
  rm -f "$file"
  frozen $d v-kf2 6
  host_killed $d
  verdict $? $d "removing the file does not clear the kill: '$(state $d host)'"
  # A host-wide kill is stored too.
  n="$(orders $d v-kf1)"
  docker restart -t 30 $P-h-$d >/dev/null
  wait_for 90 host_killed $d
  verdict $? $d "still killed after a restart: '$(state $d host)'"
  is $d "orders of v-kf1 after that restart" "$(orders $d v-kf1)" "$n"
  code="$(api $d POST /api/st/clear_kill_all "{\"pin\":\"$PIN\"}")"
  is $d "clear_kill_all with the PIN" "${code%% *}" 200
  echo "      answer: ${code#* }"
  docker restart -t 30 $P-h-$d >/dev/null
  wait_for 120 running $d v-kf1 && wait_for 60 has_orders $d v-kf1 "$n"
  verdict $? $d "trades again: $(state $d v-kf1), $(orders $d v-kf1) orders (was $n)"
  books $d v-kf1
  books $d v-kf2
}

holding() { [ "$(position "$1" "$2")" != 0 ] && [ -n "$(open_ids "$1" "$2")" ]; }

drill_restart_open() {
  local d=restart_open qty open id left gen
  prepare $d
  # 10 s latency: after an entry fills, its market exit is on the way for 10 s, so a position and an order are open.
  instance $d v-pos 15 14 10000
  host_start $d || return
  started $d v-pos || return
  if ! wait_for 420 holding $d v-pos; then
    verdict 1 $d "no position with an open order in 420 s ($(fills $d v-pos) fills)"
    return
  fi
  docker kill $P-h-$d >/dev/null # a crash, not a clean stop
  qty="$(position $d v-pos)"
  open="$(open_ids $d v-pos)"
  [ "$qty" != 0 ] && [ -n "$open" ]
  verdict $? $d "crashed with position $qty and open order(s) $open"
  sleep 8 # longer than stale_ms (5 s)
  docker start $P-h-$d >/dev/null
  if ! wait_for 120 running $d v-pos; then
    verdict 1 $d "not running after the restart: $(state $d v-pos)"
    return
  fi
  is $d "killed after the restart" "$(killed $d v-pos)" f
  docker logs $P-h-$d 2>&1 | grep -q 'not restored'
  verdict $(($? == 0)) $d "restore refused nothing"
  left=""
  for id in ${open//,/ }; do
    case ",$(open_ids $d v-pos)," in *",$id,"*) left="$left $id" ;; esac
  done
  [ -z "$left" ]
  verdict $? $d "pre-crash orders ended (${left:- none left open}): $(sql v02_$d "SELECT string_agg(client_id || ' ' || status || ' ' || coalesce(reason, ''), '; ') FROM tm_orders WHERE account = 'st:v-pos' AND client_id = ANY(string_to_array('$open', ','))")"
  gen="$(sql v02_$d "SELECT generation FROM st_instances WHERE id = 'v-pos'")"
  is $d "generation after the restart" "$gen" 2
  wait_for 120 closed_by $d v-pos 2
  verdict $? $d "the new run closes the restored position (fills of generation 2: $(sql v02_$d "SELECT count(*) FROM tm_fills WHERE account = 'st:v-pos' AND client_id LIKE 'v-pos-2-%'"))"
  books $d v-pos
}

drill_db_down() {
  local d=db_down t0 t1 n during health code
  prepare $d
  instance $d v-db 3 2 50
  instance $d v-stop 3 2 50
  host_start $d || return
  started $d v-db v-stop || return
  wait_for 120 has_fills $d v-db
  t0="$(sql v02_$d 'SELECT now()')"
  docker stop -t 30 "$DB" >/dev/null
  sleep 25
  # F3-38: the host lives on, says that its storage is missing, and still takes a kill.
  health="$(api $d GET /api/health | cut -c1-250)"
  case "$health" in 503*'"storage":"missing"'*) code=0 ;; *) code=1 ;; esac
  verdict $code $d "health 25 s into the outage says that storage is missing: $health"
  running $d v-db
  verdict $? $d "the API answers 25 s into the outage: $(state $d v-db)"
  is $d "host container 25 s into the outage" "$(docker inspect -f '{{.State.Status}}, restarts {{.RestartCount}}' $P-h-$d)" "running, restarts 0"
  is $d "kill by API during the outage, HTTP code" "$(api $d POST /api/st/instances/v-stop/kill '{"reason":"v02 outage"}' | cut -d' ' -f1)" 200
  sleep 5
  is $d "open orders of the killed instance 5 s later" "$(state $d v-stop | cut -d'|' -f2)" 0
  sleep 30
  docker start "$DB" >/dev/null
  db_wait 60 || { verdict 1 $d "the scratch database did not come back"; return; }
  t1="$(sql v02_$d 'SELECT now()')"
  # Orders the host decided on while the database was away (journaled ones keep their decision time).
  during="$(sql v02_$d "SELECT count(*) FROM tm_orders WHERE account = 'st:v-db' AND created_at > '$t0'::timestamptz + interval '5 s' AND created_at < '$t1'")"
  is $d "orders created from 5 s after the stop to the return of the database (60 s)" "$during" 0
  n="$(orders $d v-db)"
  wait_for 150 running $d v-db
  verdict $? $d "running again after the database is back: $(state $d v-db)"
  wait_for 90 has_orders $d v-db "$n"
  verdict $? $d "sends orders again ($(orders $d v-db), was $n)"
  is $d "restarts of the host by the restart policy" "$(docker inspect -f '{{.RestartCount}}' $P-h-$d)" 0
  is $d "generation of the instance: never started again" "$(sql v02_$d "SELECT generation FROM st_instances WHERE id = 'v-db'")" 1
  wait_for 30 is_killed $d v-stop
  verdict $? $d "the kill of the outage is stored"
  wait_for 60 flat $d v-stop
  verdict $? $d "and its position closed: $(state $d v-stop)"
  echo "      log: $(docker logs $P-h-$d 2>&1 | grep -E 'host lock|a guard task|results not stored|orders not stored' | sed 's/\x1b\[[0-9;]*m//g' | cut -c29-200 | head -n 3 | tr '\n' ' ')"
  is $d "killed after the outage" "$(killed $d v-db)" f
  docker logs $P-h-$d 2>&1 | grep -q 'not restored'
  verdict $(($? == 0)) $d "restore refused nothing"
  sleep 5
  books $d v-db
  books $d v-stop
}

# ------------------------------------------------------------------ run

echo "image $IMAGE ($(docker image inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$IMAGE" | sed -n 's/^GIT_SHA=//p')), drills: $ONLY${BREAK:+, BROKEN on purpose: $BREAK}"
db_start

run() { # <drill>: its output goes to a file, the last line says it ran to the end
  case " $ONLY " in *" $1 "*) ;; *) return 0 ;; esac
  { "drill_$1"; echo "DONE $1"; } >"$work/$1.out" 2>&1
  # Its host goes now: never more than two host containers.
  [ -z "${V02_KEEP_LOGS:-}" ] || { mkdir -p "$V02_KEEP_LOGS"; docker logs "$P-h-$1" >"$V02_KEEP_LOGS/$P-h-$1.log" 2>&1; }
  docker rm -f "$P-h-$1" >/dev/null 2>&1
}

# Two lanes, so at most two host containers at once; db_down stops the database of all, so it runs alone.
{ run breach; run restart_killed; } &
a=$!
{ run killfile; run restart_open; } &
b=$!
wait "$a" "$b"
run db_down

failed=0
for d in $ONLY; do
  echo "--- $d"
  grep -v '^DONE ' "$work/$d.out"
  grep -q "^DONE $d\$" "$work/$d.out" || { echo "FAIL  $d: the drill did not run to its end"; failed=1; }
  grep -q '^PASS' "$work/$d.out" || { echo "FAIL  $d: no check passed"; failed=1; }
  if grep -q '^FAIL' "$work/$d.out"; then failed=1; fi
done
if [ "$failed" -ne 0 ] && [ -s "$work/sql.err" ]; then
  echo "--- errors of the queries (db_down makes some on purpose)"
  sort "$work/sql.err" | uniq -c | sort -rn | head -n 5
fi
if [ "$failed" -eq 0 ]; then echo "ALL PASS"; else echo "FAILED"; fi
exit "$failed"
