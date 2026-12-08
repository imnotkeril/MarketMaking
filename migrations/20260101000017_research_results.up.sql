-- S4: latest result of each research tool (signal IC, venue comparison, arbitrage, Polymarket,
-- DEX), written by research/**/*.py and shown on the dashboard's Research page. One row per
-- tool; payload is JSON kept as text (sqlx is built without the json feature).
CREATE TABLE IF NOT EXISTS research_results (
    kind       TEXT PRIMARY KEY,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    payload    TEXT NOT NULL
);
