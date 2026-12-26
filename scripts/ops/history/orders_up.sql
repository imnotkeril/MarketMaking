-- OPS-03 step 2: finished orders of strategies move from `tm_orders` to the compressed `tm_orders_old`.
-- Run by hand; see README.md. No service and no migration runs this file. No service has to stop, but strategy-host must
-- run a build that knows `tm_orders_all` (older ones do not show moved orders and could store one of them again from
-- their journal).
--
-- Creates the archive, the view `tm_orders_all` over both tables, the procedure and its hourly job. The job moves an
-- order when it is finished, was last touched 2 days ago and belongs to a strategy (`st:*`). Copy, check and removal are
-- one statement in one transaction per batch: a crash leaves each order in exactly one table, and the next run goes on.
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL lock_timeout = '2s';
CREATE TABLE tm_orders_old (
    LIKE tm_orders INCLUDING DEFAULTS,
    CONSTRAINT tm_orders_old_strategy CHECK (account LIKE 'st:%'),
    CONSTRAINT tm_orders_old_finished CHECK (status IN ('filled', 'cancelled', 'rejected'))
);
SELECT create_hypertable('tm_orders_old', by_range('created_at', INTERVAL '1 day'), create_default_indexes => FALSE);
-- Page of the history, and no order twice.
CREATE UNIQUE INDEX tm_orders_old_key ON tm_orders_old (account, created_at, client_id);
ALTER TABLE tm_orders_old SET (timescaledb.compress, timescaledb.compress_segmentby = 'account',
                               timescaledb.compress_orderby = 'created_at DESC, client_id DESC');
-- A chunk is a day of `created_at` and is full 2 days after its end. Hourly, so that the days moved first do not wait 12 hours.
SELECT add_compression_policy('tm_orders_old', INTERVAL '3 days', schedule_interval => INTERVAL '1 hour');

CREATE VIEW tm_orders_all AS
    SELECT account, client_id, instrument, side, request, status, filled_qty, avg_price, reason, created_at, updated_at FROM tm_orders
    UNION ALL
    SELECT account, client_id, instrument, side, request, status, filled_qty, avg_price, reason, created_at, updated_at FROM tm_orders_old;

-- config: after (interval, at least 1 day), batch (orders looked at per transaction).
CREATE PROCEDURE tm_move_orders(job_id INT, config JSONB) LANGUAGE plpgsql AS $$
DECLARE
    age     INTERVAL := coalesce((config->>'after')::interval, INTERVAL '2 days');
    batch   INT := coalesce((config->>'batch')::int, 5000);
    cutoff  TIMESTAMPTZ := now() - age;
    acct    TEXT;
    last_at TIMESTAMPTZ;
    last_id TEXT;
    r       RECORD;
    moved   BIGINT := 0;
    kept    BIGINT := 0;
BEGIN
    IF age < INTERVAL '1 day' THEN
        RAISE EXCEPTION 'tm_move_orders: after = %, at least 1 day', age;
    END IF;
    FOREACH acct IN ARRAY (SELECT coalesce(array_agg(id ORDER BY id), '{}') FROM tm_accounts WHERE id LIKE 'st:%') LOOP
        last_at := '-infinity';
        last_id := '';
        LOOP
            -- MOVE_LOCK of platform/runtime/store.rs ("opsmove"): a repeated write-ahead looks into both tables and must
            -- not meet an order on its way from one to the other. It also keeps two movers apart.
            PERFORM pg_advisory_xact_lock(x'6f70736d6f7665'::bigint);
            -- Never waits for a row (SKIP LOCKED), so it cannot deadlock with the host.
            WITH seen AS MATERIALIZED (
                SELECT client_id, created_at FROM tm_orders
                WHERE account = acct AND created_at < cutoff AND (created_at, client_id) > (last_at, last_id)
                ORDER BY created_at, client_id LIMIT batch
            ), ready AS MATERIALIZED (
                SELECT o.* FROM tm_orders o JOIN seen s ON o.client_id = s.client_id
                WHERE o.account = acct AND o.status IN ('filled', 'cancelled', 'rejected') AND o.updated_at < cutoff
                FOR UPDATE OF o SKIP LOCKED
            ), copied AS (
                INSERT INTO tm_orders_old SELECT * FROM ready ON CONFLICT DO NOTHING RETURNING *
            ), removed AS (
                DELETE FROM tm_orders o USING copied c WHERE o.account = c.account AND o.client_id = c.client_id RETURNING o.*
            )
            SELECT (SELECT count(*) FROM seen) AS seen,
                   (SELECT count(*) FROM ready) AS ready,
                   (SELECT max(created_at) FROM seen) AS last_at,
                   (SELECT client_id FROM seen ORDER BY created_at DESC, client_id DESC LIMIT 1) AS last_id,
                   c.n AS copied, c.h AS copied_sum, d.n AS removed, d.h AS removed_sum
            INTO r
            FROM (SELECT count(*) AS n, sum(hashtextextended(copied::text, 0)) AS h FROM copied) c,
                 (SELECT count(*) AS n, sum(hashtextextended(removed::text, 0)) AS h FROM removed) d;
            IF (r.copied, r.copied_sum) IS DISTINCT FROM (r.removed, r.removed_sum) THEN
                RAISE EXCEPTION 'tm_move_orders %: % copied, % removed, or their contents differ', acct, r.copied, r.removed;
            END IF;
            COMMIT;
            moved := moved + r.copied;
            kept := kept + r.ready - r.copied;
            EXIT WHEN r.seen < batch;
            last_at := r.last_at;
            last_id := r.last_id;
        END LOOP;
    END LOOP;
    IF kept > 0 THEN
        RAISE WARNING 'tm_move_orders: % orders are in tm_orders_old already and stay in tm_orders too', kept;
    END IF;
    RAISE LOG 'tm_move_orders: % orders moved', moved;
END $$;
SELECT add_job('tm_move_orders', INTERVAL '1 hour', config => '{"after": "2 days", "batch": 5000}');
COMMIT;
