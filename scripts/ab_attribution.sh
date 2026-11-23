#!/usr/bin/env bash
# Paper A/B attribution per symbol over a UTC window (same math as
# /api/history/attribution): ./scripts/ab_attribution.sh <from> <to>
# e.g. ./scripts/ab_attribution.sh 2026-11-23T10:06:00Z 2026-11-23T14:06:00Z
set -euo pipefail
from="$1"; to="$2"
docker compose exec -T timescaledb sh -c 'psql -U "$POSTGRES_USER" -d "${POSTGRES_DB:-$POSTGRES_USER}" -v ON_ERROR_STOP=1' <<SQL
WITH x AS (
  SELECT f.symbol, CASE upper(f.side) WHEN 'BUY' THEN 1 ELSE -1 END AS sgn, f.size, f.price, f.fee, f.pnl,
         COALESCE(f.mid_at_quote, f.mid_at_fill) AS ref_mid, m5.markout_usd
  FROM fills f
  LEFT JOIN fill_markouts m5 ON m5.fill_id = f.fill_id AND m5.ts = f.ts AND m5.horizon_s = 5
  WHERE f.ts >= '$from' AND f.ts < '$to' AND upper(f.side) IN ('BUY','SELL')
), e AS (SELECT *, sgn * (ref_mid - price) * size AS edge FROM x)
SELECT symbol, count(*) AS fills,
       round(sum(size*price), 0) AS notional_usd,
       round(sum(edge) / nullif(sum(size*price), 0) * 1e4, 3) AS edge_bps,
       round(sum(markout_usd - edge) / nullif(sum(size*price) FILTER (WHERE markout_usd IS NOT NULL), 0) * 1e4, 3) AS adverse_bps,
       round(sum(markout_usd) / nullif(sum(size*price) FILTER (WHERE markout_usd IS NOT NULL), 0) * 1e4, 3) AS markout_5s_bps,
       round(-sum(markout_usd - edge) / nullif(sum(edge) FILTER (WHERE markout_usd IS NOT NULL), 0), 3) AS adverse_share,
       round((sum(pnl) - sum(fee)) / nullif(sum(size*price), 0) * 1e4, 3) AS net_bps
FROM e GROUP BY symbol ORDER BY symbol;
SQL
