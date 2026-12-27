-- F3-V03 / L4 live parity: one pair (old bot symbol vs strategy-host instance), READ ONLY.
-- psql -v sym=ETH/USDT -v inst=mm-eth -v t_from=... -v t_to=... -v thr=50 -v min_h=1 -v max_h=6 -v old_restarts='{...}'
--
-- Buckets of 5 minutes (UTC). A bucket is
--   ok   : both sides created >= :thr orders in it (old: order_events CREATED, new: tm_orders)
--   skip : a restart / state event of either side is in it and both sides still created orders (bridged, not counted)
--   halt : anything else (killed, locked, stopped, not started) -> excluded and printed as a 'halt' row
-- Windows = runs of non-halt buckets with >= :min_h hours of ok buckets; a run longer than :max_h hours is cut into
-- ceil(h / max_h) equal parts (by ok buckets). Counts use ok buckets only, so restarts and halts never enter a window.
-- Edge (gated, both sides the same definition): side * (mean mid of the 3 venues at fill time, md_book, <= 10 s old
-- - price) / notional, notional weighted. edge_native = the old bot's own mid_at_quote edge (info only).
-- Markout 5 s: old fill_markouts.markout_usd, new st_markouts.markout_bps, notional weighted (definitions differ, info only).
-- :orders = tm_orders, or the view over it and the archive where OPS-03 was applied (scripts/ops/history).
SELECT CASE WHEN to_regclass('tm_orders_all') IS NULL THEN 'tm_orders' ELSE 'tm_orders_all' END AS orders \gset
WITH p AS (
  SELECT date_bin('5 min', :'t_from'::timestamptz, '2000-01-01') AS f,
         date_bin('5 min', least(:'t_to'::timestamptz, now()), '2000-01-01') AS t
), b AS (
  SELECT g AS b0 FROM p, generate_series(p.f, p.t, interval '5 min') g
), oo AS (
  SELECT date_bin('5 min', e.ts, '2000-01-01') AS b0, count(*) AS n
  FROM order_events e, p WHERE e.symbol = :'sym' AND e.event = 'CREATED' AND e.ts >= p.f AND e.ts < p.t + interval '5 min' GROUP BY 1
), onw AS (
  SELECT date_bin('5 min', o.created_at, '2000-01-01') AS b0, count(*) AS n
  FROM :orders o, p WHERE o.account = 'st:' || :'inst' AND o.created_at >= p.f AND o.created_at < p.t + interval '5 min' GROUP BY 1
), ev AS (
  SELECT DISTINCT date_bin('5 min', e.ts, '2000-01-01') AS b0
  FROM st_events e, p WHERE e.instance = :'inst' AND e.ts >= p.f AND e.ts < p.t + interval '5 min'
  UNION
  SELECT DISTINCT date_bin('5 min', r, '2000-01-01') FROM unnest(:'old_restarts'::timestamptz[]) r
), c AS (
  SELECT b.b0, coalesce(oo.n, 0) AS n_old, coalesce(onw.n, 0) AS n_new, (ev.b0 IS NOT NULL) AS has_ev,
         CASE WHEN coalesce(oo.n, 0) >= :thr AND coalesce(onw.n, 0) >= :thr AND ev.b0 IS NULL THEN 'ok'
              WHEN ev.b0 IS NOT NULL AND coalesce(oo.n, 0) > 0 AND coalesce(onw.n, 0) > 0 THEN 'skip'
              ELSE 'halt' END AS cls
  FROM b LEFT JOIN oo USING (b0) LEFT JOIN onw USING (b0) LEFT JOIN ev USING (b0)
), a AS (
  SELECT *, (cls <> 'halt') AS act, row_number() OVER (ORDER BY b0) AS rn FROM c
), isl AS (
  SELECT *, rn - row_number() OVER (PARTITION BY act ORDER BY b0) AS island FROM a
), isl_ok AS (
  SELECT island, count(*) FILTER (WHERE cls = 'ok') AS n_ok FROM isl WHERE act GROUP BY island
), okb AS (
  SELECT i.b0, i.island, ceil(k.n_ok * 5.0 / 60 / :max_h)::int AS parts,
         ntile(ceil(k.n_ok * 5.0 / 60 / :max_h)::int) OVER (PARTITION BY i.island ORDER BY i.b0) AS part
  FROM isl i JOIN isl_ok k USING (island)
  WHERE i.act AND i.cls = 'ok' AND k.n_ok * 5.0 / 60 >= :min_h
), wb AS (
  SELECT b0, dense_rank() OVER (ORDER BY island, part) AS win FROM okb
), wspan AS (
  SELECT win, min(b0) AS w_from, max(b0) + interval '5 min' AS w_to, count(*) * 5.0 / 60 AS hours FROM wb GROUP BY win
), fo AS (  -- old fills in window buckets, with the common reference mid
  SELECT w.win, f.fill_id, CASE upper(f.side) WHEN 'BUY' THEN 1 ELSE -1 END AS sgn, f.size * f.price AS notional,
         f.size, f.price, f.mid_at_quote, f.ts, f.venue
  FROM fills f JOIN wb w ON w.b0 = date_bin('5 min', f.ts, '2000-01-01')
  WHERE f.symbol = :'sym' AND f.ts >= (SELECT f FROM p) AND f.ts < (SELECT t FROM p) + interval '5 min' AND upper(f.side) IN ('BUY', 'SELL')
), fn AS (  -- new fills (st_markouts horizon 5 = one row per fill, equal to tm_fills 1:1)
  SELECT w.win, m.client_id, m.fill_no, CASE upper(m.side) WHEN 'BUY' THEN 1 ELSE -1 END AS sgn, m.qty * m.price AS notional,
         m.price, m.fill_ts AS ts, m.markout_bps
  FROM st_markouts m JOIN wb w ON w.b0 = date_bin('5 min', m.fill_ts, '2000-01-01')
  WHERE m.instance = :'inst' AND m.horizon_s = 5
    AND m.fill_ts >= (SELECT f FROM p) AND m.fill_ts < (SELECT t FROM p) + interval '5 min'
), ref_o AS (
  SELECT fo.*, (SELECT avg((x.bid_px[1] + x.ask_px[1]) / 2) FROM (
           SELECT v.venue, (SELECT d FROM (SELECT d FROM md_book d WHERE d.symbol = :'sym' AND d.venue = v.venue
                                           AND d.ts <= fo.ts AND d.ts > fo.ts - interval '10 s' ORDER BY d.ts DESC LIMIT 1) q) AS d
           FROM (VALUES ('binance'), ('coinbase'), ('kraken')) v(venue)) y,
         LATERAL (SELECT (y.d).bid_px AS bid_px, (y.d).ask_px AS ask_px) x WHERE y.d IS NOT NULL) AS ref_mid
  FROM fo
), ref_n AS (
  SELECT fn.*, (SELECT avg((x.bid_px[1] + x.ask_px[1]) / 2) FROM (
           SELECT v.venue, (SELECT d FROM (SELECT d FROM md_book d WHERE d.symbol = :'sym' AND d.venue = v.venue
                                           AND d.ts <= fn.ts AND d.ts > fn.ts - interval '10 s' ORDER BY d.ts DESC LIMIT 1) q) AS d
           FROM (VALUES ('binance'), ('coinbase'), ('kraken')) v(venue)) y,
         LATERAL (SELECT (y.d).bid_px AS bid_px, (y.d).ask_px AS ask_px) x WHERE y.d IS NOT NULL) AS ref_mid
  FROM fn
), old_m AS (
  SELECT r.win, sum(r.notional) AS notional, count(*) AS fills,
         sum(r.sgn * (r.ref_mid - r.price) * r.size) FILTER (WHERE r.ref_mid IS NOT NULL)
           / nullif(sum(r.notional) FILTER (WHERE r.ref_mid IS NOT NULL), 0) * 1e4 AS edge_md,
         sum(r.sgn * (r.mid_at_quote - r.price) * r.size) FILTER (WHERE r.mid_at_quote IS NOT NULL)
           / nullif(sum(r.notional) FILTER (WHERE r.mid_at_quote IS NOT NULL), 0) * 1e4 AS edge_native,
         sum(m5.markout_usd) / nullif(sum(r.notional) FILTER (WHERE m5.markout_usd IS NOT NULL), 0) * 1e4 AS markout5
  FROM ref_o r LEFT JOIN fill_markouts m5 ON m5.fill_id = r.fill_id AND m5.horizon_s = 5 AND m5.ts = r.ts
  GROUP BY r.win
), new_m AS (
  SELECT r.win, sum(r.notional) AS notional, count(*) AS fills,
         sum(r.sgn * (r.ref_mid - r.price) * r.notional / r.price) FILTER (WHERE r.ref_mid IS NOT NULL)
           / nullif(sum(r.notional) FILTER (WHERE r.ref_mid IS NOT NULL), 0) * 1e4 AS edge_md,
         sum(r.markout_bps * r.notional) / nullif(sum(r.notional), 0) AS markout5
  FROM ref_n r GROUP BY r.win
), ord AS (
  SELECT w.win,
         sum(c.n_old) AS orders_old, sum(c.n_new) AS orders_new
  FROM wb w JOIN c USING (b0) GROUP BY w.win
), hl AS (  -- halted runs (merged), with the reason per side
  SELECT min(b0) AS h_from, max(b0) + interval '5 min' AS h_to, count(*) * 5.0 / 60 AS hours,
         CASE WHEN bool_and(n_old < :thr) AND bool_and(n_new < :thr) THEN 'both' WHEN bool_and(n_old < :thr) THEN 'old' WHEN bool_and(n_new < :thr) THEN 'new' ELSE 'mixed' END AS side
  FROM (SELECT *, rn - row_number() OVER (ORDER BY b0) AS g FROM a WHERE NOT act) z GROUP BY g
)
SELECT 'win' AS kind, s.win::text AS win, to_char(s.w_from, 'YYYY-MM-DD"T"HH24:MI"Z"') AS t_from, to_char(s.w_to, 'YYYY-MM-DD"T"HH24:MI"Z"') AS t_to,
       round(s.hours, 2)::text AS hours,
       round(o.orders_old / s.hours, 1)::text AS orders_h_old, round(o.orders_new / s.hours, 1)::text AS orders_h_new,
       round(om.fills / s.hours, 1)::text AS fills_h_old, round(nm.fills / s.hours, 1)::text AS fills_h_new,
       round(om.notional / s.hours, 0)::text AS usd_h_old, round(nm.notional / s.hours, 0)::text AS usd_h_new,
       round(om.edge_md, 3)::text AS edge_old, round(nm.edge_md, 3)::text AS edge_new, round(om.edge_native, 3)::text AS edge_native_old,
       round(om.markout5, 3)::text AS mo5_old, round(nm.markout5, 3)::text AS mo5_new, ''::text AS note
FROM wspan s JOIN ord o USING (win) LEFT JOIN old_m om USING (win) LEFT JOIN new_m nm USING (win)
UNION ALL
SELECT 'halt', '', to_char(h_from, 'YYYY-MM-DD"T"HH24:MI"Z"'), to_char(h_to, 'YYYY-MM-DD"T"HH24:MI"Z"'), round(hours, 2)::text,
       '', '', '', '', '', '', '', '', '', '', '', side
FROM hl
UNION ALL
SELECT 'skip', '', to_char(min(b0), 'YYYY-MM-DD"T"HH24:MI"Z"'), to_char(max(b0), 'YYYY-MM-DD"T"HH24:MI"Z"'), round(count(*) * 5.0 / 60, 2)::text,
       '', '', '', '', '', '', '', '', '', '', '', count(*)::text || ' restart buckets bridged'
FROM c WHERE cls = 'skip' HAVING count(*) > 0
UNION ALL
SELECT 'span', '', to_char((SELECT f FROM p), 'YYYY-MM-DD"T"HH24:MI"Z"'), to_char((SELECT t FROM p), 'YYYY-MM-DD"T"HH24:MI"Z"'),
       round(count(*) * 5.0 / 60, 2)::text, '', '', '', '', '', '', '', '', '', '', '', ''
FROM c
ORDER BY 1 DESC, 3;
