-- S1-O08 / O-08 data lifecycle: compression and retention. Idempotent.
--
-- Compression (after 1 day; Timescale compresses a whole chunk once its end
-- is older than that): signals, alerts, quotes_sent, venue_health,
-- pnl_snapshots, fill_markouts. `fills` is NOT compressed: it is tiny, kept
-- forever, and compressed chunks reject UPDATE of older rows
-- (scripts/backfill_fill_pnl.sql updates fills.pnl).
-- Retention: signals 30 d, alerts 90 d, fill_markouts 30 d, pnl_snapshots
-- 90 d, order_events 30 d (see below). fills: no retention.
-- NOTE: a compressed chunk blocks UPDATE/DELETE of its rows until it is
-- decompressed (docs/RUNBOOK.md section 8).

-- signals is the biggest table (~150 MB/day): 1-day chunks so compression and
-- retention act at day granularity. Affects new chunks only.
SELECT set_chunk_time_interval('signals', INTERVAL '1 day');

ALTER TABLE signals        SET (timescaledb.compress, timescaledb.compress_segmentby = 'symbol', timescaledb.compress_orderby = 'ts DESC');
ALTER TABLE alerts         SET (timescaledb.compress, timescaledb.compress_segmentby = 'symbol', timescaledb.compress_orderby = 'ts DESC');
ALTER TABLE quotes_sent    SET (timescaledb.compress, timescaledb.compress_segmentby = 'venue',  timescaledb.compress_orderby = 'ts DESC');
ALTER TABLE venue_health   SET (timescaledb.compress, timescaledb.compress_segmentby = 'venue',  timescaledb.compress_orderby = 'ts DESC');
ALTER TABLE pnl_snapshots  SET (timescaledb.compress, timescaledb.compress_segmentby = 'symbol', timescaledb.compress_orderby = 'ts DESC');
ALTER TABLE fill_markouts  SET (timescaledb.compress, timescaledb.compress_segmentby = 'symbol, venue', timescaledb.compress_orderby = 'ts DESC');

SELECT add_compression_policy('signals',       INTERVAL '1 day', if_not_exists => TRUE);
SELECT add_compression_policy('alerts',        INTERVAL '1 day', if_not_exists => TRUE);
SELECT add_compression_policy('quotes_sent',   INTERVAL '1 day', if_not_exists => TRUE);
SELECT add_compression_policy('venue_health',  INTERVAL '1 day', if_not_exists => TRUE);
SELECT add_compression_policy('pnl_snapshots', INTERVAL '1 day', if_not_exists => TRUE);
SELECT add_compression_policy('fill_markouts', INTERVAL '1 day', if_not_exists => TRUE);

SELECT add_retention_policy('signals',       INTERVAL '30 days', if_not_exists => TRUE);
SELECT add_retention_policy('alerts',        INTERVAL '90 days', if_not_exists => TRUE);
SELECT add_retention_policy('fill_markouts', INTERVAL '30 days', if_not_exists => TRUE);
SELECT add_retention_policy('pnl_snapshots', INTERVAL '90 days', if_not_exists => TRUE);

-- order_events is a plain table (its idempotency unique index on
-- client_order_id cannot live on a hypertable), so retention is a daily
-- Timescale user-defined job that deletes rows older than 30 days.
CREATE OR REPLACE PROCEDURE mm_prune_order_events(job_id INT, config JSONB)
LANGUAGE plpgsql AS $$
DECLARE
    keep_days INT := COALESCE((config ->> 'keep_days')::INT, 30);
BEGIN
    DELETE FROM order_events WHERE ts < now() - make_interval(days => keep_days);
END
$$;

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM timescaledb_information.jobs WHERE proc_name = 'mm_prune_order_events') THEN
        PERFORM add_job('mm_prune_order_events', INTERVAL '1 day',
                        config => '{"keep_days": 30}'::jsonb,
                        initial_start => date_trunc('day', now()) + INTERVAL '1 day 03:30');
    END IF;
END
$$;
