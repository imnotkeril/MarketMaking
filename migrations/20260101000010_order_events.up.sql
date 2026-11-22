-- order_events: append-only order lifecycle log (H-B18 / R-11, R-15; G3, G10).
-- One row per CREATED / ACK / REJECT / CANCEL decision of the router. CREATED is
-- written BEFORE the venue call, so a crash between persist and send leaves a
-- CREATED row without an ACK that startup reconciliation can inspect. The
-- partial unique index makes a reused client_order_id impossible to record
-- twice (idempotency survives a restart). Plain table (not a hypertable):
-- Timescale unique indexes must include the partition column.
CREATE TABLE IF NOT EXISTS order_events (
    id              BIGSERIAL   PRIMARY KEY,
    ts              TIMESTAMPTZ NOT NULL,
    symbol          TEXT        NOT NULL,
    venue           TEXT        NOT NULL,
    event           TEXT        NOT NULL CHECK (event IN ('CREATED', 'ACK', 'REJECT', 'CANCEL')),
    client_order_id UUID,
    order_id        TEXT,
    side            TEXT,
    size            NUMERIC,
    price           NUMERIC,
    reason          TEXT
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_order_events_created_client_id
    ON order_events (client_order_id) WHERE event = 'CREATED';
CREATE INDEX IF NOT EXISTS idx_order_events_symbol_ts ON order_events (symbol, ts DESC);
CREATE INDEX IF NOT EXISTS idx_order_events_client_id ON order_events (client_order_id);
