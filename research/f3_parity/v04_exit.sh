#!/usr/bin/env bash
# F3-V04: phase exit on the running strategy host, PAPER ONLY. Read only: SQL in a read-only session, the captures
# mounted read-only and replayed in a container without network, docker inspect. Starts, stops and writes nothing.
#   v04_exit.sh          exit 0 = every check passed and nothing is open, 1 otherwise
# The run is counted from RUN_START, the start after the one planned restart (2026-12-26 12:28:48Z); the 9 minutes
# before it (from 12:19:47Z) are the run before that restart. From RUN_START on, the host is one process.
# Checks:
#   uptime      every instance has >= MIN_HOURS of equity rows (one a minute while it runs) since RUN_START; a gap over
#               3 min is not counted
#   process     the host was not restarted again: one restore since RUN_START, RestartCount 0
#   states      each instance runs (fresh equity row, not killed) or is locked by its own daily limit
#   kill drill  a kill and a clear seen on the live host pass. Without them the line says ACCEPTED, not PASS: the owner took
#               the drill of v02_drills.sh on the scratch copy instead (SCRATCH_DRILL_ACCEPTED; empty = reported OPEN)
#   books       stored position, fees and realized = the sums of the fills (the rule of the host); no order whose fill
#               rows add up to more or less than its filled_qty (identical rows alone are normal: equal prints)
#   digests     the captured hour of each plugin replays to the live digest
#   containers  platform, recorders, database, bot, bot-btc and the rest: not restarted or started since RUN_START
# Not checked here: `/strategies` in a browser (screenshots of a scratch host, docs/QA.md).
# Settings: RUN_START, MIN_HOURS, SCRATCH_DRILL_ACCEPTED, COMPOSE_PROJECT_NAME, MM_REPLAY_IMAGE (captures replay
# only with the build that made them, f553e9d).
set -uo pipefail
export MSYS_NO_PATHCONV=1

RUN_START="${RUN_START:-2026-12-26T12:28:48Z}"
MIN_HOURS="${MIN_HOURS:-24}"
SCRATCH_DRILL_ACCEPTED="${SCRATCH_DRILL_ACCEPTED-owner, 2026-12-27}" # who and when
INSTANCES="mm-eth mm-btc grid-sol cvd-btc pairs-eth-btc"
CAPTURED="mm-btc grid-sol cvd-btc pairs-eth-btc" # one per plugin: mm, grid, cvd_div, pairs
project="${COMPOSE_PROJECT_NAME:-marketmaking}"
image="${MM_REPLAY_IMAGE:-$(docker inspect -f '{{.Image}}' "$project-strategy-host-1")}" || exit 1
commit="$(docker image inspect -f '{{range .Config.Env}}{{println .}}{{end}}' "$image" | sed -n 's/^GIT_SHA=//p')"
commit="${commit:-unknown}"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
failed=0
accepted=""

verdict() { # <0 = ok> <text>
  if [ "$1" -eq 0 ]; then echo "PASS  $2"; else echo "FAIL  $2"; failed=1; fi
}

sql() { # one read-only query; rows as a|b|c. A failed query fails the run.
  docker exec -i -e PGOPTIONS='-c default_transaction_read_only=on' "$project-timescaledb-1" \
    sh -c 'psql -X -q -At -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB"' <<<"$1" | tr -d '\r'
}

sql 'SELECT 1' | grep -qx 1 || { echo "FAIL  no answer from the database"; exit 1; }
# With the archive of OPS-03 (scripts/ops/history) finished orders older than 2 days are not in tm_orders any more.
all_orders="$(sql "SELECT CASE WHEN to_regclass('tm_orders_all') IS NULL THEN 'tm_orders' ELSE 'tm_orders_all' END")"
echo "run from $RUN_START, now $(date -u +%FT%TZ), image commit $commit"

# ---------------------------------------------------------------- uptime, restarts
echo "--- uptime"
for i in $INSTANCES; do
  IFS='|' read -r secs gaps longest < <(sql "
    WITH t AS (SELECT ts, extract(epoch FROM ts - lag(ts) OVER (ORDER BY ts)) AS d FROM st_equity
               WHERE instance = '$i' AND ts >= '$RUN_START'),
    g AS (SELECT ts, d, count(*) FILTER (WHERE d > 180) OVER (ORDER BY ts) AS grp FROM t),
    s AS (SELECT extract(epoch FROM max(ts) - min(ts)) AS len FROM g GROUP BY grp)
    SELECT coalesce(round(sum(d) FILTER (WHERE d <= 180)), 0), count(*) FILTER (WHERE d > 180),
           coalesce((SELECT round(max(len)) FROM s), 0) FROM t")
  hours="$(awk -v s="${secs:-0}" 'BEGIN { printf "%.2f", s / 3600 }')"
  awk -v h="$hours" -v min="$MIN_HOURS" 'BEGIN { exit !(h >= min) }'
  verdict $? "uptime $i: $hours h of $MIN_HOURS h, gaps over 3 min: ${gaps:-?}, longest stretch $(awk -v s="${longest:-0}" 'BEGIN { printf "%.2f", s / 3600 }') h"
done

# One start of the host = one restore of every instance that started; mm-btc stands for the host.
echo "--- process"
starts="$(sql "SELECT string_agg(to_char(ts AT TIME ZONE 'UTC', 'MM-DD HH24:MI:SS'), ', ' ORDER BY ts) FROM st_events
  WHERE instance = 'mm-btc' AND kind = 'restore' AND ts >= '$RUN_START'")"
count="$(sql "SELECT count(*) FROM st_events WHERE instance = 'mm-btc' AND kind = 'restore' AND ts >= '$RUN_START'")"
[ "${count:-0}" = 1 ]
verdict $? "starts of the host since the start of the run: ${count:-0} (1 = the planned one), restores at ${starts:-none}"
IFS='|' read -r started restarts < <(docker inspect -f '{{.State.StartedAt}}|{{.RestartCount}}' "$project-strategy-host-1")
[[ "${started:0:16}" == "${RUN_START:0:16}" ]] && [ "$restarts" = 0 ]
verdict $? "strategy-host container: started $started, restarts $restarts"

# ---------------------------------------------------------------- states
echo "--- states"
for i in $INSTANCES; do
  IFS='|' read -r killed desired lifecycle age last lock < <(sql "
    SELECT i.killed, i.desired_state, i.lifecycle,
      coalesce((SELECT round(extract(epoch FROM now() - max(ts))) FROM st_equity WHERE instance = i.id), -1),
      coalesce((SELECT detail->>'type' FROM st_events WHERE instance = i.id AND kind = 'state' ORDER BY ts DESC, id DESC LIMIT 1), 'none'),
      coalesce((SELECT lock_reason FROM tm_risk_days WHERE account = 'st:' || i.id AND day = (now() AT TIME ZONE 'UTC')::date
                AND locked_at IS NOT NULL), '')
    FROM st_instances i WHERE i.id = '$i'")
  if [ "$killed" = f ] && [ "$desired|$lifecycle" = "running|paper" ] && [ "$last" = running ] && [ "${age:--1}" -ge 0 ] && [ "$age" -le 180 ]; then
    verdict 0 "state $i: running${lock:+, locked today: $lock}, equity row ${age} s old"
  elif [ "$killed" = f ] && [ -n "$lock" ]; then
    verdict 0 "state $i: locked by its daily limit: $lock"
  else
    verdict 1 "state $i: killed=$killed desired=$desired lifecycle=$lifecycle last state=$last equity row ${age:-?} s old"
  fi
done

# ---------------------------------------------------------------- kill / clear drill
echo "--- kill drill (live host)"
drill="$(sql "SELECT kind || ' ' || coalesce(instance, 'HOST') || ' ' || to_char(ts AT TIME ZONE 'UTC', 'MM-DD HH24:MI:SS') || ' ' || coalesce(detail->>'reason', '')
  FROM st_events WHERE ts >= '$RUN_START' AND kind IN ('kill', 'kill_cleared') AND coalesce(detail->>'reason', '') NOT LIKE 'not restored%'
  ORDER BY ts" | tr '\n' ';')"
if grep -q 'kill ' <<<"$drill" && grep -q 'kill_cleared ' <<<"$drill"; then
  verdict 0 "live kill and clear drill: $drill"
elif [ -n "$SCRATCH_DRILL_ACCEPTED" ]; then
  accepted="kill and clear drill accepted on the scratch copy ($SCRATCH_DRILL_ACCEPTED)"
  echo "ACCEPTED  $accepted, not run on the live host${drill:+; seen there: $drill}"
else
  echo "OPEN  live kill and clear drill: needs the owner (clearing takes the PIN, RUNBOOK 15.3)${drill:+; seen so far: $drill}"
  failed=1
fi

# ---------------------------------------------------------------- books
echo "--- books"
for i in $INSTANCES; do
  # Same rule as the host at a start (platform::runtime::restore): since the last `reset`, per instrument.
  wrong="$(sql "
    WITH since AS (SELECT coalesce(max(generation), 0) AS g FROM st_events WHERE instance = '$i' AND kind = 'reset'),
    f AS (SELECT instrument, sum(CASE side WHEN 'BUY' THEN qty ELSE -qty END) AS qty, round(sum(fee), 12) AS fees,
            round(sum(CASE side WHEN 'BUY' THEN -qty * price ELSE qty * price END), 12) AS cash
          FROM tm_fills, since WHERE account = 'st:$i' AND (since.g = 0 OR substring(client_id from '-([0-9]+)-[0-9]+\$')::bigint >= since.g)
          GROUP BY instrument),
    p AS (SELECT * FROM tm_positions WHERE account = 'st:$i')
    SELECT coalesce(p.instrument, f.instrument) || ' position ' || trim_scale(coalesce(p.qty, 0)) || ' fills ' || trim_scale(coalesce(f.qty, 0))
    FROM p FULL JOIN f USING (instrument)
    WHERE coalesce(p.qty, 0) <> coalesce(f.qty, 0) OR abs(coalesce(p.fees, 0) - coalesce(f.fees, 0)) > 0.000001
       OR abs(coalesce(p.realized, 0) - (coalesce(f.cash, 0) + coalesce(p.qty, 0) * coalesce(p.avg_entry, 0)) * coalesce(p.contract_size, 1)) > 0.000001")"
  n="$(sql "SELECT count(*) FROM tm_fills WHERE account = 'st:$i' AND ts >= '$RUN_START'")"
  [ -z "$wrong" ]
  verdict $? "books $i: position, fees, realized = fills ($n fills since the start of the run)${wrong:+: WRONG $wrong}"
  off="$(sql "SELECT string_agg(o.client_id || ' fills ' || trim_scale(coalesce(f.q, 0)) || ' filled_qty ' || trim_scale(o.filled_qty), ', ')
    FROM $all_orders o LEFT JOIN (SELECT client_id, sum(qty) AS q FROM tm_fills WHERE account = 'st:$i' GROUP BY 1) f USING (client_id)
    WHERE o.account = 'st:$i' AND o.created_at >= '$RUN_START' AND coalesce(f.q, 0) <> o.filled_qty")"
  [ -z "$off" ]
  verdict $? "books $i: every order of the run has fill rows that add up to its filled_qty${off:+: WRONG $off}"
done

# ---------------------------------------------------------------- digests
echo "--- digests (captured hour per plugin)"
field() { sed -n "s/^  \"$2\": \"\{0,1\}\([^\",]*\)\"\{0,1\},\{0,1\}\$/\1/p" "$1"; }

for i in $CAPTURED; do
  # The newest capture of the instance written by a start of this run.
  gens="$(sql "SELECT generation FROM st_events WHERE instance = '$i' AND kind = 'restore' AND ts >= '$RUN_START' ORDER BY ts DESC")"
  name=""
  for g in $gens; do
    if docker run --rm --network none -v "${project}_strategy_captures:/captures:ro" "$image" test -f "/captures/$i-g$g.mmcap"; then
      name="$i-g$g"
      break
    fi
  done
  if [ -z "$name" ]; then verdict 1 "digest $i: no capture of this run"; continue; fi
  docker run --rm --cpus 2 --memory 4g --network none -v "${project}_strategy_captures:/captures:ro" "$image" bash -c '
    export LC_ALL=C
    if [ "${#2}" -lt 32 ]; then len="$(printf "\\\\x%x" $((160 + ${#2})))"; else len="$(printf "\\\\xd9\\\\x%x" "${#2}")"; fi
    if ! head -c 1048576 "/captures/$1.mmcap" | grep -aqF "$(printf "git_sha$len%s" "$2")"; then
      echo "not made by the build $2 of this image: set MM_REPLAY_IMAGE to the one that made it" >&2
      exit 3
    fi
    replay --capture "/captures/$1.mmcap" --out /tmp/out >&2; code=$?
    cat /tmp/out/summary.json 2>/dev/null
    exit $code' x "$name" "$commit" >"$tmp/$name.out" 2>"$tmp/$name.err"
  code=$?
  # `replay` prints its summary on stderr like its log; take the JSON from wherever it is.
  cat "$tmp/$name.out" "$tmp/$name.err" >"$tmp/$name.all"
  digest="$(field "$tmp/$name.all" digest | head -n1)"
  live="$(field "$tmp/$name.all" live_digest | head -n1)"
  from="$(field "$tmp/$name.all" from | head -n1)"
  to="$(field "$tmp/$name.all" to | head -n1)"
  if [ -z "$digest" ] || [ -z "$from" ]; then
    verdict 1 "digest $name: replay failed ($code): $(tail -n1 "$tmp/$name.err")"
    continue
  fi
  mins=$((($(date -d "$to" +%s) - $(date -d "$from" +%s)) / 60))
  echo "      $name: $mins min, inputs $(field "$tmp/$name.all" inputs | head -n1), orders $(field "$tmp/$name.all" orders | head -n1), fills $(field "$tmp/$name.all" fills | head -n1)"
  [ "$digest" = "$live" ]
  verdict $? "digest $name: replay $digest, live ${live:-none (capture not finished)}"
  verdict $((mins < 60)) "digest $name: $mins min captured, at least 60"
done

# ---------------------------------------------------------------- containers
echo "--- containers"
for c in $project-platform-1 $project-record-mexc-1 mm-record-recorder-1 mm-record-perps $project-timescaledb-1 \
  $project-redis-1 $project-backup-1 $project-watchdog-1 $project-bot-1 $project-bot-btc-1; do
  IFS='|' read -r status started restarts < <(docker inspect -f '{{.State.Status}}|{{.State.StartedAt}}|{{.RestartCount}}' "$c" 2>/dev/null)
  if [ -z "$status" ]; then verdict 1 "container $c: not there"; continue; fi
  [[ "$started" < "$RUN_START" ]] && [ "$restarts" = 0 ]
  verdict $? "container $c: $status, started $started, restarts $restarts"
done

# ---------------------------------------------------------------- information
echo "--- information"
sql "SELECT '      orders ' || instance || ': ' || n FROM (SELECT substring(account from 4) AS instance, count(*) AS n FROM $all_orders
  WHERE account LIKE 'st:%' AND created_at >= '$RUN_START' GROUP BY 1 ORDER BY 1) x"
echo "      limits against the Q1 defaults (deposit 10000, position 5000, order 1000 [cvd, pairs: 5000], daily 3 %, drawdown 20 %; host gross 40000, daily loss 1500):"
sql "SELECT '      ' || id || ': position ' || (config->'limits'->>'max_position_usd') || ', order ' || (config->'limits'->>'max_order_usd')
  || ', daily ' || (config->'limits'->>'daily_loss_pct') || ', drawdown ' || (config->'limits'->>'max_drawdown_pct') || ', deposit ' || (config->>'deposit')
  FROM st_instances WHERE id IN ('mm-eth','mm-btc','grid-sol','cvd-btc','pairs-eth-btc') ORDER BY id"

if [ "$failed" -eq 0 ]; then echo "PASS${accepted:+, with the $accepted}"; else echo "FAILED"; fi
exit "$failed"
