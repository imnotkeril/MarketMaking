-- OPS-03: rows and checksum per account of the order history, on either layout. Read only.
-- Run it before and after a switch with nothing writing in between: the lines must be equal.
--   psql -X -At -f counts.sql > before.txt      (order rows in the archive count as order rows)
-- The checksum is a sum over all columns of every row, so the order of the rows does not matter.
\set ON_ERROR_STOP on
SELECT CASE WHEN to_regclass('tm_orders_all') IS NULL THEN 'tm_orders' ELSE 'tm_orders_all' END AS orders \gset
BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY;
SELECT 'orders', account, count(*), sum(hashtextextended(t::text, 0)) FROM :orders t GROUP BY account ORDER BY account;
SELECT 'open', account, count(*), sum(hashtextextended(t::text, 0)) FROM tm_orders t
  WHERE status IN ('pending', 'open', 'partially_filled') GROUP BY account ORDER BY account;
SELECT 'events', account, count(*), sum(hashtextextended(t::text, 0)) FROM tm_events t GROUP BY account ORDER BY account;
COMMIT;
