-- S1-B05 / PROPOSALS B-05: recompute fills.pnl (FIFO realized P&L) for rows
-- written before the bot stamped it. Idempotent: it recomputes every row from
-- the fill sequence, so running it twice changes nothing the second time.
--
-- Convention (must match crates/bot_core/src/routing/fill_pnl.rs):
--   * per symbol (= per bot instance), fills ordered by seq (arrival order,
--     migration 016; the live tracker stamps in that order);
--   * one FIFO lot queue per symbol, spanning venues;
--   * pnl = gross realized result of the lots closed by this fill
--     (fees are NOT included; they live in fills.fee);
--   * a fill that only opens or extends a position gets pnl = NULL,
--     a closing fill (also the closing leg of a flip) gets a number,
--     a break-even close is 0.
-- Rows with symbol IS NULL (pre-isolation) are left untouched.
--
-- Usage (take a dump first, see docs/RUNBOOK.md):
--   docker compose exec -T timescaledb sh -c \
--     'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -v ON_ERROR_STOP=1' < scripts/backfill_fill_pnl.sql
-- The script runs in ONE transaction. Replace COMMIT with ROLLBACK at the end
-- for a dry run that only prints the before/after report.

BEGIN;

CREATE TEMP TABLE _pnl_before ON COMMIT DROP AS
SELECT symbol, count(*) AS fills, count(pnl) AS with_pnl, coalesce(sum(pnl), 0) AS sum_pnl
FROM fills WHERE symbol IS NOT NULL GROUP BY symbol;

CREATE TEMP TABLE _fifo (
    symbol  TEXT,
    fill_id TEXT,
    ts      TIMESTAMPTZ,
    pnl     NUMERIC
) ON COMMIT DROP;

DO $$
DECLARE
    sym        TEXT;
    r          RECORD;
    lot_size   NUMERIC[];   -- signed remaining size of each open lot, oldest first
    lot_px     NUMERIC[];
    net        NUMERIC;
    remaining  NUMERIC;
    realized   NUMERIC;
    closes     BOOLEAN;
    close_sz   NUMERIC;
    lot_sign   NUMERIC;
BEGIN
    FOR sym IN SELECT DISTINCT symbol FROM fills WHERE symbol IS NOT NULL ORDER BY 1 LOOP
        lot_size := ARRAY[]::NUMERIC[];
        lot_px   := ARRAY[]::NUMERIC[];
        FOR r IN
            SELECT fill_id, ts, price, size, CASE side WHEN 'BUY' THEN 1 ELSE -1 END AS sgn
            FROM fills WHERE symbol = sym ORDER BY seq
        LOOP
            remaining := r.size * r.sgn;
            realized  := 0;
            SELECT coalesce(sum(x), 0) INTO net FROM unnest(lot_size) AS x;
            closes := net <> 0 AND sign(net) <> sign(remaining);

            WHILE remaining <> 0 AND coalesce(array_length(lot_size, 1), 0) > 0
                  AND sign(lot_size[1]) <> sign(remaining) LOOP
                lot_sign := sign(lot_size[1]);
                close_sz := least(abs(remaining), abs(lot_size[1]));
                realized := realized + (r.price - lot_px[1]) * close_sz * lot_sign;
                lot_size[1] := lot_size[1] - close_sz * lot_sign;
                remaining   := remaining + close_sz * lot_sign;
                IF lot_size[1] = 0 THEN
                    lot_size := lot_size[2:array_upper(lot_size, 1)];
                    lot_px   := lot_px[2:array_upper(lot_px, 1)];
                END IF;
            END LOOP;

            IF remaining <> 0 THEN
                lot_size := lot_size || remaining;
                lot_px   := lot_px   || r.price;
            END IF;

            INSERT INTO _fifo VALUES (sym, r.fill_id, r.ts, CASE WHEN closes THEN realized END);
        END LOOP;
    END LOOP;
END $$;

UPDATE fills f
SET pnl = round(x.pnl, 18)  -- rust_decimal holds at most 28 digits of scale
FROM _fifo x
WHERE f.symbol = x.symbol AND f.fill_id = x.fill_id AND f.ts = x.ts
  AND f.pnl IS DISTINCT FROM round(x.pnl, 18);

\echo === before ===
SELECT * FROM _pnl_before ORDER BY symbol;
\echo === after ===
SELECT symbol, count(*) AS fills, count(pnl) AS with_pnl,
       coalesce(sum(pnl), 0) AS sum_pnl, coalesce(sum(fee), 0) AS sum_fee
FROM fills WHERE symbol IS NOT NULL GROUP BY symbol ORDER BY symbol;

COMMIT;
