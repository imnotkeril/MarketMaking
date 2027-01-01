-- TERM-04 alerts of the manual paper terminal. An alert fires once (fired_at is set), then it is off until it is armed again.
-- Idempotent and additive: the `terminal` binary applies this file itself with raw SQL at startup, like 022.

CREATE TABLE IF NOT EXISTS tm_alerts (
    account     TEXT        NOT NULL,
    id          TEXT        NOT NULL,
    symbol      TEXT        NOT NULL,
    -- What it waits for: {"kind": "price" | "level" | "density", ...} (dashboard_api `AlertRule`).
    rule        JSONB       NOT NULL,
    note        TEXT        NOT NULL DEFAULT '',
    -- What it compares with: the price and the walls at the time it was armed (bot_core terminal/alerts.rs `Seen`).
    seen        JSONB       NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL,
    armed_at    TIMESTAMPTZ NOT NULL,
    -- NULL = armed.
    fired_at    TIMESTAMPTZ,
    fired_price NUMERIC,
    fired_text  TEXT,
    while_down  BOOLEAN     NOT NULL DEFAULT false,
    PRIMARY KEY (account, id)
);
