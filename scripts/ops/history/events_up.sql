-- OPS-03 step 1: `tm_events` becomes a hypertable by `ts` (chunks of one day, compressed after one day).
-- Run by hand, with strategy-host and terminal STOPPED; see README.md. No service and no migration runs this file.
--
-- The rows are copied, compared (count and checksum per account) and only then the names are swapped, all in one
-- transaction: an error or a crash leaves the old table as it was. The old table stays as `tm_events_before_ops03`
-- until somebody runs events_drop_old.sql. The primary key on `id` is not carried over: a unique key of a hypertable
-- must contain `ts`, and nothing reads by `id`.
\set ON_ERROR_STOP on
\timing on
BEGIN;
SET LOCAL lock_timeout = '10s';
DO $$ BEGIN
  IF to_regclass('tm_events_before_ops03') IS NOT NULL
     OR EXISTS (SELECT FROM timescaledb_information.hypertables WHERE hypertable_name = 'tm_events') THEN
    RAISE EXCEPTION 'tm_events is switched already';
  END IF;
  -- HOST_LOCK of platform/runtime/fence.rs ("mm-strat"): taken here too, so that no host can start meanwhile.
  IF NOT pg_try_advisory_xact_lock(x'6d6d2d7374726174'::bigint) THEN
    RAISE EXCEPTION 'strategy-host is running: stop it first';
  END IF;
END $$;
LOCK TABLE tm_events IN ACCESS EXCLUSIVE MODE;

CREATE TABLE tm_events_new (LIKE tm_events INCLUDING DEFAULTS);
SELECT create_hypertable('tm_events_new', by_range('ts', INTERVAL '1 day'), create_default_indexes => FALSE);
INSERT INTO tm_events_new SELECT * FROM tm_events;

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

-- `ensure_schema` runs CREATE INDEX IF NOT EXISTS tm_events_account_ts at every start: the name must be on the new table.
ALTER INDEX tm_events_account_ts RENAME TO tm_events_before_ops03_account_ts;
CREATE INDEX tm_events_account_ts ON tm_events_new (account, ts);
ALTER TABLE tm_events RENAME TO tm_events_before_ops03;
ALTER TABLE tm_events_new RENAME TO tm_events;
ALTER SEQUENCE tm_events_id_seq OWNED BY tm_events.id;
ALTER TABLE tm_events SET (timescaledb.compress, timescaledb.compress_segmentby = 'account',
                           timescaledb.compress_orderby = 'ts DESC, id DESC');
-- The first run compresses the days so far, in the background, one transaction per chunk.
SELECT add_compression_policy('tm_events', INTERVAL '1 day');
COMMIT;
ANALYZE tm_events;
