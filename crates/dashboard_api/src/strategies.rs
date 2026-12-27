//! Read and control API of the `strategy_host` binary (F3-22, :8087, BLUEPRINT
//! ADR-P9). Same Host / Origin guard, CORS policy and JWT secret as the main
//! API (the :8080 login token works here). PAPER ONLY: nothing here can start
//! anything else, and parameters are read-only (change = config file + restart).
//!
//! Open:
//! - `GET /api/health`: 503 once a task stops reporting, or while the host
//!   stores nothing (`storage`, F3-38)
//!
//! JWT (`Authorization: Bearer`; the trade token of the terminal is refused):
//! - `GET /api/st/strategies`: [`StStrategyDto`] list
//! - `GET /api/st/instances`: [`StInstanceDto`] list, in config order
//! - `GET /api/st/state`: [`StStateDto`], the same as one WS message
//! - `GET /api/st/instances/{id}`: [`StInstanceDetailDto`] (config, snapshot, report)
//! - `GET /api/st/instances/{id}/{equity,fills,orders,events}?limit=&cursor=`:
//!   [`StPageDto`], newest first. `limit` is clamped to 1..=1000 (equity: 1440),
//!   default 100 (equity: 1440). `cursor` is `next` of the page before.
//! - `GET /ws?token=`: msgpack [`StWsOut`], at once and then every second
//! - `POST /api/st/instances/{id}/{stop,kill} {reason?}`
//! - `POST /api/st/kill_all {reason?}`
//!
//! JWT and PIN (wrong PINs: 5 per minute over the whole process):
//! - `POST /api/st/instances/{id}/{start,clear_kill} {pin}`
//! - `POST /api/st/instances/{id}/lifecycle {pin, lifecycle: candidate | paper | retired}`
//! - `POST /api/st/clear_kill_all {pin}`
//!
//! An accepted command answers 200 [`StCommandDto`]; repeated, it answers the
//! same with `changed: false`. `kill` closes the position (or holds it, by
//! `on_kill`), `stop` keeps it, unvalued until the next start.
//!
//! Everything refused answers [`StErrorDto`] `{error, message}`, except the Host
//! / Origin guard (403, no body). `error` is one of:
//!
//! | status | `error` | |
//! |---|---|---|
//! | 400 | `bad_request` | body or query not understood, PIN missing |
//! | 400 | `bad_cursor` | |
//! | 400 | `bad_lifecycle` | not one of the three |
//! | 401 | `unauthorized` | no valid login token |
//! | 403 | `wrong_pin` | |
//! | 404 | `unknown_instance`, `unknown_route` | |
//! | 409 | `killed` | `start`: clear the kill first |
//! | 409 | `not_paper` | `start`: the lifecycle is not `paper` |
//! | 409 | `closing` | `stop`: the kill switch is still closing the position |
//! | 409 | `still_running` | `lifecycle`: stop it first |
//! | 409 | `never_started` | `lifecycle`: such a candidate becomes `paper` at the next start of the host |
//! | 409 | `kill_file` | `clear_kill_all`: remove the kill file first |
//! | 429 | `pin_throttled` | |
//! | 500 | `internal` | look at the state and the log |
//! | 503 | `database` | nothing was changed, try again |
//! | 503 | `not_stored` | done, but a restart would undo it: send it again |
//! | 504 | `timeout` | the command goes on, look at the state |

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::rejection::QueryRejection;
use axum::extract::ws::{Message, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tokio::time::MissedTickBehavior;
use tracing::{info, warn};

pub use crate::serializers::{
    StCommandDto, StEquityDto, StErrorDto, StEventDto, StFillDto, StHostDto, StInstanceDetailDto, StInstanceDto, StOrderDto,
    StPageDto, StPositionDto, StStateDto, StStrategyDto, StWsOut,
};
use crate::auth::PinCheck;
use crate::{auth, check_host_origin, cors_layer, rest_handlers, ws_handler, ApiConfig};

/// Instances report about once a second; silence this long means a stuck task.
const MAX_REPORT_AGE_S: i64 = 30;
const WS_EVERY: Duration = Duration::from_secs(1);
const WS_CAP: usize = 8;
/// Longer than the database timeout of the host and its retries.
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_LIMIT: i64 = 100;
pub const MAX_LIMIT: i64 = 1_000;
/// One day of minutes.
pub const EQUITY_LIMIT: i64 = 1_440;

// ---------------------------------------------------------------- the host

/// Where an instance is in its life. There is deliberately no live value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StLifecycle {
    Candidate,
    Paper,
    Retired,
}

/// Everything the owner can ask for. Authorized by the API, carried out by the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StCommand {
    Start { id: String },
    Stop { id: String },
    Kill { id: String, reason: String },
    ClearKill { id: String },
    Lifecycle { id: String, lifecycle: StLifecycle },
    KillAll { reason: String },
    ClearKillAll,
}

impl StCommand {
    #[must_use]
    pub const fn action(&self) -> &'static str {
        match self {
            Self::Start { .. } => "start",
            Self::Stop { .. } => "stop",
            Self::Kill { .. } => "kill",
            Self::ClearKill { .. } => "clear_kill",
            Self::Lifecycle { .. } => "lifecycle",
            Self::KillAll { .. } => "kill_all",
            Self::ClearKillAll => "clear_kill_all",
        }
    }

    #[must_use]
    pub fn instance(&self) -> Option<&str> {
        match self {
            Self::Start { id } | Self::Stop { id } | Self::Kill { id, .. } | Self::ClearKill { id } | Self::Lifecycle { id, .. } => Some(id),
            Self::KillAll { .. } | Self::ClearKillAll => None,
        }
    }
}

/// Which page of history to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StPage {
    /// 1..=[`MAX_LIMIT`] ([`EQUITY_LIMIT`] for equity).
    pub limit: i64,
    /// [`StPageDto::next`] of the page before, as the caller sent it.
    pub cursor: Option<String>,
}

/// Why a call was refused; the codes are listed at the top.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StError {
    UnknownInstance,
    BadCursor,
    /// Not possible in the present state.
    Conflict { code: &'static str, message: String },
    /// Nothing was changed. The cause is logged, not sent.
    Database(String),
    /// Carried out, but not stored.
    NotStored(String),
}

type StResult<T> = Result<T, StError>;

/// What the API needs from the process around it (`bot_core`,
/// `platform::runtime::control`).
#[async_trait]
pub trait StHost: Send + Sync {
    fn strategies(&self) -> Vec<StStrategyDto>;
    /// Must not block: called every second and for each request.
    fn state(&self) -> StStateDto;
    /// Whether what the host does is stored right now. Must not block.
    fn stores(&self) -> bool {
        true
    }
    async fn command(&self, command: StCommand) -> StResult<StCommandDto>;
    async fn detail(&self, id: &str) -> StResult<StInstanceDetailDto>;
    async fn equity(&self, id: &str, page: StPage) -> StResult<StPageDto<StEquityDto>>;
    async fn fills(&self, id: &str, page: StPage) -> StResult<StPageDto<StFillDto>>;
    async fn orders(&self, id: &str, page: StPage) -> StResult<StPageDto<StOrderDto>>;
    async fn events(&self, id: &str, page: StPage) -> StResult<StPageDto<StEventDto>>;
}

pub struct StApiDeps {
    cfg: ApiConfig,
    host: Arc<dyn StHost>,
    /// Encoded frames for the WS clients.
    out_tx: broadcast::Sender<Arc<Vec<u8>>>,
}

impl StApiDeps {
    #[must_use]
    pub fn new(cfg: ApiConfig, host: Arc<dyn StHost>) -> Arc<Self> {
        Arc::new(Self { cfg, host, out_tx: broadcast::channel(WS_CAP).0 })
    }

    fn knows(&self, id: &str) -> bool {
        self.host.state().instances.iter().any(|i| i.id == id)
    }
}

// ---------------------------------------------------------------- answers

/// An answer of the kind [`StErrorDto`].
#[derive(Debug)]
struct Refusal {
    status: StatusCode,
    error: &'static str,
    message: String,
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        (self.status, Json(StErrorDto { error: self.error.into(), message: self.message })).into_response()
    }
}

fn refuse(status: StatusCode, error: &'static str, message: impl Into<String>) -> Refusal {
    Refusal { status, error, message: message.into() }
}

fn bad_request(message: impl Into<String>) -> Refusal {
    refuse(StatusCode::BAD_REQUEST, "bad_request", message)
}

fn unknown_instance() -> Refusal {
    refuse(StatusCode::NOT_FOUND, "unknown_instance", "no instance with this id is configured")
}

fn unknown_route() -> Refusal {
    refuse(StatusCode::NOT_FOUND, "unknown_route", "no such path")
}

impl IntoResponse for StError {
    fn into_response(self) -> Response {
        match self {
            Self::UnknownInstance => unknown_instance(),
            Self::BadCursor => refuse(StatusCode::BAD_REQUEST, "bad_cursor", "cursor must be `next` of an earlier page"),
            Self::Conflict { code, message } => refuse(StatusCode::CONFLICT, code, message),
            Self::Database(cause) => {
                warn!(error = %cause, "strategy api: database");
                refuse(StatusCode::SERVICE_UNAVAILABLE, "database", "the database did not answer; nothing was changed")
            }
            Self::NotStored(message) => refuse(StatusCode::SERVICE_UNAVAILABLE, "not_stored", message),
        }
        .into_response()
    }
}

fn answer<T: Serialize>(result: StResult<T>) -> Response {
    result.map_or_else(IntoResponse::into_response, |v| Json(v).into_response())
}

fn timeout() -> Refusal {
    refuse(StatusCode::GATEWAY_TIMEOUT, "timeout", "the host did not answer in time")
}

async fn in_time<T: Serialize>(call: impl std::future::Future<Output = StResult<T>>) -> Response {
    tokio::time::timeout(REPLY_TIMEOUT, call).await.map_or_else(|_| timeout().into_response(), answer)
}

// ---------------------------------------------------------------- guards

async fn guard(State(deps): State<Arc<StApiDeps>>, req: Request, next: Next) -> Response {
    if let Err(status) = check_host_origin(&deps.cfg, &req) {
        return status.into_response();
    }
    next.run(req).await
}

/// `Err` is the answer to send. [`auth::validate_token`] refuses trade tokens.
fn require_jwt(deps: &StApiDeps, headers: &HeaderMap) -> Result<(), Refusal> {
    let valid = rest_handlers::bearer_token(headers).is_some_and(|t| auth::validate_token(t, &deps.cfg.jwt_secret).is_ok());
    if valid {
        Ok(())
    } else {
        Err(refuse(StatusCode::UNAUTHORIZED, "unauthorized", "log in first"))
    }
}

fn require_pin(deps: &StApiDeps, pin: Option<&str>, action: &str) -> Result<(), Refusal> {
    let Some(pin) = pin else { return Err(bad_request("this needs the PIN")) };
    match auth::check_pin_throttled(pin, &deps.cfg.control_pin) {
        PinCheck::Ok => Ok(()),
        PinCheck::Wrong => {
            warn!(action, "strategy api: wrong PIN");
            Err(refuse(StatusCode::FORBIDDEN, "wrong_pin", "Incorrect PIN"))
        }
        PinCheck::Throttled => Err(refuse(StatusCode::TOO_MANY_REQUESTS, "pin_throttled", "too many wrong PINs, wait a minute")),
    }
}

// ---------------------------------------------------------------- reads

async fn health(State(deps): State<Arc<StApiDeps>>) -> (StatusCode, Json<serde_json::Value>) {
    let all = deps.host.state().instances;
    let now = Utc::now();
    let in_state = |state: &str| all.iter().filter(|i| i.state == state).count();
    // Without a task nothing reports any more: blocked, or stopped by the owner.
    let age_s = all.iter().filter(|i| i.alive).map(|i| (now - i.updated_at).num_seconds()).max();
    let stuck = age_s.is_some_and(|a| a > MAX_REPORT_AGE_S);
    let stores = deps.host.stores();
    let code = if stuck || !stores { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::OK };
    let status = if stuck { "stuck" } else if stores { "ok" } else { "unhealthy" };
    let body = serde_json::json!({
        "status": status, "storage": if stores { "ok" } else { "missing" }, "service": "strategy_host", "paper_only": true,
        "instances": all.len(), "running": in_state("running"), "blocked": in_state("blocked"), "oldest_report_s": age_s,
    });
    (code, Json(body))
}

async fn strategies(State(deps): State<Arc<StApiDeps>>, headers: HeaderMap) -> Response {
    require_jwt(&deps, &headers).map_or_else(IntoResponse::into_response, |()| Json(deps.host.strategies()).into_response())
}

async fn instances(State(deps): State<Arc<StApiDeps>>, headers: HeaderMap) -> Response {
    require_jwt(&deps, &headers).map_or_else(IntoResponse::into_response, |()| Json(deps.host.state().instances).into_response())
}

async fn state(State(deps): State<Arc<StApiDeps>>, headers: HeaderMap) -> Response {
    require_jwt(&deps, &headers).map_or_else(IntoResponse::into_response, |()| Json(deps.host.state()).into_response())
}

async fn detail(State(deps): State<Arc<StApiDeps>>, headers: HeaderMap, Path(id): Path<String>) -> Response {
    if let Err(refusal) = require_jwt(&deps, &headers) {
        return refusal.into_response();
    }
    if !deps.knows(&id) {
        return unknown_instance().into_response();
    }
    in_time(deps.host.detail(&id)).await
}

#[derive(Debug, Deserialize)]
struct PageQuery {
    limit: Option<i64>,
    cursor: Option<String>,
}

async fn history(
    State(deps): State<Arc<StApiDeps>>,
    headers: HeaderMap,
    Path((id, what)): Path<(String, String)>,
    query: Result<Query<PageQuery>, QueryRejection>,
) -> Response {
    if let Err(refusal) = require_jwt(&deps, &headers) {
        return refusal.into_response();
    }
    let (default, max) = match what.as_str() {
        "equity" => (EQUITY_LIMIT, EQUITY_LIMIT),
        "fills" | "orders" | "events" => (DEFAULT_LIMIT, MAX_LIMIT),
        _ => return unknown_route().into_response(),
    };
    if !deps.knows(&id) {
        return unknown_instance().into_response();
    }
    let Ok(Query(q)) = query else { return bad_request("limit must be a number").into_response() };
    let page = StPage { limit: q.limit.unwrap_or(default).clamp(1, max), cursor: q.cursor.filter(|c| !c.is_empty()) };
    match what.as_str() {
        "equity" => in_time(deps.host.equity(&id, page)).await,
        "fills" => in_time(deps.host.fills(&id, page)).await,
        "orders" => in_time(deps.host.orders(&id, page)).await,
        _ => in_time(deps.host.events(&id, page)).await,
    }
}

// ---------------------------------------------------------------- commands

/// Body of every command. An unknown field is an error, not ignored: nobody may
/// believe that parameters were changed here.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct CommandBody {
    pin: Option<String>,
    reason: Option<String>,
    lifecycle: Option<String>,
}

fn parse_body(body: &Bytes) -> Result<CommandBody, Refusal> {
    if body.is_empty() {
        return Ok(CommandBody::default());
    }
    // The parser's message could quote the PIN.
    serde_json::from_slice(body).map_err(|_| bad_request("want a JSON object with nothing but pin, reason and lifecycle"))
}

/// Reason of a kill, told apart from the automatic ones.
fn why(body: &CommandBody) -> String {
    let given = body.reason.as_deref().map(str::trim).filter(|r| !r.is_empty());
    given.map_or_else(|| "by the owner".to_owned(), |r| format!("by the owner: {r}"))
}

/// In its own task: a caller who hangs up must not leave a command half done.
async fn carry_out(deps: &StApiDeps, command: StCommand) -> Response {
    info!(action = command.action(), instance = command.instance(), "strategy api: command");
    let host = Arc::clone(&deps.host);
    let task = tokio::spawn(async move { host.command(command).await });
    match tokio::time::timeout(REPLY_TIMEOUT, task).await {
        Ok(Ok(result)) => answer(result),
        Ok(Err(e)) => {
            warn!(error = %e, "strategy api: command task failed");
            refuse(StatusCode::INTERNAL_SERVER_ERROR, "internal", "the command failed, look at the state").into_response()
        }
        Err(_) => timeout().into_response(),
    }
}

async fn instance_command(
    State(deps): State<Arc<StApiDeps>>,
    headers: HeaderMap,
    Path((id, action)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    match instance_order(&deps, &headers, id, &action, &body) {
        Ok(command) => carry_out(&deps, command).await,
        Err(refusal) => refusal.into_response(),
    }
}

/// Checks everything the API can check, the token first and the PIN before
/// anything that depends on the instance.
fn instance_order(deps: &StApiDeps, headers: &HeaderMap, id: String, action: &str, body: &Bytes) -> Result<StCommand, Refusal> {
    require_jwt(deps, headers)?;
    let needs_pin = match action {
        "stop" | "kill" => false,
        "start" | "clear_kill" | "lifecycle" => true,
        _ => return Err(unknown_route()),
    };
    let body = parse_body(body)?;
    if needs_pin {
        require_pin(deps, body.pin.as_deref(), action)?;
    }
    if !deps.knows(&id) {
        return Err(unknown_instance());
    }
    Ok(match action {
        "stop" => StCommand::Stop { id },
        "kill" => StCommand::Kill { id, reason: why(&body) },
        "start" => StCommand::Start { id },
        "clear_kill" => StCommand::ClearKill { id },
        _ => {
            let lifecycle = match body.lifecycle.as_deref() {
                Some("candidate") => StLifecycle::Candidate,
                Some("paper") => StLifecycle::Paper,
                Some("retired") => StLifecycle::Retired,
                _ => return Err(refuse(StatusCode::BAD_REQUEST, "bad_lifecycle", "lifecycle must be candidate, paper or retired")),
            };
            StCommand::Lifecycle { id, lifecycle }
        }
    })
}

async fn kill_all(State(deps): State<Arc<StApiDeps>>, headers: HeaderMap, body: Bytes) -> Response {
    match require_jwt(&deps, &headers).and_then(|()| parse_body(&body)) {
        Ok(body) => carry_out(&deps, StCommand::KillAll { reason: why(&body) }).await,
        Err(refusal) => refusal.into_response(),
    }
}

async fn clear_kill_all(State(deps): State<Arc<StApiDeps>>, headers: HeaderMap, body: Bytes) -> Response {
    let allowed = require_jwt(&deps, &headers)
        .and_then(|()| parse_body(&body))
        .and_then(|body| require_pin(&deps, body.pin.as_deref(), "clear_kill_all"));
    match allowed {
        Ok(()) => carry_out(&deps, StCommand::ClearKillAll).await,
        Err(refusal) => refusal.into_response(),
    }
}

// ---------------------------------------------------------------- ws

#[derive(Debug, Deserialize)]
struct WsQuery {
    token: Option<String>,
}

fn frame(host: &dyn StHost) -> Option<Arc<Vec<u8>>> {
    rmp_serde::to_vec_named(&StWsOut::StState(host.state())).ok().map(Arc::new)
}

async fn ws(State(deps): State<Arc<StApiDeps>>, Query(q): Query<WsQuery>, upgrade: WebSocketUpgrade) -> Response {
    if q.token.is_none_or(|t| auth::validate_token(&t, &deps.cfg.jwt_secret).is_err()) {
        return refuse(StatusCode::UNAUTHORIZED, "unauthorized", "log in first").into_response();
    }
    let rx = deps.out_tx.subscribe();
    let first = frame(deps.host.as_ref());
    upgrade.on_upgrade(move |mut socket| async move {
        if let Some(bytes) = first {
            if socket.send(Message::Binary(bytes.as_ref().clone().into())).await.is_err() {
                return;
            }
        }
        ws_handler::client_task(socket, rx).await;
    })
}

/// Sends the state to every WS client once a second; never returns.
async fn run_ws(deps: Arc<StApiDeps>) {
    let mut tick = tokio::time::interval(WS_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if deps.out_tx.receiver_count() > 0 {
            if let Some(bytes) = frame(deps.host.as_ref()) {
                // Everybody left meanwhile.
                let _ = deps.out_tx.send(bytes);
            }
        }
    }
}

// ---------------------------------------------------------------- server

pub fn router(deps: Arc<StApiDeps>) -> Router {
    let cors = cors_layer(&deps.cfg);
    Router::new()
        .route("/api/health", get(health))
        .route("/api/st/strategies", get(strategies))
        .route("/api/st/instances", get(instances))
        .route("/api/st/state", get(state))
        .route("/api/st/instances/{id}", get(detail))
        .route("/api/st/instances/{id}/{action}", get(history).post(instance_command))
        .route("/api/st/kill_all", post(kill_all))
        .route("/api/st/clear_kill_all", post(clear_kill_all))
        .route("/ws", get(ws))
        .layer(cors)
        .layer(middleware::from_fn_with_state(Arc::clone(&deps), guard))
        .with_state(deps)
}

/// Runs the API until the process exits.
///
/// # Errors
/// If the listen address is invalid or cannot be bound.
pub async fn serve(deps: Arc<StApiDeps>) -> std::io::Result<()> {
    let addr: SocketAddr = format!("{}:{}", deps.cfg.host, deps.cfg.port)
        .parse()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    info!(%addr, "strategy host api listening (paper only)");
    serve_on(listener, deps).await
}

/// [`serve`] on a listener that is already bound.
///
/// # Errors
/// If the server fails.
pub async fn serve_on(listener: tokio::net::TcpListener, deps: Arc<StApiDeps>) -> std::io::Result<()> {
    tokio::select! {
        r = axum::serve(listener, router(Arc::clone(&deps))) => r,
        () = run_ws(deps) => Ok(()),
    }
}

#[cfg(test)]
mod tests;
