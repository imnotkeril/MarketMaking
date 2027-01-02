-- PM-04: pm_bot carries its paper position across restarts. One row per market = the latest state, upserted
-- on every paper fill (inv = YES shares, > 0 long YES, < 0 long NO; cost = USD paid for the open position,
-- the basis of `cap_mode: cost`; cash = USD received minus paid, so trade P&L = cash + inv x mark stays
-- continuous). pm_bot reads it at start (rows with inv <> 0, joined with pm_markets) and restores those
-- markets before the first selection. Not a hypertable and no retention: it holds one small row per market.
-- Idempotent: pm_bot applies this file itself at start (like 018); the next mm_bot build applies it through
-- the migrator, where IF NOT EXISTS makes it a no-op.

CREATE TABLE IF NOT EXISTS pm_positions (
    condition_id TEXT             PRIMARY KEY,
    inv          NUMERIC          NOT NULL,
    cost         NUMERIC          NOT NULL,
    cash         NUMERIC          NOT NULL,
    run_id       TEXT             NOT NULL,   -- the pm_bot run that wrote the row
    updated_at   TIMESTAMPTZ      NOT NULL
);
