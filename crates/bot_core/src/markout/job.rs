//! Markout writer: polls recent fills, computes the horizons that have
//! elapsed and inserts them into `fill_markouts` (idempotent).
//!
//! Restart-safe by construction: the only state is the database. A fill
//! younger than [`LOOKBACK_SECS`] that lacks some horizons is picked up again;
//! horizons whose time is older than the in-memory mid history (process just
//! started) cannot be computed and are skipped, and fills older than the
//! lookback are never touched.

use std::collections::HashSet;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::math::markout::HORIZONS_S;
use sqlx::{PgPool, Row};
use tracing::{debug, warn};

use super::{AggMid, MarkoutRow, PendingFill};
use crate::bus::Bus;
use crate::restore::{parse_side, parse_venue};

/// Only fills newer than this are considered (the longest horizon is 60 s).
pub const LOOKBACK_SECS: i64 = 180;
/// Poll cadence.
const POLL: Duration = Duration::from_secs(1);
/// Cap on fills handled per poll.
const FILLS_PER_POLL: i64 = 500;

/// Spawns the job for `symbol` (one per bot instance).
pub fn spawn(pool: PgPool, symbol: String, bus: &Bus) -> tokio::task::JoinHandle<()> {
    let agg = bus.agg_mid.clone();
    let bus = bus.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(POLL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            if bus.is_shutdown() {
                break;
            }
            if let Err(err) = poll_once(&pool, &symbol, &agg, Utc::now()).await {
                warn!(error = %err, "markout poll failed");
            }
        }
    })
}

/// One poll: load candidates, compute due rows, write them.
///
/// # Errors
/// The underlying [`sqlx::Error`] of the read or the write.
pub async fn poll_once(pool: &PgPool, symbol: &str, agg: &AggMid, now: DateTime<Utc>) -> Result<usize, sqlx::Error> {
    let horizons: Vec<i32> = HORIZONS_S.to_vec();
    let rows = sqlx::query(
        "SELECT f.fill_id, f.venue, f.side, f.size, f.price, f.ts,
                COALESCE((SELECT array_agg(m.horizon_s) FROM fill_markouts m
                          WHERE m.fill_id = f.fill_id AND m.ts = f.ts), '{}') AS have
         FROM fills f
         WHERE f.symbol = $1 AND f.ts > now() - make_interval(secs => $2)
           AND (SELECT count(*) FROM fill_markouts m WHERE m.fill_id = f.fill_id AND m.ts = f.ts) < $3
         ORDER BY f.ts ASC LIMIT $4",
    )
    .bind(symbol)
    .bind(LOOKBACK_SECS as f64)
    .bind(i64::try_from(horizons.len()).unwrap_or(4))
    .bind(FILLS_PER_POLL)
    .fetch_all(pool)
    .await?;

    let mut out: Vec<MarkoutRow> = Vec::new();
    for r in &rows {
        let venue: String = r.try_get("venue")?;
        let side: String = r.try_get("side")?;
        let (Some(venue), Some(side)) = (parse_venue(&venue), parse_side(&side)) else {
            continue;
        };
        let fill_id: String = r.try_get("fill_id")?;
        let ts: DateTime<Utc> = r.try_get("ts")?;
        let have: HashSet<i32> = r.try_get::<Vec<i32>, _>("have")?.into_iter().collect();
        let fill = PendingFill {
            at: agg.arrival(&fill_id).unwrap_or(ts),
            fill_id,
            venue,
            side,
            size: r.try_get("size")?,
            price: r.try_get("price")?,
            ts,
        };
        out.extend(agg.due(&fill, &have, now));
    }
    if out.is_empty() {
        return Ok(0);
    }
    insert_rows(pool, symbol, &out).await?;
    debug!(rows = out.len(), "markouts written");
    Ok(out.len())
}

fn side_str(side: shared_core::types::Side) -> &'static str {
    match side {
        shared_core::types::Side::Buy => "BUY",
        shared_core::types::Side::Sell => "SELL",
    }
}

async fn insert_rows(pool: &PgPool, symbol: &str, rows: &[MarkoutRow]) -> Result<(), sqlx::Error> {
    let mut qb = sqlx::QueryBuilder::new(
        "INSERT INTO fill_markouts (fill_id, symbol, venue, side, horizon_s, mid, markout_bps, markout_usd, ts) ",
    );
    qb.push_values(rows, |mut b, r| {
        let mid: Decimal = r.mid;
        b.push_bind(&r.fill_id)
            .push_bind(symbol)
            .push_bind(r.venue.as_str())
            .push_bind(side_str(r.side))
            .push_bind(r.horizon_s)
            .push_bind(mid)
            .push_bind(r.markout_bps)
            .push_bind(r.markout_usd)
            .push_bind(r.ts);
    });
    qb.push(" ON CONFLICT (fill_id, horizon_s, ts) DO NOTHING");
    qb.build().execute(pool).await?;
    Ok(())
}
