#!/usr/bin/env bash
# F3-01 data freeze (see README.md):
#   freeze.sh size     estimated bytes of the windows in the source tables (read only)
#   freeze.sh run      copy the missing windows into schema `golden` (one transaction, safe to re-run)
#   freeze.sh verify   golden still equals its manifest, and the source while the source still has the rows
set -euo pipefail
cd "$(dirname "$0")"
windows=../s3_backtest/windows.txt

# psql inside the container; its own POSTGRES_* env holds the credentials.
db() {
  docker compose --project-directory ../.. exec -T timescaledb \
    sh -c 'exec psql -X -q -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB" "$@"' psql "$@"
}

windows_sql() {
  echo "CREATE TEMP TABLE freeze_windows (label text, t_from timestamptz, t_to timestamptz);"
  while read -r label from to; do
    [[ -z "$label" || "$label" == \#* ]] && continue
    echo "INSERT INTO freeze_windows VALUES ('$label', '$from', '$to');"
  done < <(tr -d '\r' <"$windows")
}

case "${1:-}" in
  size)
    { windows_sql; cat <<'SQL'
SELECT w.label, t.tbl, t.n, pg_size_pretty(t.b) AS size
FROM freeze_windows w CROSS JOIN LATERAL (
  SELECT 'md_book' AS tbl, count(*) n, sum(pg_column_size(m.*)) b FROM md_book m WHERE ts >= w.t_from - interval '1 hour' AND ts < w.t_to
  UNION ALL
  SELECT 'md_trades', count(*), sum(pg_column_size(m.*)) FROM md_trades m WHERE ts >= w.t_from - interval '1 hour' AND ts < w.t_to
  UNION ALL
  SELECT 'signals', count(*), sum(pg_column_size(m.*)) FROM signals m WHERE ts >= w.t_from - interval '1 hour' AND ts < w.t_to
) t ORDER BY w.t_from, t.tbl;
SQL
    } | db
    ;;
  run)
    { windows_sql; cat freeze.sql; } | db -1
    db -c "ANALYZE golden.md_book" -c "ANALYZE golden.md_trades" -c "ANALYZE golden.signals"
    db -c "SELECT tbl, count(*) parts, sum(n_rows) n_rows, pg_size_pretty(pg_total_relation_size(('golden.' || tbl)::regclass)) size FROM golden.manifest GROUP BY tbl ORDER BY tbl"
    ;;
  verify)
    out="$(db -At -F' ' <<'SQL'
SELECT m.label, m.tbl, m.symbol, m.n_rows,
       CASE WHEN (g.n_rows, g.digest) = (m.n_rows, m.digest) THEN 'golden=ok' ELSE 'golden=DIFF' END,
       CASE WHEN s.n_rows < m.n_rows THEN 'source=cut_by_retention'
            WHEN (s.n_rows, s.digest) = (m.n_rows, m.digest) THEN 'source=ok' ELSE 'source=DIFF' END
FROM golden.manifest m
CROSS JOIN LATERAL golden.measure('golden', m.tbl, m.symbol, m.t_from, m.t_to) g
CROSS JOIN LATERAL golden.measure('public', m.tbl, m.symbol, m.t_from, m.t_to) s
ORDER BY m.t_from, m.tbl, m.symbol;
SQL
)"
    echo "$out"
    expected=$(( $(tr -d '\r' <"$windows" | grep -cvE '^(#|$)') * 6 ))
    got=$(grep -c 'golden=ok' <<<"$out" || true)
    echo "golden ok: $got of $expected"
    # Fewer source rows = retention has started to drop them; golden is then the only copy.
    if [ "$got" -ne "$expected" ] || grep -q DIFF <<<"$out"; then echo "VERIFY FAILED" >&2; exit 1; fi
    echo "VERIFY OK"
    ;;
  *) echo "usage: $0 size|run|verify" >&2; exit 2 ;;
esac
