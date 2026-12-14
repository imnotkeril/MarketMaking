//! REST endpoints: login, health probe, and the PIN-gated control actions
//! (PAUSE / UNPAUSE / KILL) — request/response DTOs match
//! `dashboard/types/index.ts` (`LoginRequest`/`LoginResponse`/
//! `ControlRequest`/`ControlResponse`).

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use shared_core::types::{Alert, AlertKind, AlertSeverity, RunMode};
use tracing::{info, warn};

use crate::auth;
use crate::{ApiDeps, LimitsInfo};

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
/// read-only Configuration View (§9 Page 8), followed by a `derived:` block with
/// the capital-relative limits in USD and (when a book is live) base units.
/// Secrets live in env, not this file.
pub async fn config(State(deps): State<Arc<ApiDeps>>, headers: HeaderMap) -> Result<String, StatusCode> {
    require_jwt(&deps, &headers)?;
    let path = std::env::var("CONFIG_PATH").unwrap_or_else(|_| "config/config.yaml".to_string());
    let mut text = std::fs::read_to_string(&path).map_err(|_| StatusCode::NOT_FOUND)?;
    if !text.ends_with('\n') {
        text.push('\n');
    }
    let mid = latest_mid(&deps).await;
    text.push_str(&derived_limits_yaml(&deps.cfg.limits, mid));
    Ok(text)
}

/// First valid mid seen on the orderbook stream (any venue: all books are the
/// same pair), or `None` if no book arrives within the timeout.
async fn latest_mid(deps: &ApiDeps) -> Option<f64> {
    let mut rx = deps.orderbook_tx.subscribe();
    let wait = async {
        loop {
            match rx.recv().await {
                Ok(book) => {
                    if let Some(mid) = book.mid_price() {
                        let mid = shared_core::math::to_f64(mid);
                        if mid > 0.0 {
                            return Some(mid);
                        }
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return None,
            }
        }
    };
    tokio::time::timeout(Duration::from_millis(1500), wait).await.ok().flatten()
}

/// `value` with at most `dp` decimals and no trailing zeros (`500`, `0.00833333`).
fn fmt_num(value: f64, dp: usize) -> String {
    let s = format!("{value:.dp$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

/// The `derived:` YAML block appended to `/api/config`: USD limits always, base
/// units (`quote_size_base`, `max_position_base`) only when `mid` is known.
#[must_use]
pub fn derived_limits_yaml(limits: &LimitsInfo, mid: Option<f64>) -> String {
    let quote_usd = limits.capital_usd * limits.quote_notional_pct;
    let max_position_usd = limits.capital_usd * limits.max_position_pct;
    let daily_loss_usd = limits.capital_usd * limits.daily_loss_pct;
    let mut rows = vec![
        ("capital_usd", fmt_num(limits.capital_usd, 2)),
        ("quote_notional_usd", fmt_num(quote_usd, 2)),
        ("max_position_usd", fmt_num(max_position_usd, 2)),
        ("daily_loss_limit_usd", fmt_num(daily_loss_usd, 2)),
    ];
    if let Some(mid) = mid.filter(|m| *m > 0.0) {
        rows.push(("mid_price", fmt_num(mid, 4)));
        rows.push(("quote_size_base", fmt_num(quote_usd / mid, 8)));
        rows.push(("max_position_base", fmt_num(max_position_usd / mid, 8)));
    }
    let body = rows.iter().map(|(k, v)| format!("  {k}: {v}")).collect::<Vec<_>>().join("\n");
    format!("\n# Derived at request time from the capital-relative limits (not in config.yaml).\nderived:\n{body}\n")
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

/// `GET /api/health` — unauthenticated probe; 503 while the database is
/// missing (OPS-01). A halted bot with a database answers 200.
pub async fn health(State(deps): State<Arc<ApiDeps>>) -> (StatusCode, Json<serde_json::Value>) {
    let mode = *deps.mode.read().await;
    let halted = deps.kill_switch.load(std::sync::atomic::Ordering::Acquire);
    let halt = deps.halt.get();
    deps.storage.health(serde_json::json!({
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

pub(crate) fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
}

/// `POST /api/control/{pause|unpause|kill|clear-kill}` — requires valid JWT
/// (Bearer) AND the control PIN in the body (SPEC §3). `resume` is accepted as
/// an alias for `unpause`. A kill is persisted (H-B16) and survives restarts;
/// only `clear-kill` lifts it.
pub async fn control(
    State(deps): State<Arc<ApiDeps>>,
    Path(action): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ControlRequest>,
) -> Result<Json<ControlResponse>, StatusCode> {
    require_jwt(&deps, &headers)?;

    // Unknown action is rejected before the PIN is looked at, so the reply
    // never tells a right PIN from a wrong one (F2-V02 S-02).
    if !matches!(
        action.as_str(),
        "pause" | "unpause" | "resume" | "kill" | "clear-kill" | "clear_kill"
    ) {
        return Err(StatusCode::NOT_FOUND);
    }

    match auth::check_pin_throttled(&req.pin, &deps.cfg.control_pin) {
        auth::PinCheck::Ok => {}
        auth::PinCheck::Throttled => {
            warn!("control: PIN throttled");
            return Err(StatusCode::TOO_MANY_REQUESTS);
        }
        auth::PinCheck::Wrong => {
            let mode = *deps.mode.read().await;
            return Ok(Json(ControlResponse {
                ok: false,
                mode: mode_str(mode),
                message: Some("Incorrect PIN".to_string()),
            }));
        }
    }

    if matches!(action.as_str(), "clear-kill" | "clear_kill") {
        return Ok(Json(clear_kill(&deps).await));
    }

    let target = match action.as_str() {
        "pause" => RunMode::Paused,
        "unpause" | "resume" => RunMode::Running,
        "kill" => RunMode::Killed,
        _ => return Err(StatusCode::NOT_FOUND),
    };

    if target == RunMode::Killed {
        // Flag first (R-21): record the reason (first-wins) and raise the flag
        // at once, so a slow or hung database never delays the halt; the
        // durable row is written on a background task with retry.
        deps.halt.record("manual kill (dashboard)");
        deps.kill_switch.store(true, std::sync::atomic::Ordering::Release);
        persist_kill_in_background(&deps);
    } else if deps.kill_switch.load(std::sync::atomic::Ordering::Acquire) {
        // Kill switch is one-way (§8.3): no resume after KILL.
        return Ok(Json(ControlResponse {
            ok: false,
            mode: mode_str(RunMode::Killed),
            message: Some("Kill switch active — use clear-kill".to_string()),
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

/// Per-attempt bound on the kill-store write.
const PERSIST_TIMEOUT: Duration = Duration::from_secs(5);
/// Failed attempts before the CRITICAL "not persisted" alert.
const PERSIST_ALERT_AFTER: u32 = 3;
const PERSIST_RETRY: Duration = Duration::from_secs(2);

/// Writes the halt to the kill store on a background task: each attempt is
/// bounded by [`PERSIST_TIMEOUT`] and retried while the kill is active; a
/// CRITICAL alert is raised after [`PERSIST_ALERT_AFTER`] failures. Stops once
/// stored, or when the kill is cleared or there is no store.
fn persist_kill_in_background(deps: &Arc<ApiDeps>) {
    let deps = Arc::clone(deps);
    tokio::spawn(async move {
        let mut attempt = 0_u32;
        loop {
            attempt += 1;
            let result = match tokio::time::timeout(PERSIST_TIMEOUT, deps.halt.persist()).await {
                Ok(result) => result,
                Err(_) => Err(format!("kill store write timed out after {} ms", PERSIST_TIMEOUT.as_millis())),
            };
            let Err(err) = result else { return };
            tracing::error!(attempt, error = %err, "manual kill NOT persisted yet: it would not survive a restart");
            if attempt == PERSIST_ALERT_AFTER || !deps.halt.is_durable() {
                let _ = deps.alert_tx.send(Alert {
                    severity: AlertSeverity::Critical,
                    kind: AlertKind::System,
                    venue: None,
                    message: format!("KILL NOT PERSISTED ({err}): trading is halted, but a restart would not stay halted"),
                    timestamp: Utc::now(),
                });
            }
            let active = deps.kill_switch.load(std::sync::atomic::Ordering::Acquire) && deps.halt.get().is_some();
            if !deps.halt.is_durable() || !active {
                return;
            }
            tokio::time::sleep(PERSIST_RETRY).await;
        }
    });
}

/// `clear-kill`: deletes the persisted kill, lowers the flag and wakes the bot
/// supervisor, which respawns quoting / router / reconciler. A store failure
/// leaves the kill active.
async fn clear_kill(deps: &ApiDeps) -> ControlResponse {
    if !deps.kill_switch.load(std::sync::atomic::Ordering::Acquire) {
        let mode = *deps.mode.read().await;
        return ControlResponse {
            ok: false,
            mode: mode_str(mode),
            message: Some("Kill switch is not active".to_string()),
        };
    }
    if let Err(err) = deps.halt.clear_kill(&deps.kill_switch).await {
        warn!(error = %err, "clear-kill failed; staying halted");
        return ControlResponse {
            ok: false,
            mode: mode_str(RunMode::Killed),
            message: Some(format!("Could not clear the kill: {err}")),
        };
    }
    *deps.mode.write().await = RunMode::Running;
    info!("kill cleared via control action; trading resuming");
    let _ = deps.alert_tx.send(Alert {
        severity: AlertSeverity::Critical,
        kind: AlertKind::System,
        venue: None,
        message: "Control action via dashboard: CLEAR-KILL (trading resuming)".to_string(),
        timestamp: Utc::now(),
    });
    ControlResponse {
        ok: true,
        mode: mode_str(RunMode::Running),
        message: Some("Kill cleared — trading resuming".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limits() -> LimitsInfo {
        LimitsInfo {
            capital_usd: 10_000.0,
            quote_notional_pct: 0.05,
            max_position_pct: 0.50,
            daily_loss_pct: 0.03,
            max_drawdown_pct: 0.20,
        }
    }

    fn value<'a>(yaml: &'a str, key: &str) -> Option<&'a str> {
        yaml.lines().find_map(|l| l.trim().strip_prefix(&format!("{key}: ")))
    }

    #[test]
    fn derived_block_has_usd_limits_without_a_mid() {
        let y = derived_limits_yaml(&limits(), None);
        assert!(y.contains("\nderived:\n"), "{y}");
        assert_eq!(value(&y, "quote_notional_usd"), Some("500"));
        assert_eq!(value(&y, "max_position_usd"), Some("5000"));
        assert_eq!(value(&y, "daily_loss_limit_usd"), Some("300"));
        assert_eq!(value(&y, "quote_size_base"), None);
        assert_eq!(value(&y, "max_position_base"), None);
    }

    #[test]
    fn derived_block_converts_to_base_units_for_btc_and_eth() {
        let btc = derived_limits_yaml(&limits(), Some(60_000.0));
        assert_eq!(value(&btc, "quote_size_base"), Some("0.00833333"));
        assert_eq!(value(&btc, "max_position_base"), Some("0.08333333"));
        let eth = derived_limits_yaml(&limits(), Some(3_000.0));
        assert_eq!(value(&eth, "quote_size_base"), Some("0.16666667"));
        assert_eq!(value(&eth, "max_position_base"), Some("1.66666667"));
        assert_eq!(value(&eth, "mid_price"), Some("3000"));
    }

    /// A kill store whose writes never finish (hung database).
    #[derive(Debug)]
    struct HangingStore;

    #[async_trait::async_trait]
    impl crate::halt::KillStore for HangingStore {
        async fn load(&self, _: &str) -> Result<Option<crate::halt::HaltInfo>, String> {
            std::future::pending().await
        }
        async fn save(&self, _: &str, _: &crate::halt::HaltInfo) -> Result<(), String> {
            std::future::pending().await
        }
        async fn clear(&self, _: &str) -> Result<(), String> {
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn manual_kill_raises_the_flag_even_when_the_kill_store_hangs() {
        use axum::body::Body;
        use axum::http::{header, Method, Request};
        use tower::ServiceExt;

        let store: Arc<dyn crate::halt::KillStore> = Arc::new(HangingStore);
        let halt = crate::halt::HaltState::with_store(Some(store), "ETH/USDT");
        let deps = crate::test_support::deps_with(halt);
        let (token, _) = auth::issue_token(crate::test_support::SECRET, 60).expect("token");
        let req = Request::builder()
            .method(Method::POST)
            .uri("/api/control/kill")
            .header(header::HOST, "localhost:8080")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(format!("{{\"pin\":\"{}\"}}", crate::test_support::PIN)))
            .expect("request");

        let resp = tokio::time::timeout(Duration::from_millis(200), crate::router(Arc::clone(&deps)).oneshot(req))
            .await
            .expect("kill handler must not wait on the kill store")
            .expect("infallible");

        assert_eq!(resp.status(), StatusCode::OK);
        assert!(deps.kill_switch.load(std::sync::atomic::Ordering::Acquire), "flag raised");
        assert_eq!(deps.halt.get().expect("reason recorded").reason, "manual kill (dashboard)");
        assert_eq!(*deps.mode.read().await, RunMode::Killed);
    }

    #[test]
    fn a_non_positive_mid_adds_no_base_units() {
        let y = derived_limits_yaml(&limits(), Some(0.0));
        assert_eq!(value(&y, "quote_size_base"), None);
    }
}
