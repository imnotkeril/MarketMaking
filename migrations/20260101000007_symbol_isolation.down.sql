DROP INDEX IF EXISTS idx_venue_health_symbol_ts;
DROP INDEX IF EXISTS idx_alerts_symbol_ts;
DROP INDEX IF EXISTS idx_signals_symbol_ts;
DROP INDEX IF EXISTS idx_quotes_sent_symbol_ts;
DROP INDEX IF EXISTS idx_fills_symbol_ts;

ALTER TABLE venue_health DROP COLUMN IF EXISTS symbol;
ALTER TABLE alerts       DROP COLUMN IF EXISTS symbol;
ALTER TABLE signals      DROP COLUMN IF EXISTS symbol;
ALTER TABLE quotes_sent  DROP COLUMN IF EXISTS symbol;
ALTER TABLE fills        DROP COLUMN IF EXISTS symbol;
