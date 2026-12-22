-- Closed OHLCV bars and settled funding rates from public venue REST, written by `python -m lab backfill` and read by
-- `lab.data.bars`. Plain tables, not hypertables: the set is small (about 1.3 M hourly rows for 49 symbols and three
-- years), every query is one (venue, symbol, interval) over a time range, which the primary key serves directly, and
-- there is nothing for chunks to do here: no retention (this history must not expire) and no compression, so later
-- backfills of older ranges stay ordinary inserts. Idempotent and additive.

CREATE TABLE IF NOT EXISTS bars (
    venue            TEXT             NOT NULL,   -- 'binance_usdm'
    symbol           TEXT             NOT NULL,   -- venue spelling, 'BTCUSDT'
    interval         TEXT             NOT NULL,   -- '1h', '1d', ...
    ts               TIMESTAMPTZ      NOT NULL,   -- open time, UTC; only closed bars are stored
    open             DOUBLE PRECISION NOT NULL,
    high             DOUBLE PRECISION NOT NULL,
    low              DOUBLE PRECISION NOT NULL,
    close            DOUBLE PRECISION NOT NULL,
    volume           DOUBLE PRECISION NOT NULL,   -- base asset
    quote_volume     DOUBLE PRECISION NOT NULL,
    trades           BIGINT           NOT NULL,
    taker_buy_volume DOUBLE PRECISION NOT NULL,   -- base asset
    PRIMARY KEY (venue, symbol, interval, ts),
    CHECK (low > 0 AND high >= low AND open BETWEEN low AND high AND close BETWEEN low AND high)
);

CREATE TABLE IF NOT EXISTS funding_hist (
    venue        TEXT             NOT NULL,
    symbol       TEXT             NOT NULL,
    funding_time TIMESTAMPTZ      NOT NULL,   -- settlement time as the venue reports it
    rate         DOUBLE PRECISION NOT NULL,   -- settled rate, fraction per settlement
    PRIMARY KEY (venue, symbol, funding_time)
);
