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

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bot_core::config::{check_secrets, ExecutionMode};
use bot_core::persistence::connect;
use bot_core::platform::connectors::{self, ConnectorConfig};
use bot_core::platform::fees;
use bot_core::platform::runtime::capture::{Caps, Capture, Header};
use bot_core::platform::runtime::control::{run_facts, Control, Part};
use bot_core::platform::runtime::core::{build_account, InputKind};
use bot_core::platform::runtime::health::{missing_history, recorded, run_health, Health};
use bot_core::platform::runtime::host::{
    admit, blocked, launch, load_instances, run_feed, subscriptions, tick_at, CaptureSection, Handle, HostCfg, HostClock,
    PgStorage, Planned, Route, Runner, Spec, VenueFeed,
};
use bot_core::platform::runtime::kill::{run_ledger, run_switch, Desk, Halts, Notifier, PgLedger};
use bot_core::platform::runtime::portfolio::Portfolio;
use bot_core::platform::runtime::records::PgRecords;
use bot_core::platform::runtime::restore::{self, Start, Warmup};
use bot_core::platform::runtime::source_pf::{connect_read_only, PfSource};
use bot_core::platform::runtime::store;
use bot_core::platform::strategies::registry;
use chrono::{DateTime, Utc};
use dashboard_api::strategies::{serve, StApiDeps, StInstanceDto};
use futures_util::future::join_all;
use rust_decimal::Decimal;
use shared_core::fees::FeeSchedule;
use shared_core::market::{Instrument, MarketData, MdEvent, Stream, Subscription, VenueId};
use sqlx::{PgConnection, PgPool};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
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

/// Connectors of the configured venues.
type Sources = BTreeMap<VenueId, Arc<dyn MarketData>>;

/// Connects to nothing yet.
fn build_sources(planned: &[Planned]) -> Result<Sources, String> {
    let ids: BTreeSet<&VenueId> = planned.iter().flat_map(|p| &p.cfg.instruments).map(|id| &id.venue).collect();
    let build = |id: &VenueId| Ok((id.clone(), connectors::build(id, ConnectorConfig::default()).map_err(|e| e.to_string())?));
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
    /// Until its venue is there.
    Waiting(String),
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

    /// Why this instance must not start, if so. Registers it in any case.
    async fn refusal(&self, venues: &Venues, p: &Planned) -> Result<Option<Outcome>, String> {
        let now = self.clock.wall();
        if let Some(reason) = admit(&self.pool, &p.cfg, now).await.map_err(|e| db(&e))? {
            return Ok(Some(Outcome::Blocked(reason)));
        }
        // The kill file may be newer than what the database says.
        if let Some(reason) = self.desk.reason(&p.cfg.id) {
            return Ok(Some(Outcome::Blocked(reason)));
        }
        if let Some(reason) = venues.missing(p) {
            return Ok(Some(Outcome::Waiting(reason)));
        }
        if p.cfg.warmup_mins > 0 {
            let from = now - chrono::Duration::minutes(p.cfg.warmup_mins.into());
            let rows = recorded(&self.pool, &p.wants, from, now).await.map_err(|e| db(&e))?;
            if let Some(reason) = missing_history(&p.wants, &rows) {
                return Ok(Some(Outcome::Blocked(reason)));
            }
        }
        let reason = p
            .refusal(&venues.catalog, &venues.streams)
            .or_else(|| build_account(&p.cfg, &venues.catalog, self.fees.clone(), now).err().map(|e| e.to_string()));
        Ok(reason.map(Outcome::Blocked))
    }

    /// `Ok(Err(reason))`: this instance stays stopped, the others do not care.
    async fn start(
        &self,
        venues: &Venues,
        planned: &Planned,
        warmup: Option<(Warmup, DateTime<Utc>)>,
        now: DateTime<Utc>,
    ) -> Result<Result<(Runner, Handle), String>, String> {
        let cfg = &planned.cfg;
        let warmed_up = warmup.is_some();
        let strategy = if let Some((mut warmup, from)) = warmup {
            if let Err(e) = self.warm(planned, &mut warmup, from, now).await {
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
        let Start { core, generation, state } = match restore::begin(&self.pool, cfg, account, strategy, &self.desk, now).await.map_err(|e| db(&e))? {
            Ok(start) => start,
            Err(reason) => return Ok(Err(reason)),
        };
        let git_sha = std::env::var("GIT_SHA").unwrap_or_else(|_| "unknown".into());
        let header = Header {
            start: Some(state.clone()),
            warmed_up,
            ..Header::new(cfg, generation, now, venues.catalog.clone(), self.fees.clone(), &git_sha)
        };
        info!(instance = %cfg.id, strategy = %cfg.strategy, generation, "instance starting (PAPER ONLY)");
        Ok(Ok(launch(Spec {
            planned: planned.clone(),
            core,
            generation,
            stats: state.stats,
            storage: Box::new(PgStorage::new(self.pool.clone(), &cfg.id, generation)),
            capture: open_capture(self.cfg.capture.as_ref(), &header),
            clock: self.clock,
            queue: self.cfg.queue,
            portfolio: self.portfolio.clone(),
            desk: self.desk.clone(),
            health: self.health.clone(),
        })))
    }

    /// Starts what of `planned` can start now; one outcome for each.
    async fn open(&self, venues: &Venues, planned: &[&Planned]) -> Result<(Batch, Vec<Outcome>), String> {
        let mut held = Vec::new();
        for p in planned {
            held.push(self.refusal(venues, p).await?);
        }
        // It can take minutes: before the subscriptions, whose queues would overflow.
        let mut warmups = Vec::new();
        for (p, held) in planned.iter().zip(&mut held) {
            let warmed = if held.is_none() { self.warmup(venues, p).await } else { Ok(None) };
            warmups.push(warmed.unwrap_or_else(|e| {
                *held = Some(Outcome::Blocked(e));
                None
            }));
        }
        // Market data first: a venue that is down must not use up generations.
        let mut batch = Batch::default();
        let wants = planned.iter().zip(&held).filter(|(_, h)| h.is_none()).map(|(p, _)| &p.wants);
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
                    let of = |p: &&Planned| p.cfg.instruments.iter().any(|id| id.venue == venue);
                    for (_, held) in planned.iter().zip(&mut held).filter(|(p, h)| h.is_none() && of(p)) {
                        *held = Some(Outcome::Waiting(e.clone()));
                    }
                }
            }
        }
        let mut outcomes = Vec::new();
        for ((p, held), warmup) in planned.iter().zip(held).zip(warmups) {
            // The clocks were measured by the subscriptions just now.
            let held = held.or_else(|| self.health.refusal(&p.cfg).map(Outcome::Waiting));
            let outcome = if let Some(held) = held {
                held
            } else {
                let now = tick_at(&self.clock, batch.feeds.iter().map(|f| f.source.venue()), &self.health);
                match self.start(venues, p, warmup, now).await? {
                    Ok((runner, Handle { route, control, status })) => {
                        batch.runners.push((p.cfg.id.clone(), runner));
                        batch.routes.push(route);
                        batch.controls.push(control.clone());
                        Outcome::Running(status, control)
                    }
                    Err(reason) => Outcome::Blocked(reason),
                }
            };
            if let Outcome::Blocked(reason) | Outcome::Waiting(reason) = &outcome {
                warn!(instance = %p.cfg.id, reason, "instance not started");
            }
            outcomes.push(outcome);
        }
        Ok((batch, outcomes))
    }

    fn blocked(&self, p: &Planned, reason: String) -> Arc<StInstanceDto> {
        Arc::new(blocked(&p.cfg, reason, self.clock.wall()))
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
    let (pool, _lock) = open_db(&db_url).await?;
    let sources = build_sources(&planned)?;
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
            Outcome::Blocked(reason) => (watch::channel(host.blocked(&p, reason)).1, None),
            Outcome::Waiting(reason) => {
                let (tx, rx) = watch::channel(host.blocked(&p, reason));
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
                    w.status.send_replace(host.blocked(&w.planned, reason));
                }
                Outcome::Waiting(reason) => {
                    w.status.send_replace(host.blocked(&w.planned, reason));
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
    /// Each ends with its instance id.
    tasks: JoinSet<String>,
    controls: Vec<mpsc::Sender<InputKind>>,
    feeds: JoinSet<VenueId>,
}

impl Fleet {
    fn add(&mut self, batch: Batch, host: &Host) {
        for (id, runner) in batch.runners {
            self.tasks.spawn(async move {
                runner.run().await;
                id
            });
        }
        self.controls.extend(batch.controls);
        self.feeds.spawn(run_feed(batch.feeds, batch.routes, host.clock, host.health.clone()));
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
            Some(r) = fleet.tasks.join_next() => if let Some(e) = control.unexpected_end(r) {
                break Err(e);
            },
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

    /// Waits until the API would show `state`.
    async fn wait(status: &mut watch::Receiver<Arc<StInstanceDto>>, what: &str, ok: impl Fn(&StInstanceDto) -> bool) {
        let seen = tokio::time::timeout(Duration::from_secs(20), status.wait_for(|s| ok(s))).await.is_ok();
        assert!(seen, "{what}: {:?}", status.borrow());
    }

    /// Scratch database only, with the platform's migrations.
    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn postgres_a_dead_venue_stops_only_its_own_instances_until_it_is_back() {
        let db_url = std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL");
        let pool = PgPool::connect(&db_url).await.unwrap();
        let (good, bad) = (Fake::new("binance_usdm:BTCUSDT:perp", true), Fake::new("bybit_linear:BTCUSDT:perp", false));
        let unique = Utc::now().timestamp_micros();
        let planned = [probe(&format!("good-{unique}"), &good), probe(&format!("bad-{unique}"), &bad)];
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let yaml = std::fs::read_to_string(root.join("config/strategies.yaml")).unwrap();
        // Tests run in the directory of the crate.
        let cfg = HostCfg::from_yaml(&yaml.replace("config/KILL", "KILL")).unwrap();
        let desk = Desk::new(planned.iter().map(|p| p.cfg.id.clone()).collect(), Halts::default(), Notifier::default(), Utc::now);
        let sources = sources(&[&good, &bad]);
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

        let (batch, mut outcomes) = host.open(&venues, &[&planned[0], &planned[1]]).await.unwrap();
        let mut fleet = Fleet::default();
        fleet.add(batch, &host);
        let Some(Outcome::Waiting(reason)) = outcomes.pop() else { panic!("the second one waits") };
        let Some(Outcome::Running(mut first, sender)) = outcomes.pop() else { panic!("the first one runs") };
        wait(&mut first, "first", |s| s.state == "running").await;

        let [running, waiting] = planned;
        let (tx, mut second) = watch::channel(host.blocked(&waiting, reason));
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
        let ended = tokio::time::timeout(Duration::from_secs(20), fleet.tasks.join_next()).await.expect("ends").unwrap();
        assert_eq!(control.unexpected_end(ended), None);
        assert_eq!(alive(), [false, true]);
        let again = host.refusal(&Venues::default(), &running).await.unwrap();
        assert!(matches!(&again, Some(Outcome::Blocked(reason)) if reason == "stopped by the owner"));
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
}
