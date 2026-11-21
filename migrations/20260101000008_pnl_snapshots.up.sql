-- pnl_snapshots (hypertable): net PnL / position sampled every 5 s per symbol;
-- backs GET /api/history/pnl (equity curve).
CREATE TABLE IF NOT EXISTS pnl_snapshots (
    symbol     TEXT        NOT NULL,
    ts         TIMESTAMPTZ NOT NULL,
    realized   NUMERIC     NOT NULL,
    unrealized NUMERIC     NOT NULL,
    fees       NUMERIC     NOT NULL,
    net        NUMERIC     NOT NULL,
    position   NUMERIC     NOT NULL
);

SELECT create_hypertable('pnl_snapshots', 'ts', if_not_exists => TRUE);

CREATE INDEX IF NOT EXISTS idx_pnl_snapshots_symbol_ts ON pnl_snapshots (symbol, ts DESC);
