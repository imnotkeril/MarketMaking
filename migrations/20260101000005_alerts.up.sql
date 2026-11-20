-- alerts (hypertable) — ARCHITECTURE §4 (backs Panel 1.15 + Page 6.5 + alert_tx)
CREATE TABLE IF NOT EXISTS alerts (
    severity TEXT        NOT NULL, -- INFO | WARNING | ERROR | CRITICAL
    kind     TEXT        NOT NULL, -- VenueError | StaleData | Reconciliation | RiskWarning | System
    venue    TEXT,                 -- nullable
    message  TEXT        NOT NULL,
    ts       TIMESTAMPTZ NOT NULL
);

SELECT create_hypertable('alerts', 'ts', if_not_exists => TRUE);

CREATE INDEX IF NOT EXISTS idx_alerts_ts_severity ON alerts (ts DESC, severity);
