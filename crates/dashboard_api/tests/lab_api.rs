//! F4-07 Lab read API (`GET /api/lab/*`) through the real router.
//!
//! Without a database: 401 without a valid login token, GET only, 503 (not 500)
//! without a database, 400 for a query that is not understood, and the DTOs
//! have the fields of `dashboard/types/lab.ts`.
//!
//! With a scratch `TimescaleDB` (ignored by default, each test in its own schema,
//! migration 025 applied there):
//! `LAB_TEST_DATABASE_URL=postgres://... cargo test -p dashboard_api --test lab_api -- --include-ignored`

use std::collections::BTreeSet;
use std::str::FromStr;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, StatusCode};
use dashboard_api::lab::{
    LabBoardRowDto, LabErrorDto, LabFoldDto, LabHypothesisDetailDto, LabHypothesisDto, LabPageDto, LabResultDto,
    LabRunDto, LabScanDto, LabScanRowDto, LabTrialsDto,
};
use dashboard_api::{halt, router, AggSeed, ApiConfig, ApiDeps, LimitsInfo};
use jsonwebtoken::{encode, EncodingKey, Header};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use shared_core::types::RunMode;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use tokio::sync::{broadcast, RwLock};
use tower::ServiceExt;

const SECRET: &str = "lab-api-test-secret-0123456789-abcdefghijklmnop";
const HOST: &str = "localhost:8080";
const MIGRATION: &str = include_str!("../../../migrations/20260101000025_lab.up.sql");
const LAB_TS: &str = include_str!("../../../dashboard/types/lab.ts");

fn deps(db: Option<PgPool>) -> Arc<ApiDeps> {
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
        halt: halt::HaltState::new(),
        mode: Arc::new(RwLock::new(RunMode::Running)),
        storage: dashboard_api::storage::Storage::disabled(),
        db,
        out_tx: ApiDeps::out_channel(),
        cfg: ApiConfig {
            host: "127.0.0.1".into(),
            port: 0,
            jwt_secret: SECRET.into(),
            auth_password_hash: "not-a-hash".into(),
            control_pin: "482916".into(),
            jwt_expiry_secs: 3600,
            quote_interval_ms: 500,
            stale_threshold_ms: 1000,
            symbol: "ETH/USDT".into(),
            limits: LimitsInfo::default(),
            allowed_origins: vec!["http://localhost:3300".into()],
            allowed_hosts: vec![HOST.into()],
        },
        seed: AggSeed::default(),
    })
}

/// HS256 token with the claim shape of `auth::Claims`.
fn jwt(secret: &str, sub: &str, exp_offset_secs: i64) -> String {
    let now = chrono::Utc::now().timestamp();
    let claims = json!({"sub": sub, "iat": now, "exp": now + exp_offset_secs});
    encode(&Header::default(), &claims, &EncodingKey::from_secret(secret.as_bytes())).expect("encode")
}

fn login() -> String {
    format!("Bearer {}", jwt(SECRET, "dashboard", 3600))
}

async fn call(deps: &Arc<ApiDeps>, method: Method, uri: &str, authorization: Option<&str>) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri).header(header::HOST, HOST);
    if let Some(a) = authorization {
        b = b.header(header::AUTHORIZATION, a);
    }
    let resp = router(Arc::clone(deps)).oneshot(b.body(Body::empty()).expect("request")).await.expect("infallible");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), usize::MAX).await.expect("body");
    let body = if bytes.is_empty() { Value::Null } else { serde_json::from_slice(&bytes).expect("JSON body") };
    (status, body)
}

async fn get_ok<T: DeserializeOwned>(deps: &Arc<ApiDeps>, uri: &str) -> T {
    let (status, body) = call(deps, Method::GET, uri, Some(&login())).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    serde_json::from_value(body).unwrap_or_else(|e| panic!("{uri}: {e}"))
}

fn error_code(body: &Value) -> &str {
    body.get("error").and_then(Value::as_str).unwrap_or("<none>")
}

const ROUTES: [&str; 6] = [
    "/api/lab/hypotheses",
    "/api/lab/leaderboard",
    "/api/lab/hypotheses/H01",
    "/api/lab/hypotheses/H01?version=1",
    "/api/lab/scans",
    "/api/lab/scans/S01",
];

// ---------------------------------------------------------------- without a database

#[tokio::test]
async fn every_lab_route_is_401_without_a_valid_login_token() {
    let d = deps(None);
    let bad = [
        ("missing header", None),
        ("scheme only", Some("Bearer ".to_owned())),
        ("garbage", Some("Bearer not.a.jwt".to_owned())),
        ("raw token, no scheme", Some(jwt(SECRET, "dashboard", 3600))),
        ("wrong signature", Some(format!("Bearer {}", jwt("another-secret-0123456789-abcdefghijklmnop", "dashboard", 3600)))),
        ("expired", Some(format!("Bearer {}", jwt(SECRET, "dashboard", -3600)))),
        ("trade token of the terminal", Some(format!("Bearer {}", jwt(SECRET, "trade", 3600)))),
    ];
    for uri in ROUTES {
        for (why, auth) in &bad {
            let (status, body) = call(&d, Method::GET, uri, auth.as_deref()).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri} {why}");
            assert_eq!(error_code(&body), "unauthorized", "{uri} {why}");
        }
    }
}

#[tokio::test]
async fn lab_routes_are_get_only() {
    let d = deps(None);
    for uri in ROUTES {
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            let (status, _) = call(&d, method.clone(), uri, Some(&login())).await;
            assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {uri}");
        }
    }
}

#[tokio::test]
async fn without_a_database_the_answer_is_503_not_500() {
    let d = deps(None);
    for uri in ROUTES {
        let (status, body) = call(&d, Method::GET, uri, Some(&login())).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{uri}");
        let err: LabErrorDto = serde_json::from_value(body).expect("LabErrorDto");
        assert_eq!(err.error, "database", "{uri}");
    }
}

#[tokio::test]
async fn a_query_that_is_not_understood_is_400() {
    let d = deps(None);
    for uri in [
        "/api/lab/hypotheses?limit=ten",
        "/api/lab/leaderboard?offset=x",
        "/api/lab/hypotheses/H01?version=latest",
        "/api/lab/hypotheses?limit=1.5",
        "/api/lab/scans/S01?offset=first",
    ] {
        let (status, body) = call(&d, Method::GET, uri, Some(&login())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(error_code(&body), "bad_request", "{uri}");
    }
}

/// Fields of `export interface <name>` in `dashboard/types/lab.ts` (index signatures left out).
fn ts_fields(name: &str) -> BTreeSet<String> {
    let start = LAB_TS
        .lines()
        .position(|l| l.starts_with(&format!("export interface {name} ")) || l.starts_with(&format!("export interface {name}<")))
        .unwrap_or_else(|| panic!("interface {name} not in lab.ts"));
    LAB_TS
        .lines()
        .skip(start + 1)
        .take_while(|l| !l.starts_with('}'))
        .filter_map(|l| {
            let l = l.strip_prefix("  ")?;
            let end = l.find(['?', ':'])?;
            let field = &l[..end];
            field.bytes().all(|b| b.is_ascii_lowercase() || b == b'_').then(|| field.to_owned())
        })
        .collect()
}

fn keys(v: &impl serde::Serialize) -> BTreeSet<String> {
    match serde_json::to_value(v).expect("serialize") {
        Value::Object(m) => m.keys().cloned().collect(),
        other => panic!("not an object: {other}"),
    }
}

#[test]
#[allow(clippy::too_many_lines)]
fn dtos_have_the_fields_of_lab_ts() {
    let trials = LabTrialsDto { hypothesis: 2, family: 3, global: 3 };
    let hypothesis = LabHypothesisDto {
        id: "H01".into(),
        version: 1,
        family: "density".into(),
        kind: Some("event".into()),
        statement: "s".into(),
        objective: "o".into(),
        spec_hash: "h".into(),
        created_at: "t".into(),
        frozen: true,
        runs: 4,
        trials,
        evaluated_at: None,
        verdict: None,
    };
    let row = LabBoardRowDto {
        id: "H01".into(),
        version: 1,
        family: "density".into(),
        kind: None,
        statement: "s".into(),
        created_at: "t".into(),
        evaluated_at: "t".into(),
        verdict: None,
        trials,
        trials_at_eval: 2,
        metrics: json!({}),
    };
    let result = LabResultDto { evaluated_at: "t".into(), trials: 2, verdict: None, metrics: json!({}) };
    let fold = LabFoldDto { fold: Some(0), window_start: None, window_end: None, runs: 2, ok_runs: 1, params: 2 };
    let run = LabRunDto {
        id: 1,
        params_hash: "p".into(),
        params: json!({}),
        fold: None,
        window_start: None,
        window_end: None,
        engine: "event".into(),
        build_commit: None,
        config_hash: None,
        digest: None,
        status: "ok".into(),
        metrics: json!({}),
        output_path: None,
        created_at: "t".into(),
    };
    let page = LabPageDto { items: vec![run.clone()], total: 1, limit: 100, offset: 0 };
    let detail = LabHypothesisDetailDto {
        hypothesis: hypothesis.clone(),
        versions: vec![1],
        data_spec: json!({}),
        grid: json!({}),
        exposure: json!({}),
        spec: json!({}),
        result: Some(result.clone()),
        oos_equity: Value::Null,
        sample_trades: Value::Null,
        folds: vec![fold.clone()],
        runs: page.clone(),
    };
    let error = LabErrorDto { error: "database".into(), message: "m".into() };
    let scan_row = LabScanRowDto {
        pair: "A/B".into(),
        interval: "1h".into(),
        status: "ok".into(),
        p: None,
        q: None,
        beta: None,
        half_life_bars: None,
        hurst: None,
        net_edge_bps: None,
        n_bars: None,
        error: None,
    };
    let scan = LabScanDto {
        id: "S01".into(),
        version: 1,
        family: "f".into(),
        statement: "s".into(),
        evaluated_at: "t".into(),
        verdict: None,
        family_size: None,
        window_start: None,
        window_end: None,
        intervals: vec![],
        candidates: None,
        failed: None,
        rows: LabPageDto { items: vec![scan_row.clone()], total: 1, limit: 100, offset: 0 },
    };
    let pairs: [(&str, BTreeSet<String>); 11] = [
        ("LabScanRow", keys(&scan_row)),
        ("LabScan", keys(&scan)),
        ("LabTrials", keys(&trials)),
        ("LabHypothesis", keys(&hypothesis)),
        ("LabBoardRow", keys(&row)),
        ("LabResult", keys(&result)),
        ("LabFold", keys(&fold)),
        ("LabRun", keys(&run)),
        ("LabPage", keys(&page)),
        ("LabHypothesisDetail", keys(&detail)),
        ("LabError", keys(&error)),
    ];
    for (name, rust) in pairs {
        assert_eq!(ts_fields(name), rust, "{name}: lab.ts vs lab.rs");
    }
}

// ---------------------------------------------------------------- scratch database

/// A pool whose `search_path` is a new schema of its own, with migration 025 applied there if `migrated`.
async fn scratch(migrated: bool) -> PgPool {
    let url = std::env::var("LAB_TEST_DATABASE_URL").expect("LAB_TEST_DATABASE_URL (a scratch database)");
    let schema = format!("lab_api_{}", uuid::Uuid::new_v4().simple());
    let admin = PgPool::connect(&url).await.expect("connect");
    sqlx::query(&format!("CREATE SCHEMA {schema}")).execute(&admin).await.expect("create schema");
    admin.close().await;
    let opts = PgConnectOptions::from_str(&url).expect("url").options([("search_path", schema.as_str())]);
    let pool = PgPoolOptions::new().max_connections(4).connect_with(opts).await.expect("connect");
    if migrated {
        sqlx::raw_sql(MIGRATION).execute(&pool).await.expect("migration 025");
    }
    pool
}

async fn hypothesis(pool: &PgPool, id: &str, version: i32, family: &str, kind: &str) {
    let exposure = json!({"rules": [1, 4]});
    let grid = json!({"offset_bps": [10, 20]});
    let data_spec = json!({"source": "lat02", "symbols": ["BTCUSDT"]});
    let spec = json!({"id": id, "version": version, "family": family, "kind": kind, "statement": format!("{id} statement"),
        "data_spec": data_spec, "grid": grid, "objective": "net_bps", "exposure": exposure});
    sqlx::query(
        "INSERT INTO lab_hypotheses (id, version, family, statement, data_spec, grid, objective, exposure, spec, spec_hash) \
         VALUES ($1, $2, $3, $4, $5::jsonb, $6::jsonb, 'net_bps', $7::jsonb, $8::jsonb, $9)",
    )
    .bind(id)
    .bind(version)
    .bind(family)
    .bind(format!("{id} statement"))
    .bind(data_spec.to_string())
    .bind(grid.to_string())
    .bind(exposure.to_string())
    .bind(spec.to_string())
    .bind(format!("hash-{id}-{version}"))
    .execute(pool)
    .await
    .expect("insert hypothesis");
}

async fn run(pool: &PgPool, id: &str, version: i32, params: &Value, fold: Option<i32>, status: &str) {
    let window = fold.map(|f| (format!("2026-12-{:02}T00:00:00Z", 8 + f), format!("2026-12-{:02}T00:00:00Z", 9 + f)));
    sqlx::query(
        "INSERT INTO lab_runs (hypothesis_id, hypothesis_version, params_hash, params, fold, window_start, window_end, \
                               engine, status, metrics) \
         VALUES ($1, $2, $3, $4::jsonb, $5, $6::timestamptz, $7::timestamptz, 'event', $8, '{\"trades\": 3}')",
    )
    .bind(id)
    .bind(version)
    .bind(format!("ph-{params}"))
    .bind(params.to_string())
    .bind(fold)
    .bind(window.as_ref().map(|w| w.0.clone()))
    .bind(window.as_ref().map(|w| w.1.clone()))
    .bind(status)
    .execute(pool)
    .await
    .expect("insert run");
}

async fn result(pool: &PgPool, id: &str, version: i32, verdict: &str, metrics: &Value) {
    sqlx::query(
        "INSERT INTO lab_results (hypothesis_id, hypothesis_version, trials, verdict, metrics) \
         VALUES ($1, $2, (SELECT COALESCE(max(trials), 0) FROM lab_trial_counts \
                          WHERE scope = 'hypothesis' AND key = $1 || '@v' || $2), $3, $4::jsonb)",
    )
    .bind(id)
    .bind(version)
    .bind(verdict)
    .bind(metrics.to_string())
    .execute(pool)
    .await
    .expect("insert result");
}

/// H01 v1 (density, 4 runs over 2 params and 2 folds: 2 trials, frozen), H01 v2 (no runs),
/// H02 v1 (density, 1 run without a fold: 1 trial), H05 v1 (grid, no runs).
/// Family density = 3 trials, grid = 0, global = 3. Results: H02 v1 evidence (dsr 0.97),
/// H01 v2 no evidence (0.6), H01 v1 no evidence (0.4, with equity and trades), H05 v1 negative (0.99).
async fn seed(pool: &PgPool) {
    hypothesis(pool, "H01", 1, "density", "event").await;
    hypothesis(pool, "H01", 2, "density", "event").await;
    hypothesis(pool, "H02", 1, "density", "event").await;
    hypothesis(pool, "H05", 1, "grid", "plugin").await;
    let (a, b) = (json!({"offset_bps": 10}), json!({"offset_bps": 20}));
    run(pool, "H01", 1, &a, Some(0), "ok").await;
    run(pool, "H01", 1, &a, Some(1), "ok").await;
    run(pool, "H01", 1, &b, Some(0), "failed").await;
    run(pool, "H01", 1, &b, Some(1), "aborted").await;
    run(pool, "H02", 1, &json!({"window_h": 2}), None, "ok").await;
    result(pool, "H02", 1, "evidence", &json!({"dsr": 0.97, "oos_trades": 40})).await;
    result(pool, "H01", 2, "no evidence", &json!({"dsr": 0.6})).await;
    let equity = json!([{"ts": "2026-12-09T00:00:00Z", "net_bps": 0.0}, {"ts": "2026-12-10T00:00:00Z", "net_bps": 3.5}]);
    let trades = json!([{"entry_ts": "2026-12-09T01:00:00Z", "net_bps": 3.5, "side": "buy"}]);
    result(
        pool,
        "H01",
        1,
        "no evidence",
        &json!({"dsr": 0.4, "net_bps_retail": 1.5, "oos_equity": equity, "sample_trades": trades}),
    )
    .await;
    result(pool, "H05", 1, "negative", &json!({"dsr": 0.99})).await;
}

#[tokio::test]
#[ignore = "needs a scratch TimescaleDB (LAB_TEST_DATABASE_URL)"]
async fn an_empty_board_is_an_empty_list() {
    let d = deps(Some(scratch(true).await));
    let board: LabPageDto<LabBoardRowDto> = get_ok(&d, "/api/lab/leaderboard").await;
    assert_eq!(board, LabPageDto::empty(100, 0));
    let list: LabPageDto<LabHypothesisDto> = get_ok(&d, "/api/lab/hypotheses").await;
    assert_eq!(list, LabPageDto::empty(100, 0));
    let (status, body) = call(&d, Method::GET, "/api/lab/hypotheses/H01", Some(&login())).await;
    assert_eq!((status, error_code(&body)), (StatusCode::NOT_FOUND, "unknown_hypothesis"));
}

#[tokio::test]
#[ignore = "needs a scratch TimescaleDB (LAB_TEST_DATABASE_URL)"]
async fn before_the_migration_the_lists_are_empty_and_a_detail_is_404() {
    let d = deps(Some(scratch(false).await));
    let board: LabPageDto<LabBoardRowDto> = get_ok(&d, "/api/lab/leaderboard?limit=5").await;
    assert_eq!(board, LabPageDto::empty(5, 0));
    let list: LabPageDto<LabHypothesisDto> = get_ok(&d, "/api/lab/hypotheses").await;
    assert_eq!(list, LabPageDto::empty(100, 0));
    let (status, body) = call(&d, Method::GET, "/api/lab/hypotheses/H01", Some(&login())).await;
    assert_eq!((status, error_code(&body)), (StatusCode::NOT_FOUND, "unknown_hypothesis"));
    let scans: LabPageDto<LabHypothesisDto> = get_ok(&d, "/api/lab/scans?limit=1").await;
    assert_eq!(scans, LabPageDto::empty(1, 0));
    let (status, body) = call(&d, Method::GET, "/api/lab/scans/S01", Some(&login())).await;
    assert_eq!((status, error_code(&body)), (StatusCode::NOT_FOUND, "unknown_hypothesis"));
}

/// One scan run of `lab.run.record_scan`.
async fn scan_run(pool: &PgPool, pair: &str, interval: &str, digest: &str, metrics: Value) {
    let params = json!({"pair": pair, "interval": interval});
    let status = if metrics.get("error").is_some() { "failed" } else { "ok" };
    sqlx::query(
        "INSERT INTO lab_runs (hypothesis_id, hypothesis_version, params_hash, params, engine, digest, status, metrics) \
         VALUES ('S01', 1, $1, $2::jsonb, 'scan', $3, $4, $5::jsonb)",
    )
    .bind(format!("{pair}|{interval}"))
    .bind(params.to_string())
    .bind(digest)
    .bind(status)
    .bind(metrics.to_string())
    .execute(pool)
    .await
    .expect("scan run");
}

fn scan_metrics(q: f64) -> Value {
    json!({"p": q / 2.0, "q": q, "beta": 1.1, "half_life_bars": 12.5, "hurst": 0.4, "net_edge_bps": 33.0, "n_bars": 2000})
}

#[tokio::test]
#[ignore = "needs a scratch TimescaleDB (LAB_TEST_DATABASE_URL)"]
async fn a_scan_is_read_as_its_latest_run_with_the_lowest_q_first() {
    let pool = scratch(true).await;
    hypothesis(&pool, "H01", 1, "density", "event").await;
    result(&pool, "H01", 1, "no evidence", &json!({})).await;
    let spec = json!({"kind": "scan", "grid": {"axes": {"interval": {"values": ["1h", "1d"]}}}});
    sqlx::query(
        "INSERT INTO lab_hypotheses (id, version, family, statement, data_spec, grid, objective, exposure, spec, spec_hash) \
         VALUES ('S01', 1, 'pair-scan', 'pair scan', '{}', '{}', 'none', '{}', $1::jsonb, 'h')",
    )
    .bind(spec.to_string())
    .execute(&pool)
    .await
    .expect("scan hypothesis");
    let d = deps(Some(pool.clone()));

    // Registered and not yet evaluated: no scan to show.
    let none: LabPageDto<LabHypothesisDto> = get_ok(&d, "/api/lab/scans").await;
    assert_eq!(none.total, 0);
    let (status, _) = call(&d, Method::GET, "/api/lab/scans/S01", Some(&login())).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // An older scan, then the stored one, then the rows of a repeat that never reached its result.
    scan_run(&pool, "A/B", "1h", "old", scan_metrics(0.9)).await;
    scan_run(&pool, "A/B", "1h", "new", scan_metrics(0.20)).await;
    scan_run(&pool, "A/C", "1h", "new", scan_metrics(0.01)).await;
    scan_run(&pool, "B/C", "1h", "new", json!({"error": "3 common bars"})).await;
    scan_run(&pool, "A/B", "1d", "new", scan_metrics(0.05)).await;
    scan_run(&pool, "A/C", "1h", "unfinished", scan_metrics(0.99)).await;
    let meta = json!({"family_size": 3, "candidates": 6, "failed": 1, "digest": "new",
        "window": ["2024-01-01T00:00:00+00:00", "2026-01-01T00:00:00+00:00"]});
    result(&pool, "S01", 1, "no evidence", &meta).await;

    let list: LabPageDto<LabHypothesisDto> = get_ok(&d, "/api/lab/scans?limit=1").await;
    assert_eq!((list.total, list.items.first().map(|h| h.id.as_str())), (1, Some("S01")));

    let scan: LabScanDto = get_ok(&d, "/api/lab/scans/S01").await;
    assert_eq!((scan.version, scan.family_size, scan.candidates, scan.failed), (1, Some(3), Some(6), Some(1)));
    assert_eq!(scan.window_start.as_deref(), Some("2024-01-01T00:00:00+00:00"));
    assert_eq!(scan.window_end.as_deref(), Some("2026-01-01T00:00:00+00:00"));
    assert_eq!(scan.intervals, ["1h", "1d"]);
    let got: Vec<(&str, &str, Option<f64>)> =
        scan.rows.items.iter().map(|r| (r.pair.as_str(), r.interval.as_str(), r.q)).collect();
    assert_eq!(
        got,
        [("A/C", "1h", Some(0.01)), ("A/B", "1d", Some(0.05)), ("A/B", "1h", Some(0.20)), ("B/C", "1h", None)]
    );
    assert_eq!(scan.rows.total, 4);
    assert_eq!(scan.rows.items[0].net_edge_bps, Some(33.0));
    assert_eq!(scan.rows.items[0].n_bars, Some(2000));
    let failed = &scan.rows.items[3];
    assert_eq!((failed.status.as_str(), failed.error.as_deref()), ("failed", Some("3 common bars")));

    let page: LabScanDto = get_ok(&d, "/api/lab/scans/S01?interval=1h&limit=1&offset=1").await;
    assert_eq!(page.rows.total, 3);
    assert_eq!(page.rows.items.iter().map(|r| r.pair.as_str()).collect::<Vec<_>>(), ["A/B"]);

    // A hypothesis of another kind is not a scan, and an unknown version is not one either.
    for uri in ["/api/lab/scans/H01", "/api/lab/scans/S01?version=2"] {
        let (status, body) = call(&d, Method::GET, uri, Some(&login())).await;
        assert_eq!((status, error_code(&body)), (StatusCode::NOT_FOUND, "unknown_hypothesis"), "{uri}");
    }
}

#[tokio::test]
#[ignore = "needs a scratch TimescaleDB (LAB_TEST_DATABASE_URL)"]
async fn a_frozen_hypothesis_is_listed_with_its_trial_counts() {
    let pool = scratch(true).await;
    seed(&pool).await;
    // The database itself refuses a change of the version that has runs.
    let refused = sqlx::query("UPDATE lab_hypotheses SET statement = 'changed' WHERE id = 'H01' AND version = 1")
        .execute(&pool)
        .await;
    assert!(refused.is_err(), "frozen hypothesis was updated");
    let d = deps(Some(pool));
    let list: LabPageDto<LabHypothesisDto> = get_ok(&d, "/api/lab/hypotheses").await;
    assert_eq!(list.total, 4);
    let got: Vec<(&str, i32, bool, i64, LabTrialsDto)> =
        list.items.iter().map(|h| (h.id.as_str(), h.version, h.frozen, h.runs, h.trials)).collect();
    let t = |hypothesis, family, global| LabTrialsDto { hypothesis, family, global };
    assert_eq!(
        got,
        vec![
            ("H01", 2, false, 0, t(0, 3, 3)),
            ("H01", 1, true, 4, t(2, 3, 3)),
            ("H02", 1, true, 1, t(1, 3, 3)),
            ("H05", 1, false, 0, t(0, 0, 3)),
        ]
    );
    let h01 = &list.items[1];
    assert_eq!(h01.kind.as_deref(), Some("event"));
    assert_eq!(h01.statement, "H01 statement");
    assert_eq!(h01.verdict.as_deref(), Some("no evidence"));
    assert!(h01.evaluated_at.is_some());
    // The registration time is RFC 3339.
    assert!(chrono::DateTime::parse_from_rfc3339(&h01.created_at).is_ok(), "{}", h01.created_at);
}

#[tokio::test]
#[ignore = "needs a scratch TimescaleDB (LAB_TEST_DATABASE_URL)"]
async fn the_hypotheses_list_is_paged_and_filtered_by_family() {
    let d = deps(Some(scratch(true).await));
    seed(d.db.as_ref().expect("pool")).await;
    let page: LabPageDto<LabHypothesisDto> = get_ok(&d, "/api/lab/hypotheses?limit=2&offset=1").await;
    assert_eq!((page.total, page.limit, page.offset), (4, 2, 1));
    let ids: Vec<(&str, i32)> = page.items.iter().map(|h| (h.id.as_str(), h.version)).collect();
    assert_eq!(ids, vec![("H01", 1), ("H02", 1)]);
    let past: LabPageDto<LabHypothesisDto> = get_ok(&d, "/api/lab/hypotheses?offset=10").await;
    assert_eq!((past.items.len(), past.total), (0, 4));
    let grid: LabPageDto<LabHypothesisDto> = get_ok(&d, "/api/lab/hypotheses?family=grid").await;
    assert_eq!(grid.total, 1);
    assert_eq!(grid.items[0].id, "H05");
    let none: LabPageDto<LabHypothesisDto> = get_ok(&d, "/api/lab/hypotheses?family=nope").await;
    assert_eq!((none.items.len(), none.total), (0, 0));
    // Out-of-range paging is clamped, not refused.
    let clamped: LabPageDto<LabHypothesisDto> = get_ok(&d, "/api/lab/hypotheses?limit=0&offset=-3").await;
    assert_eq!((clamped.limit, clamped.offset, clamped.items.len()), (1, 0, 1));
}

#[tokio::test]
#[ignore = "needs a scratch TimescaleDB (LAB_TEST_DATABASE_URL)"]
async fn the_leaderboard_is_sorted_by_verdict_then_dsr_and_leaves_the_heavy_arrays_out() {
    let d = deps(Some(scratch(true).await));
    seed(d.db.as_ref().expect("pool")).await;
    let board: LabPageDto<LabBoardRowDto> = get_ok(&d, "/api/lab/leaderboard").await;
    assert_eq!(board.total, 4);
    let order: Vec<(&str, i32, Option<&str>)> =
        board.items.iter().map(|r| (r.id.as_str(), r.version, r.verdict.as_deref())).collect();
    assert_eq!(
        order,
        vec![
            ("H02", 1, Some("evidence")),
            ("H01", 2, Some("no evidence")),
            ("H01", 1, Some("no evidence")),
            ("H05", 1, Some("negative")),
        ]
    );
    let h01 = &board.items[2];
    assert_eq!(h01.metrics, json!({"dsr": 0.4, "net_bps_retail": 1.5}));
    assert_eq!((h01.trials, h01.trials_at_eval), (LabTrialsDto { hypothesis: 2, family: 3, global: 3 }, 2));
    assert_eq!(h01.kind.as_deref(), Some("event"));
    let second: LabPageDto<LabBoardRowDto> = get_ok(&d, "/api/lab/leaderboard?limit=1&offset=1").await;
    assert_eq!((second.total, second.items.len(), second.items[0].version), (4, 1, 2));
}

#[tokio::test]
#[ignore = "needs a scratch TimescaleDB (LAB_TEST_DATABASE_URL)"]
async fn a_detail_has_spec_versions_result_folds_equity_trades_and_paged_runs() {
    let d = deps(Some(scratch(true).await));
    seed(d.db.as_ref().expect("pool")).await;

    // Latest version by default.
    let latest: LabHypothesisDetailDto = get_ok(&d, "/api/lab/hypotheses/H01").await;
    assert_eq!(latest.hypothesis.version, 2);
    assert_eq!(latest.versions, vec![1, 2]);
    assert!(!latest.hypothesis.frozen);
    assert_eq!((latest.folds.len(), latest.runs.total, latest.runs.items.len()), (0, 0, 0));
    assert_eq!(latest.result.as_ref().map(|r| r.metrics.clone()), Some(json!({"dsr": 0.6})));
    assert_eq!(latest.oos_equity, Value::Null);
    assert_eq!(latest.sample_trades, Value::Null);

    let v1: LabHypothesisDetailDto = get_ok(&d, "/api/lab/hypotheses/H01?version=1&limit=3").await;
    assert!(v1.hypothesis.frozen);
    assert_eq!(v1.hypothesis.trials, LabTrialsDto { hypothesis: 2, family: 3, global: 3 });
    assert_eq!(v1.spec["kind"], "event");
    assert_eq!(v1.exposure, json!({"rules": [1, 4]}));
    assert_eq!(v1.grid, json!({"offset_bps": [10, 20]}));
    assert_eq!(v1.data_spec["source"], "lat02");
    let res = v1.result.as_ref().expect("result");
    assert_eq!((res.trials, res.verdict.as_deref()), (2, Some("no evidence")));
    assert_eq!(res.metrics, json!({"dsr": 0.4, "net_bps_retail": 1.5}));
    assert_eq!(v1.oos_equity.as_array().map(Vec::len), Some(2));
    assert_eq!(v1.sample_trades[0]["net_bps"], 3.5);
    let folds: Vec<(Option<i32>, i64, i64, i64)> = v1.folds.iter().map(|f| (f.fold, f.runs, f.ok_runs, f.params)).collect();
    assert_eq!(folds, vec![(Some(0), 2, 1, 2), (Some(1), 2, 1, 2)]);
    assert!(v1.folds[0].window_start.as_deref().is_some_and(|w| w.starts_with("2026-12-08")));
    assert_eq!((v1.runs.total, v1.runs.limit, v1.runs.items.len()), (4, 3, 3));
    let ids: Vec<i64> = v1.runs.items.iter().map(|r| r.id).collect();
    assert!(ids.windows(2).all(|w| w[0] > w[1]), "newest first: {ids:?}");
    let newest = &v1.runs.items[0];
    assert_eq!((newest.status.as_str(), newest.fold), ("aborted", Some(1)));
    assert_eq!(newest.params, json!({"offset_bps": 20}));
    assert_eq!(newest.metrics, json!({"trades": 3}));
    let rest: LabHypothesisDetailDto = get_ok(&d, "/api/lab/hypotheses/H01?version=1&limit=3&offset=3").await;
    assert_eq!(rest.runs.items.len(), 1);
    assert_eq!(rest.runs.items[0].status, "ok");

    // A run without a fold is its own `null` fold.
    let h02: LabHypothesisDetailDto = get_ok(&d, "/api/lab/hypotheses/H02").await;
    assert_eq!(h02.folds, vec![LabFoldDto { fold: None, window_start: None, window_end: None, runs: 1, ok_runs: 1, params: 1 }]);

    // Not evaluated: no result.
    hypothesis(d.db.as_ref().expect("pool"), "H09", 1, "absorption", "event").await;
    let h09: LabHypothesisDetailDto = get_ok(&d, "/api/lab/hypotheses/H09").await;
    assert_eq!((h09.result, h09.hypothesis.verdict, h09.hypothesis.evaluated_at), (None, None, None));

    for uri in ["/api/lab/hypotheses/H77", "/api/lab/hypotheses/H01?version=9", "/api/lab/hypotheses/a%20b"] {
        let (status, body) = call(&d, Method::GET, uri, Some(&login())).await;
        assert_eq!((status, error_code(&body)), (StatusCode::NOT_FOUND, "unknown_hypothesis"), "{uri}");
    }
}
