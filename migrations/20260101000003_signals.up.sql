-- signals (hypertable) — ТЗ §6.3
CREATE TABLE IF NOT EXISTS signals (
    cum_delta  NUMERIC,
    ofi        NUMERIC,
    momentum   NUMERIC,
    vol_accel  NUMERIC,
    spread_bps NUMERIC,
    regime     TEXT,
    confidence NUMERIC,
    ts         TIMESTAMPTZ NOT NULL
);

SELECT create_hypertable('signals', 'ts', if_not_exists => TRUE);

CREATE INDEX IF NOT EXISTS idx_signals_ts ON signals (ts DESC);
