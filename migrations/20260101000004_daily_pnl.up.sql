-- daily_pnl — ТЗ §6.3 (plain table, rollup written once/day by Pnl task)
CREATE TABLE IF NOT EXISTS daily_pnl (
    date     DATE PRIMARY KEY,
    realized NUMERIC,
    fees     NUMERIC,
    net      NUMERIC,
    fills    INT,
    win_rate NUMERIC,
    sharpe   NUMERIC
);
