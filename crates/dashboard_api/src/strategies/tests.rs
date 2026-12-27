//! The API against a mock host. Wrong PINs are in `tests/strategies_pin.rs`:
//! their limit counts for the whole process.

use std::sync::Mutex;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

use super::*;
use crate::terminal::issue_trade_token;
use crate::test_support::{cfg, PIN, SECRET};

/// Notes what reached it.
#[derive(Default)]
struct Mock {
    age_s: i64,
    fail: Option<StError>,
    no_storage: bool,
    commands: Mutex<Vec<StCommand>>,
    pages: Mutex<Vec<(String, StPage)>>,
}

impl Mock {
    fn page<T: Default>(&self, what: &str, id: &str, page: StPage) -> StResult<StPageDto<T>> {
        self.pages.lock().unwrap().push((format!("{id}/{what}"), page));
        match &self.fail {
            Some(e) => Err(e.clone()),
            None => Ok(StPageDto { items: vec![T::default()], next: Some("7".into()) }),
        }
    }
}

#[async_trait]
impl StHost for Mock {
    fn strategies(&self) -> Vec<StStrategyDto> {
        vec![StStrategyDto { name: "probe".into(), instances: vec!["probe-a".into()], ..StStrategyDto::default() }]
    }

    fn state(&self) -> StStateDto {
        let one = |id: &str, state: &str, alive, age_s| StInstanceDto {
            id: id.into(),
            state: state.into(),
            alive,
            updated_at: Utc::now() - chrono::Duration::seconds(age_s),
            ..StInstanceDto::default()
        };
        // Without a task nothing reports again: its age must not count. A state
        // this build does not know is passed on.
        let instances = vec![
            one("probe-a", "running", true, self.age_s),
            one("probe-b", "blocked", false, 18_000),
            one("probe-c", "stopped", false, 18_000),
            one("probe-d", "closing", true, 0),
        ];
        StStateDto { instances, ..StStateDto::default() }
    }

    fn stores(&self) -> bool {
        !self.no_storage
    }

    async fn command(&self, command: StCommand) -> StResult<StCommandDto> {
        if let Some(e) = &self.fail {
            return Err(e.clone());
        }
        let mut all = self.commands.lock().unwrap();
        let changed = !all.contains(&command);
        let (id, action) = (command.instance().map(str::to_owned), command.action().to_owned());
        all.push(command);
        Ok(StCommandDto { id, action, changed, effect: "now".into(), message: String::new() })
    }

    async fn detail(&self, id: &str) -> StResult<StInstanceDetailDto> {
        Ok(StInstanceDetailDto { config: json!({ "id": id, "params": { "qty": 1 } }), ..StInstanceDetailDto::default() })
    }

    async fn equity(&self, id: &str, page: StPage) -> StResult<StPageDto<StEquityDto>> {
        self.page("equity", id, page)
    }

    async fn fills(&self, id: &str, page: StPage) -> StResult<StPageDto<StFillDto>> {
        self.page("fills", id, page)
    }

    async fn orders(&self, id: &str, page: StPage) -> StResult<StPageDto<StOrderDto>> {
        self.page("orders", id, page)
    }

    async fn events(&self, id: &str, page: StPage) -> StResult<StPageDto<StEventDto>> {
        self.page("events", id, page)
    }
}

fn token() -> String {
    auth::issue_token(SECRET, 60).expect("token").0
}

/// `body` = `None`: a GET.
async fn call(host: &Arc<Mock>, uri: &str, token: Option<&str>, body: Option<&str>) -> (StatusCode, Value) {
    let mut b = Request::builder().uri(uri).header(header::HOST, "localhost:8080");
    if body.is_some() {
        b = b.method(Method::POST).header(header::CONTENT_TYPE, "application/json");
    }
    if let Some(t) = token {
        b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }
    let deps = StApiDeps::new(cfg(), Arc::clone(host) as Arc<dyn StHost>);
    let request = b.body(Body::from(body.unwrap_or_default().to_owned())).expect("request");
    let resp = router(deps).oneshot(request).await.expect("infallible");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.expect("body");
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

async fn read(host: &Arc<Mock>, uri: &str) -> (StatusCode, Value) {
    call(host, uri, Some(&token()), None).await
}

async fn send(host: &Arc<Mock>, uri: &str, body: &str) -> (StatusCode, Value) {
    call(host, uri, Some(&token()), Some(body)).await
}

const READS: [&str; 8] = [
    "/api/st/strategies",
    "/api/st/instances",
    "/api/st/state",
    "/api/st/instances/probe-a",
    "/api/st/instances/probe-a/equity",
    "/api/st/instances/probe-a/fills",
    "/api/st/instances/probe-a/orders",
    "/api/st/instances/probe-a/events",
];

const COMMANDS: [&str; 7] = [
    "/api/st/instances/probe-a/start",
    "/api/st/instances/probe-a/stop",
    "/api/st/instances/probe-a/kill",
    "/api/st/instances/probe-a/clear_kill",
    "/api/st/instances/probe-a/lifecycle",
    "/api/st/kill_all",
    "/api/st/clear_kill_all",
];

#[tokio::test]
async fn should_refuse_every_path_without_a_login_token() {
    let host = Arc::new(Mock::default());
    let trade = issue_trade_token(SECRET, 60).expect("token").trade_token;
    let expired = {
        use jsonwebtoken::{encode, EncodingKey, Header};
        let claims = auth::Claims { sub: "dashboard".into(), exp: Utc::now().timestamp() - 3_600, iat: 0 };
        encode(&Header::default(), &claims, &EncodingKey::from_secret(SECRET.as_bytes())).expect("token")
    };
    let body = format!(r#"{{"pin":"{PIN}","lifecycle":"paper"}}"#);
    for token in [None, Some("not-a-token"), Some(expired.as_str()), Some(trade.as_str())] {
        for uri in READS {
            let (status, answer) = call(&host, uri, token, None).await;
            assert_eq!((status, &answer["error"]), (StatusCode::UNAUTHORIZED, &json!("unauthorized")), "{uri} {token:?}");
        }
        for uri in COMMANDS {
            // The right PIN does not help.
            let body = if uri.ends_with("lifecycle") { body.clone() } else { format!(r#"{{"pin":"{PIN}"}}"#) };
            let (status, answer) = call(&host, uri, token, Some(&body)).await;
            assert_eq!((status, &answer["error"]), (StatusCode::UNAUTHORIZED, &json!("unauthorized")), "{uri} {token:?}");
        }
    }
    assert!(host.commands.lock().unwrap().is_empty() && host.pages.lock().unwrap().is_empty());
}

#[tokio::test]
async fn should_answer_every_read_with_a_login_token() {
    let host = Arc::new(Mock::default());
    for uri in READS {
        assert_eq!(read(&host, uri).await.0, StatusCode::OK, "{uri}");
    }
    let (_, all) = read(&host, "/api/st/instances").await;
    assert_eq!((&all[0]["id"], &all[1]["state"], &all[3]["state"]), (&json!("probe-a"), &json!("blocked"), &json!("closing")));
    let (_, one) = read(&host, "/api/st/instances/probe-a").await;
    assert_eq!(one["config"]["params"]["qty"], 1);
}

#[tokio::test]
async fn should_stop_and_kill_without_a_pin() {
    let host = Arc::new(Mock::default());
    for (uri, body) in [
        ("/api/st/instances/probe-a/stop", ""),
        ("/api/st/instances/probe-a/kill", r#"{"reason":" looks wrong "}"#),
        ("/api/st/kill_all", "{}"),
    ] {
        let (status, answer) = send(&host, uri, body).await;
        assert_eq!((status, &answer["changed"]), (StatusCode::OK, &json!(true)), "{uri}");
    }
    let id = || "probe-a".to_owned();
    let expected = vec![
        StCommand::Stop { id: id() },
        StCommand::Kill { id: id(), reason: "by the owner: looks wrong".into() },
        StCommand::KillAll { reason: "by the owner".into() },
    ];
    assert_eq!(*host.commands.lock().unwrap(), expected);
}

#[tokio::test]
async fn should_answer_a_repeated_kill_as_a_no_op() {
    let host = Arc::new(Mock::default());
    for changed in [true, false, false] {
        let (status, answer) = send(&host, "/api/st/instances/probe-a/kill", "").await;
        assert_eq!((status, &answer["changed"], &answer["action"]), (StatusCode::OK, &json!(changed), &json!("kill")));
    }
}

#[tokio::test]
async fn should_ask_for_the_pin_where_trading_could_begin() {
    let host = Arc::new(Mock::default());
    let open = [
        ("/api/st/instances/probe-a/start", "{}"),
        ("/api/st/instances/probe-a/clear_kill", ""),
        ("/api/st/instances/probe-a/lifecycle", r#"{"lifecycle":"paper"}"#),
        ("/api/st/clear_kill_all", "{}"),
    ];
    for (uri, body) in open {
        let (status, answer) = send(&host, uri, body).await;
        assert_eq!((status, &answer["error"]), (StatusCode::BAD_REQUEST, &json!("bad_request")), "{uri}");
    }
    assert!(host.commands.lock().unwrap().is_empty());
    for (uri, _) in open {
        let (status, _) = send(&host, uri, &format!(r#"{{"pin":"{PIN}","lifecycle":"retired"}}"#)).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
    }
    let id = || "probe-a".to_owned();
    let expected = vec![
        StCommand::Start { id: id() },
        StCommand::ClearKill { id: id() },
        StCommand::Lifecycle { id: id(), lifecycle: StLifecycle::Retired },
        StCommand::ClearKillAll,
    ];
    assert_eq!(*host.commands.lock().unwrap(), expected);
}

#[tokio::test]
async fn should_answer_404_for_an_unknown_instance_or_path() {
    let host = Arc::new(Mock::default());
    let pin = format!(r#"{{"pin":"{PIN}","lifecycle":"paper"}}"#);
    for uri in READS.iter().chain(&COMMANDS).filter(|u| u.contains("probe-a")) {
        let uri = uri.replace("probe-a", "nobody");
        let (status, answer) = if READS.iter().any(|r| r.replace("probe-a", "nobody") == uri) {
            read(&host, &uri).await
        } else {
            send(&host, &uri, &pin).await
        };
        assert_eq!((status, &answer["error"]), (StatusCode::NOT_FOUND, &json!("unknown_instance")), "{uri}");
    }
    assert_eq!(read(&host, "/api/st/instances/probe-a/nope").await.1["error"], "unknown_route");
    assert!(host.commands.lock().unwrap().is_empty() && host.pages.lock().unwrap().is_empty());
}

/// The three lifecycles are the whole type; nothing else is even a path.
#[tokio::test]
async fn should_offer_no_way_to_live_trading_or_to_other_parameters() {
    let host = Arc::new(Mock::default());
    for value in [r#""live""#, r#""Live""#, r#""LIVE""#, r#""paper ""#, r#""""#, "null"] {
        let body = format!(r#"{{"pin":"{PIN}","lifecycle":{value}}}"#);
        let (status, answer) = send(&host, "/api/st/instances/probe-a/lifecycle", &body).await;
        assert_eq!((status, &answer["error"]), (StatusCode::BAD_REQUEST, &json!("bad_lifecycle")), "{value}");
    }
    for action in ["live", "mode", "params", "execution", "order", "config"] {
        let (status, _) = send(&host, &format!("/api/st/instances/probe-a/{action}"), &format!(r#"{{"pin":"{PIN}"}}"#)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{action}");
    }
    // Not silently ignored.
    for extra in [r#""params":{"qty":9}"#, r#""mode":"live""#, r#""api_key":"x""#] {
        let (status, answer) = send(&host, "/api/st/instances/probe-a/start", &format!(r#"{{"pin":"{PIN}",{extra}}}"#)).await;
        assert_eq!((status, &answer["error"]), (StatusCode::BAD_REQUEST, &json!("bad_request")), "{extra}");
        assert!(!answer.to_string().contains(PIN), "{answer}");
    }
    assert!(host.commands.lock().unwrap().is_empty());
    let all = [StLifecycle::Candidate, StLifecycle::Paper, StLifecycle::Retired];
    assert_eq!(serde_json::to_value(all).unwrap(), json!(["candidate", "paper", "retired"]));
}

#[tokio::test]
async fn should_keep_the_page_size_within_its_limits() {
    let host = Arc::new(Mock::default());
    for (query, limit, cursor) in [
        ("fills", 100, None),
        ("fills?limit=5&cursor=42", 5, Some("42")),
        ("orders?limit=0", 1, None),
        ("events?limit=-3&cursor=", 1, None),
        ("orders?limit=999999", 1_000, None),
        ("equity", 1_440, None),
        ("equity?limit=999999", 1_440, None),
    ] {
        let (status, answer) = read(&host, &format!("/api/st/instances/probe-a/{query}")).await;
        assert_eq!((status, &answer["next"]), (StatusCode::OK, &json!("7")), "{query}");
        assert_eq!(answer["items"].as_array().map(Vec::len), Some(1));
        let (what, page) = host.pages.lock().unwrap().pop().expect("a page was read");
        assert!(query.starts_with(what.trim_start_matches("probe-a/")), "{what}");
        assert_eq!(page, StPage { limit, cursor: cursor.map(str::to_owned) }, "{query}");
    }
    let (status, answer) = read(&host, "/api/st/instances/probe-a/fills?limit=many").await;
    assert_eq!((status, &answer["error"]), (StatusCode::BAD_REQUEST, &json!("bad_request")));
}

#[tokio::test]
async fn should_name_the_reason_of_every_refusal() {
    for (fail, status, code) in [
        (StError::UnknownInstance, 404, "unknown_instance"),
        (StError::BadCursor, 400, "bad_cursor"),
        (StError::Conflict { code: "killed", message: "clear it first".into() }, 409, "killed"),
        (StError::Database("password=hunter2".into()), 503, "database"),
        (StError::NotStored("again".into()), 503, "not_stored"),
    ] {
        let host = Arc::new(Mock { fail: Some(fail), ..Mock::default() });
        for (got, answer) in
            [send(&host, "/api/st/instances/probe-a/stop", "").await, read(&host, "/api/st/instances/probe-a/fills").await]
        {
            assert_eq!((got.as_u16(), &answer["error"]), (status, &json!(code)));
            assert!(!answer["message"].as_str().unwrap().contains("hunter2"), "causes are for the log");
        }
    }
}

#[tokio::test]
async fn health_is_open_and_fails_only_when_a_task_is_stuck() {
    let (status, body) = call(&Arc::new(Mock { age_s: 1, ..Mock::default() }), "/api/health", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!((&body["running"], &body["blocked"], &body["paper_only"]), (&json!(1), &json!(1), &json!(true)));
    let (status, _) = call(&Arc::new(Mock { age_s: 60, ..Mock::default() }), "/api/health", None, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
}

/// F3-38: the host lives on without its database, and says so.
#[tokio::test]
async fn health_says_that_storage_is_missing_while_the_rest_answers() {
    let ok = Arc::new(Mock { age_s: 1, ..Mock::default() });
    assert_eq!(call(&ok, "/api/health", None, None).await.1["storage"], json!("ok"));
    let host = Arc::new(Mock { age_s: 1, no_storage: true, ..Mock::default() });
    let (status, body) = call(&host, "/api/health", None, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!((&body["status"], &body["storage"], &body["running"]), (&json!("unhealthy"), &json!("missing"), &json!(1)));
    assert_eq!(read(&host, "/api/st/state").await.0, StatusCode::OK);
}

#[tokio::test]
async fn foreign_host_and_origin_are_rejected() {
    for (name, value) in [(header::HOST, "evil.example"), (header::ORIGIN, "https://evil.example")] {
        let host = Arc::new(Mock::default());
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/api/st/kill_all")
            .header(header::AUTHORIZATION, format!("Bearer {}", token()))
            .body(Body::empty())
            .expect("request");
        request.headers_mut().insert(header::HOST, "localhost:8080".parse().unwrap());
        request.headers_mut().insert(name, value.parse().unwrap());
        let resp = router(StApiDeps::new(cfg(), Arc::clone(&host) as Arc<dyn StHost>)).oneshot(request).await.expect("infallible");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{value}");
        assert!(host.commands.lock().unwrap().is_empty());
    }
}

/// The real server on loopback, spoken to without a WS client.
async fn connect(token: &str) -> (tokio::net::TcpStream, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let mut cfg = cfg();
    cfg.allowed_hosts = vec![addr.to_string()];
    let deps = StApiDeps::new(cfg, Arc::new(Mock::default()));
    let server = tokio::spawn(async move { drop(serve_on(listener, deps).await) });
    let mut sock = tokio::net::TcpStream::connect(addr).await.expect("connect");
    let req = format!(
        "GET /ws?token={token} HTTP/1.1\r\nHost: {addr}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
         Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n"
    );
    sock.write_all(req.as_bytes()).await.expect("write");
    (sock, server)
}

#[tokio::test]
async fn ws_refuses_a_bad_and_a_trade_token() {
    let trade = issue_trade_token(SECRET, 60).expect("token").trade_token;
    for token in ["", "not-a-token", &trade] {
        let (mut sock, server) = connect(token).await;
        let mut head = [0_u8; 12];
        sock.read_exact(&mut head).await.expect("read");
        assert_eq!(&head, b"HTTP/1.1 401");
        server.abort();
    }
}

#[tokio::test]
async fn ws_sends_the_state_at_once_and_then_every_second() {
    let (mut sock, server) = connect(&token()).await;
    let mut seen = Vec::new();
    let started = std::time::Instant::now();
    let names = |seen: &[u8]| seen.windows(8).filter(|w| w == b"st_state").count();
    while names(&seen) < 3 {
        let mut buf = [0_u8; 4096];
        let n = tokio::time::timeout(Duration::from_secs(5), sock.read(&mut buf)).await.expect("a frame in time").expect("read");
        assert!(n > 0, "closed early");
        seen.extend_from_slice(&buf[..n]);
    }
    assert!(seen.starts_with(b"HTTP/1.1 101"));
    // At once, at the first tick that sees the client, and one second later.
    assert!(started.elapsed() >= Duration::from_millis(900), "{:?}", started.elapsed());
    assert!(seen.windows(7).any(|w| w == b"probe-a"));
    server.abort();
}
