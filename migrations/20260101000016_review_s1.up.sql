-- S1-R1 (sprint S1 review fixes). Idempotent.
--
-- S1R-01: fills.seq = arrival order. The bot's single fill writer inserts
-- fills in the order the FillPnlTracker published them (mpsc order), so a
-- sequence default assigns seq in that order. Restore and the backfill sort
-- by (ts, seq): paper fills often share a ts, and without a tie-breaker the
-- FIFO lot matching differs between the live stamp and a replay.
-- Existing rows get seq in (ts, fill_id) order (what the backfill used).
-- A plain sequence + ADD COLUMN is used (not IDENTITY) because fills is a
-- hypertable; fills is not compressed, so the one-off UPDATE is allowed.
CREATE SEQUENCE IF NOT EXISTS fills_seq_seq;
ALTER TABLE fills ADD COLUMN IF NOT EXISTS seq BIGINT;

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM fills WHERE seq IS NULL) THEN
        UPDATE fills f
        SET seq = x.rn
        FROM (
            SELECT tableoid AS t, ctid AS c,
                   row_number() OVER (ORDER BY ts, fill_id) + COALESCE((SELECT max(seq) FROM fills), 0) AS rn
            FROM fills WHERE seq IS NULL
        ) x
        WHERE f.tableoid = x.t AND f.ctid = x.c;
    END IF;
    PERFORM setval('fills_seq_seq', COALESCE((SELECT max(seq) FROM fills), 0) + 1, false);
END
$$;

ALTER TABLE fills ALTER COLUMN seq SET DEFAULT nextval('fills_seq_seq');
ALTER TABLE fills ALTER COLUMN seq SET NOT NULL;
ALTER SEQUENCE fills_seq_seq OWNED BY fills.seq;
CREATE INDEX IF NOT EXISTS idx_fills_symbol_ts_seq ON fills (symbol, ts, seq);

-- S1R-03: order_events prune. An index leading with ts makes the cutoff scan
-- an index range instead of a full scan; the delete runs in batches with a
-- COMMIT between them (no multi-million-row transaction, bounded WAL/locks).
-- keep_days 30 -> 7: measured ~136k rows/h (~3.3M/day, ~270 B/row), so 30 d
-- would be ~26 GB; 7 d is ~6 GB (docs/RUNBOOK.md section 8).
CREATE INDEX IF NOT EXISTS idx_order_events_ts ON order_events (ts);

CREATE OR REPLACE PROCEDURE mm_prune_order_events(job_id INT, config JSONB)
LANGUAGE plpgsql AS $$
DECLARE
    keep_days  INT := COALESCE((config ->> 'keep_days')::INT, 7);
    batch_rows INT := COALESCE((config ->> 'batch_rows')::INT, 50000);
    cutoff     TIMESTAMPTZ := now() - make_interval(days => keep_days);
    n          BIGINT;
BEGIN
    LOOP
        DELETE FROM order_events
        WHERE ctid IN (SELECT ctid FROM order_events WHERE ts < cutoff LIMIT batch_rows);
        GET DIAGNOSTICS n = ROW_COUNT;
        COMMIT;
        EXIT WHEN n < batch_rows;
    END LOOP;
END
$$;

DO $$
DECLARE j INT;
BEGIN
    FOR j IN SELECT job_id FROM timescaledb_information.jobs WHERE proc_name = 'mm_prune_order_events' LOOP
        PERFORM alter_job(j, config => '{"keep_days": 7, "batch_rows": 50000}'::jsonb);
    END LOOP;
END
$$;
