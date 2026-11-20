//! Historical backfill endpoints (last N hours) so the dashboard loads with
//! prior context instead of starting empty — the charts can then be scrolled /
//! zoomed like TradingView. Backed by the TimescaleDB hypertables the
//! persistence writer fills (signals / fills / alerts). Orderbook-derived series
//! aren't persisted, so they remain forward-only.
//!
//! Returns plain JSON shaped to match `dashboard/types` (SignalState / Fill /
//! AlertData). If the DB pool is unavailable the endpoints return an empty array
//! (the dashboard degrades to live-only).

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::Json;
use chrono::{DateTime, Utc};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::ApiDeps;

#[derive(Debug, Deserialize)]
pub struct HistoryParams {
    pub hours: Option<i64>,
}

fn hours(p: &HistoryParams) -> i32 {
    p.hours.unwrap_or(24).clamp(1, 168) as i32
}

fn f(d: Option<Decimal>) -> f64 {
    d.and_then(|v| v.to_f64()).unwrap_or(0.0)
}

fn fopt(d: Option<Decimal>) -> Option<f64> {
    d.and_then(|v| v.to_f64())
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
    pub timestamp: String,
}

pub async fn history_signals(
    State(deps): State<Arc<ApiDeps>>,
    Query(p): Query<HistoryParams>,
) -> Json<Vec<SignalRow>> {
    let Some(pool) = deps.db.as_ref() else {
        return Json(vec![]);
    };
    let rows = sqlx::query(
        "SELECT cum_delta, ofi, momentum, vol_accel, spread_bps, confidence, ts \
         FROM signals WHERE ts > now() - make_interval(hours => $1) ORDER BY ts ASC",
    )
    .bind(hours(&p))
    .fetch_all(pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(_) => return Json(vec![]),
    };
    let out = rows
        .into_iter()
        .map(|r| SignalRow {
            cum_delta: f(r.try_get("cum_delta").ok()),
            ofi: f(r.try_get("ofi").ok()),
            momentum: f(r.try_get("momentum").ok()),
            vol_accel: f(r.try_get("vol_accel").ok()),
            spread_bps: f(r.try_get("spread_bps").ok()),
            regime_confidence: f(r.try_get("confidence").ok()),
            timestamp: r
                .try_get::<DateTime<Utc>, _>("ts")
                .map(|t| t.to_rfc3339())
                .unwrap_or_default(),
        })
        .collect();
    Json(out)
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
}

pub async fn history_fills(
    State(deps): State<Arc<ApiDeps>>,
    Query(p): Query<HistoryParams>,
) -> Json<Vec<FillRow>> {
    let Some(pool) = deps.db.as_ref() else {
        return Json(vec![]);
    };
    let rows = sqlx::query(
        "SELECT fill_id, venue, side, size, price, fee, pnl, order_id, ts \
         FROM fills WHERE ts > now() - make_interval(hours => $1) ORDER BY ts ASC",
    )
    .bind(hours(&p))
    .fetch_all(pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(_) => return Json(vec![]),
    };
    let out = rows
        .into_iter()
        .map(|r| FillRow {
            fill_id: r.try_get("fill_id").unwrap_or_default(),
            venue: r.try_get("venue").unwrap_or_default(),
            side: r.try_get("side").unwrap_or_default(),
            size: f(r.try_get("size").ok()),
            price: f(r.try_get("price").ok()),
            fee: f(r.try_get("fee").ok()),
            pnl: fopt(r.try_get("pnl").ok()),
            order_id: r.try_get("order_id").unwrap_or_default(),
            timestamp: r
                .try_get::<DateTime<Utc>, _>("ts")
                .map(|t| t.to_rfc3339())
                .unwrap_or_default(),
        })
        .collect();
    Json(out)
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
    Query(p): Query<HistoryParams>,
) -> Json<Vec<AlertRow>> {
    let Some(pool) = deps.db.as_ref() else {
        return Json(vec![]);
    };
    let rows = sqlx::query(
        "SELECT severity, kind, venue, message, ts \
         FROM alerts WHERE ts > now() - make_interval(hours => $1) ORDER BY ts DESC",
    )
    .bind(hours(&p))
    .fetch_all(pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(_) => return Json(vec![]),
    };
    let out = rows
        .into_iter()
        .enumerate()
        .map(|(i, r)| {
            let ts = r
                .try_get::<DateTime<Utc>, _>("ts")
                .map(|t| t.to_rfc3339())
                .unwrap_or_default();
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
    Json(out)
}
