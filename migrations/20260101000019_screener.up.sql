-- S6 market-making coin screener (`screener`, ADR-S6). Idempotent like 018: the screener binary applies this file
-- itself with raw SQL at startup; the next mm_bot build applies it through the sqlx migrator as a no-op.
--
-- One scr_samples row = one coin sampled on one venue for one window (book polled ~1 s, trades ~2 s). Economics
-- of a simulated passive touch quote are stored as notional-weighted SUMS plus their weights so any set of
-- windows aggregates exactly: edge = edge_sum / fill_usd; markout(h) = mk{h}_sum / w{h};
-- net(h) = (rs{h}_sum - fee_bps * w{h}) / w{h}  (rs = realized spread = edge + markout). All in bps / USDT.

CREATE TABLE IF NOT EXISTS scr_coins (
    venue           TEXT        NOT NULL,
    symbol          TEXT        NOT NULL,            -- BASE/QUOTE
    base            TEXT        NOT NULL,
    listed_at       TIMESTAMPTZ,                     -- Gate buy_start or first daily candle (>= 1000 d = old)
    listed_src      TEXT,                            -- 'venue' | 'kline' | 'kline_cap'
    first_seen      TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_seen       TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_price      DOUBLE PRECISION,
    vol_24h_usd     DOUBLE PRECISION,
    change_24h_pct  DOUBLE PRECISION,
    maker_fee_bps   DOUBLE PRECISION,
    candidate       BOOLEAN     NOT NULL DEFAULT FALSE,
    PRIMARY KEY (venue, symbol)
);

CREATE TABLE IF NOT EXISTS scr_samples (
    ts              TIMESTAMPTZ NOT NULL,            -- window end
    started_at      TIMESTAMPTZ NOT NULL,
    venue           TEXT        NOT NULL,
    symbol          TEXT        NOT NULL,
    run_id          TEXT        NOT NULL,
    window_s        DOUBLE PRECISION NOT NULL,
    quote_usd       DOUBLE PRECISION NOT NULL,
    n_books         INTEGER     NOT NULL,
    n_trades        INTEGER     NOT NULL,
    volume_usd      DOUBLE PRECISION NOT NULL,
    spread_med_bps  DOUBLE PRECISION,
    spread_mean_bps DOUBLE PRECISION,
    tick_bps        DOUBLE PRECISION,
    depth10_usd     DOUBLE PRECISION,
    depth50_usd     DOUBLE PRECISION,
    vol_1h_bps      DOUBLE PRECISION,
    last_mid        DOUBLE PRECISION,
    n_fills         INTEGER     NOT NULL,
    fill_usd        DOUBLE PRECISION NOT NULL,
    edge_sum        DOUBLE PRECISION NOT NULL,
    w5              DOUBLE PRECISION NOT NULL,
    mk5_sum         DOUBLE PRECISION NOT NULL,
    rs5_sum         DOUBLE PRECISION NOT NULL,
    w30             DOUBLE PRECISION NOT NULL,
    mk30_sum        DOUBLE PRECISION NOT NULL,
    rs30_sum        DOUBLE PRECISION NOT NULL,
    fee_bps         DOUBLE PRECISION NOT NULL,
    trades_lost     BOOLEAN     NOT NULL DEFAULT FALSE
);

SELECT create_hypertable('scr_samples', 'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);
CREATE INDEX IF NOT EXISTS idx_scr_samples_ts        ON scr_samples (ts DESC);
CREATE INDEX IF NOT EXISTS idx_scr_samples_coin_ts   ON scr_samples (venue, symbol, ts DESC);
SELECT add_retention_policy('scr_samples', INTERVAL '90 days', if_not_exists => TRUE);

-- Rollup per UTC day (written by the screener's rollup job for today and yesterday every few minutes).
CREATE TABLE IF NOT EXISTS scr_daily (
    day             DATE        NOT NULL,
    venue           TEXT        NOT NULL,
    symbol          TEXT        NOT NULL,
    windows         INTEGER     NOT NULL,
    sampled_s       DOUBLE PRECISION NOT NULL,
    n_trades        BIGINT      NOT NULL,
    volume_usd      DOUBLE PRECISION NOT NULL,
    spread_med_bps  DOUBLE PRECISION,
    depth10_usd     DOUBLE PRECISION,
    depth50_usd     DOUBLE PRECISION,
    vol_1h_bps      DOUBLE PRECISION,
    n_fills         BIGINT      NOT NULL,
    fill_usd        DOUBLE PRECISION NOT NULL,
    edge_bps        DOUBLE PRECISION,
    mk5_bps         DOUBLE PRECISION,
    mk30_bps        DOUBLE PRECISION,
    fee_bps         DOUBLE PRECISION,
    net5_bps        DOUBLE PRECISION,
    net30_bps       DOUBLE PRECISION,
    est_day_usd     DOUBLE PRECISION,
    lost_windows    INTEGER     NOT NULL DEFAULT 0,
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (day, venue, symbol)
);
