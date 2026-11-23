-- S1-F13 / F-13 market-data recorder: raw public trades and top-N book
-- snapshots per venue, for replay and microstructure research. Idempotent.
--
-- ts is the exchange timestamp (partition column); recv_ts is the local
-- arrival time (exchange clocks drift, see known-traps). Rows are append-only
-- and not unique (the same trade_id may be re-sent after a reconnect), so
-- there is no unique index; queries filter on (symbol, venue, ts).
--
-- md_book keeps four parallel arrays (best level first): bid_px/bid_sz
-- descending by price, ask_px/ask_sz ascending. Arrays are index-aligned.
--
-- 1-day chunks; compressed after 1 day (segmentby symbol, venue; orderby
-- ts DESC); dropped after 30 days. Compressed chunks reject UPDATE/DELETE
-- (docs/RUNBOOK.md section 8); these tables are never updated.

CREATE TABLE IF NOT EXISTS md_trades (
    ts        TIMESTAMPTZ NOT NULL,
    recv_ts   TIMESTAMPTZ NOT NULL,
    symbol    TEXT        NOT NULL,
    venue     TEXT        NOT NULL,
    price     NUMERIC     NOT NULL,
    size      NUMERIC     NOT NULL,
    side      TEXT        NOT NULL,   -- aggressor: BUY | SELL
    trade_id  TEXT        NOT NULL
);

CREATE TABLE IF NOT EXISTS md_book (
    ts        TIMESTAMPTZ NOT NULL,
    recv_ts   TIMESTAMPTZ NOT NULL,
    symbol    TEXT        NOT NULL,
    venue     TEXT        NOT NULL,
    bid_px    NUMERIC[]   NOT NULL,
    bid_sz    NUMERIC[]   NOT NULL,
    ask_px    NUMERIC[]   NOT NULL,
    ask_sz    NUMERIC[]   NOT NULL
);

SELECT create_hypertable('md_trades', 'ts', chunk_time_interval => INTERVAL '1 day',
                         create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('md_book',   'ts', chunk_time_interval => INTERVAL '1 day',
                         create_default_indexes => FALSE, if_not_exists => TRUE);

CREATE INDEX IF NOT EXISTS idx_md_trades_symbol_venue_ts ON md_trades (symbol, venue, ts DESC);
CREATE INDEX IF NOT EXISTS idx_md_book_symbol_venue_ts   ON md_book   (symbol, venue, ts DESC);

ALTER TABLE md_trades SET (timescaledb.compress, timescaledb.compress_segmentby = 'symbol, venue', timescaledb.compress_orderby = 'ts DESC');
ALTER TABLE md_book   SET (timescaledb.compress, timescaledb.compress_segmentby = 'symbol, venue', timescaledb.compress_orderby = 'ts DESC');

SELECT add_compression_policy('md_trades', INTERVAL '1 day', if_not_exists => TRUE);
SELECT add_compression_policy('md_book',   INTERVAL '1 day', if_not_exists => TRUE);

SELECT add_retention_policy('md_trades', INTERVAL '30 days', if_not_exists => TRUE);
SELECT add_retention_policy('md_book',   INTERVAL '30 days', if_not_exists => TRUE);
