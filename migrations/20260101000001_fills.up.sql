-- fills (hypertable) — ТЗ §6.3
CREATE TABLE IF NOT EXISTS fills (
    fill_id  TEXT        NOT NULL,
    venue    TEXT        NOT NULL,
    side     TEXT        NOT NULL,
    size     NUMERIC     NOT NULL,
    price    NUMERIC     NOT NULL,
    fee      NUMERIC     NOT NULL,
    pnl      NUMERIC,
    order_id TEXT        NOT NULL,
    ts       TIMESTAMPTZ NOT NULL
);

SELECT create_hypertable('fills', 'ts', if_not_exists => TRUE);

CREATE INDEX IF NOT EXISTS idx_fills_ts_venue ON fills (ts DESC, venue);
