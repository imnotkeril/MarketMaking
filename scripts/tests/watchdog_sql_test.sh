#!/bin/sh
# Test of the row rules of strategy-host, terminal (OPS-04) and record-mexc and of
# WATCHDOG_STOPPED (OPS-10) in scripts/watchdog.sh on a real Postgres. NEVER the live database: it writes and truncates.
# Every case runs against a scratch container, from the repository root:
#   docker run -d --name wd-scratch --memory 1g -e POSTGRES_PASSWORD=scratch \
#     -v "$PWD:/repo:ro" timescale/timescaledb:latest-pg16
#   docker exec -e WATCHDOG_TEST_SCRATCH=1 wd-scratch sh /repo/scripts/tests/watchdog_sql_test.sh
#   docker rm -f wd-scratch
set -eu
[ "${WATCHDOG_TEST_SCRATCH:-}" = 1 ] || { echo "set WATCHDOG_TEST_SCRATCH=1, on a scratch database only"; exit 1; }
here="$(cd "$(dirname "$0")" && pwd)"
T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
export PGUSER=postgres PGDATABASE=watchdog_test
psql -d postgres -qc "DROP DATABASE IF EXISTS watchdog_test" -c "CREATE DATABASE watchdog_test" 2>/dev/null
q() { psql -v ON_ERROR_STOP=1 -qAt -c "$1"; }
for f in 22_terminal 23_strategies 30_mdx; do
  psql -v ON_ERROR_STOP=1 -q -f "$here/../../migrations/202601010000$f.up.sql"
done
q "CREATE TABLE alerts (severity TEXT, kind TEXT, venue TEXT, message TEXT, ts TIMESTAMPTZ, symbol TEXT)"
mkdir "$T/bin"; printf '#!/bin/sh\nexit 0\n' > "$T/bin/wget"; chmod +x "$T/bin/wget"
export PATH="$T/bin:$PATH"

# check <entry> <alerts wanted> <what>: one poll without any delay
check() {
  rm -rf "$T/state"; q "TRUNCATE alerts"
  env WATCHDOG_STATE_DIR="$T/state" WATCHDOG_THRESHOLD_S=0 WATCHDOG_STALE_DELAY_S=0 WATCHDOG_POLLS=1 \
    WATCHDOG_TARGETS='eth|http://bot:8080|localhost:8080|ETH/USDT' WATCHDOG_ROWS="$1|-|300" WATCHDOG_STOPPED="${stopped:-}" \
    sh "$here/../watchdog.sh" > "$T/log"
  got="$(q "SELECT count(*) FROM alerts WHERE severity = 'CRITICAL'")"
  [ "$got" = "$2" ] || { echo "FAIL: $3: want $2 alerts, got $got"; cat "$T/log"; exit 1; }
  echo "ok: $3"
}
host() { check "strategy-host|st_snapshots" "$1" "$2"; }
term() { check "terminal|tm_positions" "$1" "$2"; }

# instance <id> <registered, minutes ago> <last snapshot, minutes ago>
instance() {
  q "INSERT INTO st_instances (id, strategy, config, params_hash, lifecycle, desired_state, generation, created_at, updated_at)
       VALUES ('$1', 'mm', '{}', 'x', 'paper', 'running', 1, now() - interval '9 days', now() - interval '$2 minutes');
     INSERT INTO st_events (instance, generation, ts, kind, detail) VALUES ('$1', 1, now() - interval '$2 minutes', 'restore', '{}');
     INSERT INTO st_snapshots VALUES ('$1', 1, now() - interval '$3 minutes', '{}')"
}
# The host starts: every instance is registered, only $1 gets a task.
host_start() {
  q "UPDATE st_instances SET updated_at = now() - interval '6 minutes';
     INSERT INTO st_events (instance, generation, ts, kind, detail) VALUES ('$1', 2, now() - interval '6 minutes', 'restore', '{}');
     UPDATE st_snapshots SET ts = now() WHERE instance = '$1'"
}
clean() { q "TRUNCATE st_instances, st_snapshots, st_events, st_host, tm_positions, tm_risk_days"; }

clean; host 0 "no instance at all"
clean; instance a 600 0; instance b 600 0
host 0 "all store snapshots, nobody has a signal, an order or a fill"
q "INSERT INTO tm_risk_days VALUES ('st:a', current_date, 1000, now(), 'daily loss')"
host 0 "locked for the day, still storing"
q "UPDATE st_snapshots SET ts = now() - interval '4 minutes'"
host 0 "a restart shorter than the limit"
q "UPDATE st_snapshots SET ts = now() - interval '6 minutes'"
host 1 "the host stores nothing any more"
q "UPDATE st_snapshots SET ts = now() WHERE instance = 'b'"
host 1 "one instance fell silent"
q "UPDATE st_instances SET desired_state = 'stopped', updated_at = now() - interval '7 minutes' WHERE id = 'a'"
host 0 "stopped by the owner, last snapshot after the command"

clean; instance a 600 10; instance b 600 10; host_start b
host 0 "locked or killed, so not started again with the host"
q "UPDATE st_instances SET updated_at = now() - interval '600 minutes' WHERE id = 'a'"
host 0 "its file was removed, the new host does not know it"
q "UPDATE st_snapshots SET ts = now() - interval '5 minutes 30 seconds' WHERE instance = 'b'"
host 1 "the started one falls silent after the restart"

clean; instance a 600 10; q "UPDATE st_instances SET updated_at = now() - interval '6 minutes'"
host 0 "every instance is blocked at the start"
clean; instance a 600 0; q "UPDATE st_instances SET killed = TRUE, updated_at = now() - interval '20 minutes'"
host 0 "killed, its task goes on"
q "ALTER TABLE st_snapshots RENAME TO gone"; host 1 "the table cannot be read"; q "ALTER TABLE gone RENAME TO st_snapshots"

# position <account> <saved, minutes ago>
position() { q "INSERT INTO tm_positions VALUES ('$1', 'x:$2', 0, 0, 0, 0, 0, 1, now() - interval '$2 minutes')"; }
day() { q "INSERT INTO tm_risk_days VALUES ('$1', (now() AT TIME ZONE 'UTC')::date - $2, 1000)"; }
clean; day owner 0; term 0 "never traded: the day row is enough"
position st:a 600; day st:a 0; term 0 "positions of a strategy do not count"
position owner 1; term 0 "a flat position saved a minute ago"
position owner 60; term 0 "the newest one counts"
q "UPDATE tm_positions SET updated_at = now() - interval '6 minutes' WHERE account = 'owner'"
term 1 "positions are not saved any more"
clean; day owner 2; day st:a 0; position owner 1; term 1 "the day was not stored"
clean; term 1 "nothing is stored"

mexc() { check "record-mexc-book|mdx_book" "$1" "$2"; }
# book <written, minutes ago>
book() { q "INSERT INTO mdx_book (ts, recv_ts, symbol, venue, bid_px, bid_sz, ask_px, ask_sz) VALUES (now() - interval '$1 minutes', now(), 'BTC/USDT', 'mexc', '{}', '{}', '{}', '{}')"; }
q "TRUNCATE mdx_book"; book 1; mexc 0 "the MEXC recorder stores rows"
q "TRUNCATE mdx_book"; book 6; mexc 1 "the MEXC recorder fell silent"
stopped=record-mexc; mexc 0 "silent, but stopped on purpose"
stopped=record-mexc-book; mexc 0 "stopped by the name of the check"
stopped=bot; mexc 1 "another service on the list"

echo "watchdog_sql_test: OK"
