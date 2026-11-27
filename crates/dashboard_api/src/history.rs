//! Historical backfill endpoints (last N hours) so the dashboard loads with
//! prior context instead of starting empty. Backed by the `TimescaleDB`
//! hypertables the persistence writer fills (signals / fills / alerts /
//! `pnl_snapshots`).
//!
//! All endpoints require `Authorization: Bearer <jwt>` (401 otherwise) and are
//! scoped to this instance's trading symbol (`cfg.symbol`), because several
//! bot instances share one database. Time series are downsampled server-side
//! with `time_bucket` to at most `max_points` rows (default 2000, cap 5000).
//! If the DB pool is unavailable the endpoints return an empty array.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use chrono::{DateTime, Utc};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::rest_handlers::require_jwt;
use crate::ApiDeps;

#[derive(Debug, Deserialize)]
pub struct HistoryParams {
    pub hours: Option<i64>,
    pub max_points: Option<i64>,
}

const DEFAULT_MAX_POINTS: i64 = 2000;
const MAX_POINTS_CAP: i64 = 5000;
const MIN_MAX_POINTS: i64 = 10;
const FILLS_LIMIT: i64 = 5000;
const ALERTS_LIMIT: i64 = 500;

fn hours(p: &HistoryParams) -> i32 {
    i32::try_from(p.hours.unwrap_or(24).clamp(1, 168)).unwrap_or(24)
}

/// Bucket width in seconds so the window yields at most `max_points` rows
/// (minimum 1 s).
fn bucket_secs(hours: i32, max_points: Option<i64>) -> f64 {
    let max_points = max_points
        .unwrap_or(DEFAULT_MAX_POINTS)
        .clamp(MIN_MAX_POINTS, MAX_POINTS_CAP);
    let window = i64::from(hours) * 3600;
    let secs = ((window + max_points - 1) / max_points).max(1);
    #[allow(clippy::cast_precision_loss)]
    let secs = secs as f64;
    secs
}

fn f(d: Option<Decimal>) -> f64 {
    d.and_then(|v| v.to_f64()).unwrap_or(0.0)
}

fn fopt(d: Option<Decimal>) -> Option<f64> {
    d.and_then(|v| v.to_f64())
}

/// The DB stores sides upper-case (`BUY`/`SELL`) while the live WS stream sends
/// the `Side` Debug form (`Buy`/`Sell`, see `serializers.rs`). The dashboard
/// compares against `"Buy"`, so history rows are normalised to the WS form
/// (otherwise every historical BUY rendered as SELL).
fn normalize_side(raw: &str) -> String {
    match raw.to_ascii_uppercase().as_str() {
        "BUY" => "Buy".to_string(),
        "SELL" => "Sell".to_string(),
        _ => raw.to_string(),
    }
}

fn ts_str(r: &sqlx::postgres::PgRow) -> String {
    r.try_get::<DateTime<Utc>, _>("ts")
        .map(|t| t.to_rfc3339())
        .unwrap_or_default()
}

// --- signals ---------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct SignalRow {
    pub cum_delta: f64,
    pub ofi: f64,
    pub momentum: f64,
    pub vol_accel: f64,
    pub spread_bps: f64,
    pub regime_confidence: f64,
    /// Regime name as on the WS (`Ranging`/`Trending`/`Chaotic`); `None` when not recorded.
    pub regime: Option<String>,
    pub timestamp: String,
}

/// DB values are upper/lower case (`RANGING`, `binance`); the WS and dashboard use `Ranging`, `Binance`.
fn title_case(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |h| {
        h.to_uppercase().collect::<String>() + &c.as_str().to_lowercase()
    })
}

pub async fn history_signals(
    State(deps): State<Arc<ApiDeps>>,
    headers: HeaderMap,
    Query(p): Query<HistoryParams>,
) -> Result<Json<Vec<SignalRow>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let Some(pool) = deps.db.as_ref() else {
        return Ok(Json(vec![]));
    };
    let h = hours(&p);
    let rows = sqlx::query(
        "SELECT time_bucket(make_interval(secs => $3), ts) AS ts, \
                last(cum_delta, ts) AS cum_delta, last(ofi, ts) AS ofi, \
                last(momentum, ts) AS momentum, last(vol_accel, ts) AS vol_accel, \
                last(spread_bps, ts) AS spread_bps, last(confidence, ts) AS confidence, \
                last(regime, ts) FILTER (WHERE regime IS NOT NULL) AS regime \
         FROM signals WHERE symbol = $1 AND ts > now() - make_interval(hours => $2) \
         GROUP BY 1 ORDER BY 1 ASC",
    )
    .bind(&deps.cfg.symbol)
    .bind(h)
    .bind(bucket_secs(h, p.max_points))
    .fetch_all(pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(error = %err, "history signals query failed");
            return Ok(Json(vec![]));
        }
    };
    let out = rows
        .iter()
        .map(|r| SignalRow {
            cum_delta: f(r.try_get("cum_delta").ok()),
            ofi: f(r.try_get("ofi").ok()),
            momentum: f(r.try_get("momentum").ok()),
            vol_accel: f(r.try_get("vol_accel").ok()),
            spread_bps: f(r.try_get("spread_bps").ok()),
            regime_confidence: f(r.try_get("confidence").ok()),
            regime: r
                .try_get::<Option<String>, _>("regime")
                .ok()
                .flatten()
                .map(|s| title_case(&s)),
            timestamp: ts_str(r),
        })
        .collect();
    Ok(Json(out))
}

// --- fills -----------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct FillRow {
    pub fill_id: String,
    pub venue: String,
    pub side: String,
    pub size: f64,
    pub price: f64,
    pub fee: f64,
    pub pnl: Option<f64>,
    pub order_id: String,
    pub timestamp: String,
    pub mid_at_quote: Option<f64>,
    pub mid_at_fill: Option<f64>,
}

pub async fn history_fills(
    State(deps): State<Arc<ApiDeps>>,
    headers: HeaderMap,
    Query(p): Query<HistoryParams>,
) -> Result<Json<Vec<FillRow>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let Some(pool) = deps.db.as_ref() else {
        return Ok(Json(vec![]));
    };
    // Newest FILLS_LIMIT within the window, returned ascending.
    let rows = sqlx::query(
        "SELECT * FROM ( \
           SELECT fill_id, venue, side, size, price, fee, round(pnl, 18) AS pnl, order_id, ts, mid_at_quote, mid_at_fill \
           FROM fills WHERE symbol = $1 AND ts > now() - make_interval(hours => $2) \
           ORDER BY ts DESC LIMIT $3 \
         ) newest ORDER BY ts ASC",
    )
    .bind(&deps.cfg.symbol)
    .bind(hours(&p))
    .bind(FILLS_LIMIT)
    .fetch_all(pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(error = %err, "history fills query failed");
            return Ok(Json(vec![]));
        }
    };
    let out = rows
        .iter()
        .map(|r| FillRow {
            fill_id: r.try_get("fill_id").unwrap_or_default(),
            venue: title_case(&r.try_get::<String, _>("venue").unwrap_or_default()),
            side: normalize_side(&r.try_get::<String, _>("side").unwrap_or_default()),
            size: f(r.try_get("size").ok()),
            price: f(r.try_get("price").ok()),
            fee: f(r.try_get("fee").ok()),
            pnl: fopt(r.try_get("pnl").ok()),
            order_id: r.try_get("order_id").unwrap_or_default(),
            timestamp: ts_str(r),
            mid_at_quote: fopt(r.try_get("mid_at_quote").ok()),
            mid_at_fill: fopt(r.try_get("mid_at_fill").ok()),
        })
        .collect();
    Ok(Json(out))
}

/// Today's (UTC day) fill totals for this symbol, uncapped by `FILLS_LIMIT`.
#[derive(Debug, Serialize)]
pub struct FillsTodayRow {
    /// All of today's fills in the DB.
    pub count: i64,
    /// Today's fills that closed a position at a profit (`pnl > 0`).
    pub wins: i64,
    /// DB clock at query time: fills newer than this are not in `count`.
    pub as_of: String,
}

/// `GET /api/history/fills/today` — true count for the header / Fills Feed
/// footer; the fills list itself is capped at `FILLS_LIMIT`.
pub async fn history_fills_today(
    State(deps): State<Arc<ApiDeps>>,
    headers: HeaderMap,
) -> Result<Json<Option<FillsTodayRow>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let Some(pool) = deps.db.as_ref() else {
        return Ok(Json(None));
    };
    let row = sqlx::query(
        "SELECT count(*) AS n, count(*) FILTER (WHERE pnl > 0) AS wins, now() AS as_of          FROM fills WHERE symbol = $1            AND ts >= (date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC')",
    )
    .bind(&deps.cfg.symbol)
    .fetch_one(pool)
    .await;
    match row {
        Ok(r) => Ok(Json(Some(FillsTodayRow {
            count: r.try_get("n").unwrap_or_default(),
            wins: r.try_get("wins").unwrap_or_default(),
            as_of: r
                .try_get::<DateTime<Utc>, _>("as_of")
                .map(|t| t.to_rfc3339())
                .unwrap_or_default(),
        }))),
        Err(err) => {
            tracing::warn!(error = %err, "history fills/today query failed");
            Ok(Json(None))
        }
    }
}

// --- alerts ----------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct AlertRow {
    pub id: String,
    pub severity: String,
    pub kind: String,
    pub venue: Option<String>,
    pub message: String,
    pub timestamp: String,
}

pub async fn history_alerts(
    State(deps): State<Arc<ApiDeps>>,
    headers: HeaderMap,
    Query(p): Query<HistoryParams>,
) -> Result<Json<Vec<AlertRow>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let Some(pool) = deps.db.as_ref() else {
        return Ok(Json(vec![]));
    };
    let rows = sqlx::query(
        "SELECT severity, kind, venue, message, ts \
         FROM alerts WHERE symbol = $1 AND ts > now() - make_interval(hours => $2) \
         ORDER BY ts DESC LIMIT $3",
    )
    .bind(&deps.cfg.symbol)
    .bind(hours(&p))
    .bind(ALERTS_LIMIT)
    .fetch_all(pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(error = %err, "history alerts query failed");
            return Ok(Json(vec![]));
        }
    };
    let out = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let ts = ts_str(r);
            AlertRow {
                id: format!("{ts}-{i}"),
                severity: r.try_get("severity").unwrap_or_default(),
                kind: r.try_get("kind").unwrap_or_default(),
                venue: r.try_get("venue").ok(),
                message: r.try_get("message").unwrap_or_default(),
                timestamp: ts,
            }
        })
        .collect();
    Ok(Json(out))
}

// --- pnl -------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct PnlRow {
    /// Unix seconds (bucket start).
    pub time: i64,
    pub net: f64,
    pub realized: f64,
    pub unrealized: f64,
    pub fees: f64,
    pub position: f64,
}

/// `GET /api/history/pnl?hours=&max_points=` — equity curve from the
/// `pnl_snapshots` hypertable, downsampled with `time_bucket`, ascending.
pub async fn history_pnl(
    State(deps): State<Arc<ApiDeps>>,
    headers: HeaderMap,
    Query(p): Query<HistoryParams>,
) -> Result<Json<Vec<PnlRow>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let Some(pool) = deps.db.as_ref() else {
        return Ok(Json(vec![]));
    };
    let h = hours(&p);
    let rows = sqlx::query(
        "SELECT time_bucket(make_interval(secs => $3), ts) AS ts, \
                last(net, ts) AS net, last(realized, ts) AS realized, \
                last(unrealized, ts) AS unrealized, last(fees, ts) AS fees, \
                last(position, ts) AS position \
         FROM pnl_snapshots WHERE symbol = $1 AND ts > now() - make_interval(hours => $2) \
         GROUP BY 1 ORDER BY 1 ASC",
    )
    .bind(&deps.cfg.symbol)
    .bind(h)
    .bind(bucket_secs(h, p.max_points))
    .fetch_all(pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(error = %err, "history pnl query failed");
            return Ok(Json(vec![]));
        }
    };
    let out = rows
        .iter()
        .map(|r| PnlRow {
            time: r
                .try_get::<DateTime<Utc>, _>("ts")
                .map(|t| t.timestamp())
                .unwrap_or_default(),
            net: f(r.try_get("net").ok()),
            realized: f(r.try_get("realized").ok()),
            unrealized: f(r.try_get("unrealized").ok()),
            fees: f(r.try_get("fees").ok()),
            position: f(r.try_get("position").ok()),
        })
        .collect();
    Ok(Json(out))
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn side_is_normalised_to_the_ws_form() {
        assert_eq!(normalize_side("BUY"), "Buy");
        assert_eq!(normalize_side("SELL"), "Sell");
        assert_eq!(normalize_side("Buy"), "Buy");
        assert_eq!(normalize_side("sell"), "Sell");
        assert_eq!(normalize_side("weird"), "weird");
    }

    #[test]
    fn regime_is_normalised_to_the_ws_form() {
        assert_eq!(title_case("RANGING"), "Ranging");
        assert_eq!(title_case("Chaotic"), "Chaotic");
        assert_eq!(title_case(""), "");
        assert_eq!(title_case("binance"), "Binance");
    }

    #[test]
    fn bucket_respects_max_points_and_minimum() {
        assert!((bucket_secs(1, None) - 2.0).abs() < f64::EPSILON);
        assert!((bucket_secs(1, Some(5000)) - 1.0).abs() < f64::EPSILON);
        assert!((bucket_secs(168, Some(1_000_000)) - 121.0).abs() < f64::EPSILON);
    }
}
