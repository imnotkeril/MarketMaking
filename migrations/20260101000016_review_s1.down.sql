-- Reverts S1-R1: restores the single-statement 30-day prune and drops fills.seq.
DROP INDEX IF EXISTS idx_order_events_ts;

CREATE OR REPLACE PROCEDURE mm_prune_order_events(job_id INT, config JSONB)
LANGUAGE plpgsql AS $$
DECLARE
    keep_days INT := COALESCE((config ->> 'keep_days')::INT, 30);
BEGIN
    DELETE FROM order_events WHERE ts < now() - make_interval(days => keep_days);
END
$$;

DO $$
DECLARE j INT;
BEGIN
    FOR j IN SELECT job_id FROM timescaledb_information.jobs WHERE proc_name = 'mm_prune_order_events' LOOP
        PERFORM alter_job(j, config => '{"keep_days": 30}'::jsonb);
    END LOOP;
END
$$;

DROP INDEX IF EXISTS idx_fills_symbol_ts_seq;
ALTER TABLE fills DROP COLUMN IF EXISTS seq;
DROP SEQUENCE IF EXISTS fills_seq_seq;
