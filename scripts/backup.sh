#!/bin/sh
# Daily pg_dump -Fc of the MM database; keeps the newest KEEP files.
#   sh scripts/backup.sh        one dump now
#   sh scripts/backup.sh loop   dump every day at BACKUP_AT_UTC (default 03:15)
# Runs inside the `backup` compose service (PGHOST/PGUSER/PGPASSWORD/PGDATABASE
# come from its environment). Output dir: BACKUP_DIR (default /backups).
set -eu
DIR="${BACKUP_DIR:-/backups}"
KEEP="${BACKUP_KEEP:-7}"
AT="${BACKUP_AT_UTC:-03:15}"

run_once() {
  mkdir -p "$DIR"
  f="$DIR/mm_$(date -u +%Y%m%dT%H%M%SZ).dump"
  # Dump to a temp name, rename only when complete, so a crash never leaves a
  # truncated file that looks like a backup.
  if pg_dump -Fc -f "$f.part"; then
    mv "$f.part" "$f"
    echo "backup ok: $f ($(stat -c %s "$f") bytes)"
  else
    rm -f "$f.part"
    echo "backup FAILED" >&2
    return 1
  fi
  ls -1t "$DIR"/mm_*.dump 2>/dev/null | tail -n +"$((KEEP + 1))" | while read -r old; do
    rm -f "$old" && echo "pruned: $old"
  done
}

if [ "${1:-}" = "loop" ]; then
  while :; do
    now=$(date -u +%s)
    target=$(date -u -d "$(date -u +%Y-%m-%d) $AT:00" +%s)
    [ "$target" -le "$now" ] && target=$((target + 86400))
    echo "next backup in $((target - now)) s (at $AT UTC)"
    sleep "$((target - now))"
    run_once || true
  done
else
  run_once
fi
