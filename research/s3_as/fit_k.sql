-- S3-T01: empirical fill intensity lambda(delta) per venue (Gueant / Avellaneda-Stoikov k fit).
-- For every 1 s bucket: mid = first top-of-book mid of the bucket; up = highest print above it, dn = lowest
-- print below it, in bps of mid. A quote resting delta bps from mid would have been reached in that second
-- iff up >= delta (ask) / dn >= delta (bid). lambda(delta) = share of seconds reached, per second.
-- Fit (fit_k.py): ln lambda = ln A - k * delta.
-- psql -v from=... -v to=... -At -F, -f fit_k.sql
WITH sec AS (
  SELECT b.symbol, b.venue, time_bucket('1 second', b.ts) AS t,
         first((b.bid_px[1] + b.ask_px[1]) / 2, b.ts) AS mid
  FROM md_book b
  WHERE b.ts >= :'from' AND b.ts < :'to' AND b.symbol IN ('ETH/USDT', 'BTC/USDT')
  GROUP BY 1, 2, 3
), px AS (
  SELECT symbol, venue, time_bucket('1 second', ts) AS t, max(price) AS hi, min(price) AS lo
  FROM md_trades
  WHERE ts >= :'from' AND ts < :'to' AND symbol IN ('ETH/USDT', 'BTC/USDT')
  GROUP BY 1, 2, 3
), ex AS (
  SELECT s.symbol, s.venue,
         greatest(coalesce((p.hi - s.mid) / s.mid * 10000, 0), 0) AS up,
         greatest(coalesce((s.mid - p.lo) / s.mid * 10000, 0), 0) AS dn
  FROM sec s LEFT JOIN px p USING (symbol, venue, t)
  WHERE s.mid > 0
), d AS (SELECT generate_series(1, 40) / 4.0 AS delta)
SELECT ex.symbol, ex.venue, d.delta, count(*) AS secs,
       avg(((ex.up >= d.delta)::int + (ex.dn >= d.delta)::int) / 2.0) AS lambda
FROM ex CROSS JOIN d
GROUP BY 1, 2, 3
ORDER BY 1, 2, 3;
