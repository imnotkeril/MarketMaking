-- F3-01: copies the parity windows out of the 30-day-retention hypertables into plain tables in
-- schema `golden`. freeze.sh runs this in ONE transaction, after filling the temp table
-- `freeze_windows (label, t_from, t_to)`. It only adds missing windows: a window already in
-- golden.manifest is never read, changed or copied again, so it is safe to re-run.
--
-- Rows are chosen by `ts`, like bin/backtest.rs does, from 60 minutes before the window (the
-- longest warmup used is 45). Table and column names equal the public ones, so a reader only
-- needs `search_path=golden`.

CREATE SCHEMA IF NOT EXISTS golden;

-- LIKE without INCLUDING: same columns and NOT NULLs, no hypertable, no policies.
CREATE TABLE IF NOT EXISTS golden.md_book   (LIKE public.md_book);
CREATE TABLE IF NOT EXISTS golden.md_trades (LIKE public.md_trades);
CREATE TABLE IF NOT EXISTS golden.signals   (LIKE public.signals);

CREATE TABLE IF NOT EXISTS golden.manifest (
    label     text        NOT NULL,
    tbl       text        NOT NULL,
    symbol    text        NOT NULL,
    t_from    timestamptz NOT NULL,   -- first copied instant (window start - 60 min)
    t_to      timestamptz NOT NULL,   -- exclusive
    n_rows    bigint      NOT NULL,
    digest    numeric     NOT NULL,   -- sum of row hashes: independent of row order
    frozen_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (label, tbl, symbol)
);

-- Row count and digest of one window of one table.
CREATE OR REPLACE FUNCTION golden.measure(p_schema text, p_tbl text, p_symbol text, p_from timestamptz, p_to timestamptz)
RETURNS TABLE (n_rows bigint, digest numeric)
LANGUAGE plpgsql STABLE
-- The text form of a timestamptz depends on the session: pin it.
SET timezone = 'UTC' SET datestyle = 'ISO, MDY' SET extra_float_digits = 1
AS $$
BEGIN
    RETURN QUERY EXECUTE format(
        'SELECT count(*), coalesce(sum(hashtextextended(t::text, 0)::numeric), 0)
           FROM %I.%I t WHERE symbol = $1 AND ts >= $2 AND ts < $3', p_schema, p_tbl)
        USING p_symbol, p_from, p_to;
END $$;

DO $$
DECLARE
    w   record;
    tab text;
    sym text;
    src record;
    dst record;
BEGIN
    FOR w IN SELECT label, t_from - interval '60 minutes' AS a, t_to AS b FROM freeze_windows ORDER BY t_from LOOP
        IF EXISTS (SELECT 1 FROM golden.manifest m WHERE m.label = w.label) THEN
            RAISE NOTICE '% already frozen, skipped', w.label;
            CONTINUE;
        END IF;
        -- Overlapping windows would store rows twice.
        IF EXISTS (SELECT 1 FROM golden.manifest m WHERE m.t_from < w.b AND w.a < m.t_to) THEN
            RAISE EXCEPTION 'window % overlaps a frozen one', w.label;
        END IF;
        FOREACH tab IN ARRAY ARRAY['md_book', 'md_trades', 'signals'] LOOP
            FOREACH sym IN ARRAY ARRAY['ETH/USDT', 'BTC/USDT'] LOOP
                EXECUTE format(
                    'INSERT INTO golden.%I SELECT * FROM public.%I
                      WHERE symbol = $1 AND ts >= $2 AND ts < $3 ORDER BY ts', tab, tab)
                    USING sym, w.a, w.b;
                SELECT * INTO src FROM golden.measure('public', tab, sym, w.a, w.b);
                SELECT * INTO dst FROM golden.measure('golden', tab, sym, w.a, w.b);
                IF src.n_rows = 0 THEN
                    RAISE EXCEPTION '% % %: the source has no rows', w.label, tab, sym;
                END IF;
                IF src IS DISTINCT FROM dst THEN
                    RAISE EXCEPTION '% % %: copy differs from source (% vs % rows)', w.label, tab, sym, dst.n_rows, src.n_rows;
                END IF;
                INSERT INTO golden.manifest (label, tbl, symbol, t_from, t_to, n_rows, digest)
                VALUES (w.label, tab, sym, w.a, w.b, dst.n_rows, dst.digest);
                RAISE NOTICE '% % %: % rows', w.label, tab, sym, dst.n_rows;
            END LOOP;
        END LOOP;
    END LOOP;
END $$;

CREATE INDEX IF NOT EXISTS golden_md_book_symbol_ts   ON golden.md_book   (symbol, ts);
CREATE INDEX IF NOT EXISTS golden_md_trades_symbol_ts ON golden.md_trades (symbol, ts);
CREATE INDEX IF NOT EXISTS golden_signals_symbol_ts   ON golden.signals   (symbol, ts);
