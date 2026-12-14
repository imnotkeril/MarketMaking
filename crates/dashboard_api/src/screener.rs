//! Read-only REST API of the S6 market-making screener (`screener` binary,
//! :8084, ADR-S6). Same Host / Origin guard, CORS policy and JWT secret as
//! the main API (the :8080 login token works here). Nothing here mutates.
//!
//! - `GET /api/health` (open)
//! - `GET /api/scr/status`: the collector's live [`ScrStatusDto`]
//! - `GET /api/scr/ranking?window=1h|6h|24h|day&date=YYYY-MM-DD`
//! - `GET /api/scr/coin?venue=&symbol=&hours=`
//! - `GET /api/scr/listings?days=`

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;
use sqlx::postgres::PgRow;
use sqlx::Row;
use tokio::sync::watch;
use tracing::{info, warn};

use crate::serializers::{ScrCoinDto, ScrListingDto, ScrPointDto, ScrRankingDto, ScrRowDto, ScrStatusDto};
use crate::storage::Storage;
use crate::{auth, check_host_origin, cors_layer, rest_handlers, ApiConfig};

/// Aggregate of `scr_samples` rows (one coin) with the `scr_daily` column
/// names, in `scr_daily` column order. Used by the rolling ranking here and by
/// the daily rollup job (`bot_core::screener::store`), so both agree exactly.
pub const AGG_SELECT: &str = "count(*)::int AS windows, sum(window_s) AS sampled_s, sum(n_trades)::bigint AS n_trades, \
sum(volume_usd) AS volume_usd, \
percentile_cont(0.5) WITHIN GROUP (ORDER BY spread_med_bps) AS spread_med_bps, \
percentile_cont(0.5) WITHIN GROUP (ORDER BY depth10_usd) AS depth10_usd, \
percentile_cont(0.5) WITHIN GROUP (ORDER BY depth50_usd) AS depth50_usd, \
sqrt(sum(power(vol_1h_bps, 2) * window_s) / NULLIF(sum(window_s) FILTER (WHERE vol_1h_bps IS NOT NULL), 0)) AS vol_1h_bps, \
sum(n_fills)::bigint AS n_fills, sum(fill_usd) AS fill_usd, \
sum(edge_sum) / NULLIF(sum(fill_usd), 0) AS edge_bps, \
sum(mk5_sum) / NULLIF(sum(w5), 0) AS mk5_bps, \
sum(mk30_sum) / NULLIF(sum(w30), 0) AS mk30_bps, \
avg(fee_bps) AS fee_bps, \
(sum(rs5_sum) - sum(fee_bps * w5)) / NULLIF(sum(w5), 0) AS net5_bps, \
(sum(rs30_sum) - sum(fee_bps * w30)) / NULLIF(sum(w30), 0) AS net30_bps, \
sum(fill_usd) / NULLIF(sum(window_s), 0) * 86400 * ((sum(rs5_sum) - sum(fee_bps * w5)) / NULLIF(sum(w5), 0)) / 1e4 AS est_day_usd, \
(count(*) FILTER (WHERE trades_lost))::int AS lost_windows";

/// Coin columns joined to every ranking row.
const COIN: &str = "c.base, c.listed_at, c.vol_24h_usd AS c_vol, c.change_24h_pct, c.last_price";

pub struct ScrApiDeps {
    pub cfg: ApiConfig,
    /// Database state; `/api/health` answers 503 while it is missing (OPS-01).
    pub storage: Storage,
    pub db: Option<sqlx::PgPool>,
    pub run_id: String,
    pub state: watch::Receiver<Arc<ScrStatusDto>>,
}

async fn guard(State(deps): State<Arc<ScrApiDeps>>, req: Request, next: Next) -> Response {
    if let Err(status) = check_host_origin(&deps.cfg, &req) {
        return status.into_response();
    }
    next.run(req).await
}

fn require_jwt(deps: &ScrApiDeps, headers: &HeaderMap) -> Result<(), StatusCode> {
    let token = rest_handlers::bearer_token(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    auth::validate_token(token, &deps.cfg.jwt_secret)
        .map(|_| ())
        .map_err(|_| StatusCode::UNAUTHORIZED)
}

fn db_err(err: &sqlx::Error) -> StatusCode {
    warn!(error = %err, "screener query failed");
    StatusCode::SERVICE_UNAVAILABLE
}

async fn health(State(deps): State<Arc<ScrApiDeps>>) -> (StatusCode, Json<serde_json::Value>) {
    deps.storage.health(serde_json::json!({ "service": "screener", "public_data_only": true, "run_id": deps.run_id, "db": deps.db.is_some() }))
}

async fn status(State(deps): State<Arc<ScrApiDeps>>, headers: HeaderMap) -> Result<Json<ScrStatusDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let s = deps.state.borrow().clone();
    Ok(Json((*s).clone()))
}

fn ts_opt(r: &PgRow, col: &str) -> Result<Option<String>, sqlx::Error> {
    Ok(r.try_get::<Option<DateTime<Utc>>, _>(col)?.map(|t| t.to_rfc3339()))
}

fn age_days(listed: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Option<f64> {
    listed.map(|t| (now - t).num_seconds() as f64 / 86_400.0)
}

/// Maps a row carrying the [`AGG_SELECT`] columns + coin info.
fn agg_row(r: &PgRow, now: DateTime<Utc>) -> Result<ScrRowDto, sqlx::Error> {
    let listed: Option<DateTime<Utc>> = r.try_get("listed_at")?;
    let sampled_s: f64 = r.try_get::<Option<f64>, _>("sampled_s")?.unwrap_or(0.0);
    let n_trades: i64 = r.try_get("n_trades")?;
    let base: Option<String> = r.try_get("base")?;
    let symbol: String = r.try_get("symbol")?;
    Ok(ScrRowDto {
        venue: r.try_get("venue")?,
        base: base.unwrap_or_else(|| symbol.split('/').next().unwrap_or_default().to_string()),
        symbol,
        day: r.try_get::<Option<NaiveDate>, _>("day")?.map(|d| d.to_string()),
        listed_at: listed.map(|t| t.to_rfc3339()),
        age_days: age_days(listed, now),
        vol_24h_usd: r.try_get("c_vol")?,
        change_24h_pct: r.try_get("change_24h_pct")?,
        last_price: r.try_get("last_price")?,
        windows: r.try_get("windows")?,
        sampled_s,
        n_trades,
        trades_per_h: if sampled_s > 0.0 { n_trades as f64 / sampled_s * 3600.0 } else { 0.0 },
        volume_usd: r.try_get("volume_usd")?,
        spread_med_bps: r.try_get("spread_med_bps")?,
        depth10_usd: r.try_get("depth10_usd")?,
        depth50_usd: r.try_get("depth50_usd")?,
        vol_1h_bps: r.try_get("vol_1h_bps")?,
        n_fills: r.try_get("n_fills")?,
        fill_usd: r.try_get("fill_usd")?,
        edge_bps: r.try_get("edge_bps")?,
        mk5_bps: r.try_get("mk5_bps")?,
        mk30_bps: r.try_get("mk30_bps")?,
        fee_bps: r.try_get("fee_bps")?,
        net5_bps: r.try_get("net5_bps")?,
        net30_bps: r.try_get("net30_bps")?,
        est_day_usd: r.try_get("est_day_usd")?,
        lost_windows: r.try_get("lost_windows")?,
        last_ts: ts_opt(r, "last_ts")?,
    })
}

#[derive(Debug, Deserialize)]
pub struct RankingQuery {
    pub window: Option<String>,
    pub date: Option<String>,
}

/// Rolling window -> hours; `None` = the daily table.
fn window_hours(w: &str) -> Result<Option<i32>, StatusCode> {
    match w {
        "1h" => Ok(Some(1)),
        "6h" => Ok(Some(6)),
        "24h" => Ok(Some(24)),
        "day" => Ok(None),
        _ => Err(StatusCode::BAD_REQUEST),
    }
}

async fn ranking(
    State(deps): State<Arc<ScrApiDeps>>,
    headers: HeaderMap,
    Query(q): Query<RankingQuery>,
) -> Result<Json<ScrRankingDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let window = q.window.unwrap_or_else(|| "24h".to_string());
    let hours = window_hours(&window)?;
    let now = Utc::now();
    let date = match (&hours, q.date.as_deref()) {
        (None, Some(d)) => Some(NaiveDate::parse_from_str(d, "%Y-%m-%d").map_err(|_| StatusCode::BAD_REQUEST)?),
        (None, None) => Some(now.date_naive()),
        _ => None,
    };
    let mut out = ScrRankingDto { window, date: date.map(|d| d.to_string()), generated_at: now.to_rfc3339(), rows: Vec::new() };
    let Some(pool) = deps.db.as_ref() else { return Ok(Json(out)) };
    let rows = if let Some(h) = hours {
        sqlx::query(&format!(
            "WITH a AS (SELECT venue, symbol, {AGG_SELECT}, max(ts) AS last_ts FROM scr_samples
                        WHERE ts > now() - make_interval(hours => $1) GROUP BY venue, symbol)
             SELECT a.*, NULL::date AS day, {COIN} FROM a LEFT JOIN scr_coins c USING (venue, symbol)"
        ))
        .bind(h)
        .fetch_all(pool)
        .await
    } else {
        sqlx::query(&format!(
            "SELECT d.*, d.updated_at AS last_ts, {COIN} FROM scr_daily d LEFT JOIN scr_coins c USING (venue, symbol)
             WHERE d.day = $1"
        ))
        .bind(date)
        .fetch_all(pool)
        .await
    }
    .map_err(|e| db_err(&e))?;
    out.rows = rows.iter().map(|r| agg_row(r, now)).collect::<Result<_, _>>().map_err(|e| db_err(&e))?;
    Ok(Json(out))
}

fn fill_coin_info(out: &mut ScrCoinDto, r: &PgRow) -> Result<(), sqlx::Error> {
    out.listed_at = ts_opt(r, "listed_at")?;
    out.listed_src = r.try_get("listed_src")?;
    out.first_seen = ts_opt(r, "first_seen")?;
    out.maker_fee_bps = r.try_get("maker_fee_bps")?;
    out.vol_24h_usd = r.try_get("vol_24h_usd")?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct CoinQuery {
    pub venue: String,
    pub symbol: String,
    pub hours: Option<i32>,
}

async fn coin(
    State(deps): State<Arc<ScrApiDeps>>,
    headers: HeaderMap,
    Query(q): Query<CoinQuery>,
) -> Result<Json<ScrCoinDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let mut out = ScrCoinDto { venue: q.venue.clone(), symbol: q.symbol.clone(), ..ScrCoinDto::default() };
    let Some(pool) = deps.db.as_ref() else { return Ok(Json(out)) };
    let hours = q.hours.unwrap_or(72).clamp(1, 24 * 90);
    let now = Utc::now();
    let info = sqlx::query(
        "SELECT listed_at, listed_src, first_seen, maker_fee_bps, vol_24h_usd FROM scr_coins WHERE venue = $1 AND symbol = $2",
    )
    .bind(&q.venue)
    .bind(&q.symbol)
    .fetch_optional(pool)
    .await
    .map_err(|e| db_err(&e))?;
    if let Some(r) = info {
        fill_coin_info(&mut out, &r).map_err(|e| db_err(&e))?;
    }
    let samples = sqlx::query(
        "SELECT ts, window_s, n_trades, volume_usd, spread_med_bps, depth10_usd, depth50_usd, vol_1h_bps, n_fills, fill_usd,
                edge_sum / NULLIF(fill_usd, 0) AS edge_bps, mk5_sum / NULLIF(w5, 0) AS mk5_bps,
                mk30_sum / NULLIF(w30, 0) AS mk30_bps, (rs5_sum - fee_bps * w5) / NULLIF(w5, 0) AS net5_bps,
                (rs30_sum - fee_bps * w30) / NULLIF(w30, 0) AS net30_bps, trades_lost
         FROM scr_samples WHERE venue = $1 AND symbol = $2 AND ts > now() - make_interval(hours => $3) ORDER BY ts",
    )
    .bind(&q.venue)
    .bind(&q.symbol)
    .bind(hours)
    .fetch_all(pool)
    .await
    .map_err(|e| db_err(&e))?;
    out.samples = samples
        .iter()
        .map(|r| {
            Ok(ScrPointDto {
                time: r.try_get::<DateTime<Utc>, _>("ts")?.timestamp(),
                window_s: r.try_get("window_s")?,
                n_trades: r.try_get("n_trades")?,
                volume_usd: r.try_get("volume_usd")?,
                spread_med_bps: r.try_get("spread_med_bps")?,
                depth10_usd: r.try_get("depth10_usd")?,
                depth50_usd: r.try_get("depth50_usd")?,
                vol_1h_bps: r.try_get("vol_1h_bps")?,
                n_fills: r.try_get("n_fills")?,
                fill_usd: r.try_get("fill_usd")?,
                edge_bps: r.try_get("edge_bps")?,
                mk5_bps: r.try_get("mk5_bps")?,
                mk30_bps: r.try_get("mk30_bps")?,
                net5_bps: r.try_get("net5_bps")?,
                net30_bps: r.try_get("net30_bps")?,
                trades_lost: r.try_get("trades_lost")?,
            })
        })
        .collect::<Result<_, sqlx::Error>>()
        .map_err(|e| db_err(&e))?;
    let daily = sqlx::query(
        "SELECT d.*, d.updated_at AS last_ts, c.base, c.listed_at, c.vol_24h_usd AS c_vol, c.change_24h_pct, c.last_price
         FROM scr_daily d LEFT JOIN scr_coins c USING (venue, symbol)
         WHERE d.venue = $1 AND d.symbol = $2 AND d.day > (now() - INTERVAL '30 days')::date ORDER BY d.day",
    )
    .bind(&q.venue)
    .bind(&q.symbol)
    .fetch_all(pool)
    .await
    .map_err(|e| db_err(&e))?;
    out.daily = daily.iter().map(|r| agg_row(r, now)).collect::<Result<_, _>>().map_err(|e| db_err(&e))?;
    Ok(Json(out))
}

#[derive(Debug, Deserialize)]
pub struct ListingsQuery {
    pub days: Option<i32>,
}

async fn listings(
    State(deps): State<Arc<ScrApiDeps>>,
    headers: HeaderMap,
    Query(q): Query<ListingsQuery>,
) -> Result<Json<Vec<ScrListingDto>>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let Some(pool) = deps.db.as_ref() else { return Ok(Json(Vec::new())) };
    let days = q.days.unwrap_or(30).clamp(1, 365);
    let now = Utc::now();
    let rows = sqlx::query(&format!(
        "WITH a AS (SELECT venue, symbol, {AGG_SELECT} FROM scr_samples WHERE ts > now() - INTERVAL '7 days' GROUP BY venue, symbol)
         SELECT c.venue, c.symbol, c.listed_at, c.listed_src, c.vol_24h_usd, c.change_24h_pct,
                COALESCE(a.windows, 0) AS windows, COALESCE(a.n_fills, 0) AS n_fills, a.spread_med_bps, a.mk5_bps, a.net5_bps
         FROM scr_coins c LEFT JOIN a USING (venue, symbol)
         WHERE c.listed_at > now() - make_interval(days => $1) AND c.listed_at <= now() AND c.last_seen > now() - INTERVAL '1 day'
         ORDER BY c.listed_at DESC LIMIT 500"
    ))
    .bind(days)
    .fetch_all(pool)
    .await
    .map_err(|e| db_err(&e))?;
    let out = rows
        .iter()
        .map(|r| {
            let listed: Option<DateTime<Utc>> = r.try_get("listed_at")?;
            Ok(ScrListingDto {
                venue: r.try_get("venue")?,
                symbol: r.try_get("symbol")?,
                listed_at: listed.map(|t| t.to_rfc3339()),
                listed_src: r.try_get("listed_src")?,
                age_days: age_days(listed, now),
                vol_24h_usd: r.try_get("vol_24h_usd")?,
                change_24h_pct: r.try_get("change_24h_pct")?,
                windows: r.try_get("windows")?,
                n_fills: r.try_get("n_fills")?,
                spread_med_bps: r.try_get("spread_med_bps")?,
                mk5_bps: r.try_get("mk5_bps")?,
                net5_bps: r.try_get("net5_bps")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(|e| db_err(&e))?;
    Ok(Json(out))
}

pub fn router(deps: Arc<ScrApiDeps>) -> Router {
    let cors = cors_layer(&deps.cfg);
    Router::new()
        .route("/api/health", get(health))
        .route("/api/scr/status", get(status))
        .route("/api/scr/ranking", get(ranking))
        .route("/api/scr/coin", get(coin))
        .route("/api/scr/listings", get(listings))
        .layer(cors)
        .layer(middleware::from_fn_with_state(Arc::clone(&deps), guard))
        .with_state(deps)
}

/// Runs the screener API until the process exits.
///
/// # Errors
/// If the listen address is invalid or cannot be bound.
pub async fn serve(deps: Arc<ScrApiDeps>) -> std::io::Result<()> {
    let addr: SocketAddr = format!("{}:{}", deps.cfg.host, deps.cfg.port)
        .parse()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    info!(%addr, "screener api listening");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, router(deps)).await
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{header, Request, StatusCode};
    use tower::ServiceExt;

    use super::*;
    use crate::test_support::{cfg, SECRET};

    fn deps() -> Arc<ScrApiDeps> {
        let (_, rx) = watch::channel(Arc::new(ScrStatusDto { run_id: "r1".into(), window_s: 600, ..ScrStatusDto::default() }));
        Arc::new(ScrApiDeps { cfg: cfg(), db: None, run_id: "r1".into(), storage: Storage::disabled(), state: rx })
    }

    fn get_req(uri: &str, token: Option<&str>) -> Request<Body> {
        let mut b = Request::builder().uri(uri).header(header::HOST, "localhost:8080");
        if let Some(t) = token {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        b.body(Body::empty()).expect("request")
    }

    async fn body_json(resp: Response) -> serde_json::Value {
        let body = axum::body::to_bytes(resp.into_body(), 1 << 20).await.expect("body");
        serde_json::from_slice(&body).expect("json")
    }

    #[tokio::test]
    async fn endpoints_need_a_jwt_and_answer_without_a_db() {
        let (token, _) = auth::issue_token(SECRET, 60).expect("token");
        for uri in ["/api/scr/status", "/api/scr/ranking", "/api/scr/coin?venue=gate&symbol=MEME/USDT", "/api/scr/listings"] {
            let resp = router(deps()).oneshot(get_req(uri, None)).await.expect("infallible");
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{uri}");
            let resp = router(deps()).oneshot(get_req(uri, Some(&token))).await.expect("infallible");
            assert_eq!(resp.status(), StatusCode::OK, "{uri}");
        }
        let v = body_json(router(deps()).oneshot(get_req("/api/scr/status", Some(&token))).await.expect("ok")).await;
        assert_eq!(v["run_id"], "r1");
        assert_eq!(v["window_s"], 600);
        let v = body_json(router(deps()).oneshot(get_req("/api/scr/ranking?window=day&date=2026-12-06", Some(&token))).await.expect("ok")).await;
        assert_eq!(v["window"], "day");
        assert_eq!(v["date"], "2026-12-06");
        assert!(v["rows"].as_array().expect("rows").is_empty());
    }

    #[tokio::test]
    async fn bad_window_or_date_is_400() {
        let (token, _) = auth::issue_token(SECRET, 60).expect("token");
        for uri in ["/api/scr/ranking?window=2h", "/api/scr/ranking?window=day&date=06-12-2026"] {
            let resp = router(deps()).oneshot(get_req(uri, Some(&token))).await.expect("infallible");
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "{uri}");
        }
    }

    #[tokio::test]
    async fn health_is_503_while_the_database_is_missing() {
        let mut d = Arc::into_inner(deps()).expect("only handle");
        d.storage = Storage::missing();
        let storage = d.storage.clone();
        let app = router(Arc::new(d));
        let resp = app.clone().oneshot(get_req("/api/health", None)).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        storage.set_up(true);
        let resp = app.oneshot(get_req("/api/health", None)).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn health_is_open_and_foreign_host_rejected() {
        let resp = router(deps()).oneshot(get_req("/api/health", None)).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body_json(resp).await["service"], "screener");
        let req = Request::builder().uri("/api/health").header(header::HOST, "evil.example").body(Body::empty()).expect("req");
        let resp = router(deps()).oneshot(req).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn windows_map_to_hours() {
        assert_eq!(window_hours("1h"), Ok(Some(1)));
        assert_eq!(window_hours("24h"), Ok(Some(24)));
        assert_eq!(window_hours("day"), Ok(None));
        assert!(window_hours("7d").is_err());
        assert!(AGG_SELECT.contains("AS net5_bps") && AGG_SELECT.contains("AS lost_windows"));
    }
}
