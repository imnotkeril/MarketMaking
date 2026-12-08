//! `TimescaleDB` storage of the S6 screener: schema bootstrap, coin upserts,
//! one row per sampled window, the daily rollup job and the scheduler's
//! "last sampled" map. Writes are small and rare (one sample per coin window),
//! so they go straight to the pool; a failed write is logged and dropped.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use dashboard_api::screener::AGG_SELECT;
use sqlx::{PgPool, Postgres, QueryBuilder, Row};

use super::metrics::WindowMetrics;
use super::venues::Venue;

/// Same file the sqlx migrator embeds for `mm_bot` (idempotent, see its header).
pub const SCHEMA: &str = include_str!("../../../../migrations/20260101000019_screener.up.sql");

/// Applies the S6 schema (idempotent).
///
/// # Errors
/// On any SQL error.
pub async fn ensure_schema(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(SCHEMA).execute(pool).await.map(|_| ())
}

/// One universe entry as stored in `scr_coins`.
#[derive(Debug, Clone, PartialEq)]
pub struct CoinRow {
    pub symbol: String,
    pub base: String,
    pub listed_at: Option<DateTime<Utc>>,
    pub listed_src: Option<&'static str>,
    pub last_price: f64,
    pub vol_24h_usd: f64,
    pub change_24h_pct: f64,
    pub maker_fee_bps: f64,
    pub candidate: bool,
}

/// Upserts the venue's universe (keeps `first_seen` and a known listing time).
///
/// # Errors
/// On any SQL error.
pub async fn upsert_coins(pool: &PgPool, venue: Venue, rows: &[CoinRow]) -> Result<(), sqlx::Error> {
    for chunk in rows.chunks(500) {
        let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
            "INSERT INTO scr_coins (venue, symbol, base, listed_at, listed_src, last_price, vol_24h_usd, change_24h_pct, maker_fee_bps, candidate) ",
        );
        qb.push_values(chunk, |mut b, r| {
            b.push_bind(venue.as_str())
                .push_bind(&r.symbol)
                .push_bind(&r.base)
                .push_bind(r.listed_at)
                .push_bind(r.listed_src)
                .push_bind(r.last_price)
                .push_bind(r.vol_24h_usd)
                .push_bind(r.change_24h_pct)
                .push_bind(r.maker_fee_bps)
                .push_bind(r.candidate);
        });
        qb.push(
            " ON CONFLICT (venue, symbol) DO UPDATE SET last_seen = now(), last_price = EXCLUDED.last_price,
              vol_24h_usd = EXCLUDED.vol_24h_usd, change_24h_pct = EXCLUDED.change_24h_pct,
              maker_fee_bps = EXCLUDED.maker_fee_bps, candidate = EXCLUDED.candidate,
              listed_at = COALESCE(EXCLUDED.listed_at, scr_coins.listed_at),
              listed_src = COALESCE(EXCLUDED.listed_src, scr_coins.listed_src)",
        );
        qb.build().execute(pool).await?;
    }
    Ok(())
}

/// Records a listing time found from the daily candles.
///
/// # Errors
/// On any SQL error.
pub async fn set_listed(pool: &PgPool, venue: Venue, symbol: &str, at: DateTime<Utc>, src: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE scr_coins SET listed_at = $3, listed_src = $4 WHERE venue = $1 AND symbol = $2")
        .bind(venue.as_str())
        .bind(symbol)
        .bind(at)
        .bind(src)
        .execute(pool)
        .await
        .map(|_| ())
}

/// What the collector remembers about a coin across restarts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KnownCoin {
    pub listed_at: Option<DateTime<Utc>>,
    pub first_seen: DateTime<Utc>,
    pub last_sampled: Option<DateTime<Utc>>,
}

/// Known coins of a venue with their last sample time (last 14 days).
///
/// # Errors
/// On any SQL error.
pub async fn known_coins(pool: &PgPool, venue: Venue) -> Result<HashMap<String, KnownCoin>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT c.symbol, c.listed_at, c.first_seen, s.last_ts
         FROM scr_coins c
         LEFT JOIN (SELECT symbol, max(ts) AS last_ts FROM scr_samples
                    WHERE venue = $1 AND ts > now() - INTERVAL '14 days' GROUP BY symbol) s USING (symbol)
         WHERE c.venue = $1",
    )
    .bind(venue.as_str())
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|r| {
            Ok((
                r.try_get::<String, _>("symbol")?,
                KnownCoin {
                    listed_at: r.try_get("listed_at")?,
                    first_seen: r.try_get("first_seen")?,
                    last_sampled: r.try_get("last_ts")?,
                },
            ))
        })
        .collect()
}

/// One finished sampling window.
#[derive(Debug, Clone)]
pub struct SampleRow {
    pub venue: Venue,
    pub symbol: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub quote_usd: f64,
    pub trades_lost: bool,
    pub m: WindowMetrics,
}

/// Inserts one window.
///
/// # Errors
/// On any SQL error.
pub async fn insert_sample(pool: &PgPool, run_id: &str, s: &SampleRow) -> Result<(), sqlx::Error> {
    let m = &s.m;
    sqlx::query(
        "INSERT INTO scr_samples (ts, started_at, venue, symbol, run_id, window_s, quote_usd, n_books, n_trades, volume_usd,
           spread_med_bps, spread_mean_bps, tick_bps, depth10_usd, depth50_usd, vol_1h_bps, last_mid, n_fills, fill_usd,
           edge_sum, w5, mk5_sum, rs5_sum, w30, mk30_sum, rs30_sum, fee_bps, trades_lost)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,$24,$25,$26,$27,$28)",
    )
    .bind(s.ended_at)
    .bind(s.started_at)
    .bind(s.venue.as_str())
    .bind(&s.symbol)
    .bind(run_id)
    .bind(m.window_s)
    .bind(s.quote_usd)
    .bind(m.n_books as i32)
    .bind(m.n_trades as i32)
    .bind(m.volume_usd)
    .bind(m.spread_med_bps)
    .bind(m.spread_mean_bps)
    .bind(m.tick_bps)
    .bind(m.depth10_usd)
    .bind(m.depth50_usd)
    .bind(m.vol_1h_bps)
    .bind(m.last_mid)
    .bind(m.n_fills as i32)
    .bind(m.fill_usd)
    .bind(m.edge_sum)
    .bind(m.h5.w)
    .bind(m.h5.markout)
    .bind(m.h5.realized)
    .bind(m.h30.w)
    .bind(m.h30.markout)
    .bind(m.h30.realized)
    .bind(m.fee_bps)
    .bind(s.trades_lost)
    .execute(pool)
    .await
    .map(|_| ())
}

/// The rollup statement: today's and yesterday's UTC days from `scr_samples`.
#[must_use]
pub fn rollup_sql() -> String {
    format!(
        "INSERT INTO scr_daily (day, venue, symbol, windows, sampled_s, n_trades, volume_usd, spread_med_bps, depth10_usd,
           depth50_usd, vol_1h_bps, n_fills, fill_usd, edge_bps, mk5_bps, mk30_bps, fee_bps, net5_bps, net30_bps,
           est_day_usd, lost_windows, updated_at)
         SELECT (ts AT TIME ZONE 'UTC')::date AS day, venue, symbol, {AGG_SELECT}, now()
         FROM scr_samples
         WHERE ts >= (date_trunc('day', now() AT TIME ZONE 'UTC') - INTERVAL '1 day') AT TIME ZONE 'UTC'
         GROUP BY 1, 2, 3
         ON CONFLICT (day, venue, symbol) DO UPDATE SET
           windows = EXCLUDED.windows, sampled_s = EXCLUDED.sampled_s, n_trades = EXCLUDED.n_trades,
           volume_usd = EXCLUDED.volume_usd, spread_med_bps = EXCLUDED.spread_med_bps,
           depth10_usd = EXCLUDED.depth10_usd, depth50_usd = EXCLUDED.depth50_usd, vol_1h_bps = EXCLUDED.vol_1h_bps,
           n_fills = EXCLUDED.n_fills, fill_usd = EXCLUDED.fill_usd, edge_bps = EXCLUDED.edge_bps,
           mk5_bps = EXCLUDED.mk5_bps, mk30_bps = EXCLUDED.mk30_bps, fee_bps = EXCLUDED.fee_bps,
           net5_bps = EXCLUDED.net5_bps, net30_bps = EXCLUDED.net30_bps, est_day_usd = EXCLUDED.est_day_usd,
           lost_windows = EXCLUDED.lost_windows, updated_at = now()"
    )
}

/// Refreshes `scr_daily` for today and yesterday; returns the rows written.
///
/// # Errors
/// On any SQL error.
pub async fn rollup(pool: &PgPool) -> Result<u64, sqlx::Error> {
    sqlx::query(&rollup_sql()).execute(pool).await.map(|r| r.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_is_the_migration_file_and_idempotent() {
        assert!(SCHEMA.contains("CREATE TABLE IF NOT EXISTS scr_samples"));
        for line in SCHEMA.lines().map(str::trim) {
            if line.starts_with("CREATE TABLE") || line.starts_with("CREATE INDEX") {
                assert!(line.contains("IF NOT EXISTS"), "{line}");
            }
            if line.starts_with("SELECT create_hypertable") || line.starts_with("SELECT add_retention_policy") {
                assert!(line.contains("if_not_exists => TRUE"), "{line}");
            }
        }
    }

    #[test]
    fn rollup_columns_line_up() {
        // insert list (minus day/venue/symbol/updated_at) == aggregate aliases, in order
        let sql = rollup_sql();
        let insert_cols: Vec<&str> = sql
            .split_once('(')
            .and_then(|(_, r)| r.split_once(')'))
            .map(|(cols, _)| cols.split(',').map(str::trim).collect())
            .unwrap_or_default();
        let aliases: Vec<&str> = AGG_SELECT
            .split(" AS ")
            .skip(1)
            .map(|s| s.split(|c: char| c == ',' || c.is_whitespace()).next().unwrap_or(""))
            .collect();
        assert_eq!(&insert_cols[3..insert_cols.len() - 1], aliases.as_slice());
    }
}
