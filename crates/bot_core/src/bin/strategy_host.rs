//! `strategy_host`: runs the configured strategy instances on live public
//! market data with PAPER execution (docs/plan.md F3-06, BLUEPRINT ADR-P2).
//! There is no key, no account login and no venue order call in this process,
//! and it refuses to start in any execution mode other than paper.
//!
//! Config: `$ST_CONFIG_PATH` (default `config/strategies.yaml`) plus one file
//! per instance. Environment: `DATABASE_URL` (required: orders are stored
//! before they execute), `JWT_SECRET`, `CONTROL_PIN`, optional `GIT_SHA` and
//! `ST_NOTIFY_CMD` (run as `<cmd> <SEVERITY> <name> <message>` on every kill,
//! lock and panic; default off).
//!
//! Anything wrong with the host as a whole ends the process before a
//! generation is used up. Trouble with one instance only blocks that one; the
//! API says why. A venue that does not answer blocks its own instances until it
//! does: they are tried again every [`LATE_EVERY`], the others run meanwhile.
//!
//! A killed instance that still holds a position starts as well, but only to
//! close it. What an instance without a task left open is shown, counts in the
//! limit of the host and is told once per start.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bot_core::config::{check_secrets, ExecutionMode};
use bot_core::persistence::connect;
use bot_core::platform::connectors::{self, ConnectorConfig, SpotMdFormat};
use bot_core::platform::fees;
use bot_core::platform::runtime::capture::{Caps, Capture, Header};
use bot_core::platform::runtime::control::{run_facts, Control, Part};
use bot_core::platform::runtime::core::{build_account, InputKind};
use bot_core::platform::runtime::health::{missing_history, recorded, run_health, Health};
use bot_core::platform::runtime::host::{
    blocked, blocked_holding, launch, load_instances, run_feed, subscriptions, tick_at, CaptureSection, Handle, HostCfg, HostClock,
    Planned, Route, Runner, Spec, VenueFeed, Wants,
};
use bot_core::platform::runtime::journal;
use bot_core::platform::runtime::kill::{run_ledger, run_switch, Desk, Halts, Notifier, PgLedger};
use bot_core::platform::runtime::portfolio::Portfolio;
use bot_core::platform::runtime::records::PgRecords;
use bot_core::platform::runtime::restore::{self, Start, Warmup, Way};
use bot_core::platform::runtime::source_pf::{connect_read_only, PfSource};
use bot_core::platform::runtime::store;
use bot_core::platform::strategies::registry;
use chrono::{DateTime, Utc};
use dashboard_api::strategies::{serve, StApiDeps, StInstanceDto};
use futures_util::future::join_all;
use rust_decimal::Decimal;
use shared_core::fees::FeeSchedule;
use shared_core::market::{Instrument, InstrumentId, InstrumentStatus, MarketData, MdEvent, Stream, Subscription, VenueId};
use sqlx::{Connection, PgConnection, PgPool};
use tokio::sync::{mpsc, watch};
use tokio::task::{self, JoinError, JoinSet};
use tracing::{error, info, warn};

/// Postgres advisory lock of the one running host ("mm-strat" in ASCII).
const HOST_LOCK: i64 = 0x6d6d_2d73_7472_6174;
const ATTEMPTS: u32 = 5;
/// The instances of the other venues wait for these.
const VENUE_ATTEMPTS: u32 = 2;
/// Subscriptions until the clock of a venue could be measured.
const CLOCK_ATTEMPTS: u32 = 3;
/// Pause before the instances of a venue that did not answer are tried again.
const LATE_EVERY: Duration = Duration::from_secs(30);
/// The recorder writes with a delay: the last minute of history is loaded right
/// before the start, when the subscriptions are open.
const WARMUP_TAIL: chrono::Duration = chrono::Duration::minutes(1);
const WARMUP_CHUNK: chrono::Duration = chrono::Duration::minutes(10);
/// Docker kills the container 10 s after SIGTERM.
const STOP_TIMEOUT: Duration = Duration::from_secs(8);
/// For the last kill states and alarms after that.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(1);
/// How often the connection that holds the host lock is checked.
const LOCK_EVERY: Duration = Duration::from_secs(10);

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    if let Err(e) = run().await {
        error!(error = %e, "strategy_host failed");
        std::process::exit(1);
    }
}

fn env(key: &str) -> Result<String, String> {
    std::env::var(key).map_err(|_| format!("{key} is required"))
}

fn db(e: &sqlx::Error) -> String {
    format!("database: {e}")
}

/// Runs `call` up to `attempts` times with growing pauses.
async fn retry<T, E, F>(what: &str, attempts: u32, call: impl Fn() -> F) -> Result<T, String>
where
    E: std::fmt::Display,
    F: std::future::Future<Output = Result<T, E>>,
{
    let mut attempt = 1;
    loop {
        match call().await {
            Ok(v) => return Ok(v),
            Err(e) if attempt >= attempts => return Err(format!("{what}: {e}")),
            Err(e) => warn!(what, attempt, error = %e, "failed, trying again"),
        }
        tokio::time::sleep(Duration::from_secs(2 * u64::from(attempt))).await;
        attempt += 1;
    }
}

/// Connects and takes the host lock: a second host would overwrite the
/// positions of the first. The lock lives as long as the returned connection
/// (a restart of the database releases it).
async fn open_db(url: &str) -> Result<(PgPool, PgConnection), String> {
    let pool = retry("database", ATTEMPTS, || connect(url)).await?;
    let mut lock = pool.acquire().await.map_err(|e| db(&e))?.detach();
    // The container we replace may still be closing.
    for _ in 0..10 {
        let free: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_lock($1)").bind(HOST_LOCK).fetch_one(&mut lock).await.map_err(|e| db(&e))?;
        if free {
            retry("schema", ATTEMPTS, || store::ensure_schema(&pool)).await?;
            return Ok((pool, lock));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    Err("another strategy_host is running on this database".into())
}

/// The connection that holds the host lock.
#[async_trait::async_trait]
trait Alive: Send {
    async fn alive(&mut self) -> Result<(), String>;
}

#[async_trait::async_trait]
impl Alive for PgConnection {
    async fn alive(&mut self) -> Result<(), String> {
        self.ping().await.map_err(|e| db(&e))
    }
}

/// Ends when the connection that holds the host lock is gone: the lock went
/// with it (a restart of the database), and a second host could take it now.
async fn hold_lock(mut lock: impl Alive, every: Duration) {
    loop {
        tokio::time::sleep(every).await;
        match tokio::time::timeout(every, lock.alive()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                error!(error = %e, "the host lock is lost");
                return;
            }
            Err(_) => {
                error!("the connection with the host lock does not answer");
                return;
            }
        }
    }
}

/// Connectors of the configured venues.
type Sources = BTreeMap<VenueId, Arc<dyn MarketData>>;

/// Connects to nothing yet. A venue whose touch some instance wants gets the
/// fast touch (F3-28, Binance `bookTicker`; F3-31); the others connect as before.
fn build_sources(planned: &[Planned], spot_md: SpotMdFormat) -> Result<Sources, String> {
    let ids: BTreeSet<&VenueId> = planned.iter().flat_map(|p| &p.cfg.instruments).map(|id| &id.venue).collect();
    let touch = |venue: &VenueId| planned.iter().flat_map(|p| &p.wants).any(|(id, streams)| id.venue == *venue && streams.contains(&Stream::Bbo));
    let build = |id: &VenueId| {
        let cfg = ConnectorConfig { fast_bbo: touch(id), spot_md, ..ConnectorConfig::default() };
        Ok((id.clone(), connectors::build(id, cfg).map_err(|e| e.to_string())?))
    };
    ids.into_iter().map(build).collect()
}

/// What the venues offer, as far as they have answered.
#[derive(Default)]
struct Venues {
    catalog: Vec<Instrument>,
    streams: BTreeMap<VenueId, Vec<Stream>>,
    /// Why there is nothing of the others.
    missing: BTreeMap<VenueId, String>,
}

impl Venues {
    /// Asks every venue that has not answered yet, all at once. `true`: there
    /// is something new.
    async fn load(&mut self, sources: &Sources) -> bool {
        let open = sources.iter().filter(|(id, _)| !self.streams.contains_key(id)).map(|(id, source)| async move {
            let what = format!("catalog of {id}");
            let list = retry(&what, VENUE_ATTEMPTS, || async {
                match source.instruments().await {
                    Ok(list) if list.is_empty() => Err("empty".to_owned()),
                    other => other.map_err(|e| e.to_string()),
                }
            });
            (id, source, list.await)
        });
        let answers = join_all(open).await;
        let mut new = false;
        for (id, source, list) in answers {
            match list {
                Ok(list) => {
                    info!(venue = %id, instruments = list.len(), "venue catalog loaded");
                    self.catalog.extend(list);
                    self.streams.insert(id.clone(), source.supported_streams().to_vec());
                    self.missing.remove(id);
                    new = true;
                }
                Err(e) => {
                    warn!(venue = %id, error = e, "venue not there, its instances wait");
                    self.missing.insert(id.clone(), e);
                }
            }
        }
        new
    }

    /// Why an instance has to wait for a venue, if so.
    fn missing(&self, p: &Planned) -> Option<String> {
        p.cfg.instruments.iter().find_map(|id| self.missing.get(&id.venue)).cloned()
    }
}

/// Subscribes, again if the clock of the venue could not be measured: without
/// it no instance would start there. After the last attempt that is what happens.
async fn subscribe(source: &Arc<dyn MarketData>, sub: &Subscription) -> Result<mpsc::Receiver<MdEvent>, String> {
    let venue = source.venue();
    let mut attempt = 1;
    loop {
        let rx = retry(&format!("subscription of {venue}"), VENUE_ATTEMPTS, || source.subscribe(sub.clone())).await?;
        if source.clock_offset_ms().is_some() || attempt == CLOCK_ATTEMPTS {
            return Ok(rx);
        }
        warn!(%venue, attempt, "clock offset unknown, subscribing again");
        drop(rx);
        tokio::time::sleep(Duration::from_secs(2 * u64::from(attempt))).await;
        attempt += 1;
    }
}

/// Capture file of one start; trading never depends on it.
fn open_capture(section: Option<&CaptureSection>, header: &Header) -> Option<Capture> {
    let section = section.filter(|s| s.instances.contains(&header.instance.id))?;
    let path = Path::new(&section.dir).join(format!("{}-g{}.mmcap", header.instance.id, header.generation));
    let caps = Caps { max_bytes: section.max_mb * 1024 * 1024, max_time: chrono::Duration::minutes(section.max_mins.into()) };
    match Capture::create(&path, header, caps) {
        Ok(capture) => {
            info!(path = %path.display(), "capture started");
            Some(capture)
        }
        Err(e) => {
            error!(path = %path.display(), error = %format!("{e:#}"), "no capture");
            None
        }
    }
}

/// What became of one instance.
enum Outcome {
    Running(watch::Receiver<Arc<StInstanceDto>>, mpsc::Sender<InputKind>),
    /// Until somebody does something about it and restarts the host.
    Blocked(String),
    /// Blocked by the kill this start gave it, which is told already.
    Killed(String),
    /// Until its venue is there.
    Waiting(String),
}

/// What a start may do, decided before anything is subscribed.
enum Plan {
    Trade,
    /// Only deal with the positions of a killed instance, on this market data.
    Close(Wants),
    Not(Outcome),
}

impl Plan {
    /// Market data of the instance, if it starts.
    fn wants<'a>(&'a self, p: &'a Planned) -> Option<&'a Wants> {
        match self {
            Self::Trade => Some(&p.wants),
            Self::Close(wants) => Some(wants),
            Self::Not(_) => None,
        }
    }
}

/// Of `wants` only what closing `held` needs. A venue may refuse the whole
/// subscription because of an instrument it does not have any more, and the other
/// instances share it.
fn closing_wants(wants: &Wants, held: &BTreeSet<InstrumentId>, catalog: &[Instrument]) -> Wants {
    let there = |id: &InstrumentId| {
        let status = catalog.iter().find(|i| i.id == *id).map(|i| i.status);
        matches!(status, Some(InstrumentStatus::Trading | InstrumentStatus::Halted))
    };
    wants.iter().filter(|(id, _)| held.contains(id) && there(id)).map(|(id, s)| (id.clone(), s.clone())).collect()
}

/// Instances that start together and the market data they share.
#[derive(Default)]
struct Batch {
    /// With the instance id.
    runners: Vec<(String, Runner)>,
    controls: Vec<mpsc::Sender<InputKind>>,
    routes: Vec<Route>,
    feeds: Vec<VenueFeed>,
}

struct Host {
    cfg: HostCfg,
    fees: BTreeMap<String, FeeSchedule>,
    sources: Sources,
    pool: PgPool,
    clock: HostClock,
    portfolio: Portfolio,
    desk: Desk,
    health: Health,
    db_url: String,
}

impl Host {
    /// Feeds the recorded `[from, to)` to the strategy that warms up.
    async fn warm(&self, p: &Planned, warmup: &mut Warmup, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<(), String> {
        let subs: Vec<Subscription> = subscriptions([&p.wants]).into_values().collect();
        let conn = connect_read_only(&self.db_url).await.map_err(|e| format!("{e:#}"))?;
        warmup.run(PfSource::new(conn, &subs, (from, to), WARMUP_CHUNK).await.map_err(|e| format!("{e:#}"))?).await
    }

    /// All but the last minute of the warmup; `None` if the instance wants none.
    async fn warmup(&self, venues: &Venues, p: &Planned) -> Result<Option<(Warmup, DateTime<Utc>)>, String> {
        if p.cfg.warmup_mins == 0 {
            return Ok(None);
        }
        let now = self.clock.wall();
        let (from, until) = (now - chrono::Duration::minutes(p.cfg.warmup_mins.into()), now - WARMUP_TAIL);
        info!(instance = %p.cfg.id, minutes = p.cfg.warmup_mins, "warming up from history");
        let account = build_account(&p.cfg, &venues.catalog, self.fees.clone(), from).map_err(|e| e.to_string())?;
        let strategy = registry::build(&p.cfg).map_err(|e| e.to_string())?;
        let mut warmup = Warmup::new(&p.cfg, account, strategy, from)?;
        self.warm(p, &mut warmup, from, until.max(from)).await?;
        Ok(Some((warmup, until.max(from))))
    }

    /// How this instance may start, or why not. Registers it in any case.
    async fn plan(&self, venues: &Venues, p: &Planned) -> Result<Plan, String> {
        let now = self.clock.wall();
        let close = match restore::way(&self.pool, &p.cfg, &self.desk, now).await.map_err(|e| db(&e))? {
            Way::Trade => None,
            Way::Close { reason, held } => Some((reason, held)),
            Way::Blocked(reason) => return Ok(Plan::Not(Outcome::Blocked(reason))),
        };
        if let Some(reason) = venues.missing(p) {
            return Ok(Plan::Not(Outcome::Waiting(reason)));
        }
        let account = || build_account(&p.cfg, &venues.catalog, self.fees.clone(), now).err().map(|e| e.to_string());
        if let Some((reason, held)) = close {
            return Ok(match account() {
                Some(e) => Plan::Not(Outcome::Blocked(format!("{reason}; its position cannot be closed: {e}"))),
                None => Plan::Close(closing_wants(&p.wants, &held, &venues.catalog)),
            });
        }
        if p.cfg.warmup_mins > 0 {
            let from = now - chrono::Duration::minutes(p.cfg.warmup_mins.into());
            let rows = recorded(&self.pool, &p.wants, from, now).await.map_err(|e| db(&e))?;
            if let Some(reason) = missing_history(&p.wants, &rows) {
                return Ok(Plan::Not(Outcome::Blocked(reason)));
            }
        }
        let reason = p.refusal(&venues.catalog, &venues.streams).or_else(account);
        Ok(reason.map_or(Plan::Trade, |reason| Plan::Not(Outcome::Blocked(reason))))
    }

    /// `Ok(Err(reason))`: this instance stays stopped, the others do not care.
    async fn start(
        &self,
        venues: &Venues,
        planned: Planned,
        warmup: Option<(Warmup, DateTime<Utc>)>,
        now: DateTime<Utc>,
        only_close: bool,
    ) -> Result<Result<(Runner, Handle), String>, String> {
        let cfg = &planned.cfg;
        let warmed_up = warmup.is_some();
        let strategy = if let Some((mut warmup, from)) = warmup {
            if let Err(e) = self.warm(&planned, &mut warmup, from, now).await {
                return Ok(Err(e));
            }
            match warmup.finish(now) {
                Ok(strategy) => strategy,
                Err(e) => return Ok(Err(e)),
            }
        } else {
            registry::build(cfg).map_err(|e| e.to_string())?
        };
        let account = build_account(cfg, &venues.catalog, self.fees.clone(), now).map_err(|e| e.to_string())?;
        let journal_path = self.cfg.journal.as_ref().map(|j| j.path(&cfg.id));
        let begun = restore::begin_journaled(&self.pool, cfg, account, strategy, &self.desk, now, only_close, journal_path.as_deref())
            .await
            .map_err(|e| db(&e))?;
        let Start { core, generation, state, closing } = match begun {
            Ok(start) => start,
            Err(reason) => return Ok(Err(reason)),
        };
        let git_sha = std::env::var("GIT_SHA").unwrap_or_else(|_| "unknown".into());
        let header = Header {
            start: Some(state.clone()),
            warmed_up,
            ..Header::new(cfg, generation, now, venues.catalog.clone(), self.fees.clone(), &git_sha)
        };
        info!(instance = %cfg.id, strategy = %cfg.strategy, generation, only_close, "instance starting (PAPER ONLY)");
        Ok(Ok(launch(Spec {
            core,
            generation,
            stats: state.stats,
            closing,
            storage: journal::storage(&self.pool, self.cfg.journal.as_ref(), &cfg.id, generation),
            capture: open_capture(self.cfg.capture.as_ref(), &header),
            planned,
            clock: self.clock,
            queue: self.cfg.queue,
            portfolio: self.portfolio.clone(),
            desk: self.desk.clone(),
            health: self.health.clone(),
        })))
    }

    /// Starts what of `planned` can start now; one outcome for each.
    async fn open(&self, venues: &Venues, planned: &[&Planned]) -> Result<(Batch, Vec<Outcome>), String> {
        let mut plans = Vec::new();
        for p in planned {
            plans.push(self.plan(venues, p).await?);
        }
        // It can take minutes: before the subscriptions, whose queues would overflow.
        let mut warmups = Vec::new();
        for (p, plan) in planned.iter().zip(&mut plans) {
            let warmed = if matches!(plan, Plan::Trade) { self.warmup(venues, p).await } else { Ok(None) };
            warmups.push(warmed.unwrap_or_else(|e| {
                *plan = Plan::Not(Outcome::Blocked(e));
                None
            }));
        }
        // Market data first: a venue that is down must not use up generations.
        let mut batch = Batch::default();
        let wants = planned.iter().zip(&plans).filter_map(|(p, plan)| plan.wants(p));
        let subscribed = subscriptions(wants).into_iter().map(|(venue, sub)| async move {
            let source = self.sources.get(&venue).ok_or_else(|| format!("no connector for {venue}"));
            let feed = match source {
                Ok(source) => subscribe(source, &sub).await.map(|rx| VenueFeed { source: Arc::clone(source), rx }),
                Err(e) => Err(e),
            };
            (venue, feed)
        });
        for (venue, feed) in join_all(subscribed).await {
            match feed {
                Ok(feed) => batch.feeds.push(feed),
                Err(e) => {
                    for (p, plan) in planned.iter().zip(&mut plans) {
                        if plan.wants(p).is_some_and(|wants| wants.keys().any(|id| id.venue == venue)) {
                            *plan = Plan::Not(Outcome::Waiting(e.clone()));
                        }
                    }
                }
            }
        }
        let mut outcomes = Vec::new();
        for ((p, plan), warmup) in planned.iter().zip(plans).zip(warmups) {
            // The clocks were measured by the subscriptions just now.
            let refusal = match &plan {
                Plan::Trade => self.health.refusal(&p.cfg),
                Plan::Close(wants) => self.health.clock_refusal(wants.keys()),
                Plan::Not(_) => None,
            };
            let plan = refusal.map_or(plan, |reason| Plan::Not(Outcome::Waiting(reason)));
            let (wants, only_close) = match plan {
                Plan::Trade => (Some(p.wants.clone()), false),
                Plan::Close(wants) => (Some(wants), true),
                Plan::Not(outcome) => {
                    outcomes.push(outcome);
                    (None, false)
                }
            };
            if let Some(wants) = wants {
                let now = tick_at(&self.clock, batch.feeds.iter().map(|f| f.source.venue()), &self.health);
                let killed = self.desk.is_killed(&p.cfg.id);
                let part = Planned { cfg: p.cfg.clone(), wants };
                outcomes.push(match self.start(venues, part, warmup, now, only_close).await? {
                    Ok((runner, Handle { route, control, status })) => {
                        batch.runners.push((p.cfg.id.clone(), runner));
                        batch.routes.push(route);
                        batch.controls.push(control.clone());
                        Outcome::Running(status, control)
                    }
                    Err(reason) if !killed && self.desk.is_killed(&p.cfg.id) => Outcome::Killed(reason),
                    Err(reason) => Outcome::Blocked(reason),
                });
            }
            if let Some(Outcome::Blocked(reason) | Outcome::Killed(reason) | Outcome::Waiting(reason)) = outcomes.last() {
                warn!(instance = %p.cfg.id, reason, "instance not started");
            }
        }
        Ok((batch, outcomes))
    }

    /// What the API shows of an instance without a task. What it left open takes
    /// its room in the limit of the host; with `alarm` somebody is told.
    async fn idle(&self, p: &Planned, reason: String, alarm: bool) -> Arc<StInstanceDto> {
        let (id, now) = (&p.cfg.id, self.clock.wall());
        let held = restore::held(&self.pool, &p.cfg, now).await.unwrap_or_else(|e| {
            error!(instance = %id, error = %e, "what it holds is not known and not counted");
            None
        });
        let Some(held) = held else { return Arc::new(blocked(&p.cfg, reason, now)) };
        self.portfolio.idle(id, held.gross);
        if alarm {
            self.desk.left(id, None, &format!("not started, its position stays open: {reason}"));
        }
        Arc::new(blocked_holding(&p.cfg, reason, &held, now))
    }

    fn api(&self, jwt_secret: String, control_pin: String, control: Arc<Control>) -> Arc<StApiDeps> {
        let api = &self.cfg.api;
        let cfg = dashboard_api::ApiConfig {
            host: api.host.clone(),
            port: api.port,
            jwt_secret,
            auth_password_hash: String::new(),
            control_pin,
            jwt_expiry_secs: 3600,
            quote_interval_ms: 1000,
            stale_threshold_ms: 0,
            symbol: "STRATEGIES".to_string(),
            limits: dashboard_api::LimitsInfo::default(),
            allowed_origins: api.allowed_origins.clone(),
            allowed_hosts: api.allowed_hosts.clone(),
        };
        StApiDeps::new(cfg, control)
    }
}

fn load_config() -> Result<(HostCfg, Vec<Planned>), String> {
    let path = std::env::var("ST_CONFIG_PATH").unwrap_or_else(|_| "config/strategies.yaml".to_string());
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
    let cfg = HostCfg::from_yaml(&text).map_err(|e| format!("{path}: {e}"))?;
    let planned = load_instances(Path::new(&cfg.instances_dir))?;
    for id in cfg.capture.iter().flat_map(|c| &c.instances) {
        if !planned.iter().any(|p| p.cfg.id == *id) {
            return Err(format!("{path}: capture of unknown instance {id:?}"));
        }
    }
    Ok((cfg, planned))
}

/// The kill switch as stored, with the kill file already looked at.
async fn open_desk(cfg: &HostCfg, planned: &[Planned], pool: &PgPool) -> Result<Desk, String> {
    let halts = Halts::load(pool, Utc::now()).await.map_err(|e| db(&e))?;
    let notifier = Notifier::new(&std::env::var("ST_NOTIFY_CMD").unwrap_or_default());
    let desk = Desk::new(planned.iter().map(|p| p.cfg.id.clone()).collect(), halts, notifier, Utc::now);
    desk.check_file(&cfg.risk.kill_file).await;
    let caps: Decimal = planned.iter().map(|p| p.cfg.limits.max_position_usd * Decimal::from(p.cfg.instruments.len())).sum();
    if caps > cfg.risk.max_gross_usd {
        warn!(%caps, max_gross_usd = %cfg.risk.max_gross_usd, "the position caps of the instances add up to more than the host allows");
    }
    Ok(desk)
}

async fn run() -> Result<(), String> {
    let (cfg, planned) = load_config()?;
    let jwt_secret = env("JWT_SECRET")?;
    let control_pin = env("CONTROL_PIN")?;
    let dev_insecure = std::env::var("MM_DEV_INSECURE").is_ok_and(|v| v == "1");
    for w in check_secrets(&jwt_secret, &control_pin, ExecutionMode::Paper, dev_insecure).map_err(|e| e.to_string())? {
        warn!("MM_DEV_INSECURE=1: {w}. NEVER use this outside local paper development");
    }
    info!(instances = planned.len(), "strategy_host starting (PAPER ONLY)");

    let fees = fees::load_dir(Path::new(&cfg.fees_dir)).map_err(|e| e.to_string())?;
    let db_url = env("DATABASE_URL")?;
    let (pool, lock) = open_db(&db_url).await?;
    let sources = build_sources(&planned, cfg.binance_spot_md)?;
    let mut venues = Venues::default();
    venues.load(&sources).await;
    let desk = open_desk(&cfg, &planned, &pool).await?;
    let portfolio = Portfolio::new(cfg.risk.limits());
    let health = Health::new(sources.clone(), &venues.catalog, cfg.health.max_clock_offset_ms);
    let host = Arc::new(Host { cfg, fees, sources, pool, clock: HostClock::new(Utc::now), portfolio, desk, health, db_url });

    let (batch, outcomes) = host.open(&venues, &planned.iter().collect::<Vec<_>>()).await?;
    let (mut parts, mut waiting) = (Vec::new(), Vec::new());
    for (p, outcome) in planned.into_iter().zip(outcomes) {
        let cfg = p.cfg.clone();
        let (status, control) = match outcome {
            Outcome::Running(status, control) => (status, Some(control)),
            Outcome::Blocked(reason) => (watch::channel(host.idle(&p, reason, true).await).1, None),
            Outcome::Killed(reason) => (watch::channel(host.idle(&p, reason, false).await).1, None),
            Outcome::Waiting(reason) => {
                let (tx, rx) = watch::channel(host.idle(&p, reason, false).await);
                waiting.push(Waiting { planned: p, status: tx });
                (rx, None)
            }
        };
        parts.push(Part { cfg, status, control });
    }
    let records = Arc::new(PgRecords::new(host.pool.clone()));
    let control = Control::new(parts, host.desk.clone(), host.portfolio.clone(), records, Utc::now);
    let api = tokio::spawn(serve(host.api(jwt_secret, control_pin, Arc::clone(&control) as _)));
    let mut fleet = Fleet::default();
    fleet.add(batch, &host);
    let (batches, more) = mpsc::channel(1);
    let mut guards = JoinSet::new();
    guards.spawn(hold_lock(lock, LOCK_EVERY));
    guards.spawn(run_switch(host.desk.clone(), host.cfg.risk.kill_file.clone()));
    guards.spawn(run_health(host.health.clone()));
    guards.spawn(run_ledger(host.desk.clone(), Box::new(PgLedger(host.pool.clone()))));
    guards.spawn(run_facts(Arc::clone(&control)));
    guards.spawn(run_late(Arc::clone(&host), Arc::clone(&control), venues, waiting, batches, LATE_EVERY));
    let result = supervise(&host, &control, fleet, more, api, &mut guards).await;
    guards.shutdown().await;
    if !tokio::time::timeout(FLUSH_TIMEOUT, host.desk.flush(&mut PgLedger(host.pool.clone()))).await.unwrap_or(false) {
        error!("the last kill states or alarms are not stored");
    }
    result
}

/// An instance whose venue is not there yet.
struct Waiting {
    planned: Planned,
    /// What the API shows of it.
    status: watch::Sender<Arc<StInstanceDto>>,
}

/// Tries the waiting instances again until each is started or blocked for
/// another reason; never returns.
async fn run_late(
    host: Arc<Host>,
    control: Arc<Control>,
    mut venues: Venues,
    mut waiting: Vec<Waiting>,
    batches: mpsc::Sender<Batch>,
    every: Duration,
) {
    while !waiting.is_empty() {
        tokio::time::sleep(every).await;
        if venues.load(&host.sources).await {
            // It knows nothing of this venue yet, and would call it delisted.
            host.health.refresh().await;
        }
        let planned: Vec<&Planned> = waiting.iter().map(|w| &w.planned).collect();
        let (batch, outcomes) = match host.open(&venues, &planned).await {
            Ok(opened) => opened,
            Err(error) => {
                warn!(error, "the waiting instances could not be started");
                continue;
            }
        };
        let mut still = Vec::new();
        for (w, outcome) in waiting.into_iter().zip(outcomes) {
            match outcome {
                Outcome::Running(status, sender) => {
                    let since = status.borrow().updated_at;
                    control.started(&w.planned.cfg.id, sender, since);
                    tokio::spawn(forward(status, w.status));
                }
                Outcome::Blocked(reason) => {
                    w.status.send_replace(host.idle(&w.planned, reason, true).await);
                }
                Outcome::Killed(reason) => {
                    w.status.send_replace(host.idle(&w.planned, reason, false).await);
                }
                Outcome::Waiting(reason) => {
                    // What it holds has not changed.
                    w.status.send_modify(|s| *s = Arc::new(StInstanceDto { reason: Some(reason), updated_at: host.clock.wall(), ..(**s).clone() }));
                    still.push(w);
                }
            }
        }
        waiting = still;
        if !batch.runners.is_empty() && batches.send(batch).await.is_err() {
            break;
        }
    }
    std::future::pending::<()>().await;
}

/// Shows the status of an instance in the place the API knows.
async fn forward(mut from: watch::Receiver<Arc<StInstanceDto>>, to: watch::Sender<Arc<StInstanceDto>>) {
    loop {
        let status = Arc::clone(&from.borrow_and_update());
        to.send_replace(status);
        if from.changed().await.is_err() {
            return;
        }
    }
}

/// Everything that runs.
#[derive(Default)]
struct Fleet {
    /// One per instance, named in `names`.
    tasks: JoinSet<()>,
    /// Instance id of each task, also of one that panicked.
    names: HashMap<task::Id, String>,
    controls: Vec<mpsc::Sender<InputKind>>,
    feeds: JoinSet<VenueId>,
}

impl Fleet {
    fn add(&mut self, batch: Batch, host: &Host) {
        for (id, runner) in batch.runners {
            self.spawn(id, runner.run());
        }
        self.controls.extend(batch.controls);
        self.feeds.spawn(run_feed(batch.feeds, batch.routes, host.clock, host.health.clone()));
    }

    fn spawn(&mut self, id: String, task: impl std::future::Future<Output = ()> + Send + 'static) {
        let handle = self.tasks.spawn(task);
        self.names.insert(handle.id(), id);
    }

    /// The instance of a task that ended, and the failure if it panicked.
    fn ended(&mut self, ended: Result<(task::Id, ()), JoinError>) -> (String, Result<(), JoinError>) {
        let (task, ended) = match ended {
            Ok((task, ())) => (task, Ok(())),
            Err(e) => (e.id(), Err(e)),
        };
        (self.names.remove(&task).unwrap_or_default(), ended)
    }
}

/// Waits for a reason to end, then lets every instance stop cleanly.
async fn supervise(
    host: &Host,
    control: &Control,
    mut fleet: Fleet,
    mut more: mpsc::Receiver<Batch>,
    mut api: tokio::task::JoinHandle<std::io::Result<()>>,
    guards: &mut JoinSet<()>,
) -> Result<(), String> {
    let mut shutdown = std::pin::pin!(shutdown_signal());
    let result = loop {
        tokio::select! {
            () = &mut shutdown => {
                info!("stopping");
                break Ok(());
            }
            Some(venue) = fleet.feeds.join_next() => {
                break Err(venue.map_or_else(|e| format!("feed: {e}"), |v| format!("{v} closed its market data")));
            }
            r = &mut api => break Err(format!("api ended: {r:?}")),
            // No trading without a kill switch or a look at the venues.
            Some(r) = guards.join_next() => break Err(format!("a guard task ended: {r:?}")),
            Some(r) = fleet.tasks.join_next_with_id() => {
                let (id, ended) = fleet.ended(r);
                if let Some(e) = control.unexpected_end(&id, ended) {
                    break Err(e);
                }
            }
            Some(batch) = more.recv() => fleet.add(batch, host),
        }
    };
    for control in &fleet.controls {
        // Closed: that instance has ended already.
        let _ = control.send(InputKind::Stop).await;
    }
    if tokio::time::timeout(STOP_TIMEOUT, async { while fleet.tasks.join_next().await.is_some() {} }).await.is_err() {
        error!("some instances did not stop in time");
    }
    fleet.feeds.abort_all();
    result
}

/// SIGTERM (docker stop) or ctrl-c.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = term.recv() => {}
                _ = tokio::signal::ctrl_c() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    use async_trait::async_trait;
    use bot_core::platform::runtime::testkit;
    use dashboard_api::strategies::{StCommand, StHost};
    use shared_core::types::BotError;

    use super::*;

    /// A venue with one instrument that can be switched off.
    struct Fake {
        instrument: Instrument,
        catalog: AtomicBool,
        market_data: AtomicBool,
        /// Keeps the subscriptions open.
        open: Mutex<Vec<mpsc::Sender<MdEvent>>>,
    }

    impl Fake {
        fn new(id: &str, up: bool) -> Arc<Self> {
            let instrument = Instrument { id: id.parse().unwrap(), ..testkit::instrument() };
            Arc::new(Self { instrument, catalog: up.into(), market_data: up.into(), open: Mutex::default() })
        }
    }

    #[async_trait]
    impl MarketData for Fake {
        fn venue(&self) -> &VenueId {
            &self.instrument.id.venue
        }
        fn supported_streams(&self) -> &[Stream] {
            &Stream::ALL
        }
        async fn instruments(&self) -> Result<Vec<Instrument>, BotError> {
            if self.catalog.load(Ordering::SeqCst) { Ok(vec![self.instrument.clone()]) } else { Err(BotError::ConfigError("maintenance".into())) }
        }
        async fn server_time(&self) -> Result<DateTime<Utc>, BotError> {
            Ok(Utc::now())
        }
        fn clock_offset_ms(&self) -> Option<i64> {
            Some(0)
        }
        async fn subscribe(&self, _sub: Subscription) -> Result<mpsc::Receiver<MdEvent>, BotError> {
            if !self.market_data.load(Ordering::SeqCst) {
                return Err(BotError::ConfigError("no market data".into()));
            }
            let (tx, rx) = mpsc::channel(1);
            self.open.lock().unwrap().push(tx);
            Ok(rx)
        }
    }

    fn sources(fakes: &[&Arc<Fake>]) -> Sources {
        fakes.iter().map(|f| (f.venue().clone(), Arc::clone(f) as Arc<dyn MarketData>)).collect()
    }

    /// The probe on the instrument of `fake`.
    fn probe(id: &str, fake: &Fake) -> Planned {
        let mut cfg = testkit::cfg(0);
        cfg.id = id.into();
        cfg.instruments = vec![fake.instrument.id.clone()];
        cfg.fee_tier = [(fake.venue().clone(), "retail".to_owned())].into();
        cfg.latency = cfg.latency.into_values().map(|l| (fake.venue().clone(), l)).collect();
        Planned::new(cfg).unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn should_go_on_with_the_venues_that_answer_and_ask_the_others_again() {
        let (good, bad) = (Fake::new("binance_usdm:BTCUSDT:perp", true), Fake::new("bybit_linear:BTCUSDT:perp", false));
        let sources = sources(&[&good, &bad]);
        let (a, b) = (probe("a", &good), probe("b", &bad));
        let mut venues = Venues::default();

        assert!(venues.load(&sources).await);
        assert_eq!(venues.catalog, std::slice::from_ref(&good.instrument));
        assert_eq!(venues.missing(&a), None);
        let reason = venues.missing(&b).expect("waits");
        assert!(reason.contains("bybit_linear") && reason.contains("maintenance"), "{reason}");

        assert!(!venues.load(&sources).await, "nothing new");
        bad.catalog.store(true, Ordering::SeqCst);
        assert!(venues.load(&sources).await);
        assert_eq!(venues.catalog, [good.instrument.clone(), bad.instrument.clone()], "each once");
        assert_eq!(venues.missing(&b), None);
    }

    /// R-08 (F3-25): a task that panics outside its strategy is still known by
    /// its instance, so the host can kill that one before it ends.
    #[tokio::test]
    async fn should_name_the_instance_of_a_failed_task() {
        let mut fleet = Fleet::default();
        fleet.spawn("calm".into(), async {});
        fleet.spawn("broken".into(), async { panic!("order exists") });
        let mut ends = BTreeMap::new();
        while let Some(ended) = fleet.tasks.join_next_with_id().await {
            let (id, ended) = fleet.ended(ended);
            ends.insert(id, ended.map_err(|e| e.is_panic()));
        }
        assert_eq!(ends, BTreeMap::from([("broken".to_owned(), Err(true)), ("calm".to_owned(), Ok(()))]));
        assert!(fleet.names.is_empty());
    }

    /// A lock connection that answers `answers` times, then fails or hangs.
    struct Lock {
        answers: u32,
        hangs: bool,
    }

    #[async_trait]
    impl Alive for Lock {
        async fn alive(&mut self) -> Result<(), String> {
            if self.answers > 0 {
                self.answers -= 1;
                return Ok(());
            }
            if self.hangs {
                std::future::pending::<()>().await;
            }
            Err("connection closed".into())
        }
    }

    /// R-09 (F3-25): the host lock is watched; a lost or silent connection ends
    /// the guard and with it the host.
    #[tokio::test(start_paused = true)]
    async fn should_end_when_the_connection_with_the_host_lock_is_gone() {
        for hangs in [false, true] {
            let every = Duration::from_secs(10);
            let guard = tokio::spawn(hold_lock(Lock { answers: 3, hangs }, every));
            tokio::time::sleep(Duration::from_secs(35)).await;
            assert!(!guard.is_finished(), "kept while it answers (hangs: {hangs})");
            tokio::time::sleep(Duration::from_secs(20)).await;
            assert!(guard.is_finished(), "ended (hangs: {hangs})");
        }
    }

    /// Waits until the API would show `state`.
    async fn wait(status: &mut watch::Receiver<Arc<StInstanceDto>>, what: &str, ok: impl Fn(&StInstanceDto) -> bool) {
        let seen = tokio::time::timeout(Duration::from_secs(20), status.wait_for(|s| ok(s))).await.is_ok();
        assert!(seen, "{what}: {:?}", status.borrow());
    }

    /// The shipped config minus its `journal:` block (the directory is a compose volume that tests do not have).
    fn without_journal(yaml: &str) -> String {
        let mut skip = false;
        let mut out = Vec::new();
        for line in yaml.lines() {
            if line.starts_with("journal:") {
                skip = true;
            } else if skip && !(line.starts_with(' ') || line.starts_with('\t')) {
                skip = false;
            }
            if !skip {
                out.push(line);
            }
        }
        out.join("\n")
    }

    /// The shipped config journals to the `/journal` volume of the compose file, fsync off (paper, LAT-09b).
    #[test]
    fn should_ship_a_paper_journal_on_the_compose_volume() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let yaml = std::fs::read_to_string(root.join("config/strategies.yaml")).unwrap();
        let compose = std::fs::read_to_string(root.join("docker-compose.yml")).unwrap();
        assert!(compose.contains("strategy_journal:/journal"), "compose has no journal volume");
        assert!(yaml.contains("dir: /journal"));
        let with_dir = yaml.replace("dir: /journal", &format!("dir: {}", std::env::temp_dir().display()));
        let cfg = HostCfg::from_yaml(&with_dir.replace("config/KILL", "KILL")).unwrap();
        assert!(!cfg.journal.expect("config/strategies.yaml has no journal block").fsync, "paper: fsync off");
        assert!(HostCfg::from_yaml(&without_journal(&yaml).replace("config/KILL", "KILL")).unwrap().journal.is_none());
    }

    /// `binance_spot_md`: json by default and as shipped; sbe starts only in a build with the feature (CODE-04).
    #[test]
    fn should_select_the_binance_spot_md_format_and_refuse_sbe_without_the_feature() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let yaml = std::fs::read_to_string(root.join("config/strategies.yaml")).unwrap().replace("config/KILL", "KILL");
        let yaml = without_journal(&yaml);
        assert!(yaml.contains("binance_spot_md: json"), "shipped default is json");
        assert_eq!(HostCfg::from_yaml(&yaml).unwrap().binance_spot_md, SpotMdFormat::Json);
        assert_eq!(HostCfg::from_yaml(&yaml.replace("binance_spot_md: json\n", "")).unwrap().binance_spot_md, SpotMdFormat::Json);
        let sbe = HostCfg::from_yaml(&yaml.replace("binance_spot_md: json", "binance_spot_md: sbe"));
        if cfg!(feature = "sbe") {
            assert_eq!(sbe.unwrap().binance_spot_md, SpotMdFormat::Sbe);
        } else {
            let e = sbe.unwrap_err();
            assert!(e.contains("binance_spot_md") && e.contains("--features sbe"), "{e}");
        }
        assert!(HostCfg::from_yaml(&yaml.replace("binance_spot_md: json", "binance_spot_md: xml")).is_err());
    }

    /// A host on the scratch database with these venues and instances.
    async fn scratch_host(fakes: &[&Arc<Fake>], planned: &[Planned]) -> (Arc<Host>, Venues) {
        let db_url = std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL");
        let pool = PgPool::connect(&db_url).await.unwrap();
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let yaml = std::fs::read_to_string(root.join("config/strategies.yaml")).unwrap();
        // Tests run in the directory of the crate, and have no `/journal` volume: the journal stays off here.
        let cfg = HostCfg::from_yaml(&without_journal(&yaml).replace("config/KILL", "KILL")).unwrap();
        let desk = Desk::new(planned.iter().map(|p| p.cfg.id.clone()).collect(), Halts::default(), Notifier::default(), Utc::now);
        let sources = sources(fakes);
        let mut venues = Venues::default();
        venues.load(&sources).await;
        let host = Arc::new(Host {
            fees: fees::load_dir(&root.join("config/fees")).unwrap(),
            health: Health::new(sources.clone(), &venues.catalog, cfg.health.max_clock_offset_ms),
            portfolio: Portfolio::new(cfg.risk.limits()),
            clock: HostClock::new(Utc::now),
            cfg,
            sources,
            pool,
            desk,
            db_url,
        });
        (host, venues)
    }

    /// Scratch database only, with the platform's migrations.
    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn postgres_a_dead_venue_stops_only_its_own_instances_until_it_is_back() {
        let (good, bad) = (Fake::new("binance_usdm:BTCUSDT:perp", true), Fake::new("bybit_linear:BTCUSDT:perp", false));
        let unique = Utc::now().timestamp_micros();
        let planned = [probe(&format!("good-{unique}"), &good), probe(&format!("bad-{unique}"), &bad)];
        let (host, venues) = scratch_host(&[&good, &bad], &planned).await;

        let (batch, mut outcomes) = host.open(&venues, &[&planned[0], &planned[1]]).await.unwrap();
        let mut fleet = Fleet::default();
        fleet.add(batch, &host);
        let Some(Outcome::Waiting(reason)) = outcomes.pop() else { panic!("the second one waits") };
        let Some(Outcome::Running(mut first, sender)) = outcomes.pop() else { panic!("the first one runs") };
        wait(&mut first, "first", |s| s.state == "running").await;

        let [running, waiting] = planned;
        let (tx, mut second) = watch::channel(host.idle(&waiting, reason, false).await);
        assert!(second.borrow().reason.as_deref().unwrap().contains("maintenance"), "{:?}", second.borrow());
        let (batches, mut more) = mpsc::channel(1);
        let parts = vec![
            Part { cfg: running.cfg.clone(), status: first.clone(), control: Some(sender) },
            Part { cfg: waiting.cfg.clone(), status: second.clone(), control: None },
        ];
        let records = Arc::new(PgRecords::new(host.pool.clone()));
        let control = Control::new(parts, host.desk.clone(), host.portfolio.clone(), records, Utc::now);
        let alive = || control.state().instances.iter().map(|i| i.alive).collect::<Vec<_>>();
        assert_eq!(alive(), [true, false]);
        let waiting = vec![Waiting { planned: waiting, status: tx }];
        let late = tokio::spawn(run_late(Arc::clone(&host), Arc::clone(&control), venues, waiting, batches, Duration::from_millis(200)));
        bad.catalog.store(true, Ordering::SeqCst);
        wait(&mut second, "the catalog alone is not enough", |s| s.reason.as_deref().is_some_and(|r| r.contains("no market data"))).await;
        assert_eq!((second.borrow().generation, second.borrow().state.as_str()), (0, "blocked"), "no generation used up");
        bad.market_data.store(true, Ordering::SeqCst);
        let batch = tokio::time::timeout(Duration::from_secs(20), more.recv()).await.expect("starts").unwrap();
        fleet.add(batch, &host);
        wait(&mut second, "second", |s| s.state == "running" && s.generation == 1).await;
        assert_eq!(first.borrow().generation, 1, "untouched");
        assert!(!late.is_finished() && fleet.tasks.len() == 2 && fleet.feeds.len() == 2);
        assert_eq!(alive(), [true, true], "the late one can be stopped as well");

        // The owner stops one: the host goes on, and does not start it again.
        let stop = |p: &Planned| StCommand::Stop { id: p.cfg.id.clone() };
        assert!(control.command(stop(&running)).await.unwrap().changed);
        let ended = tokio::time::timeout(Duration::from_secs(20), fleet.tasks.join_next_with_id()).await.expect("ends").unwrap();
        let (id, ended) = fleet.ended(ended);
        assert_eq!(id, running.cfg.id);
        assert_eq!(control.unexpected_end(&id, ended), None);
        assert_eq!(alive(), [false, true]);
        let again = host.plan(&Venues::default(), &running).await.unwrap();
        assert!(matches!(&again, Plan::Not(Outcome::Blocked(reason)) if reason == "stopped by the owner"));
        let start = control.command(StCommand::Start { id: running.cfg.id.clone() }).await.unwrap();
        assert_eq!((start.changed, start.effect.as_str()), (true, "after_restart"));

        for control in &fleet.controls {
            // Closed for the one that has ended.
            let _ = control.send(InputKind::Stop).await;
        }
        while let Some(ended) = fleet.tasks.join_next().await {
            ended.unwrap();
        }
        late.abort();
    }

    /// Scratch database only, with the platform's migrations.
    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn postgres_a_killed_position_is_closed_or_at_least_shown_counted_and_told() {
        let (venue, gone) = (Fake::new("binance_usdm:BTCUSDT:perp", true), Fake::new("bybit_linear:BTCUSDT:perp", true));
        let unique = Utc::now().timestamp_micros();
        let planned = [probe(&format!("close-{unique}"), &venue), probe(&format!("gone-{unique}"), &gone)];
        // Its venue does not list it any more.
        let gone_id: InstrumentId = "bybit_linear:ETHUSDT:perp".parse().unwrap();
        let gone_cfg = bot_core::platform::runtime::InstanceCfg { instruments: vec![gone_id.clone()], ..planned[1].cfg.clone() };
        let gone_one = Planned { cfg: gone_cfg, wants: [(gone_id.clone(), [Stream::Book].into())].into() };
        let planned = [planned[0].clone(), gone_one];
        let (host, venues) = scratch_host(&[&venue, &gone], &planned).await;
        for (p, id) in planned.iter().zip([&venue.instrument.id, &gone_id]) {
            sqlx::query(
                "INSERT INTO tm_positions (account, instrument, qty, avg_entry, realized, fees, funding, contract_size, updated_at) \
                 VALUES ($1, $2, 2, 100, 0, 0, 0, 1, now())",
            )
            .bind(store::account_id(&p.cfg.id))
            .bind(id.to_string())
            .execute(&host.pool)
            .await
            .unwrap();
        }
        // Not yet killed: the mismatch with the fills kills the one that can start.
        assert!(matches!(host.plan(&venues, &planned[0]).await.unwrap(), Plan::Trade));
        for p in &planned {
            host.desk.kill(&p.cfg.id, "test").unwrap();
        }
        let Plan::Close(wants) = host.plan(&venues, &planned[0]).await.unwrap() else { panic!("only closes") };
        assert_eq!(wants.keys().collect::<Vec<_>>(), [&venue.instrument.id]);
        let Plan::Not(Outcome::Blocked(reason)) = host.plan(&venues, &planned[1]).await.unwrap() else { panic!("cannot") };
        assert!(reason.contains("kill switch: test") && reason.contains("cannot be closed"), "{reason}");

        let shown = host.idle(&planned[1], reason, true).await;
        assert_eq!((shown.state.as_str(), shown.positions.len(), shown.equity), ("blocked", 1, 10_000.0));
        assert_eq!(host.portfolio.totals().gross, Decimal::from(200), "counts in the limit");
        let (_, outcomes) = host.open(&venues, &[&planned[0]]).await.unwrap();
        // Its fills do not add up to the position: it is not closed blindly either.
        assert!(matches!(&outcomes[0], Outcome::Blocked(r) if r.contains("not restored")), "already killed: no second alert");
        assert!(host.desk.flush(&mut PgLedger(host.pool.clone())).await);
        let alerts: Vec<String> = sqlx::query_scalar("SELECT message FROM alerts WHERE symbol = ANY($1) ORDER BY ts")
            .bind(planned.iter().map(|p| p.cfg.id.clone()).collect::<Vec<_>>())
            .fetch_all(&host.pool)
            .await
            .unwrap();
        assert_eq!(alerts.len(), 3, "two kills and the position left: {alerts:?}");
        assert!(alerts[2].starts_with("position_left: not started"), "{alerts:?}");
    }
}
