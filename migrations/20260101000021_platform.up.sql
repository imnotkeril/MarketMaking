-- F1-06 platform data layer: instrument catalog + public market-data recording (pf_*). Idempotent: the `platform`
-- binary applies this file itself with raw SQL at startup (like 018-020, it does not run the sqlx migrator, so running
-- mm_bot binaries never meet an unknown migration); the next mm_bot build applies it through the migrator, where
-- IF NOT EXISTS / if_not_exists make it a no-op.
--
-- Times: ts = venue event time (exchange clock), ts_local = host receive time (the host clock drifts seconds behind,
-- known trap). Prices / sizes are DOUBLE PRECISION research data in venue units (OKX sizes are contracts, see
-- platform_instruments.contract_size). Paper / public data only: nothing here is an order.

-- Instrument catalog (F1-05 refreshes it every 30 min).
CREATE TABLE IF NOT EXISTS platform_instruments (
    venue              TEXT        NOT NULL,
    symbol             TEXT        NOT NULL,
    kind               TEXT        NOT NULL,
    base               TEXT        NOT NULL,
    quote              TEXT        NOT NULL,
    settle             TEXT        NOT NULL,
    status             TEXT        NOT NULL,
    tick_size          NUMERIC     NOT NULL,
    lot_size           NUMERIC     NOT NULL,
    min_notional       NUMERIC,
    contract_size      NUMERIC     NOT NULL,
    funding_interval_h INTEGER,
    maker_fee          NUMERIC,
    listed_at          TIMESTAMPTZ,
    vol_24h_usd        DOUBLE PRECISION,
    median_spread_bps  DOUBLE PRECISION,
    depth_10bps_usd    DOUBLE PRECISION,
    depth_50bps_usd    DOUBLE PRECISION,
    oi_usd             DOUBLE PRECISION,
    liquidity_class    TEXT,
    record_mode        TEXT        NOT NULL DEFAULT 'off',
    updated_at         TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (venue, symbol, kind)
);

-- Top-N book snapshots, sampled to 1 s per instrument.
CREATE TABLE IF NOT EXISTS pf_book (
    ts       TIMESTAMPTZ NOT NULL,
    ts_local TIMESTAMPTZ NOT NULL,
    venue    TEXT        NOT NULL,
    symbol   TEXT        NOT NULL,
    seq      BIGINT,
    bid_px   DOUBLE PRECISION[] NOT NULL,
    bid_sz   DOUBLE PRECISION[] NOT NULL,
    ask_px   DOUBLE PRECISION[] NOT NULL,
    ask_sz   DOUBLE PRECISION[] NOT NULL
);

-- Best bid / offer on change, at most one row per instrument per sampling interval.
CREATE TABLE IF NOT EXISTS pf_bbo (
    ts       TIMESTAMPTZ NOT NULL,
    ts_local TIMESTAMPTZ NOT NULL,
    venue    TEXT        NOT NULL,
    symbol   TEXT        NOT NULL,
    bid      DOUBLE PRECISION NOT NULL,
    bid_sz   DOUBLE PRECISION NOT NULL,
    ask      DOUBLE PRECISION NOT NULL,
    ask_sz   DOUBLE PRECISION NOT NULL
);

-- Every public print; side = aggressor ('buy' | 'sell').
CREATE TABLE IF NOT EXISTS pf_trades (
    ts       TIMESTAMPTZ NOT NULL,
    ts_local TIMESTAMPTZ NOT NULL,
    venue    TEXT        NOT NULL,
    symbol   TEXT        NOT NULL,
    px       DOUBLE PRECISION NOT NULL,
    qty      DOUBLE PRECISION NOT NULL,
    side     TEXT        NOT NULL,
    trade_id TEXT        NOT NULL
);

-- Funding rate on change (or once a minute); predicted = current estimate, not a settled print.
CREATE TABLE IF NOT EXISTS pf_funding (
    ts           TIMESTAMPTZ NOT NULL,
    venue        TEXT        NOT NULL,
    symbol       TEXT        NOT NULL,
    rate         DOUBLE PRECISION NOT NULL,
    funding_time TIMESTAMPTZ,
    predicted    BOOLEAN     NOT NULL
);

-- Mark / index price, sampled to 1 s.
CREATE TABLE IF NOT EXISTS pf_mark (
    ts       TIMESTAMPTZ NOT NULL,
    venue    TEXT        NOT NULL,
    symbol   TEXT        NOT NULL,
    mark     DOUBLE PRECISION NOT NULL,
    index_px DOUBLE PRECISION
);

-- Open interest on change, at most every 10 s; qty in venue units, notional in quote when reported.
CREATE TABLE IF NOT EXISTS pf_oi (
    ts       TIMESTAMPTZ NOT NULL,
    venue    TEXT        NOT NULL,
    symbol   TEXT        NOT NULL,
    qty      DOUBLE PRECISION NOT NULL,
    notional DOUBLE PRECISION
);

-- Forced liquidation orders; side = side of the liquidation ORDER ('sell' = a long was liquidated).
CREATE TABLE IF NOT EXISTS pf_liquidations (
    ts       TIMESTAMPTZ NOT NULL,
    ts_local TIMESTAMPTZ NOT NULL,
    venue    TEXT        NOT NULL,
    symbol   TEXT        NOT NULL,
    side     TEXT        NOT NULL,
    px       DOUBLE PRECISION NOT NULL,
    qty      DOUBLE PRECISION NOT NULL
);

-- Data quality: continuity breaks (reconnect, sequence gap, poll failure). Consumers must not bridge them.
CREATE TABLE IF NOT EXISTS pf_gaps (
    ts     TIMESTAMPTZ NOT NULL,
    venue  TEXT        NOT NULL,
    symbol TEXT        NOT NULL,
    stream TEXT        NOT NULL,
    reason TEXT        NOT NULL
);

-- Data quality: measured `exchange - host` clock offset per venue, once a minute.
CREATE TABLE IF NOT EXISTS pf_clock (
    ts        TIMESTAMPTZ NOT NULL,
    venue     TEXT        NOT NULL,
    offset_ms BIGINT      NOT NULL
);

SELECT create_hypertable('pf_book',         'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('pf_bbo',          'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('pf_trades',       'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('pf_funding',      'ts', chunk_time_interval => INTERVAL '7 days', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('pf_mark',         'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('pf_oi',           'ts', chunk_time_interval => INTERVAL '7 days', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('pf_liquidations', 'ts', chunk_time_interval => INTERVAL '7 days', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('pf_gaps',         'ts', chunk_time_interval => INTERVAL '7 days', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('pf_clock',        'ts', chunk_time_interval => INTERVAL '7 days', create_default_indexes => FALSE, if_not_exists => TRUE);

CREATE INDEX IF NOT EXISTS idx_pf_book_sym_ts         ON pf_book         (venue, symbol, ts DESC);
CREATE INDEX IF NOT EXISTS idx_pf_bbo_sym_ts          ON pf_bbo          (venue, symbol, ts DESC);
CREATE INDEX IF NOT EXISTS idx_pf_trades_sym_ts       ON pf_trades       (venue, symbol, ts DESC);
CREATE INDEX IF NOT EXISTS idx_pf_funding_sym_ts      ON pf_funding      (venue, symbol, ts DESC);
CREATE INDEX IF NOT EXISTS idx_pf_mark_sym_ts         ON pf_mark         (venue, symbol, ts DESC);
CREATE INDEX IF NOT EXISTS idx_pf_oi_sym_ts           ON pf_oi           (venue, symbol, ts DESC);
CREATE INDEX IF NOT EXISTS idx_pf_liquidations_sym_ts ON pf_liquidations (venue, symbol, ts DESC);
CREATE INDEX IF NOT EXISTS idx_pf_gaps_ts             ON pf_gaps         (venue, ts DESC);
CREATE INDEX IF NOT EXISTS idx_pf_clock_ts            ON pf_clock        (venue, ts DESC);

-- Compression after 1 day for the big streams; raw books and BBO kept 30 days.
ALTER TABLE pf_book   SET (timescaledb.compress, timescaledb.compress_segmentby = 'venue, symbol', timescaledb.compress_orderby = 'ts DESC');
ALTER TABLE pf_bbo    SET (timescaledb.compress, timescaledb.compress_segmentby = 'venue, symbol', timescaledb.compress_orderby = 'ts DESC');
ALTER TABLE pf_trades SET (timescaledb.compress, timescaledb.compress_segmentby = 'venue, symbol', timescaledb.compress_orderby = 'ts DESC');
ALTER TABLE pf_mark   SET (timescaledb.compress, timescaledb.compress_segmentby = 'venue, symbol', timescaledb.compress_orderby = 'ts DESC');

SELECT add_compression_policy('pf_book',   INTERVAL '1 day', if_not_exists => TRUE);
SELECT add_compression_policy('pf_bbo',    INTERVAL '1 day', if_not_exists => TRUE);
SELECT add_compression_policy('pf_trades', INTERVAL '1 day', if_not_exists => TRUE);
SELECT add_compression_policy('pf_mark',   INTERVAL '1 day', if_not_exists => TRUE);

SELECT add_retention_policy('pf_book', INTERVAL '30 days', if_not_exists => TRUE);
SELECT add_retention_policy('pf_bbo',  INTERVAL '30 days', if_not_exists => TRUE);
