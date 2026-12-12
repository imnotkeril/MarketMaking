-- F3-05 strategy runtime (paper only): instances, latest snapshots, events, equity, markouts, host kill switch.
-- Idempotent and additive: the `strategy_host` binary applies this file itself with raw SQL at startup (pattern of
-- 018-022); the next mm_bot build applies it through the migrator, where IF NOT EXISTS makes it a no-op. Orders, fills,
-- positions and risk days live in the `tm_*` tables of 022 under the account `st:<instance>`.

CREATE TABLE IF NOT EXISTS st_instances (
    id            TEXT        PRIMARY KEY,
    strategy      TEXT        NOT NULL,
    config        JSONB       NOT NULL,
    params_hash   TEXT        NOT NULL,
    lifecycle     TEXT        NOT NULL DEFAULT 'candidate' CHECK (lifecycle IN ('candidate', 'paper', 'retired')),
    desired_state TEXT        NOT NULL DEFAULT 'stopped' CHECK (desired_state IN ('running', 'stopped')),
    -- Bumped on every start; part of every client order id.
    generation    BIGINT      NOT NULL DEFAULT 0,
    killed        BOOLEAN     NOT NULL DEFAULT FALSE,
    kill_reason   TEXT,
    created_at    TIMESTAMPTZ NOT NULL,
    updated_at    TIMESTAMPTZ NOT NULL
);

-- Latest strategy state only.
CREATE TABLE IF NOT EXISTS st_snapshots (
    instance    TEXT        PRIMARY KEY,
    generation  BIGINT      NOT NULL,
    ts          TIMESTAMPTZ NOT NULL,
    data        JSONB       NOT NULL
);

-- Append-only log; instance is NULL for host events.
CREATE TABLE IF NOT EXISTS st_events (
    id          BIGSERIAL   PRIMARY KEY,
    instance    TEXT,
    generation  BIGINT,
    ts          TIMESTAMPTZ NOT NULL,
    kind        TEXT        NOT NULL,
    detail      JSONB       NOT NULL
);
CREATE INDEX IF NOT EXISTS st_events_instance_ts ON st_events (instance, ts);

-- One point per instance and minute (ts is truncated by the writer). Money in quote units, totals since the start.
CREATE TABLE IF NOT EXISTS st_equity (
    instance      TEXT        NOT NULL,
    ts            TIMESTAMPTZ NOT NULL,
    equity        NUMERIC     NOT NULL,
    realized      NUMERIC     NOT NULL,
    unrealized    NUMERIC     NOT NULL,
    fees          NUMERIC     NOT NULL,
    funding       NUMERIC     NOT NULL,
    -- Equity had the retail fee tier applied (ADR-P4); NULL until computed.
    equity_retail NUMERIC,
    detail        JSONB       NOT NULL DEFAULT '{}',
    PRIMARY KEY (instance, ts)
);

-- Mid move after each passive fill, positive = good for us. fill_no counts the fills of one order from 0.
CREATE TABLE IF NOT EXISTS st_markouts (
    instance    TEXT        NOT NULL,
    client_id   TEXT        NOT NULL,
    fill_no     INTEGER     NOT NULL,
    horizon_s   INTEGER     NOT NULL,
    instrument  TEXT        NOT NULL,
    side        TEXT        NOT NULL,
    price       NUMERIC     NOT NULL,
    qty         NUMERIC     NOT NULL,
    mid         NUMERIC     NOT NULL,
    markout_bps NUMERIC     NOT NULL,
    fill_ts     TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (instance, client_id, fill_no, horizon_s)
);
CREATE INDEX IF NOT EXISTS st_markouts_instance_ts ON st_markouts (instance, fill_ts);

-- Global kill switch: at most one row; no row means not killed.
CREATE TABLE IF NOT EXISTS st_host (
    one         BOOLEAN     PRIMARY KEY DEFAULT TRUE CHECK (one),
    killed      BOOLEAN     NOT NULL,
    reason      TEXT,
    updated_at  TIMESTAMPTZ NOT NULL
);
