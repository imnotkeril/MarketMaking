-- OPS-03, the way back of step 1: `tm_events` becomes a plain table again, new rows included. strategy-host and terminal
-- STOPPED. Needs the space of all events uncompressed. Copied, compared, swapped in one transaction like events_up.sql.
\set ON_ERROR_STOP on
\timing on
BEGIN;
SET LOCAL lock_timeout = '10s';
DO $$ BEGIN
  IF NOT EXISTS (SELECT FROM timescaledb_information.hypertables WHERE hypertable_name = 'tm_events') THEN
    RAISE EXCEPTION 'tm_events is a plain table already';
  END IF;
  IF to_regclass('tm_events_before_ops03') IS NOT NULL THEN
    RAISE EXCEPTION 'run events_drop_old.sql first: tm_events_before_ops03 holds the old names';
  END IF;
  IF NOT pg_try_advisory_xact_lock(x'6d6d2d7374726174'::bigint) THEN
    RAISE EXCEPTION 'strategy-host is running: stop it first';
  END IF;
END $$;
LOCK TABLE tm_events IN ACCESS EXCLUSIVE MODE;
CREATE TABLE tm_events_new (LIKE tm_events INCLUDING DEFAULTS);
INSERT INTO tm_events_new SELECT * FROM tm_events ORDER BY id;
DO $$
DECLARE wrong TEXT;
BEGIN
  SELECT string_agg(account, ', ') INTO wrong FROM (
    SELECT account, count(*) AS n, sum(hashtextextended(t::text, 0)) AS h FROM tm_events t GROUP BY account) a
  FULL JOIN (
    SELECT account, count(*) AS n, sum(hashtextextended(t::text, 0)) AS h FROM tm_events_new t GROUP BY account) b USING (account)
  WHERE (a.n, a.h) IS DISTINCT FROM (b.n, b.h);
  IF wrong IS NOT NULL THEN
    RAISE EXCEPTION 'the copy of tm_events differs for: %', wrong;
  END IF;
END $$;
ALTER SEQUENCE tm_events_id_seq OWNED BY tm_events_new.id;
DROP TABLE tm_events;
ALTER TABLE tm_events_new RENAME TO tm_events;
ALTER TABLE tm_events ADD CONSTRAINT tm_events_pkey PRIMARY KEY (id);
CREATE INDEX tm_events_account_ts ON tm_events (account, ts);
COMMIT;
ANALYZE tm_events;
