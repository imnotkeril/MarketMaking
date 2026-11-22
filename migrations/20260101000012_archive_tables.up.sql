-- fills_archive / pnl_snapshots_archive: cold storage for paper-run rows that
-- were moved out of the live tables by an approved cleanup (H-B11, H-F7; see
-- docs/ops/). The tables were first created by hand on 2026-11-22; this
-- migration makes them part of the schema. Idempotent: a no-op where the
-- tables already exist with this shape.
CREATE TABLE IF NOT EXISTS fills_archive (
    fill_id        TEXT        NOT NULL,
    venue          TEXT        NOT NULL,
    side           TEXT        NOT NULL,
    size           NUMERIC     NOT NULL,
    price          NUMERIC     NOT NULL,
    fee            NUMERIC     NOT NULL,
    pnl            NUMERIC,
    order_id       TEXT        NOT NULL,
    ts             TIMESTAMPTZ NOT NULL,
    symbol         TEXT,
    archived_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    archive_reason TEXT
);

CREATE TABLE IF NOT EXISTS pnl_snapshots_archive (
    symbol         TEXT        NOT NULL,
    ts             TIMESTAMPTZ NOT NULL,
    realized       NUMERIC     NOT NULL,
    unrealized     NUMERIC     NOT NULL,
    fees           NUMERIC     NOT NULL,
    net            NUMERIC     NOT NULL,
    position       NUMERIC     NOT NULL,
    archived_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    archive_reason TEXT
);
CREATE INDEX IF NOT EXISTS idx_pnl_snapshots_archive_symbol_ts
    ON pnl_snapshots_archive (symbol, ts);
