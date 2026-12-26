-- OPS-03, the way back of step 2: every order returns to `tm_orders`; job, procedure, view and archive go. Run by hand; no
-- service has to stop. Needs the space of the orders uncompressed. One transaction, compared before the archive is dropped.
\set ON_ERROR_STOP on
\timing on
BEGIN;
SELECT pg_advisory_xact_lock(x'6f70736d6f7665'::bigint);
SELECT delete_job(job_id) FROM timescaledb_information.jobs WHERE proc_name = 'tm_move_orders';
LOCK TABLE tm_orders_old IN SHARE ROW EXCLUSIVE MODE;
DO $$
DECLARE a RECORD; b RECORD;
BEGIN
  SELECT count(*) AS n, sum(hashtextextended(t::text, 0)) AS h INTO a FROM tm_orders_old t;
  WITH back AS (INSERT INTO tm_orders SELECT * FROM tm_orders_old RETURNING *)
  SELECT count(*) AS n, sum(hashtextextended(back::text, 0)) AS h INTO b FROM back;
  IF a IS DISTINCT FROM b THEN
    RAISE EXCEPTION 'orders in the archive: %, returned: %, or their contents differ', a.n, b.n;
  END IF;
  RAISE NOTICE 'orders returned: %', b.n;
END $$;
DROP VIEW tm_orders_all;
DROP PROCEDURE tm_move_orders;
DROP TABLE tm_orders_old;
COMMIT;
ANALYZE tm_orders;
