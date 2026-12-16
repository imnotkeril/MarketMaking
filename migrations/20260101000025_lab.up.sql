-- F4-02 hypothesis registry (Lab, ADR-P8). The trial count that feeds the deflated Sharpe comes from these tables,
-- never from a constant, so they are guarded in the database itself:
--   * a hypothesis version is frozen (no UPDATE, no DELETE) once any run references it; a change is a new version;
--   * runs are append-only (no UPDATE, no DELETE, no TRUNCATE), so failed and aborted runs keep counting;
--   * a trial is one distinct (hypothesis, version, params_hash); folds and re-runs of the same params are one trial.
-- Idempotent and additive (IF NOT EXISTS / OR REPLACE), like 018-024.

CREATE TABLE IF NOT EXISTS lab_hypotheses (
    id          TEXT        NOT NULL CHECK (id ~ '^[A-Za-z0-9_.-]+$'),
    version     INTEGER     NOT NULL CHECK (version >= 1),
    family      TEXT        NOT NULL,
    statement   TEXT        NOT NULL,
    data_spec   JSONB       NOT NULL,
    grid        JSONB       NOT NULL,
    objective   TEXT        NOT NULL,
    exposure    JSONB       NOT NULL,
    -- The whole registered document (horizon, entry / exit rules, kill criteria ...), hashed into spec_hash.
    spec        JSONB       NOT NULL,
    spec_hash   TEXT        NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (id, version)
);
CREATE INDEX IF NOT EXISTS lab_hypotheses_family ON lab_hypotheses (family);

CREATE TABLE IF NOT EXISTS lab_runs (
    id                 BIGSERIAL   PRIMARY KEY,
    hypothesis_id      TEXT        NOT NULL,
    hypothesis_version INTEGER     NOT NULL,
    params_hash        TEXT        NOT NULL,
    params             JSONB       NOT NULL,
    fold               INTEGER,
    window_start       TIMESTAMPTZ,
    window_end         TIMESTAMPTZ,
    engine             TEXT        NOT NULL,
    build_commit       TEXT,
    config_hash        TEXT,
    digest             TEXT,
    status             TEXT        NOT NULL CHECK (status IN ('ok', 'failed', 'aborted')),
    metrics            JSONB       NOT NULL DEFAULT '{}'::jsonb,
    output_path        TEXT,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    FOREIGN KEY (hypothesis_id, hypothesis_version) REFERENCES lab_hypotheses (id, version),
    CHECK (window_start IS NULL OR window_end IS NULL OR window_start < window_end)
);
CREATE INDEX IF NOT EXISTS lab_runs_trial ON lab_runs (hypothesis_id, hypothesis_version, params_hash);

-- Latest evaluation per hypothesis version (overwritten by each evaluation; the runs keep the history).
CREATE TABLE IF NOT EXISTS lab_results (
    hypothesis_id      TEXT        NOT NULL,
    hypothesis_version INTEGER     NOT NULL,
    evaluated_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    trials             BIGINT      NOT NULL,
    verdict            TEXT,
    metrics            JSONB       NOT NULL DEFAULT '{}'::jsonb,
    PRIMARY KEY (hypothesis_id, hypothesis_version),
    FOREIGN KEY (hypothesis_id, hypothesis_version) REFERENCES lab_hypotheses (id, version)
);

CREATE OR REPLACE FUNCTION lab_hypothesis_frozen_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM lab_runs r WHERE r.hypothesis_id = OLD.id AND r.hypothesis_version = OLD.version) THEN
        RAISE EXCEPTION 'lab: hypothesis %@v% is frozen (it has runs); register a new version instead', OLD.id, OLD.version
            USING ERRCODE = 'check_violation';
    END IF;
    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS lab_hypotheses_frozen ON lab_hypotheses;
CREATE TRIGGER lab_hypotheses_frozen BEFORE UPDATE OR DELETE ON lab_hypotheses
    FOR EACH ROW EXECUTE FUNCTION lab_hypothesis_frozen_guard();

CREATE OR REPLACE FUNCTION lab_runs_append_only_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'lab: lab_runs is append-only (% refused)', TG_OP USING ERRCODE = 'check_violation';
END $$;

DROP TRIGGER IF EXISTS lab_runs_append_only ON lab_runs;
CREATE TRIGGER lab_runs_append_only BEFORE UPDATE OR DELETE ON lab_runs
    FOR EACH ROW EXECUTE FUNCTION lab_runs_append_only_guard();
DROP TRIGGER IF EXISTS lab_runs_no_truncate ON lab_runs;
CREATE TRIGGER lab_runs_no_truncate BEFORE TRUNCATE ON lab_runs
    FOR EACH STATEMENT EXECUTE FUNCTION lab_runs_append_only_guard();

-- One row per trial; every status counts (a failed or aborted attempt was still tried).
CREATE OR REPLACE VIEW lab_trials AS
SELECT r.hypothesis_id, r.hypothesis_version, h.family, r.params_hash,
       count(*)                                   AS runs,
       count(*) FILTER (WHERE r.status = 'ok')    AS ok_runs,
       min(r.created_at)                          AS first_run_at
FROM lab_runs r
JOIN lab_hypotheses h ON h.id = r.hypothesis_id AND h.version = r.hypothesis_version
GROUP BY r.hypothesis_id, r.hypothesis_version, h.family, r.params_hash;

-- Trial counts: scope 'global' (key '*'), 'family' (key = family), 'hypothesis' (key = 'id@vN').
CREATE OR REPLACE VIEW lab_trial_counts AS
SELECT 'global'::text AS scope, '*'::text AS key, count(*)::bigint AS trials FROM lab_trials
UNION ALL
SELECT 'family', family, count(*) FROM lab_trials GROUP BY family
UNION ALL
SELECT 'hypothesis', hypothesis_id || '@v' || hypothesis_version, count(*) FROM lab_trials
GROUP BY hypothesis_id, hypothesis_version;
