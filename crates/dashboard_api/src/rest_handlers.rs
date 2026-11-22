//! REST endpoints: login, health probe, and the PIN-gated control actions
//! (PAUSE / UNPAUSE / KILL) — request/response DTOs match
//! `dashboard/types/index.ts` (`LoginRequest`/`LoginResponse`/
//! `ControlRequest`/`ControlResponse`).

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use shared_core::types::{Alert, AlertKind, AlertSeverity, RunMode};
use tracing::{info, warn};

use crate::auth;
use crate::ApiDeps;

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    #[allow(dead_code)]
    pub username: Option<String>,
    pub password: String,
}

#[derive(Debug, Serialize)]
pub struct LoginResponse {
    pub token: String,
    pub expires_at: String,
}

#[derive(Debug, Deserialize)]
pub struct ControlRequest {
    pub pin: String,
}

#[derive(Debug, Serialize)]
pub struct ControlResponse {
    pub ok: bool,
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// `GET /api/config` — returns the loaded `config.yaml` as raw YAML text for the
/// read-only Configuration View (§9 Page 8). Secrets live in env, not this file.
pub async fn config(State(deps): State<Arc<ApiDeps>>, headers: HeaderMap) -> Result<String, StatusCode> {
    require_jwt(&deps, &headers)?;
    let path = std::env::var("CONFIG_PATH").unwrap_or_else(|_| "config/config.yaml".to_string());
    std::fs::read_to_string(&path).map_err(|_| StatusCode::NOT_FOUND)
}

fn mode_str(mode: RunMode) -> String {
    match mode {
        RunMode::Running => "Running".to_string(),
        RunMode::Paused => "Paused".to_string(),
        RunMode::Killed => "Killed".to_string(),
    }
}

/// `POST /api/login`
pub async fn login(
    State(deps): State<Arc<ApiDeps>>,
    Json(req): Json<LoginRequest>,
) -> Result<Json<LoginResponse>, StatusCode> {
    auth::verify_password(&req.password, &deps.cfg.auth_password_hash).map_err(|err| {
        warn!(error = %err, "login rejected");
        StatusCode::UNAUTHORIZED
    })?;
    let (token, expires_at) = auth::issue_token(&deps.cfg.jwt_secret, deps.cfg.jwt_expiry_secs)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(LoginResponse {
        token,
        expires_at: expires_at.to_rfc3339(),
    }))
}

/// `GET /api/health` — unauthenticated liveness probe.
pub async fn health(State(deps): State<Arc<ApiDeps>>) -> Json<serde_json::Value> {
    let mode = *deps.mode.read().await;
    let halted = deps.kill_switch.load(std::sync::atomic::Ordering::Acquire);
    let halt = deps.halt.get();
    Json(serde_json::json!({
        "status": "ok",
        "mode": mode_str(mode),
        "halted": halted,
        "halt_reason": halt.as_ref().map(|h| h.reason.clone()),
        "halted_at": halt.as_ref().map(|h| h.at.to_rfc3339()),
        "paper_mode": true,
        "timestamp": Utc::now().to_rfc3339(),
    }))
}

/// Validates the `Authorization: Bearer <jwt>` header (401 otherwise).
pub(crate) fn require_jwt(deps: &ApiDeps, headers: &HeaderMap) -> Result<(), StatusCode> {
    let token = bearer_token(headers).ok_or(StatusCode::UNAUTHORIZED)?;
    auth::validate_token(token, &deps.cfg.jwt_secret)
        .map(|_| ())
        .map_err(|_| StatusCode::UNAUTHORIZED)
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

/// `POST /api/control/{pause|unpause|kill}` — requires valid JWT (Bearer)
/// AND the control PIN in the body (SPEC §3). `resume` is accepted as an
/// alias for `unpause`.
pub async fn control(
    State(deps): State<Arc<ApiDeps>>,
    Path(action): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ControlRequest>,
) -> Result<Json<ControlResponse>, StatusCode> {
    require_jwt(&deps, &headers)?;

    if !auth::pin_matches(&req.pin, &deps.cfg.control_pin) {
        let mode = *deps.mode.read().await;
        return Ok(Json(ControlResponse {
            ok: false,
            mode: mode_str(mode),
            message: Some("Incorrect PIN".to_string()),
        }));
    }

    let target = match action.as_str() {
        "pause" => RunMode::Paused,
        "unpause" | "resume" => RunMode::Running,
        "kill" => RunMode::Killed,
        _ => return Err(StatusCode::NOT_FOUND),
    };

    if target == RunMode::Killed {
        // Record the reason first (first-wins) so the dashboard never sees a
        // halt without one.
        deps.halt.record("manual kill (dashboard)");
        deps.kill_switch.store(true, std::sync::atomic::Ordering::Release);
    } else if deps.kill_switch.load(std::sync::atomic::Ordering::Acquire) {
        // Kill switch is one-way (§8.3): no resume after KILL.
        return Ok(Json(ControlResponse {
            ok: false,
            mode: mode_str(RunMode::Killed),
            message: Some("Kill switch active — restart required".to_string()),
        }));
    }

    *deps.mode.write().await = target;
    info!(action = %action, "control action applied");
    let _ = deps.alert_tx.send(Alert {
        severity: AlertSeverity::Critical,
        kind: AlertKind::System,
        venue: None,
        message: format!("Control action via dashboard: {}", action.to_uppercase()),
        timestamp: Utc::now(),
    });

    Ok(Json(ControlResponse {
        ok: true,
        mode: mode_str(target),
        message: None,
    }))
}
