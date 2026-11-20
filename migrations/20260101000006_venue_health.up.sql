-- venue_health (hypertable) — ARCHITECTURE §4 (backs Page 6.1/6.2/6.3)
CREATE TABLE IF NOT EXISTS venue_health (
    venue       TEXT        NOT NULL,
    status      TEXT        NOT NULL, -- CONNECTED | DEGRADED | DOWN
    latency_ms  NUMERIC,
    update_rate NUMERIC,               -- msgs/s
    ts          TIMESTAMPTZ NOT NULL
);

SELECT create_hypertable('venue_health', 'ts', if_not_exists => TRUE);

CREATE INDEX IF NOT EXISTS idx_venue_health_ts_venue ON venue_health (ts DESC, venue);
