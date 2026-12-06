-- S6-ARB live arbitrage monitor (arb_bot). Idempotent: arb_bot applies this file itself with raw SQL at startup
-- (like 018, it does not run the sqlx migrator, so running mm_bot binaries never meet an unknown migration); the
-- next mm_bot build applies it through the migrator, where IF NOT EXISTS makes it a no-op.
-- Number 020: 019 is left to the parallel S6 screener branch.
--
-- run_id = one arb_bot process start (UTC 'YYYYMMDDTHHMMSSZ'). Edges in bps of the reference mid, money USD.
-- Paper analytics only: nothing here is an order.

-- Per route per UTC minute: ticks evaluated, ticks with net > 0 (retail fees + haircut) and zero-fee edge > 0.
CREATE TABLE IF NOT EXISTS arb_route_minute (
    ts         TIMESTAMPTZ NOT NULL,
    run_id     TEXT        NOT NULL,
    kind       TEXT        NOT NULL,
    route      TEXT        NOT NULL,
    ticks      INTEGER     NOT NULL,
    pos        INTEGER     NOT NULL,
    zero_pos   INTEGER     NOT NULL,
    max_gross  DOUBLE PRECISION,
    max_net    DOUBLE PRECISION,
    mean_net   DOUBLE PRECISION,
    mean_zero  DOUBLE PRECISION
);

-- Paper would-trades: signal at ts, outcome re-priced delay_ms later on the live books.
CREATE TABLE IF NOT EXISTS arb_would_trades (
    ts                TIMESTAMPTZ NOT NULL,
    run_id            TEXT        NOT NULL,
    kind              TEXT        NOT NULL,
    route             TEXT        NOT NULL,
    fee_case          TEXT        NOT NULL,
    notional_usd      DOUBLE PRECISION NOT NULL,
    signal_gross_bps  DOUBLE PRECISION NOT NULL,
    signal_edge_bps   DOUBLE PRECISION NOT NULL,
    outcome_gross_bps DOUBLE PRECISION,
    outcome_net_bps   DOUBLE PRECISION,
    pnl_usd           DOUBLE PRECISION,
    delay_ms          INTEGER     NOT NULL
);

-- Closed positive episodes (start time, duration, first / peak edge).
CREATE TABLE IF NOT EXISTS arb_opps (
    ts           TIMESTAMPTZ NOT NULL,
    run_id       TEXT        NOT NULL,
    kind         TEXT        NOT NULL,
    route        TEXT        NOT NULL,
    fee_case     TEXT        NOT NULL,
    duration_ms  INTEGER     NOT NULL,
    first_bps    DOUBLE PRECISION NOT NULL,
    peak_bps     DOUBLE PRECISION NOT NULL,
    notional_usd DOUBLE PRECISION NOT NULL
);

-- Funding / basis snapshots per perp (every poll).
CREATE TABLE IF NOT EXISTS arb_funding (
    ts                TIMESTAMPTZ NOT NULL,
    run_id            TEXT        NOT NULL,
    venue             TEXT        NOT NULL,
    coin              TEXT        NOT NULL,
    predicted_rate    DOUBLE PRECISION,
    mark              DOUBLE PRECISION,
    index_px          DOUBLE PRECISION,
    basis_bps         DOUBLE PRECISION,
    predicted_apr_pct DOUBLE PRECISION,
    carry_now_apr_pct DOUBLE PRECISION
);

SELECT create_hypertable('arb_route_minute', 'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('arb_would_trades', 'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('arb_opps',         'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('arb_funding',      'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);

CREATE INDEX IF NOT EXISTS idx_arb_route_minute_route_ts ON arb_route_minute (route, ts DESC);
CREATE INDEX IF NOT EXISTS idx_arb_would_trades_run_ts   ON arb_would_trades (run_id, ts DESC);
CREATE INDEX IF NOT EXISTS idx_arb_opps_run_ts           ON arb_opps         (run_id, ts DESC);
CREATE INDEX IF NOT EXISTS idx_arb_funding_coin_ts       ON arb_funding      (coin, venue, ts DESC);

SELECT add_retention_policy('arb_route_minute', INTERVAL '30 days', if_not_exists => TRUE);
SELECT add_retention_policy('arb_would_trades', INTERVAL '30 days', if_not_exists => TRUE);
SELECT add_retention_policy('arb_opps',         INTERVAL '30 days', if_not_exists => TRUE);
SELECT add_retention_policy('arb_funding',      INTERVAL '30 days', if_not_exists => TRUE);
