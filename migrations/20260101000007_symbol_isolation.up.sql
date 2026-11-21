-- Multi-pair isolation: several bot instances (one per trading pair) share one
-- database. Old rows keep symbol = NULL (pre-isolation, pair unknown).
ALTER TABLE fills        ADD COLUMN IF NOT EXISTS symbol TEXT;
ALTER TABLE quotes_sent  ADD COLUMN IF NOT EXISTS symbol TEXT;
ALTER TABLE signals      ADD COLUMN IF NOT EXISTS symbol TEXT;
ALTER TABLE alerts       ADD COLUMN IF NOT EXISTS symbol TEXT;
ALTER TABLE venue_health ADD COLUMN IF NOT EXISTS symbol TEXT;

CREATE INDEX IF NOT EXISTS idx_fills_symbol_ts        ON fills (symbol, ts DESC);
CREATE INDEX IF NOT EXISTS idx_quotes_sent_symbol_ts  ON quotes_sent (symbol, ts DESC);
CREATE INDEX IF NOT EXISTS idx_signals_symbol_ts      ON signals (symbol, ts DESC);
CREATE INDEX IF NOT EXISTS idx_alerts_symbol_ts       ON alerts (symbol, ts DESC);
CREATE INDEX IF NOT EXISTS idx_venue_health_symbol_ts ON venue_health (symbol, ts DESC);
