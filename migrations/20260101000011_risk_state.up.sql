-- risk_state: daily-loss / drawdown baselines per trading symbol (H-B21 / R-22).
-- day_start_equity is the equity at the start of `day` (carried inventory
-- marked at the first mark of the day, the midnight mark for a running bot);
-- peak_equity is the drawdown high-water mark. Written by the risk publisher
-- on change, read on restart and clear-kill resume so a restart keeps the same
-- daily P&L and drawdown instead of re-basing at the carry's cost.
CREATE TABLE IF NOT EXISTS risk_state (
    symbol           TEXT        PRIMARY KEY,
    day              DATE        NOT NULL,
    day_start_equity NUMERIC     NOT NULL,
    peak_equity      NUMERIC     NOT NULL,
    capital_usd      NUMERIC     NOT NULL,
    updated_at       TIMESTAMPTZ NOT NULL DEFAULT now()
);
