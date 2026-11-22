-- ALREADY APPLIED on 2026-11-22 (about 10:45 UTC) to the local paper DB.
-- DO NOT RE-RUN. Kept as a record only (H-B11 follow-up, user OK 2026-11-22).
--
-- What it did: moved the BTC/USDT paper fills of the day traded under the
-- pre-H-B11 limits (3276 rows, ts 2026-11-22 09:28:20 .. 09:50:35 UTC) from
-- `fills` into `fills_archive` with archived_at / archive_reason, then deleted
-- them from `fills`, so restore and the P&L curve start clean. The companion
-- P&L curve archive is docs/ops/archive-btc-pnl-snapshots-2026-11-22.sql.
--
-- Reconstructed from the resulting data (the archived rows, their reason text
-- and the table definition) because the original one-off statement was not
-- saved. Row set and reason match the live DB; the exact WHERE of the original
-- run may have differed in its upper time bound. The table is now created by
-- migration 20260101000012_archive_tables.
\set ON_ERROR_STOP on
BEGIN;
SELECT count(*) AS to_move FROM fills
 WHERE symbol = 'BTC/USDT' AND ts >= '2026-11-22 00:00:00+00';
INSERT INTO fills_archive
       (fill_id, venue, side, size, price, fee, pnl, order_id, ts, symbol, archive_reason)
SELECT fill_id, venue, side, size, price, fee, pnl, order_id, ts, symbol,
       'H-B11: BTC paper day traded under pre-H-B11 limits (user OK 2026-11-22)'
  FROM fills
 WHERE symbol = 'BTC/USDT' AND ts >= '2026-11-22 00:00:00+00';
DELETE FROM fills
 WHERE symbol = 'BTC/USDT' AND ts >= '2026-11-22 00:00:00+00';
COMMIT;
