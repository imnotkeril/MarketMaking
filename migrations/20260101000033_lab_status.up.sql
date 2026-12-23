-- AL-07 status per hypothesis version (candidate / paper / retired). Set by hand (`python -m lab status`), never by code;
-- it never changes a verdict. lab_hypotheses is frozen by a trigger, so the status lives in its own table.
-- Append-only like lab_runs: the newest row (largest id) counts, the older ones are the history. No row = candidate.
-- Idempotent and additive (IF NOT EXISTS / OR REPLACE), like 018-025.

CREATE TABLE IF NOT EXISTS lab_status (
    id                 BIGSERIAL   PRIMARY KEY,
    hypothesis_id      TEXT        NOT NULL,
    hypothesis_version INTEGER     NOT NULL,
    status             TEXT        NOT NULL CHECK (status IN ('candidate', 'paper', 'retired')),
    note               TEXT,
    set_at             TIMESTAMPTZ NOT NULL DEFAULT now(),
    FOREIGN KEY (hypothesis_id, hypothesis_version) REFERENCES lab_hypotheses (id, version)
);
CREATE INDEX IF NOT EXISTS lab_status_newest ON lab_status (hypothesis_id, hypothesis_version, id DESC);

CREATE OR REPLACE FUNCTION lab_status_append_only_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'lab: lab_status is append-only (% refused)', TG_OP USING ERRCODE = 'check_violation';
END $$;

DROP TRIGGER IF EXISTS lab_status_append_only ON lab_status;
CREATE TRIGGER lab_status_append_only BEFORE UPDATE OR DELETE ON lab_status
    FOR EACH ROW EXECUTE FUNCTION lab_status_append_only_guard();
DROP TRIGGER IF EXISTS lab_status_no_truncate ON lab_status;
CREATE TRIGGER lab_status_no_truncate BEFORE TRUNCATE ON lab_status
    FOR EACH STATEMENT EXECUTE FUNCTION lab_status_append_only_guard();
