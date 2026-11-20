-- quotes_sent (hypertable) — ТЗ §6.3
CREATE TABLE IF NOT EXISTS quotes_sent (
    venue    TEXT        NOT NULL,
    bid      NUMERIC     NOT NULL,
    ask      NUMERIC     NOT NULL,
    bid_size NUMERIC     NOT NULL,
    ask_size NUMERIC     NOT NULL,
    skew_bps NUMERIC     NOT NULL,
    regime   TEXT        NOT NULL,
    ts       TIMESTAMPTZ NOT NULL
);

SELECT create_hypertable('quotes_sent', 'ts', if_not_exists => TRUE);

CREATE INDEX IF NOT EXISTS idx_quotes_sent_ts_venue ON quotes_sent (ts DESC, venue);
