//! Control-plane auth matrix (QA audit A-03, tier A): a missing, malformed,
//! wrong-signature or expired Bearer token must be rejected with 401 on
//! `POST /api/control/kill`, `POST /api/control/clear-kill` and the `/ws`
//! handshake, and a rejected request must not change any state.
//!
//! In-memory only: no database (`MemoryKillStore`), real axum
//! router, `/ws` is driven over a real loopback TCP socket (raw HTTP upgrade).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use dashboard_api::{auth, halt, router, AggSeed, ApiConfig, ApiDeps, LimitsInfo};
use jsonwebtoken::{encode, EncodingKey, Header};
use shared_core::types::RunMode;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, RwLock};
use tower::ServiceExt;

const SECRET: &str = "integration-secret-0123456789-abcdefghijklmnop";
const PIN: &str = "482916";
const HOST: &str = "localhost:8080";

fn deps(host: &str) -> Arc<ApiDeps> {
    fn ch<T: Clone>() -> broadcast::Sender<T> {
        broadcast::channel(8).0
    }
    Arc::new(ApiDeps {
        orderbook_tx: ch(),
        trade_tx: ch(),
        signal_tx: ch(),
        regime_tx: ch(),
        quote_tx: ch(),
        fill_tx: ch(),
        position_tx: ch(),
        pnl_tx: ch(),
        alert_tx: ch(),
        health_tx: ch(),
        kill_switch: Arc::new(AtomicBool::new(false)),
        // In-memory durable store, so a clear-kill that got past auth would really clear the halt.
        halt: halt::HaltState::with_store(Some(Arc::new(halt::MemoryKillStore::new())), "ETH/USDT"),
        mode: Arc::new(RwLock::new(RunMode::Running)),
        storage: dashboard_api::storage::Storage::disabled(),
        db: None,
        out_tx: ApiDeps::out_channel(),
        cfg: ApiConfig {
            host: "127.0.0.1".into(),
            port: 0,
            jwt_secret: SECRET.into(),
            auth_password_hash: "not-a-hash".into(),
            control_pin: PIN.into(),
            jwt_expiry_secs: 3600,
            quote_interval_ms: 500,
            stale_threshold_ms: 1000,
            symbol: "ETH/USDT".into(),
            limits: LimitsInfo::default(),
            allowed_origins: vec!["http://localhost:3300".into()],
            allowed_hosts: vec![host.into()],
        },
        seed: AggSeed::default(),
    })
}

/// JWT with the same claim shape as `auth::Claims`, signed with `secret`,
/// expiring `exp_offset_secs` from now (negative = already expired).
fn jwt(secret: &str, exp_offset_secs: i64) -> String {
    let now = chrono::Utc::now().timestamp();
    let claims = serde_json::json!({"sub": "dashboard", "iat": now, "exp": now + exp_offset_secs});
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .expect("encode")
}

/// Every way a caller can present no usable credential: `None` = no
/// Authorization header at all, `Some(v)` = the raw header value.
fn bad_authorizations() -> Vec<(&'static str, Option<String>)> {
    vec![
        ("missing header", None),
        ("empty value", Some(String::new())),
        ("scheme only", Some("Bearer ".into())),
        ("malformed token", Some("Bearer not.a.jwt".into())),
        ("garbage token", Some("Bearer abc".into())),
        ("wrong scheme", Some(format!("Basic {}", jwt(SECRET, 3600)))),
        ("raw token, no scheme", Some(jwt(SECRET, 3600))),
        (
            "lowercase scheme",
            Some(format!("bearer {}", jwt(SECRET, 3600))),
        ),
        (
            "wrong signature",
            Some(format!("Bearer {}", jwt("some-other-secret", 3600))),
        ),
        (
            "expired (1 h ago)",
            Some(format!("Bearer {}", jwt(SECRET, -3600))),
        ),
        (
            "expired (5 min ago, past leeway)",
            Some(format!("Bearer {}", jwt(SECRET, -300))),
        ),
    ]
}

fn control_req(action: &str, authorization: Option<&str>, pin: &str) -> Request<Body> {
    let mut b = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/control/{action}"))
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(a) = authorization {
        b = b.header(header::AUTHORIZATION, a);
    }
    b.body(Body::from(format!("{{\"pin\":\"{pin}\"}}")))
        .expect("request")
}

async fn body_json(resp: axum::response::Response) -> serde_json::Value {
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .expect("body");
    serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
}

#[tokio::test]
async fn should_reject_kill_with_401_and_not_halt_when_the_bearer_token_is_unusable() {
    for (case, authz) in bad_authorizations() {
        let d = deps(HOST);
        let resp = router(Arc::clone(&d))
            .oneshot(control_req("kill", authz.as_deref(), PIN)) // correct PIN: only the token is wrong
            .await
            .expect("infallible");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "kill / {case}");
        assert!(
            !d.kill_switch.load(Ordering::Acquire),
            "kill flag must stay down: {case}"
        );
        assert!(d.halt.get().is_none(), "no halt reason recorded: {case}");
        assert_eq!(
            *d.mode.read().await,
            RunMode::Running,
            "mode unchanged: {case}"
        );
    }
}

#[tokio::test]
async fn should_reject_clear_kill_with_401_and_stay_halted_when_the_bearer_token_is_unusable() {
    for (case, authz) in bad_authorizations() {
        let d = deps(HOST);
        // A genuinely killed bot (manual kill with a valid token).
        let ok = router(Arc::clone(&d))
            .oneshot(control_req(
                "kill",
                Some(&format!("Bearer {}", jwt(SECRET, 60))),
                PIN,
            ))
            .await
            .expect("infallible");
        assert_eq!(ok.status(), StatusCode::OK, "setup kill");
        assert!(d.kill_switch.load(Ordering::Acquire));

        let resp = router(Arc::clone(&d))
            .oneshot(control_req("clear-kill", authz.as_deref(), PIN))
            .await
            .expect("infallible");
        assert_eq!(
            resp.status(),
            StatusCode::UNAUTHORIZED,
            "clear-kill / {case}"
        );
        assert!(
            d.kill_switch.load(Ordering::Acquire),
            "must still be halted: {case}"
        );
        assert!(d.halt.get().is_some(), "halt reason kept: {case}");
        assert_eq!(
            *d.mode.read().await,
            RunMode::Killed,
            "mode stays Killed: {case}"
        );
    }
}

#[tokio::test]
async fn should_check_the_token_before_the_pin_on_every_control_action() {
    // A wrong PIN with a bad token must still be 401 (not the 200 "Incorrect PIN" body), so the
    // PIN oracle is not reachable without a valid session.
    for action in ["kill", "clear-kill", "pause", "unpause"] {
        let resp = router(deps(HOST))
            .oneshot(control_req(action, Some("Bearer not.a.jwt"), "000000"))
            .await
            .expect("infallible");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED, "{action}");
    }
}

#[tokio::test]
async fn should_accept_a_valid_token_so_the_rejections_above_are_not_vacuous() {
    let d = deps(HOST);
    let bearer = format!("Bearer {}", jwt(SECRET, 60));

    // Valid token + wrong PIN: authenticated but refused, state unchanged.
    let wrong_pin = router(Arc::clone(&d))
        .oneshot(control_req("kill", Some(&bearer), "000000"))
        .await
        .expect("infallible");
    assert_eq!(wrong_pin.status(), StatusCode::OK);
    let v = body_json(wrong_pin).await;
    assert_eq!(v["ok"], false);
    assert_eq!(v["message"], "Incorrect PIN");
    assert!(!d.kill_switch.load(Ordering::Acquire));

    // Valid token + right PIN: killed.
    let killed = router(Arc::clone(&d))
        .oneshot(control_req("kill", Some(&bearer), PIN))
        .await
        .expect("infallible");
    assert_eq!(killed.status(), StatusCode::OK);
    assert_eq!(body_json(killed).await["mode"], "Killed");
    assert!(d.kill_switch.load(Ordering::Acquire));

    // A token issued by the product code itself is accepted on clear-kill.
    let (issued, _) = auth::issue_token(SECRET, 60).expect("issue");
    let cleared = router(Arc::clone(&d))
        .oneshot(control_req(
            "clear-kill",
            Some(&format!("Bearer {issued}")),
            PIN,
        ))
        .await
        .expect("infallible");
    assert_eq!(cleared.status(), StatusCode::OK);
    assert_eq!(body_json(cleared).await["ok"], true);
    assert!(!d.kill_switch.load(Ordering::Acquire));
}

/// Serves the real router on loopback and returns the first line of the
/// response to a raw WebSocket upgrade request for `path_and_query`.
async fn ws_handshake_status(path_and_query: &str) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let host = format!("127.0.0.1:{}", addr.port());
    let app = router(deps(&host));
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let mut sock = TcpStream::connect(addr).await.expect("connect");
    let req = format!(
        "GET {path_and_query} HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    );
    sock.write_all(req.as_bytes()).await.expect("write");
    let mut buf = vec![0_u8; 1024];
    let n = tokio::time::timeout(std::time::Duration::from_secs(5), sock.read(&mut buf))
        .await
        .expect("server answered within 5 s")
        .expect("read");
    server.abort();
    String::from_utf8_lossy(&buf[..n])
        .lines()
        .next()
        .unwrap_or_default()
        .to_string()
}

#[tokio::test]
async fn should_reject_the_ws_handshake_with_401_when_the_token_is_missing_malformed_wrong_or_expired(
) {
    let cases: Vec<(&str, String)> = vec![
        ("no token param", "/ws".into()),
        ("empty token", "/ws?token=".into()),
        ("malformed token", "/ws?token=not.a.jwt".into()),
        (
            "wrong signature",
            format!("/ws?token={}", jwt("some-other-secret", 3600)),
        ),
        ("expired", format!("/ws?token={}", jwt(SECRET, -3600))),
    ];
    for (case, path) in cases {
        let status = ws_handshake_status(&path).await;
        assert!(status.contains(" 401"), "ws / {case}: got {status:?}");
    }
}

#[tokio::test]
async fn should_complete_the_ws_handshake_with_101_when_the_token_is_valid() {
    let status = ws_handshake_status(&format!("/ws?token={}", jwt(SECRET, 60))).await;
    assert!(
        status.contains(" 101"),
        "valid token must upgrade: {status:?}"
    );
}

/// F2-V02 S-02: an unknown action is 404 whatever the PIN, so the reply
/// cannot be used to tell a right PIN from a wrong one.
#[tokio::test]
async fn should_not_leak_pin_correctness_through_unknown_actions() {
    let d = deps(HOST);
    let bearer = format!("Bearer {}", jwt(SECRET, 60));
    for pin in [PIN, "999999"] {
        let resp = router(Arc::clone(&d))
            .oneshot(control_req("nope", Some(&bearer), pin))
            .await
            .expect("infallible");
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }
}
