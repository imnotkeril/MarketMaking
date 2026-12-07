-- F2-02 manual trading terminal (paper only): accounts, orders, fills, positions, daily risk windows, event log.
-- Idempotent: the `terminal` binary applies this file itself with raw SQL at startup (pattern of 018-021); the next
-- mm_bot build applies it through the migrator, where IF NOT EXISTS makes it a no-op. Nothing here reaches a venue.

CREATE TABLE IF NOT EXISTS tm_accounts (
    id          TEXT        PRIMARY KEY,
    deposit     NUMERIC     NOT NULL,
    fee_tier    TEXT        NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- One row per client id (idempotency key), written BEFORE the order reaches the paper engine.
CREATE TABLE IF NOT EXISTS tm_orders (
    account     TEXT        NOT NULL,
    client_id   TEXT        NOT NULL,
    instrument  TEXT        NOT NULL,
    side        TEXT        NOT NULL,
    request     JSONB       NOT NULL,
    status      TEXT        NOT NULL,
    filled_qty  NUMERIC     NOT NULL DEFAULT 0,
    avg_price   NUMERIC,
    reason      TEXT,
    created_at  TIMESTAMPTZ NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (account, client_id)
);
CREATE INDEX IF NOT EXISTS tm_orders_open ON tm_orders (account, status);

CREATE TABLE IF NOT EXISTS tm_fills (
    id          BIGSERIAL   PRIMARY KEY,
    account     TEXT        NOT NULL,
    client_id   TEXT        NOT NULL,
    instrument  TEXT        NOT NULL,
    side        TEXT        NOT NULL,
    price       NUMERIC     NOT NULL,
    qty         NUMERIC     NOT NULL,
    role        TEXT        NOT NULL,
    fee         NUMERIC     NOT NULL,
    ts          TIMESTAMPTZ NOT NULL
);
CREATE INDEX IF NOT EXISTS tm_fills_account_ts ON tm_fills (account, ts);

-- Latest position per instrument (restored on restart).
CREATE TABLE IF NOT EXISTS tm_positions (
    account     TEXT        NOT NULL,
    instrument  TEXT        NOT NULL,
    qty         NUMERIC     NOT NULL,
    avg_entry   NUMERIC     NOT NULL,
    realized    NUMERIC     NOT NULL,
    fees        NUMERIC     NOT NULL,
    funding     NUMERIC     NOT NULL,
    contract_size NUMERIC   NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (account, instrument)
);

-- Daily risk window (UTC day): start equity and the loss / profit lock.
CREATE TABLE IF NOT EXISTS tm_risk_days (
    account      TEXT        NOT NULL,
    day          DATE        NOT NULL,
    start_equity NUMERIC     NOT NULL,
    locked_at    TIMESTAMPTZ,
    lock_reason  TEXT,
    PRIMARY KEY (account, day)
);

-- Append-only log: exec events, risk rejections, locks, unlocks of the trade token.
CREATE TABLE IF NOT EXISTS tm_events (
    id          BIGSERIAL   PRIMARY KEY,
    account     TEXT        NOT NULL,
    ts          TIMESTAMPTZ NOT NULL,
    kind        TEXT        NOT NULL,
    client_id   TEXT,
    detail      JSONB       NOT NULL
);
CREATE INDEX IF NOT EXISTS tm_events_account_ts ON tm_events (account, ts);

-- F2-12 workspace: named grid layouts and per-symbol terminal settings (ladder step, densities, size presets, hotkeys).
-- Bodies are UI-owned JSON objects (validated and size-capped by the API).
CREATE TABLE IF NOT EXISTS tm_layouts (
    account     TEXT        NOT NULL,
    name        TEXT        NOT NULL,
    body        JSONB       NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (account, name)
);

CREATE TABLE IF NOT EXISTS tm_symbol_settings (
    account     TEXT        NOT NULL,
    symbol      TEXT        NOT NULL,
    body        JSONB       NOT NULL,
    updated_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (account, symbol)
);

-- F2-15 trade journal: the owner's notes per round trip (trips themselves are rebuilt from tm_fills).
-- trip_id = `<symbol>:<open ms>:<first client id>` (bot_core terminal/journal.rs).
CREATE TABLE IF NOT EXISTS tm_journal (
    account      TEXT        NOT NULL,
    trip_id      TEXT        NOT NULL,
    tag          TEXT        NOT NULL DEFAULT '',
    notes        TEXT        NOT NULL DEFAULT '',
    if_then      TEXT        NOT NULL DEFAULT '',
    better       TEXT        NOT NULL DEFAULT '',
    emotion      TEXT        NOT NULL DEFAULT '',
    risk         NUMERIC,
    snapshot_url TEXT        NOT NULL DEFAULT '',
    updated_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (account, trip_id)
);
