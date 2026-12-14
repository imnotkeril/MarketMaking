-- F3-22 order history of one account, newest first (`GET /api/st/instances/{id}/orders`). One mm instance writes about
-- 500,000 orders a day, so a page must not sort them all. Idempotent and additive, applied like 023: by `strategy_host`
-- with raw SQL at startup, and by the migrator of the next mm_bot build, where it is a no-op.

CREATE INDEX IF NOT EXISTS tm_orders_account_created ON tm_orders (account, created_at, client_id);
