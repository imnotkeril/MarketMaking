//! Wrong PINs on the strategy host API (F3-22). One test in its own binary: the
//! limit counts for the whole process and stays for a minute.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use dashboard_api::strategies::{
    router, StApiDeps, StCommand, StCommandDto, StEquityDto, StError, StEventDto, StFillDto, StHost, StInstanceDetailDto,
    StInstanceDto, StOrderDto, StPage, StPageDto, StStateDto, StStrategyDto,
};
use dashboard_api::{auth, ApiConfig, LimitsInfo};
use tower::ServiceExt;

const SECRET: &str = "integration-secret-0123456789-abcdefghijklmnop";
const PIN: &str = "482916";
const WRONG: &str = "000000";

/// Counts the commands that got through.
#[derive(Default)]
struct Counting(AtomicUsize);

#[async_trait]
impl StHost for Counting {
    fn strategies(&self) -> Vec<StStrategyDto> {
        Vec::new()
    }

    fn state(&self) -> StStateDto {
        StStateDto { instances: vec![StInstanceDto { id: "probe-a".into(), ..StInstanceDto::default() }], ..StStateDto::default() }
    }

    async fn command(&self, _: StCommand) -> Result<StCommandDto, StError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(StCommandDto::default())
    }

    async fn detail(&self, _: &str) -> Result<StInstanceDetailDto, StError> {
        Err(StError::UnknownInstance)
    }

    async fn equity(&self, _: &str, _: StPage) -> Result<StPageDto<StEquityDto>, StError> {
        Err(StError::UnknownInstance)
    }

    async fn fills(&self, _: &str, _: StPage) -> Result<StPageDto<StFillDto>, StError> {
        Err(StError::UnknownInstance)
    }

    async fn orders(&self, _: &str, _: StPage) -> Result<StPageDto<StOrderDto>, StError> {
        Err(StError::UnknownInstance)
    }

    async fn events(&self, _: &str, _: StPage) -> Result<StPageDto<StEventDto>, StError> {
        Err(StError::UnknownInstance)
    }
}

fn cfg() -> ApiConfig {
    ApiConfig {
        host: "127.0.0.1".into(),
        port: 0,
        jwt_secret: SECRET.into(),
        auth_password_hash: String::new(),
        control_pin: PIN.into(),
        jwt_expiry_secs: 3600,
        quote_interval_ms: 1000,
        stale_threshold_ms: 0,
        symbol: "STRATEGIES".into(),
        limits: LimitsInfo::default(),
        allowed_origins: Vec::new(),
        allowed_hosts: vec!["localhost:8087".into()],
    }
}

async fn send(host: &Arc<Counting>, path: &str, pin: &str) -> (StatusCode, String) {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, "localhost:8087")
        .header(header::AUTHORIZATION, format!("Bearer {}", auth::issue_token(SECRET, 60).expect("token").0))
        .body(Body::from(format!(r#"{{"pin":"{pin}","lifecycle":"paper"}}"#)))
        .expect("request");
    let resp = router(StApiDeps::new(cfg(), Arc::clone(host) as Arc<dyn StHost>)).oneshot(request).await.expect("infallible");
    let status = resp.status();
    let body = axum::body::to_bytes(resp.into_body(), 1 << 20).await.expect("body");
    let body: serde_json::Value = serde_json::from_slice(&body).expect("json");
    (status, body["error"].as_str().unwrap_or_default().to_owned())
}

#[tokio::test]
async fn strategies_refuse_a_wrong_pin_and_then_every_pin_for_a_minute() {
    let host = Arc::new(Counting::default());
    let guarded = [
        "/api/st/instances/probe-a/start",
        "/api/st/instances/probe-a/clear_kill",
        "/api/st/instances/probe-a/lifecycle",
        "/api/st/clear_kill_all",
        // The PIN comes first: no list of instances for somebody who guesses.
        "/api/st/instances/nobody/start",
    ];
    assert_eq!(guarded.len(), auth::MAX_PIN_FAILURES_PER_MIN);
    for path in guarded {
        assert_eq!(send(&host, path, WRONG).await, (StatusCode::FORBIDDEN, "wrong_pin".into()), "{path}");
    }
    // One limit for all of them, and the right PIN tells nothing now.
    for path in guarded {
        for pin in [WRONG, PIN] {
            assert_eq!(send(&host, path, pin).await, (StatusCode::TOO_MANY_REQUESTS, "pin_throttled".into()), "{path}");
        }
    }
    assert_eq!(host.0.load(Ordering::SeqCst), 0);
    // The safe direction always works.
    for path in ["/api/st/instances/probe-a/kill", "/api/st/instances/probe-a/stop", "/api/st/kill_all"] {
        assert_eq!(send(&host, path, WRONG).await.0, StatusCode::OK, "{path}");
    }
    assert_eq!(host.0.load(Ordering::SeqCst), 3);
}
