//! S4 research results: `GET /api/research/{kind}` returns the latest result a
//! research tool (`research/**/*.py`) published to `research_results`, e.g.
//! `signal_ic`. JWT protected; the payload is the tool's JSON as is (the
//! dashboard's Research page knows each kind's shape). 404 for an unknown or
//! malformed kind, or without a database.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use chrono::{DateTime, Utc};
use sqlx::Row;

use crate::rest_handlers::require_jwt;
use crate::serializers::ResearchResultDto;
use crate::ApiDeps;

/// A kind is a short `snake_case` name: `[a-z0-9_]{1,40}`.
#[must_use]
pub fn valid_kind(kind: &str) -> bool {
    (1..=40).contains(&kind.len()) && kind.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// `GET /api/research/{kind}`.
pub async fn research_result(
    State(deps): State<Arc<ApiDeps>>,
    headers: HeaderMap,
    Path(kind): Path<String>,
) -> Result<Json<ResearchResultDto>, StatusCode> {
    require_jwt(&deps, &headers)?;
    if !valid_kind(&kind) {
        return Err(StatusCode::NOT_FOUND);
    }
    let pool = deps.db.as_ref().ok_or(StatusCode::NOT_FOUND)?;
    let row = sqlx::query("SELECT created_at, payload FROM research_results WHERE kind = $1")
        .bind(&kind)
        .fetch_optional(pool)
        .await
        .map_err(|err| {
            tracing::warn!(error = %err, "research result query failed");
            StatusCode::NOT_FOUND
        })?
        .ok_or(StatusCode::NOT_FOUND)?;
    let created_at: DateTime<Utc> = row.try_get("created_at").map_err(|_| StatusCode::NOT_FOUND)?;
    let raw: String = row.try_get("payload").map_err(|_| StatusCode::NOT_FOUND)?;
    let payload = serde_json::from_str(&raw).map_err(|err| {
        tracing::warn!(error = %err, kind, "research result payload is not JSON");
        StatusCode::NOT_FOUND
    })?;
    Ok(Json(ResearchResultDto { kind, created_at: created_at.to_rfc3339(), payload }))
}

#[cfg(test)]
mod tests {
    use super::valid_kind;

    #[test]
    fn kinds_are_short_snake_case() {
        assert!(valid_kind("signal_ic"));
        assert!(valid_kind("arb_cross_ex2"));
        for bad in ["", "Signal", "a-b", "../x", "x y", &"a".repeat(41)] {
            assert!(!valid_kind(bad), "{bad:?}");
        }
    }
}
