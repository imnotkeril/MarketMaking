\set ON_ERROR_STOP on
BEGIN;
CREATE TABLE IF NOT EXISTS pnl_snapshots_archive (
  symbol text NOT NULL, ts timestamptz NOT NULL, realized numeric NOT NULL, unrealized numeric NOT NULL,
  fees numeric NOT NULL, net numeric NOT NULL, position numeric NOT NULL,
  archived_at timestamptz NOT NULL DEFAULT now(), archive_reason text);
CREATE INDEX IF NOT EXISTS idx_pnl_snapshots_archive_symbol_ts ON pnl_snapshots_archive (symbol, ts);
SELECT count(*) AS to_move FROM pnl_snapshots WHERE symbol='BTC/USDT' AND ts >= '2026-11-22 00:00:00+00' AND ts < '2026-11-22 10:45:45+00';
INSERT INTO pnl_snapshots_archive (symbol, ts, realized, unrealized, fees, net, position, archive_reason)
  SELECT symbol, ts, realized, unrealized, fees, net, position, 'BTC 2026-11-22 pre-restart pnl curve (matches fills_archive, user approved H-F7)'
  FROM pnl_snapshots WHERE symbol='BTC/USDT' AND ts >= '2026-11-22 00:00:00+00' AND ts < '2026-11-22 10:45:45+00';
WITH d AS (DELETE FROM pnl_snapshots WHERE symbol='BTC/USDT' AND ts >= '2026-11-22 00:00:00+00' AND ts < '2026-11-22 10:45:45+00' RETURNING 1)
SELECT count(*) AS deleted FROM d;
DO $$ DECLARE a bigint; BEGIN
  SELECT count(*) INTO a FROM pnl_snapshots_archive WHERE symbol='BTC/USDT' AND archive_reason LIKE 'BTC 2026-11-22 pre-restart%';
  IF a <> (SELECT count(*) FROM pnl_snapshots_archive WHERE symbol='BTC/USDT' AND ts >= '2026-11-22 00:00:00+00' AND ts < '2026-11-22 10:45:45+00') THEN RAISE EXCEPTION 'archive count mismatch'; END IF;
  IF EXISTS (SELECT 1 FROM pnl_snapshots WHERE symbol='BTC/USDT' AND ts >= '2026-11-22 00:00:00+00' AND ts < '2026-11-22 10:45:45+00') THEN RAISE EXCEPTION 'rows remain'; END IF;
END $$;
COMMIT;
select count(*) archived from pnl_snapshots_archive;
select min(net)::numeric(12,2) from pnl_snapshots where symbol='BTC/USDT';
