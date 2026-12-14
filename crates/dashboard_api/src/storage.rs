//! Is the service's database there (OPS-01)? One shared [`Storage`] flag per
//! process: the database probe in `bot_core::persistence::db` sets it, every
//! `GET /api/health` answers 503 while it says "missing". [`serve_waiting`]
//! answers the same 503 while a service still waits for its database and the
//! real API is not up yet.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::{Json, Router};
use tracing::warn;

const MISSING: u8 = 0;
const UP: u8 = 1;
const DISABLED: u8 = 2;

/// Cheap `Clone` handle on the storage state of this process.
#[derive(Debug, Clone)]
pub struct Storage(Arc<AtomicU8>);

impl Storage {
    /// A database is configured and has not answered yet.
    #[must_use]
    pub fn missing() -> Self {
        Self(Arc::new(AtomicU8::new(MISSING)))
    }

    /// The operator asked for a run without a database; never unhealthy.
    #[must_use]
    pub fn disabled() -> Self {
        Self(Arc::new(AtomicU8::new(DISABLED)))
    }

    /// Records the last probe; returns `true` if the state changed. A disabled
    /// storage stays disabled.
    pub fn set_up(&self, up: bool) -> bool {
        let (from, to) = if up { (MISSING, UP) } else { (UP, MISSING) };
        self.0.compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    /// The database answered the last probe.
    #[must_use]
    pub fn is_up(&self) -> bool {
        self.0.load(Ordering::Acquire) == UP
    }

    fn label(&self) -> &'static str {
        match self.0.load(Ordering::Acquire) {
            UP => "ok",
            DISABLED => "disabled",
            _ => "missing",
        }
    }

    /// Health answer: `body` plus `status` and `storage`; 503 while the
    /// storage is missing.
    #[must_use]
    pub fn health(&self, mut body: serde_json::Value) -> (StatusCode, Json<serde_json::Value>) {
        let label = self.label();
        let (code, status) = if label == "missing" { (StatusCode::SERVICE_UNAVAILABLE, "unhealthy") } else { (StatusCode::OK, "ok") };
        body["status"] = status.into();
        body["storage"] = label.into();
        (code, Json(body))
    }
}

/// Answers 503 to every request on the service's API address until the task is
/// aborted. `Connection: close` keeps a polling client from staying on this
/// router once the real API has taken over the port.
pub async fn serve_waiting(host: String, port: u16, service: String) {
    let app = Router::new().fallback(move || {
        let body = serde_json::json!({ "service": service, "waiting_for": "database" });
        async move { ([(header::CONNECTION, "close")], Storage::missing().health(body)).into_response() }
    });
    match tokio::net::TcpListener::bind((host.as_str(), port)).await {
        Ok(listener) => {
            let _ = axum::serve(listener, app).await;
        }
        Err(err) => warn!(error = %err, %host, port, "no health answer while waiting for the database"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_is_503_only_while_the_storage_is_missing() {
        let s = Storage::missing();
        let body = || serde_json::json!({ "service": "x" });
        let (code, Json(v)) = s.health(body());
        assert_eq!((code, &v["status"], &v["storage"]), (StatusCode::SERVICE_UNAVAILABLE, &"unhealthy".into(), &"missing".into()));
        assert_eq!(v["service"], "x");

        assert!(s.set_up(true) && s.is_up() && !s.set_up(true));
        let (code, Json(v)) = s.health(body());
        assert_eq!((code, &v["status"], &v["storage"]), (StatusCode::OK, &"ok".into(), &"ok".into()));

        assert!(s.set_up(false));
        assert_eq!(s.health(body()).0, StatusCode::SERVICE_UNAVAILABLE);
    }

    #[test]
    fn a_disabled_storage_is_healthy_and_stays_disabled() {
        let s = Storage::disabled();
        assert!(!s.set_up(true) && !s.set_up(false) && !s.is_up());
        let (code, Json(v)) = s.health(serde_json::json!({}));
        assert_eq!((code, &v["storage"]), (StatusCode::OK, &"disabled".into()));
    }
}
