//! F-05 endpoints: markout curve and P&L attribution.
//!
//! * `GET /api/history/markouts?since=` - mean markout (bps, USD) per horizon,
//!   split by venue and side, from `fill_markouts`.
//! * `GET /api/history/attribution?since=` - edge / adverse / inventory / fees
//!   over the same window; the parts sum to the window net exactly.
//!
//! Both require a JWT and are scoped to this instance's symbol (several bot
//! instances share one database). `symbol` is accepted for clarity: a request
//! for another symbol is a 404. `since` is an RFC3339 timestamp or a relative
//! window (`30m`, `24h`, `7d`); default 24 h, at most 7 d. Without a database
//! the endpoints return an empty result.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use shared_core::math::attribution::{attribute, attribute_totals, Attribution, AttributionTotals};
use shared_core::math::to_f64;
use sqlx::Row;

use crate::rest_handlers::require_jwt;
use crate::serializers::{AttributionDto, MarkoutCurveDto, MarkoutPointDto};
use crate::ApiDeps;

/// Longest window a request may ask for.
const MAX_WINDOW_HOURS: i64 = 168;
const DEFAULT_WINDOW_HOURS: i64 = 24;
/// Window sums for the attribution, computed by the database over EVERY fill
/// in the window (S1R-02: a row limit would silently drop the newest fills on
/// long windows). Edge per fill = `sign * (ref_mid - price) * size` with
/// `ref_mid = mid_at_quote, else mid_at_fill`; adverse = `markout_5s - edge`
/// over fills that have both (S1R-07). Every computed numeric is rounded to
/// 18 places: `rust_decimal` cannot decode scales above 28.
const ATTRIBUTION_SQL: &str = "WITH x AS (     SELECT CASE upper(f.side) WHEN 'BUY' THEN 1 ELSE -1 END AS sgn, f.size, f.price, f.fee, f.pnl,            COALESCE(f.mid_at_quote, f.mid_at_fill) AS ref_mid, m5.markout_usd     FROM fills f     LEFT JOIN fill_markouts m5 ON m5.fill_id = f.fill_id AND m5.ts = f.ts AND m5.horizon_s = 5     WHERE f.symbol = $1 AND f.ts >= $2 AND upper(f.side) IN ('BUY', 'SELL') ), e AS (     SELECT *, sgn * (ref_mid - price) * size AS edge FROM x ) SELECT count(*) AS fills,        round(COALESCE(sum(round(pnl, 18)), 0), 18) AS realized,        round(COALESCE(sum(fee), 0), 18) AS fees,        round(COALESCE(sum(size * price), 0), 18) AS notional,        round(COALESCE(sum(edge), 0), 18) AS edge,        count(edge) AS with_edge,        round(COALESCE(sum(markout_usd - edge), 0), 18) AS adverse,        count(markout_usd - edge) AS with_markout FROM e";
/// Business goal: adverse selection below this share of gross edge.
pub const ADVERSE_SHARE_GOAL: f64 = 0.10;

#[derive(Debug, Deserialize)]
pub struct WindowParams {
    pub symbol: Option<String>,
    pub since: Option<String>,
}

/// Window start for `raw` (see module doc), clamped to `MAX_WINDOW_HOURS`.
/// Unparseable input falls back to the default window.
#[must_use]
pub fn parse_since(raw: Option<&str>, now: DateTime<Utc>) -> DateTime<Utc> {
    let earliest = now - Duration::hours(MAX_WINDOW_HOURS);
    let default = now - Duration::hours(DEFAULT_WINDOW_HOURS);
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return default;
    };
    if let Ok(t) = DateTime::parse_from_rfc3339(raw) {
        return t.with_timezone(&Utc).clamp(earliest, now);
    }
    let Some((last, _)) = raw.char_indices().last() else {
        return default;
    };
    let (num, unit) = raw.split_at(last);
    let Ok(n) = num.parse::<i64>() else {
        return default;
    };
    let span = match unit {
        "m" => Duration::try_minutes(n),
        "h" => Duration::try_hours(n),
        "d" => Duration::try_days(n),
        _ => None,
    };
    span.filter(|s| *s > Duration::zero()).map_or(default, |s| (now - s).max(earliest))
}

/// Same pair regardless of separator or case (`ETH/USDT` == `ethusdt`).
fn same_symbol(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_uppercase();
    norm(a) == norm(b)
}

fn side_label(raw: &str) -> String {
    match raw.to_ascii_uppercase().as_str() {
        "BUY" => "Buy".to_string(),
        "SELL" => "Sell".to_string(),
        _ => raw.to_string(),
    }
}

/// DB venue names are lower-case; the WS stream and the TS `Venue` use `Binance`.
fn venue_label(raw: &str) -> String {
    match raw.to_ascii_lowercase().as_str() {
        "binance" => "Binance".to_string(),
        "coinbase" => "Coinbase".to_string(),
        "kraken" => "Kraken".to_string(),
        _ => raw.to_string(),
    }
}

fn dec_to_f64(d: Option<Decimal>) -> f64 {
    d.map_or(0.0, to_f64)
}

/// One aggregated SQL row -> DTO; a `NULL` grouping column means "all".
#[must_use]
pub fn curve_point(
    venue: Option<String>,
    side: Option<String>,
    horizon_s: i32,
    mean_bps: Option<Decimal>,
    mean_usd: Option<Decimal>,
    count: i64,
) -> MarkoutPointDto {
    MarkoutPointDto {
        venue: venue.map_or_else(|| "all".to_string(), |v| venue_label(&v)),
        side: side.map_or_else(|| "all".to_string(), |s| side_label(&s)),
        horizon_s,
        mean_bps: dec_to_f64(mean_bps),
        mean_usd: dec_to_f64(mean_usd),
        count,
    }
}

fn bps_of(part: Decimal, notional: Decimal) -> Option<f64> {
    (notional > Decimal::ZERO).then(|| to_f64(part / notional * Decimal::from(10_000)))
}

/// Attribution -> wire DTO (USD parts, bps of traded notional, adverse share).
#[must_use]
pub fn attribution_dto(
    symbol: &str,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    a: &Attribution,
    net_source: &str,
) -> AttributionDto {
    AttributionDto {
        symbol: symbol.to_string(),
        since: since.to_rfc3339(),
        until: until.to_rfc3339(),
        fills: i64::try_from(a.fills).unwrap_or(i64::MAX),
        fills_with_edge: i64::try_from(a.fills_with_edge).unwrap_or(i64::MAX),
        fills_with_markout: i64::try_from(a.fills_with_markout).unwrap_or(i64::MAX),
        notional_usd: to_f64(a.notional),
        edge_usd: to_f64(a.edge),
        adverse_usd: to_f64(a.adverse),
        inventory_usd: to_f64(a.inventory),
        fees_usd: to_f64(a.fees),
        net_usd: to_f64(a.net),
        edge_bps: bps_of(a.edge, a.notional),
        adverse_bps: bps_of(a.adverse, a.notional),
        inventory_bps: bps_of(a.inventory, a.notional),
        fees_bps: bps_of(a.fees, a.notional),
        net_bps: bps_of(a.net, a.notional),
        adverse_share: a.adverse_share().map(to_f64),
        adverse_share_goal: ADVERSE_SHARE_GOAL,
        net_source: net_source.to_string(),
    }
}

fn empty_curve(symbol: &str, since: DateTime<Utc>) -> MarkoutCurveDto {
    MarkoutCurveDto { symbol: symbol.to_string(), since: since.to_rfc3339(), fills: 0, points: vec![] }
}

/// `GET /api/history/markouts?symbol=&since=`.
pub async fn history_markouts(
    State(deps): State<Arc<ApiDeps>>,
    headers: HeaderMap,
    Query(p): Query<WindowParams>,
) -> Result<Json<MarkoutCurveDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let symbol = deps.cfg.symbol.clone();
    if p.symbol.as_deref().is_some_and(|s| !same_symbol(s, &symbol)) {
        return Err(StatusCode::NOT_FOUND);
    }
    let since = parse_since(p.since.as_deref(), Utc::now());
    let Some(pool) = deps.db.as_ref() else {
        return Ok(Json(empty_curve(&symbol, since)));
    };
    // avg() widens the scale past what rust_decimal can decode: round in SQL.
    // Rows are keyed by the fill's db symbol (the config symbol, e.g.
    // "ETH/USDT"); GROUPING SETS gives every venue x side slice and the totals.
    let rows = sqlx::query(
        "SELECT venue, side, horizon_s, round(avg(markout_bps), 8) AS mean_bps, round(avg(markout_usd), 10) AS mean_usd, \
                count(*) AS n \
         FROM fill_markouts WHERE symbol = $1 AND ts >= $2 \
         GROUP BY GROUPING SETS ((horizon_s), (venue, horizon_s), (side, horizon_s), (venue, side, horizon_s)) \
         ORDER BY horizon_s, venue NULLS FIRST, side NULLS FIRST",
    )
    .bind(&symbol)
    .bind(since)
    .fetch_all(pool)
    .await;
    let rows = match rows {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(error = %err, "history markouts query failed");
            return Ok(Json(empty_curve(&symbol, since)));
        }
    };
    let points: Vec<MarkoutPointDto> = rows
        .iter()
        .map(|r| {
            curve_point(
                r.try_get("venue").ok(),
                r.try_get("side").ok(),
                r.try_get("horizon_s").unwrap_or_default(),
                r.try_get("mean_bps").ok(),
                r.try_get("mean_usd").ok(),
                r.try_get("n").unwrap_or_default(),
            )
        })
        .collect();
    let fills = sqlx::query("SELECT count(DISTINCT fill_id) AS n FROM fill_markouts WHERE symbol = $1 AND ts >= $2")
        .bind(&symbol)
        .bind(since)
        .fetch_one(pool)
        .await
        .ok()
        .and_then(|r| r.try_get::<i64, _>("n").ok())
        .unwrap_or_default();
    Ok(Json(MarkoutCurveDto { symbol, since: since.to_rfc3339(), fills, points }))
}

/// `GET /api/history/attribution?symbol=&since=`.
pub async fn history_attribution(
    State(deps): State<Arc<ApiDeps>>,
    headers: HeaderMap,
    Query(p): Query<WindowParams>,
) -> Result<Json<AttributionDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    let symbol = deps.cfg.symbol.clone();
    if p.symbol.as_deref().is_some_and(|s| !same_symbol(s, &symbol)) {
        return Err(StatusCode::NOT_FOUND);
    }
    let now = Utc::now();
    let since = parse_since(p.since.as_deref(), now);
    let empty = || attribution_dto(&symbol, since, now, &attribute(&[], Decimal::ZERO), "fills+snapshots");
    let Some(pool) = deps.db.as_ref() else {
        return Ok(Json(empty()));
    };
    let row = sqlx::query(ATTRIBUTION_SQL).bind(&symbol).bind(since).fetch_one(pool).await;
    let row = match row {
        Ok(r) => r,
        Err(err) => {
            tracing::warn!(error = %err, "history attribution query failed");
            return Ok(Json(empty()));
        }
    };
    let dec = |col: &str| row.try_get::<Decimal, _>(col).unwrap_or_default();
    let count = |col: &str| u64::try_from(row.try_get::<i64, _>(col).unwrap_or_default()).unwrap_or_default();
    let realized = dec("realized");
    let totals = AttributionTotals {
        fills: count("fills"),
        fees: dec("fees"),
        notional: dec("notional"),
        edge: dec("edge"),
        adverse: dec("adverse"),
        fills_with_edge: count("with_edge"),
        fills_with_markout: count("with_markout"),
    };
    // Window net = realized (FIFO deltas on the fills) - fees + change of the
    // unrealized mark between the start and the latest snapshot. Snapshots'
    // own cumulative `net` is not used: it restarts with the restore.
    let unrealized = |at: Option<DateTime<Utc>>| {
        let q = if at.is_some() {
            "SELECT unrealized FROM pnl_snapshots WHERE symbol = $1 AND ts <= $2 ORDER BY ts DESC LIMIT 1"
        } else {
            "SELECT unrealized FROM pnl_snapshots WHERE symbol = $1 ORDER BY ts DESC LIMIT 1"
        };
        let mut query = sqlx::query(q).bind(symbol.clone());
        if let Some(t) = at {
            query = query.bind(t);
        }
        async move {
            query
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .and_then(|r| r.try_get::<Decimal, _>("unrealized").ok())
                .unwrap_or_default()
        }
    };
    let (u_start, u_end) = (unrealized(Some(since)).await, unrealized(None).await);
    let net = realized - totals.fees + (u_end - u_start);
    Ok(Json(attribution_dto(&symbol, since, now, &attribute_totals(&totals, net), "fills+snapshots")))
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::{header, Request};
    use rust_decimal_macros::dec;
    use shared_core::math::attribution::AttributionFill;
    use shared_core::types::Side;
    use tower::ServiceExt;

    use super::*;
    use crate::halt::HaltState;
    use crate::test_support::deps_with;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-23T12:00:00Z").unwrap().with_timezone(&Utc)
    }

    #[test]
    fn since_defaults_to_24h_and_accepts_relative_windows() {
        assert_eq!(parse_since(None, now()), now() - Duration::hours(24));
        assert_eq!(parse_since(Some(""), now()), now() - Duration::hours(24));
        assert_eq!(parse_since(Some("30m"), now()), now() - Duration::minutes(30));
        assert_eq!(parse_since(Some("6h"), now()), now() - Duration::hours(6));
        assert_eq!(parse_since(Some("2d"), now()), now() - Duration::days(2));
    }

    #[test]
    fn since_accepts_rfc3339_and_clamps_to_seven_days() {
        assert_eq!(parse_since(Some("2026-11-23T10:00:00Z"), now()), now() - Duration::hours(2));
        assert_eq!(parse_since(Some("2020-01-01T00:00:00Z"), now()), now() - Duration::hours(168));
        assert_eq!(parse_since(Some("99d"), now()), now() - Duration::hours(168));
        // the future is clamped to now
        assert_eq!(parse_since(Some("2030-01-01T00:00:00Z"), now()), now());
    }

    #[test]
    fn since_garbage_falls_back_to_the_default_window() {
        for bad in ["abc", "h", "-5h", "0h", "12x", "1.5h"] {
            assert_eq!(parse_since(Some(bad), now()), now() - Duration::hours(24), "{bad}");
        }
    }

    #[test]
    fn symbols_compare_ignoring_separators_and_case() {
        assert!(same_symbol("ETH/USDT", "ethusdt"));
        assert!(same_symbol("ETH-USDT", "ETH/USDT"));
        assert!(!same_symbol("BTC/USDT", "ETH/USDT"));
    }

    #[test]
    fn null_grouping_columns_become_all() {
        let total = curve_point(None, None, 5, Some(dec!(-1.5)), Some(dec!(-0.03)), 12);
        assert_eq!((total.venue.as_str(), total.side.as_str(), total.horizon_s, total.count), ("all", "all", 5, 12));
        assert!((total.mean_bps + 1.5).abs() < 1e-12);
        let slice = curve_point(Some("binance".into()), Some("SELL".into()), 1, None, None, 0);
        assert_eq!((slice.venue.as_str(), slice.side.as_str()), ("Binance", "Sell"));
        assert!(slice.mean_bps.abs() < f64::EPSILON);
    }

    #[test]
    fn attribution_dto_parts_sum_to_net_and_bps_use_traded_notional() {
        let fills = [AttributionFill {
            side: Side::Buy,
            size: dec!(1),
            price: dec!(2000),
            fee: dec!(0.2),
            mid_at_quote: Some(dec!(2001)),
            mid_at_fill: None,
            markout_5s_usd: Some(dec!(-0.5)),
        }];
        let a = attribute(&fills, dec!(0.3));
        let dto = attribution_dto("ETH/USDT", now() - Duration::hours(1), now(), &a, "fills+snapshots");
        assert!((dto.edge_usd + dto.adverse_usd + dto.inventory_usd + dto.fees_usd - dto.net_usd).abs() < 1e-9);
        assert!((dto.edge_usd - 1.0).abs() < 1e-12);
        assert!((dto.adverse_usd + 1.5).abs() < 1e-12);
        // 1 usd edge on 2000 usd traded = 5 bps
        assert!((dto.edge_bps.unwrap() - 5.0).abs() < 1e-9);
        assert!((dto.adverse_share.unwrap() - 1.5).abs() < 1e-12);
        assert!((dto.adverse_share_goal - 0.10).abs() < 1e-12);
        assert_eq!(dto.fills, 1);
    }

    /// S1R-02: the whole window is aggregated in SQL; a row LIMIT would drop
    /// the newest fills once a 7 d window holds more than the limit.
    #[test]
    fn attribution_query_aggregates_the_whole_window_in_sql() {
        let sql = ATTRIBUTION_SQL.to_ascii_uppercase();
        assert!(!sql.contains("LIMIT"), "no row limit: {sql}");
        assert!(sql.contains("SUM("), "aggregates in SQL: {sql}");
        assert!(sql.contains("ROUND("), "rounds computed numerics (rust_decimal scale 28): {sql}");
    }

    #[test]
    fn attribution_dto_without_trades_has_no_bps_and_no_share() {
        let dto = attribution_dto("ETH/USDT", now(), now(), &attribute(&[], Decimal::ZERO), "fills+snapshots");
        assert!(dto.edge_bps.is_none() && dto.net_bps.is_none() && dto.adverse_share.is_none());
    }

    async fn get(uri: &str, token: Option<&str>) -> (StatusCode, String) {
        let mut b = Request::builder().uri(uri).header(header::HOST, "localhost:8080");
        if let Some(t) = token {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let resp = crate::router(deps_with(HaltState::new()))
            .oneshot(b.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    fn token() -> String {
        crate::auth::issue_token(crate::test_support::SECRET, 3600).expect("token").0
    }

    #[tokio::test]
    async fn endpoints_require_a_jwt() {
        for uri in ["/api/history/markouts", "/api/history/attribution"] {
            assert_eq!(get(uri, None).await.0, StatusCode::UNAUTHORIZED, "{uri}");
        }
    }

    #[tokio::test]
    async fn without_a_database_the_endpoints_answer_with_empty_results() {
        let t = token();
        let (s, body) = get("/api/history/markouts?since=1h", Some(&t)).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["fills"], 0);
        assert_eq!(v["points"].as_array().unwrap().len(), 0);
        assert_eq!(v["symbol"], "ETH/USDT");

        let (s, body) = get("/api/history/attribution", Some(&t)).await;
        assert_eq!(s, StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["fills"], 0);
        assert_eq!(v["net_usd"], 0.0);
        assert_eq!(v["adverse_share_goal"], 0.1);
    }

    #[tokio::test]
    async fn another_symbol_is_a_404() {
        let t = token();
        assert_eq!(get("/api/history/markouts?symbol=BTC/USDT", Some(&t)).await.0, StatusCode::NOT_FOUND);
        assert_eq!(get("/api/history/attribution?symbol=BTC%2FUSDT", Some(&t)).await.0, StatusCode::NOT_FOUND);
        assert_eq!(get("/api/history/markouts?symbol=ETH%2FUSDT", Some(&t)).await.0, StatusCode::OK);
    }
}
