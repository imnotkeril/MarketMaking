-- S5 Polymarket paper rewards maker (pm_bot). Idempotent: pm_bot applies this file itself with raw SQL at
-- startup (it does not run the sqlx migrator, so the running mm_bot binaries never meet an unknown migration);
-- the next mm_bot build applies it through the migrator, where IF NOT EXISTS makes it a no-op.
--
-- run_id = one pm_bot process start (UTC 'YYYYMMDDTHHMMSSZ'); every paper row carries it so a run is read
-- back as one experiment. Prices are YES-token probabilities, sizes are shares, money is USD.

CREATE TABLE IF NOT EXISTS pm_markets (
    condition_id   TEXT PRIMARY KEY,
    question       TEXT        NOT NULL,
    slug           TEXT        NOT NULL,
    yes_token      TEXT        NOT NULL,
    no_token       TEXT        NOT NULL,
    outcome_yes    TEXT        NOT NULL,
    outcome_no     TEXT        NOT NULL,
    tick           NUMERIC     NOT NULL,
    min_order_size NUMERIC     NOT NULL,
    rate_per_day   NUMERIC     NOT NULL,
    min_size       NUMERIC     NOT NULL,
    max_spread_c   NUMERIC     NOT NULL,
    end_date       TIMESTAMPTZ,
    updated_at     TIMESTAMPTZ NOT NULL
);

-- Top-10 YES book every 10 s per market (arrays best level first, index-aligned).
CREATE TABLE IF NOT EXISTS pm_book (
    ts           TIMESTAMPTZ NOT NULL,
    condition_id TEXT        NOT NULL,
    bid_px       NUMERIC[]   NOT NULL,
    bid_sz       NUMERIC[]   NOT NULL,
    ask_px       NUMERIC[]   NOT NULL,
    ask_sz       NUMERIC[]   NOT NULL
);

-- Every print on the YES book (NO-token prints mirrored: price 1 - q, opposite taker side).
CREATE TABLE IF NOT EXISTS pm_prints (
    ts           TIMESTAMPTZ NOT NULL,   -- exchange time
    recv_ts      TIMESTAMPTZ NOT NULL,   -- local receive time
    condition_id TEXT        NOT NULL,
    price        NUMERIC     NOT NULL,
    size         NUMERIC     NOT NULL,
    taker        TEXT        NOT NULL,   -- BUY | SELL (YES side)
    from_no      BOOLEAN     NOT NULL
);

-- Our quote changes: price NULL = side pulled (reason says why).
CREATE TABLE IF NOT EXISTS pm_quotes (
    ts           TIMESTAMPTZ NOT NULL,
    run_id       TEXT        NOT NULL,
    condition_id TEXT        NOT NULL,
    side         TEXT        NOT NULL,   -- bid | ask (YES book)
    price        NUMERIC,
    size         NUMERIC,
    reason       TEXT
);

CREATE TABLE IF NOT EXISTS pm_fills (
    ts           TIMESTAMPTZ NOT NULL,
    run_id       TEXT        NOT NULL,
    condition_id TEXT        NOT NULL,
    side         TEXT        NOT NULL,   -- bid = bought YES, ask = sold YES (= bought NO)
    price        NUMERIC     NOT NULL,
    size         NUMERIC     NOT NULL,
    through      BOOLEAN     NOT NULL,
    mid          NUMERIC
);

-- One row per minute sample of the liquidity-rewards scoring.
CREATE TABLE IF NOT EXISTS pm_rewards (
    ts           TIMESTAMPTZ      NOT NULL,
    run_id       TEXT             NOT NULL,
    condition_id TEXT             NOT NULL,
    adj_mid      DOUBLE PRECISION NOT NULL,
    our_q        DOUBLE PRECISION NOT NULL,
    crowd_q      DOUBLE PRECISION NOT NULL,
    share        DOUBLE PRECISION NOT NULL,
    usd          DOUBLE PRECISION NOT NULL
);

-- Guard triggers, state changes and selection changes.
CREATE TABLE IF NOT EXISTS pm_risk_events (
    ts           TIMESTAMPTZ NOT NULL,
    run_id       TEXT        NOT NULL,
    condition_id TEXT        NOT NULL,
    kind         TEXT        NOT NULL,
    detail       TEXT        NOT NULL
);

-- Per-minute mark per market: trade P&L = cash + inventory x mid.
CREATE TABLE IF NOT EXISTS pm_pnl (
    ts           TIMESTAMPTZ      NOT NULL,
    run_id       TEXT             NOT NULL,
    condition_id TEXT             NOT NULL,
    mid          DOUBLE PRECISION,
    inventory    DOUBLE PRECISION NOT NULL,
    cash         DOUBLE PRECISION NOT NULL,
    trade_pnl    DOUBLE PRECISION NOT NULL,
    rewards_usd  DOUBLE PRECISION NOT NULL,
    worst_loss   DOUBLE PRECISION NOT NULL
);

SELECT create_hypertable('pm_book',        'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('pm_prints',      'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('pm_quotes',      'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('pm_fills',       'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('pm_rewards',     'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('pm_risk_events', 'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);
SELECT create_hypertable('pm_pnl',         'ts', chunk_time_interval => INTERVAL '1 day', create_default_indexes => FALSE, if_not_exists => TRUE);

CREATE INDEX IF NOT EXISTS idx_pm_book_cond_ts        ON pm_book        (condition_id, ts DESC);
CREATE INDEX IF NOT EXISTS idx_pm_prints_cond_ts      ON pm_prints      (condition_id, ts DESC);
CREATE INDEX IF NOT EXISTS idx_pm_quotes_run_ts       ON pm_quotes      (run_id, ts DESC);
CREATE INDEX IF NOT EXISTS idx_pm_fills_run_ts        ON pm_fills       (run_id, ts DESC);
CREATE INDEX IF NOT EXISTS idx_pm_rewards_run_ts      ON pm_rewards     (run_id, ts DESC);
CREATE INDEX IF NOT EXISTS idx_pm_risk_events_run_ts  ON pm_risk_events (run_id, ts DESC);
CREATE INDEX IF NOT EXISTS idx_pm_pnl_run_ts          ON pm_pnl         (run_id, ts DESC);

SELECT add_retention_policy('pm_book',   INTERVAL '30 days', if_not_exists => TRUE);
SELECT add_retention_policy('pm_prints', INTERVAL '30 days', if_not_exists => TRUE);
SELECT add_retention_policy('pm_quotes', INTERVAL '30 days', if_not_exists => TRUE);
SELECT add_retention_policy('pm_pnl',    INTERVAL '30 days', if_not_exists => TRUE);
