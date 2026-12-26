#!/bin/sh
# Test of scripts/watchdog.sh without a network or a database: `wget` and `psql`
# are stubs on PATH. The SQL rules of strategy-host and terminal are tested by
# watchdog_sql_test.sh. Run: sh scripts/tests/watchdog_test.sh
# - wget succeeds unless "$T/down.<port>" exists (service dead or HTTP 503);
# - psql fails while "$T/db_down" exists, answers `f` to a row check whose table
#   is listed in "$T/stale", and appends every INSERT to "$T/alerts".
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
T="$(mktemp -d)"
trap 'rm -rf "$T"' EXIT
mkdir "$T/bin"
cat > "$T/bin/wget" <<'STUB'
#!/bin/sh
for a in "$@"; do url="$a"; done
port="${url##*:}"; port="${port%%/*}"
[ ! -f "$T/down.$port" ]
STUB
cat > "$T/bin/psql" <<'STUB'
#!/bin/sh
for a in "$@"; do sql="$a"; done
[ ! -f "$T/db_down" ] || exit 2
case "$sql" in
  INSERT*) echo "$sql" >> "$T/alerts" ;;
  *EXISTS*)
    for t in $(cat "$T/stale"); do
      case "$sql" in *"FROM $t "*) echo f; exit 0 ;; esac
    done
    echo t ;;
esac
STUB
chmod +x "$T/bin/wget" "$T/bin/psql"
export T PATH="$T/bin:$PATH"

reset() { rm -rf "$T/state" "$T"/down.* "$T/db_down"; : > "$T/alerts"; : > "$T/stale"; : > "$T/notes"; }
# polls the watchdog once with both delays at 0 s; extra VAR=value arguments win
poll() {
  env WATCHDOG_STATE_DIR="$T/state" WATCHDOG_THRESHOLD_S=0 WATCHDOG_STALE_DELAY_S=0 WATCHDOG_INTERVAL_S=0 \
    WATCHDOG_POLLS=1 WATCHDOG_NOTIFY_CMD="sh $T/notify" "$@" sh "$here/../watchdog.sh" > "$T/log"
}
printf '%s\n' 'echo "$1 $2" >> "$T/notes"' > "$T/notify"
fail() { echo "FAIL: $1"; cat "$T/alerts" "$T/notes" "$T/log"; exit 1; }
count() { grep -c "$1" "$2" || true; }
# expect <n> <pattern> <file> <what>
expect() { got="$(count "$2" "$T/$3")"; [ "$got" = "$1" ] || fail "$4: want $1, got $got"; }

reset; poll; poll
expect 0 . alerts "all healthy"
expect 0 . notes "all healthy"

# Every recording service is watched, one alert per outage, shown under both bots.
for p in 8082 8083 8084 8085 8086 8087; do
  reset; : > "$T/down.$p"; poll; poll
  expect 2 CRITICAL alerts "port $p down"
  expect 1 "CRITICAL" notes "port $p down"
  unlink "$T/down.$p"; poll; poll
  expect 2 INFO alerts "port $p recovered"
done
reset; : > "$T/down.8080"; poll WATCHDOG_TARGETS='eth|http://bot:8080|localhost:8080|ETH/USDT btc|http://bot-btc:8081|localhost:8081|BTC/USDT'
expect 1 "CRITICAL.*'ETH/USDT')" alerts "bot down, own symbol"
expect 1 "CRITICAL.*'BTC/USDT')" alerts "bot down, mirrored"

# No new rows although every health answer is 200.
for t in md_book pnl_snapshots pf_book scr_samples arb_route_minute pm_pnl tm_positions st_snapshots; do
  reset; echo "$t" > "$T/stale"; poll; poll
  case "$t" in md_book | pnl_snapshots) n=2 ;; *) n=1 ;; esac
  expect "$n" CRITICAL notes "$t stale"
  expect $((n * 2)) "CRITICAL.*$t" alerts "$t stale"
  : > "$T/stale"; poll
  expect $((n * 2)) INFO alerts "$t rows back"
done

# A short gap (service restart) is not an alert yet.
reset; echo pf_book > "$T/stale"; poll WATCHDOG_STALE_DELAY_S=60
expect 0 . alerts "stale for less than the delay"
for t in tm_positions st_snapshots; do
  reset; echo "$t" > "$T/stale"; poll WATCHDOG_THRESHOLD_S=180
  expect 0 . alerts "$t stale for less than the threshold"
done

# Database down: the notifier runs at once, the rows follow when it is back.
reset; : > "$T/db_down"; poll; poll
expect 1 "CRITICAL database" notes "database down"
expect 1 . notes "database down: one notice, no row checks"
expect 0 . alerts "database down"
unlink "$T/db_down"; poll
expect 2 CRITICAL alerts "database back: late rows"
expect 2 INFO alerts "database back"
poll
expect 4 . alerts "database back: no repeats"

# File recorders: real folders, the age comes from the files' modification time.
today="$(date -u +%Y%m%d)"
yesterday="$(date -u -d "@$(($(date +%s) - 86400))" +%Y%m%d)"
files="perps|$T/perps|300 spot|$T/spot|300"
old() { touch -d "@$(($(date +%s) - 600))" "$1"; }
recorders() { rm -rf "$T/perps" "$T/spot"; mkdir -p "$T/perps/$today" "$T/spot/$yesterday"
  : > "$T/perps/$today/a.jsonl.zst"; : > "$T/spot/$yesterday/b.jsonl.zst"; }

reset; recorders; poll WATCHDOG_FILES="$files"; poll WATCHDOG_FILES="$files"
expect 0 . alerts "fresh recorders (today's and yesterday's folder)"
expect 0 . notes "fresh recorders"
old "$T/perps/$today/a.jsonl.zst"; : > "$T/perps/meta-$today.jsonl"
poll WATCHDOG_FILES="$files"; poll WATCHDOG_FILES="$files"
expect 1 "CRITICAL perps" notes "stale recorder: one alert"
expect 1 . notes "stale recorder: only that one"
expect 2 "CRITICAL.*no data file" alerts "stale recorder rows"
: > "$T/perps/$today/a.jsonl.zst"; poll WATCHDOG_FILES="$files"; poll WATCHDOG_FILES="$files"
expect 1 "INFO perps" notes "recorder back: one recovery"
expect 2 INFO alerts "recorder back rows"

reset; recorders; poll WATCHDOG_FILES="gone|$T/nowhere|300"
expect 1 "CRITICAL gone" notes "missing data folder"
reset; recorders; old "$T/perps/$today/a.jsonl.zst"
poll WATCHDOG_FILES="$files" WATCHDOG_STALE_DELAY_S=60
expect 0 . alerts "files stale for less than the delay"

# Recorder tables of record-mexc.
for t in mdx_book mdx_trades; do
  reset; echo "$t" > "$T/stale"; poll; poll
  expect 1 "CRITICAL record-mexc" notes "$t stale"
  : > "$T/stale"; poll
  expect 1 "INFO record-mexc" notes "$t rows back"
done

# Stopped on purpose: no alert from health, rows or files.
reset; recorders; old "$T/perps/$today/a.jsonl.zst"
: > "$T/down.8080"; : > "$T/down.8081"; : > "$T/down.8084"
printf '%s\n' md_book pnl_snapshots scr_samples mdx_book mdx_trades > "$T/stale"
two='eth|http://bot:8080|localhost:8080|ETH/USDT btc|http://bot-btc:8081|localhost:8081|BTC/USDT screener|http://screener:8084|localhost:8084|-'
for p in 1 2; do
  poll WATCHDOG_TARGETS="$two" WATCHDOG_FILES="$files" WATCHDOG_STOPPED="bot,bot-btc screener record-mexc perps"
done
expect 0 . alerts "stopped services"
expect 0 . notes "stopped services"
# Only the listed ones are silent.
poll WATCHDOG_TARGETS="$two" WATCHDOG_FILES="$files" WATCHDOG_STOPPED="bot screener record-mexc"
expect 1 "CRITICAL btc$" notes "bot-btc not listed"
expect 1 "CRITICAL btc-book" notes "bot-btc rows not listed"
expect 1 "CRITICAL perps" notes "recorder not listed"
expect 0 "CRITICAL eth" notes "bot still listed"

echo "watchdog_test: OK"
