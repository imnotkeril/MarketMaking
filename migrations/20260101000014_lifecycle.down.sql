-- Reverts S1-O08: removes policies and the prune job, decompresses, turns compression off.
SELECT remove_retention_policy('signals',       if_exists => TRUE);
SELECT remove_retention_policy('alerts',        if_exists => TRUE);
SELECT remove_retention_policy('fill_markouts', if_exists => TRUE);
SELECT remove_retention_policy('pnl_snapshots', if_exists => TRUE);

SELECT remove_compression_policy('signals',       if_exists => TRUE);
SELECT remove_compression_policy('alerts',        if_exists => TRUE);
SELECT remove_compression_policy('quotes_sent',   if_exists => TRUE);
SELECT remove_compression_policy('venue_health',  if_exists => TRUE);
SELECT remove_compression_policy('pnl_snapshots', if_exists => TRUE);
SELECT remove_compression_policy('fill_markouts', if_exists => TRUE);

DO $$
DECLARE j INT; t TEXT;
BEGIN
    FOR j IN SELECT job_id FROM timescaledb_information.jobs WHERE proc_name = 'mm_prune_order_events' LOOP
        PERFORM delete_job(j);
    END LOOP;
    FOREACH t IN ARRAY ARRAY['signals','alerts','quotes_sent','venue_health','pnl_snapshots','fill_markouts'] LOOP
        PERFORM decompress_chunk(c, if_compressed => TRUE) FROM show_chunks(t) c;
        EXECUTE format('ALTER TABLE %I SET (timescaledb.compress = false)', t);
    END LOOP;
END
$$;

DROP PROCEDURE IF EXISTS mm_prune_order_events(INT, JSONB);
SELECT set_chunk_time_interval('signals', INTERVAL '7 days');
