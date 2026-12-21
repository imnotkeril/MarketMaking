-- MM-V01 / MDX: public market-data recorder for venues outside the three of
-- `md_book` / `md_trades` (first venue: MEXC spot, maker fee 0). Same columns,
-- same keys, same policies as migration 015; separate tables so the replay of
-- the core recording (and its `golden` schema) never sees these rows.
-- `venue` is the lowercase venue name ('mexc'), `symbol` the bot spelling
-- ('BTC/USDT'). Idempotent: `record_mexc` applies this file at start.

CREATE TABLE IF NOT EXISTS mdx_trades (
    ts        TIMESTAMPTZ NOT NULL,
    recv_ts   TIMESTAMPTZ NOT NULL,
    symbol    TEXT        NOT NULL,
    venue     TEXT        NOT NULL,
    price     NUMERIC     NOT NULL,
    size      NUMERIC     NOT NULL,
    side      TEXT        NOT NULL,   -- aggressor: BUY | SELL
    trade_id  TEXT        NOT NULL
);

CREATE TABLE IF NOT EXISTS mdx_book (
    ts        TIMESTAMPTZ NOT NULL,
    recv_ts   TIMESTAMPTZ NOT NULL,
    symbol    TEXT        NOT NULL,
    venue     TEXT        NOT NULL,
    bid_px    NUMERIC[]   NOT NULL,
    bid_sz    NUMERIC[]   NOT NULL,
    ask_px    NUMERIC[]   NOT NULL,
    ask_sz    NUMERIC[]   NOT NULL
);

SELECT create_hypertable('mdx_trades', 'ts', chunk_time_interval => INTERVAL '1 day',
                         create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('mdx_book',   'ts', chunk_time_interval => INTERVAL '1 day',
                         create_default_indexes => FALSE, if_not_exists => TRUE);

CREATE INDEX IF NOT EXISTS idx_mdx_trades_symbol_venue_ts ON mdx_trades (symbol, venue, ts DESC);
CREATE INDEX IF NOT EXISTS idx_mdx_book_symbol_venue_ts   ON mdx_book   (symbol, venue, ts DESC);

ALTER TABLE mdx_trades SET (timescaledb.compress, timescaledb.compress_segmentby = 'symbol, venue', timescaledb.compress_orderby = 'ts DESC');
ALTER TABLE mdx_book   SET (timescaledb.compress, timescaledb.compress_segmentby = 'symbol, venue', timescaledb.compress_orderby = 'ts DESC');

SELECT add_compression_policy('mdx_trades', INTERVAL '1 day', if_not_exists => TRUE);
SELECT add_compression_policy('mdx_book',   INTERVAL '1 day', if_not_exists => TRUE);

SELECT add_retention_policy('mdx_trades', INTERVAL '30 days', if_not_exists => TRUE);
SELECT add_retention_policy('mdx_book',   INTERVAL '30 days', if_not_exists => TRUE);
