#!/usr/bin/env bash
# F3-V03 / L4 live parity: strategy-host instances mm-eth / mm-btc vs the old bot / bot-btc on the same UTC windows.
# READ ONLY: one SELECT per pair (psql default_transaction_read_only=on); no container is touched except `docker exec ... psql`.
#   bash research/f3_parity/live.sh            # tables only
#   bash research/f3_parity/live.sh --gate     # + verdict, exit 0 PASS / 1 FAIL / 3 WAITING for windows
# Env: T_FROM (default 2026-12-14T09:25:00Z, first start of mm-eth/mm-btc), T_TO (default now), PAIRS (default "ETH BTC"),
#      THR (orders per 5 min per side to count as active, default 50), MIN_H (min hours of a window, 1), MAX_H (6).
# Tolerances (docs/plan.md, F3 parity table, level L4): orders/h +-10 %, fills/h +-20 %, edge +-0.5 bps. Fixed, not tuned.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
gate=0; [ "${1:-}" = "--gate" ] && gate=1
T_FROM="${T_FROM:-2026-12-14T09:25:00Z}"; T_TO="${T_TO:-$(date -u +%Y-%m-%dT%H:%M:%SZ)}"
PAIRS="${PAIRS:-ETH BTC}"; THR="${THR:-50}"; MIN_H="${MIN_H:-1}"; MAX_H="${MAX_H:-6}"
TOL_ORD=10; TOL_FILL=20; TOL_EDGE=0.5
# old bot restarts inside the span (their bucket is bridged): bot-btc 2026-12-14 03:02 is before the span, bot 2026-12-16 02:03:29
OLD_RESTARTS="${OLD_RESTARTS:-{2026-12-16T02:03:29Z}}"
iso='^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z$'
[[ "$T_FROM" =~ $iso && "$T_TO" =~ $iso ]] || { echo "T_FROM/T_TO must be YYYY-MM-DDTHH:MM:SSZ" >&2; exit 2; }
[[ "$THR" =~ ^[0-9]+$ && "$MIN_H" =~ ^[0-9.]+$ && "$MAX_H" =~ ^[0-9.]+$ ]] || { echo "bad THR/MIN_H/MAX_H" >&2; exit 2; }
db="$(docker ps --filter name=timescaledb --format '{{.Names}}' | head -1)"
[ -n "$db" ] || { echo "timescaledb container not running" >&2; exit 2; }
psq() { docker exec -i -e PGOPTIONS='-c default_transaction_read_only=on' "$db" sh -c 'psql -U "$POSTGRES_USER" -d "${POSTGRES_DB:-$POSTGRES_USER}" -X -q -A -t -F "|" -v ON_ERROR_STOP=1 "$@"' sh "$@"; }

all_orders="$(psq -c "select case when to_regclass('tm_orders_all') is null then 'tm_orders' else 'tm_orders_all' end")"

echo "L4 live parity  span ${T_FROM} .. ${T_TO}  active = >= ${THR} orders per 5 min on both sides; windows ${MIN_H}-${MAX_H} h"
echo "tolerances: orders/h +-${TOL_ORD} %, fills/h +-${TOL_FILL} %, edge +-${TOL_EDGE} bps (edge = common reference: mean mid of 3 venues at fill time)"
rc=0; waiting=0; failed=0; passed=0; blocked=0
for sym in $PAIRS; do
  case "$sym" in ETH) pair=ETH/USDT; inst=mm-eth; old=bot;; BTC) pair=BTC/USDT; inst=mm-btc; old=bot-btc;; *) echo "unknown pair $sym" >&2; exit 2;; esac
  echo; echo "=== $inst (strategy-host) vs $old ($pair) ==="
  # current state of both sides (why a pair may have no windows)
  new_state="$(psq -c "select 'killed='||killed||' desired='||desired_state||coalesce(' kill: '||kill_reason,'') from st_instances where id='$inst'")"
  new_last="$(psq -c "select to_char(max(created_at),'YYYY-MM-DD\"T\"HH24:MI\"Z\"') from $all_orders where account='st:$inst'")"
  new_ev="$(psq -c "select kind||' '||to_char(ts,'MM-DD HH24:MI')||' '||left(coalesce(detail->>'reason',detail->>'type',''),110) from st_events where instance='$inst' order by id desc limit 1")"
  old_kill="$(psq -c "select 'persisted kill since '||to_char(killed_at,'MM-DD HH24:MI\"Z\"')||': '||reason from kill_state where symbol='$pair'")"
  old_last="$(psq -c "select to_char(max(ts),'YYYY-MM-DD\"T\"HH24:MI\"Z\"') from order_events where symbol='$pair'")"
  echo "new: ${new_state:-no instance row}; last order ${new_last:-none}; last event: ${new_ev:-none}"
  echo "old: ${old_kill:-no persisted kill}; last order ${old_last:-none}"
  out="$(psq -v sym="$pair" -v inst="$inst" -v t_from="$T_FROM" -v t_to="$T_TO" -v thr="$THR" -v min_h="$MIN_H" -v max_h="$MAX_H" \
        -v old_restarts="$OLD_RESTARTS" -f - < "$here/live.sql")"
  echo "$out" | awk -F'|' '
    $1=="span" { printf "span %s .. %s = %s h in 5-min buckets\n", $3, $4, $5 }
    $1=="skip" { printf "restart buckets: %s, left out of the counts (%s h)\n", $17, $5 }
    $1=="halt" { n++; h+=$5; line[n]=sprintf("  halted/not both active  %s .. %s  %5.2f h  (%s side(s) inactive)", $3, $4, $5, ($17)) }
    END { printf "halted time excluded: %.2f h in %d run(s)\n", h, n; for (i=1;i<=n;i++) print line[i] }'
  printf '%-3s %-18s %-18s %5s | %9s %9s %5s | %8s %8s %5s | %7s %7s | %6s %6s %5s | %6s %6s | %s\n' win from to hours ord/h_old ord/h_new d% fill/h_old fill/h_new d% usd/h_old usd/h_new edge_old edge_new d mo5_old mo5_new verdict
  nwin=0; npass=0
  while IFS='|' read -r kind win tf tt hrs oo on fo fn uo un eo en eno mo mn note; do
    [ "$kind" = "win" ] || continue
    nwin=$((nwin+1))
    v="$(awk -v oo="$oo" -v on="$on" -v fo="$fo" -v fn="$fn" -v eo="$eo" -v en="$en" -v to="$TOL_ORD" -v tf="$TOL_FILL" -v te="$TOL_EDGE" 'BEGIN{
      d1=(oo>0)?(on/oo-1)*100:999; d2=(fo>0)?(fn/fo-1)*100:999; d3=(eo==""||en=="")?999:en-eo;
      ok=(d1<=to&&d1>=-to&&d2<=tf&&d2>=-tf&&d3<=te&&d3>=-te);
      printf "%.1f %.1f %.2f %s", d1, d2, d3, (ok?"inside":"OUTSIDE") }')"
    read -r d1 d2 d3 vv <<<"$v"
    [ "$vv" = inside ] && npass=$((npass+1))
    printf '%-3s %-18s %-18s %5s | %9s %9s %5s | %8s %8s %5s | %7s %7s | %6s %6s %5s | %6s %6s | %s\n' "$win" "$tf" "$tt" "$hrs" "$oo" "$on" "$d1" "$fo" "$fn" "$d2" "$uo" "$un" "$eo" "$en" "$d3" "$mo" "$mn" "$vv"
  done <<<"$out"
  [ "$nwin" -gt 0 ] || echo "(no window: no span of >= ${MIN_H} h with both sides active)"
  if [ "$nwin" -ge 3 ]; then
    if [ "$npass" -eq "$nwin" ]; then echo "pair $inst: PASS ($nwin windows, all inside)"; passed=$((passed+1))
    else echo "pair $inst: FAIL ($npass of $nwin windows inside)"; failed=$((failed+1)); fi
  else
    waiting=$((waiting+1))
    echo "pair $inst: WAITING for windows: $nwin of 3 exist"
    # both sides must run again: say why not
    if [ -n "$old_kill" ] && [ "$(echo "$new_state" | grep -c 'killed=true')" -gt 0 ]; then
      echo "  blocked: owner PIN (new side holds a stored kill, old side holds a persisted kill; neither can be cleared by an agent)"; blocked=$((blocked+1))
    elif [ -n "$old_kill" ]; then
      echo "  blocked: owner PIN for the OLD side ($old); the new side is not the problem"; blocked=$((blocked+1))
    elif [ "$(echo "$new_state" | grep -c 'killed=true')" -gt 0 ]; then
      echo "  blocked: owner PIN for the NEW side ($inst stored kill)"; blocked=$((blocked+1))
    fi
    if [ "$(echo "$new_ev" | grep -c '^position_left')" -gt 0 ] && [ "$(echo "$new_state" | grep -c 'killed=false')" -gt 0 ]; then
      echo "  $inst is not started (last event position_left): it needs a strategy-host restart by the owner/orchestrator (not done here)"
    fi
    echo "  next window: only when both sides trade again; a 3rd window needs >= ${MIN_H} h of both active, so earliest = restart time + ${MIN_H} h (+ up to ${MAX_H} h per window)"
  fi
done
echo
if [ "$failed" -gt 0 ]; then verdict="FAIL"; rc=1
elif [ "$passed" -gt 0 ] && [ "$waiting" -eq 0 ]; then verdict="PASS"
elif [ "$passed" -gt 0 ]; then verdict="PASS (pairs with >= 3 windows only; the others are waiting/blocked, listed above)"
else verdict="WAITING for windows"; rc=3; fi
echo "L4 verdict: $verdict"
[ "$gate" -eq 1 ] && exit "$rc"
exit 0
