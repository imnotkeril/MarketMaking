-- F-05 markouts and attribution.
--
-- fills.mid_at_quote: aggregated (cross-venue) mid when the order was decided,
--   carried order -> fill; the reference of the edge in the attribution.
-- fills.mid_at_fill:  aggregated mid when the fill was seen; replayed on
--   restart instead of the fill price (B-05 follow-up, restore.rs).
-- Both stay NULL for rows written before this migration.
--
-- fill_markouts (hypertable): mid move after each fill at +1/5/30/60 s from
-- the aggregated mid, signed so that positive = good for us. ts is the FILL
-- time (partition column); (fill_id, horizon_s, ts) makes the writer
-- idempotent (ON CONFLICT DO NOTHING) across restarts.
ALTER TABLE fills ADD COLUMN IF NOT EXISTS mid_at_quote NUMERIC;
ALTER TABLE fills ADD COLUMN IF NOT EXISTS mid_at_fill  NUMERIC;

CREATE TABLE IF NOT EXISTS fill_markouts (
    fill_id      TEXT        NOT NULL,
    symbol       TEXT        NOT NULL,
    venue        TEXT        NOT NULL,
    side         TEXT        NOT NULL,
    horizon_s    INTEGER     NOT NULL,
    mid          NUMERIC     NOT NULL,
    markout_bps  NUMERIC     NOT NULL,
    markout_usd  NUMERIC     NOT NULL,
    ts           TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (fill_id, horizon_s, ts)
);

SELECT create_hypertable('fill_markouts', 'ts', if_not_exists => TRUE);

CREATE INDEX IF NOT EXISTS idx_fill_markouts_symbol_ts ON fill_markouts (symbol, ts DESC);
