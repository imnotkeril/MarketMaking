-- kill_state: durable kill switch (H-B16 / R-06). One row per trading symbol
-- while that symbol is killed; absent row = not killed. Written before the
-- cancel-all on any kill, read at startup before quoting/router spawn, deleted
-- only by the PIN-gated clear-kill control action. Keyed by symbol so ETH and
-- BTC bot instances (shared DB) are independent.
CREATE TABLE IF NOT EXISTS kill_state (
    symbol    TEXT        PRIMARY KEY,
    reason    TEXT        NOT NULL,
    killed_at TIMESTAMPTZ NOT NULL
);
