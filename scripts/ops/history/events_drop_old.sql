-- OPS-03: removes `tm_events_before_ops03`, the copy events_up.sql left, once every row of it is found in `tm_events`.
-- Run by hand. After it the way back is events_down.sql only, which copies all rows again.
\set ON_ERROR_STOP on
\timing on
BEGIN;
DO $$
DECLARE wrong TEXT; last BIGINT;
BEGIN
  SELECT max(id) INTO last FROM tm_events_before_ops03;
  SELECT string_agg(account, ', ') INTO wrong FROM (
    SELECT account, count(*) AS n, sum(hashtextextended(t::text, 0)) AS h FROM tm_events_before_ops03 t GROUP BY account) a
  FULL JOIN (
    SELECT account, count(*) AS n, sum(hashtextextended(t::text, 0)) AS h FROM tm_events t WHERE id <= last GROUP BY account) b USING (account)
  WHERE (a.n, a.h) IS DISTINCT FROM (b.n, b.h);
  IF wrong IS NOT NULL THEN
    RAISE EXCEPTION 'tm_events lacks rows of tm_events_before_ops03 for: %', wrong;
  END IF;
END $$;
DROP TABLE tm_events_before_ops03;
COMMIT;
