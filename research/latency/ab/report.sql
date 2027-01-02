-- F3-31 A/B: mm-* (A, 500 ms cycle + book events) against mm-*-fast (B, touch + budget pace + cancel-replace).
-- Read only. Run through report.sh, which sets :from and :to (ISO-8601 UTC) and checks them.
\pset footer off
-- :orders = tm_orders, or the view over it and the archive where OPS-03 was applied (scripts/ops/history).
SELECT CASE WHEN to_regclass('tm_orders_all') IS NULL THEN 'tm_orders' ELSE 'tm_orders_all' END AS orders \gset
\echo '== P&L per arm (tm_fills, st_equity, st_markouts) =='
WITH pairs(pair, a, b) AS (VALUES ('eth', 'mm-eth', 'mm-eth-fast'), ('btc', 'mm-btc', 'mm-btc-fast')),
arms AS (SELECT pair, 'A' AS arm, a AS instance FROM pairs UNION ALL SELECT pair, 'B', b FROM pairs),
f AS (
  SELECT a.instance, count(*) AS fills, sum(f.price * f.qty) AS notional, sum(f.fee) AS fees,
         count(*) FILTER (WHERE f.role = 'maker') AS maker
  FROM arms a JOIN tm_fills f ON f.account = 'st:' || a.instance AND f.ts >= :'from' AND f.ts < :'to'
  GROUP BY 1
),
eq AS (
  SELECT a.instance,
         (SELECT equity FROM st_equity e WHERE e.instance = a.instance AND e.ts <= :'to' ORDER BY ts DESC LIMIT 1)
       - (SELECT equity FROM st_equity e WHERE e.instance = a.instance AND e.ts >= :'from' ORDER BY ts LIMIT 1) AS pnl
  FROM arms a
),
mk AS (
  SELECT m.instance, sum(m.markout_bps * m.price * m.qty) / nullif(sum(m.price * m.qty), 0) AS mk5
  FROM st_markouts m JOIN arms a ON a.instance = m.instance
  WHERE m.horizon_s = 5 AND m.fill_ts >= :'from' AND m.fill_ts < :'to'
  GROUP BY 1
),
o AS (
  SELECT substr(o.account, 4) AS instance, count(*) AS orders
  FROM :orders o JOIN arms a ON o.account = 'st:' || a.instance
  WHERE o.created_at >= :'from' AND o.created_at < :'to'
  GROUP BY 1
)
SELECT a.pair, a.arm, a.instance, coalesce(o.orders, 0) AS orders,
       round(coalesce(o.orders, 0) / greatest(extract(epoch FROM (:'to'::timestamptz - :'from'::timestamptz)), 1) * 86400 / 3) AS orders_day_venue,
       coalesce(f.fills, 0) AS fills, coalesce(f.maker, 0) AS maker, round(f.notional, 0) AS notional_usd, round(f.fees, 2) AS fees_usd,
       round(eq.pnl, 2) AS pnl_usd, round(eq.pnl / nullif(f.notional, 0) * 1e4, 3) AS net_bps, round(mk.mk5, 3) AS markout_5s_bps
FROM arms a LEFT JOIN f USING (instance) LEFT JOIN eq USING (instance) LEFT JOIN mk USING (instance) LEFT JOIN o USING (instance)
ORDER BY a.pair, a.arm;

\echo '== Noise floor: hourly net bps, B - A (a difference inside 2 SE is noise) =='
WITH pairs(pair, a, b) AS (VALUES ('eth', 'mm-eth', 'mm-eth-fast'), ('btc', 'mm-btc', 'mm-btc-fast')),
arms AS (SELECT pair, 'A' AS arm, a AS instance FROM pairs UNION ALL SELECT pair, 'B', b FROM pairs),
hours AS (SELECT generate_series(date_trunc('hour', :'from'::timestamptz), :'to'::timestamptz - interval '1 hour', interval '1 hour') AS h),
eqh AS (
  SELECT a.pair, a.arm, hours.h,
         (SELECT equity FROM st_equity e WHERE e.instance = a.instance AND e.ts <= hours.h + interval '1 hour' ORDER BY ts DESC LIMIT 1)
       - (SELECT equity FROM st_equity e WHERE e.instance = a.instance AND e.ts >= hours.h ORDER BY ts LIMIT 1) AS pnl,
         (SELECT sum(f.price * f.qty) FROM tm_fills f WHERE f.account = 'st:' || a.instance AND f.ts >= hours.h AND f.ts < hours.h + interval '1 hour') AS notional
  FROM arms a CROSS JOIN hours
  WHERE hours.h >= :'from'::timestamptz
),
d AS (
  SELECT pair, h,
         max(pnl / nullif(notional, 0) * 1e4) FILTER (WHERE arm = 'B') - max(pnl / nullif(notional, 0) * 1e4) FILTER (WHERE arm = 'A') AS diff_bps,
         max(pnl) FILTER (WHERE arm = 'B') - max(pnl) FILTER (WHERE arm = 'A') AS diff_usd
  FROM eqh GROUP BY pair, h
)
SELECT pair, count(diff_bps) AS hours, round(avg(diff_bps), 3) AS mean_diff_bps, round(stddev_samp(diff_bps), 3) AS sd_bps,
       round(stddev_samp(diff_bps) / sqrt(nullif(count(diff_bps), 0)::numeric), 3) AS se_bps,
       CASE WHEN abs(avg(diff_bps)) > 2 * stddev_samp(diff_bps) / sqrt(nullif(count(diff_bps), 0)::numeric) THEN 'outside noise' ELSE 'noise' END AS verdict,
       round(sum(diff_usd), 2) AS diff_usd
FROM d GROUP BY pair ORDER BY pair;

\echo '== Order path latency per segment, us (st_events kind latency, one row per 60 s window) =='
WITH w AS (
  SELECT e.instance, (e.detail ->> 'steps')::bigint AS steps, s.segment,
         (e.detail -> s.segment ->> 'p50')::numeric AS p50, (e.detail -> s.segment ->> 'p99')::numeric AS p99
  FROM st_events e CROSS JOIN (VALUES ('queue'), ('decide'), ('send'), ('total')) AS s(segment)
  WHERE e.kind = 'latency' AND e.ts >= :'from' AND e.ts < :'to'
    AND e.instance IN ('mm-eth', 'mm-eth-fast', 'mm-btc', 'mm-btc-fast')
)
SELECT instance, segment, count(*) AS windows, sum(steps) AS steps,
       round(percentile_cont(0.5) WITHIN GROUP (ORDER BY p50)::numeric) AS p50_median,
       round(percentile_cont(0.5) WITHIN GROUP (ORDER BY p99)::numeric) AS p99_median,
       max(p99) AS p99_worst
FROM w GROUP BY instance, segment
ORDER BY instance, array_position(ARRAY['queue', 'decide', 'send', 'total'], segment);

\echo '== Refusals and budget skips (B should show no storm after reconnects) =='
SELECT substr(account, 4) AS instance, coalesce(split_part(reason, ':', 1), status) AS why, count(*)
FROM :orders
WHERE account IN ('st:mm-eth', 'st:mm-eth-fast', 'st:mm-btc', 'st:mm-btc-fast')
  AND created_at >= :'from' AND created_at < :'to' AND status = 'rejected'
GROUP BY 1, 2 ORDER BY 1, 3 DESC;
