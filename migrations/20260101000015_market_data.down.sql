-- Reverts S1-F13: drops the recorder tables (recorded market data is lost).
SELECT remove_retention_policy('md_trades',   if_exists => TRUE);
SELECT remove_retention_policy('md_book',     if_exists => TRUE);
SELECT remove_compression_policy('md_trades', if_exists => TRUE);
SELECT remove_compression_policy('md_book',   if_exists => TRUE);
DROP TABLE IF EXISTS md_book;
DROP TABLE IF EXISTS md_trades;
