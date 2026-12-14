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
//! API says why.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bot_core::config::{check_secrets, ExecutionMode};
use bot_core::persistence::connect;
use bot_core::platform::connectors::{self, ConnectorConfig};
use bot_core::platform::fees;
use bot_core::platform::runtime::capture::{Caps, Capture, Header};
use bot_core::platform::runtime::core::{build_account, InputKind};
use bot_core::platform::runtime::health::{missing_history, recorded, run_health, Health};
use bot_core::platform::runtime::host::{
    admit, blocked, launch, load_instances, run_feed, subscriptions, tick_at, CaptureSection, Handle, HostCfg, HostClock,
    PgStorage, Planned, Runner, Spec, VenueFeed,
};
use bot_core::platform::runtime::kill::{run_ledger, run_switch, Desk, Halts, Notifier, PgLedger};
use bot_core::platform::runtime::portfolio::Portfolio;
use bot_core::platform::runtime::restore::{self, Start, Warmup};
use bot_core::platform::runtime::source_pf::{connect_read_only, PfSource};
use bot_core::platform::runtime::store;
use bot_core::platform::strategies::registry;
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use dashboard_api::strategies::{serve, StApiDeps, StInstanceDto};
use shared_core::fees::FeeSchedule;
use shared_core::market::{Instrument, MarketData, MdEvent, Stream, Subscription, VenueId};
use sqlx::{PgConnection, PgPool};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tracing::{error, info, warn};

/// Postgres advisory lock of the one running host ("mm-strat" in ASCII).
const HOST_LOCK: i64 = 0x6d6d_2d73_7472_6174;
const ATTEMPTS: u32 = 5;
/// Subscriptions until the clock of a venue could be measured.
const CLOCK_ATTEMPTS: u32 = 3;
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

/// Runs `call` up to [`ATTEMPTS`] times with growing pauses.
async fn retry<T, E: std::fmt::Display, F: std::future::Future<Output = Result<T, E>>>(what: &str, call: impl Fn() -> F) -> Result<T, String> {
    let mut attempt = 1;
    loop {
        match call().await {
            Ok(v) => return Ok(v),
            Err(e) if attempt >= ATTEMPTS => return Err(format!("{what}: {e}")),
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
    let pool = retry("database", || connect(url)).await?;
    let mut lock = pool.acquire().await.map_err(|e| db(&e))?.detach();
    // The container we replace may still be closing.
    for _ in 0..10 {
        let free: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_lock($1)").bind(HOST_LOCK).fetch_one(&mut lock).await.map_err(|e| db(&e))?;
        if free {
            retry("schema", || store::ensure_schema(&pool)).await?;
            return Ok((pool, lock));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    Err("another strategy_host is running on this database".into())
}

/// Connectors of the configured venues and what they offer.
struct Venues {
    sources: BTreeMap<VenueId, Arc<dyn MarketData>>,
    catalog: Vec<Instrument>,
    streams: BTreeMap<VenueId, Vec<Stream>>,
}

async fn open_venues(planned: &[Planned]) -> Result<Venues, String> {
    let mut v = Venues { sources: BTreeMap::new(), catalog: Vec::new(), streams: BTreeMap::new() };
    for venue in planned.iter().flat_map(|p| &p.cfg.instruments).map(|id| &id.venue) {
        if v.sources.contains_key(venue) {
            continue;
        }
        let source = connectors::build(venue, ConnectorConfig::default()).map_err(|e| e.to_string())?;
        let list = retry(&format!("catalog of {venue}"), || source.instruments()).await?;
        info!(%venue, instruments = list.len(), "venue catalog loaded");
        v.catalog.extend(list);
        v.streams.insert(venue.clone(), source.supported_streams().to_vec());
        v.sources.insert(venue.clone(), source);
    }
    Ok(v)
}

/// Subscribes, again if the clock of the venue could not be measured: without
/// it no instance would start there. After the last attempt that is what happens.
async fn subscribe(source: &Arc<dyn MarketData>, sub: &Subscription) -> Result<mpsc::Receiver<MdEvent>, String> {
    let venue = source.venue();
    let mut attempt = 1;
    loop {
        let rx = retry(&format!("subscription of {venue}"), || source.subscribe(sub.clone())).await?;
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

struct Host {
    cfg: HostCfg,
    fees: BTreeMap<String, FeeSchedule>,
    venues: Venues,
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
    async fn warmup(&self, p: &Planned) -> Result<Option<(Warmup, DateTime<Utc>)>, String> {
        if p.cfg.warmup_mins == 0 {
            return Ok(None);
        }
        let now = self.clock.wall();
        let (from, until) = (now - chrono::Duration::minutes(p.cfg.warmup_mins.into()), now - WARMUP_TAIL);
        info!(instance = %p.cfg.id, minutes = p.cfg.warmup_mins, "warming up from history");
        let account = build_account(&p.cfg, &self.venues.catalog, self.fees.clone(), from).map_err(|e| e.to_string())?;
        let strategy = registry::build(&p.cfg).map_err(|e| e.to_string())?;
        let mut warmup = Warmup::new(&p.cfg, account, strategy, from)?;
        self.warm(p, &mut warmup, from, until.max(from)).await?;
        Ok(Some((warmup, until.max(from))))
    }

    /// Why this instance must not start, if so. Registers it in any case.
    async fn refusal(&self, p: &Planned) -> Result<Option<String>, String> {
        let now = self.clock.wall();
        if let Some(reason) = admit(&self.pool, &p.cfg, now).await.map_err(|e| db(&e))? {
            return Ok(Some(reason));
        }
        // The kill file may be newer than what the database says.
        if let Some(reason) = self.desk.reason(&p.cfg.id) {
            return Ok(Some(reason));
        }
        if p.cfg.warmup_mins > 0 {
            let from = now - chrono::Duration::minutes(p.cfg.warmup_mins.into());
            let rows = recorded(&self.pool, &p.wants, from, now).await.map_err(|e| db(&e))?;
            if let Some(reason) = missing_history(&p.wants, &rows) {
                return Ok(Some(reason));
            }
        }
        Ok(p.refusal(&self.venues.catalog, &self.venues.streams)
            .or_else(|| build_account(&p.cfg, &self.venues.catalog, self.fees.clone(), now).err().map(|e| e.to_string())))
    }

    /// `Ok(Err(reason))`: this instance stays stopped, the others do not care.
    async fn start(
        &self,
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
        let account = build_account(cfg, &self.venues.catalog, self.fees.clone(), now).map_err(|e| e.to_string())?;
        let Start { core, generation, state } = match restore::begin(&self.pool, cfg, account, strategy, &self.desk, now).await.map_err(|e| db(&e))? {
            Ok(start) => start,
            Err(reason) => return Ok(Err(reason)),
        };
        let git_sha = std::env::var("GIT_SHA").unwrap_or_else(|_| "unknown".into());
        let header = Header {
            start: Some(state.clone()),
            warmed_up,
            ..Header::new(cfg, generation, now, self.venues.catalog.clone(), self.fees.clone(), &git_sha)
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

    fn api(&self, jwt_secret: String, control_pin: String, instances: Vec<watch::Receiver<Arc<StInstanceDto>>>) -> Arc<StApiDeps> {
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
        Arc::new(StApiDeps { cfg, instances })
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
    let venues = open_venues(&planned).await?;
    let desk = open_desk(&cfg, &planned, &pool).await?;
    let portfolio = Portfolio::new(cfg.risk.limits());
    let health = Health::new(venues.sources.clone(), &venues.catalog, cfg.health.max_clock_offset_ms);
    let host = Host { cfg, fees, venues, pool, clock: HostClock::new(Utc::now), portfolio, desk, health, db_url };

    let mut refusals = Vec::new();
    for p in &planned {
        refusals.push(host.refusal(p).await?);
    }
    // It can take minutes: before the subscriptions, whose queues would overflow.
    let mut warmups = Vec::new();
    for (p, refusal) in planned.iter().zip(&mut refusals) {
        let warmed = if refusal.is_none() { host.warmup(p).await } else { Ok(None) };
        warmups.push(warmed.unwrap_or_else(|e| {
            *refusal = Some(e);
            None
        }));
    }
    // Market data first: a venue that is down must not use up generations.
    let mut feeds = Vec::new();
    let wants = planned.iter().zip(&refusals).filter(|(_, r)| r.is_none()).map(|(p, _)| &p.wants);
    for (venue, sub) in subscriptions(wants) {
        let source = Arc::clone(host.venues.sources.get(&venue).ok_or_else(|| format!("no connector for {venue}"))?);
        let rx = subscribe(&source, &sub).await?;
        feeds.push(VenueFeed { source, rx });
    }
    // Measured by the subscriptions just now.
    for (p, refusal) in planned.iter().zip(&mut refusals) {
        if refusal.is_none() {
            *refusal = host.health.refusal(&p.cfg);
        }
    }

    let (mut status, mut routes, mut controls, mut runners) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for ((p, refusal), warmup) in planned.iter().zip(refusals).zip(warmups) {
        let started = if let Some(reason) = refusal {
            Err(reason)
        } else {
            let now = tick_at(&host.clock, feeds.iter().map(|f| f.source.venue()), &host.health);
            host.start(p, warmup, now).await?
        };
        let (runner, handle) = match started {
            Ok(started) => started,
            Err(reason) => {
                warn!(instance = %p.cfg.id, reason, "instance not started");
                status.push(watch::channel(Arc::new(blocked(&p.cfg, reason, host.clock.wall()))).1);
                continue;
            }
        };
        runners.push(runner);
        routes.push(handle.route);
        controls.push(handle.control);
        status.push(handle.status);
    }
    let api = tokio::spawn(serve(host.api(jwt_secret, control_pin, status)));
    let mut tasks = JoinSet::new();
    for runner in runners {
        tasks.spawn(runner.run());
    }
    let feed = tokio::spawn(run_feed(feeds, routes, host.clock, host.health.clone()));
    let mut guards = JoinSet::new();
    guards.spawn(run_switch(host.desk.clone(), host.cfg.risk.kill_file.clone()));
    guards.spawn(run_health(host.health.clone()));
    guards.spawn(run_ledger(host.desk.clone(), Box::new(PgLedger(host.pool.clone()))));
    let result = supervise(tasks, controls, feed, api, &mut guards).await;
    guards.shutdown().await;
    if !tokio::time::timeout(FLUSH_TIMEOUT, host.desk.flush(&mut PgLedger(host.pool.clone()))).await.unwrap_or(false) {
        error!("the last kill states or alarms are not stored");
    }
    result
}

/// Waits for a reason to end, then lets every instance stop cleanly.
async fn supervise(
    mut tasks: JoinSet<()>,
    controls: Vec<mpsc::Sender<InputKind>>,
    mut feed: tokio::task::JoinHandle<VenueId>,
    api: tokio::task::JoinHandle<std::io::Result<()>>,
    guards: &mut JoinSet<()>,
) -> Result<(), String> {
    let result = tokio::select! {
        () = shutdown_signal() => {
            info!("stopping");
            Ok(())
        }
        venue = &mut feed => Err(venue.map_or_else(|e| format!("feed: {e}"), |v| format!("{v} closed its market data"))),
        r = api => Err(format!("api ended: {r:?}")),
        // No trading without a kill switch or a look at the venues.
        Some(r) = guards.join_next() => Err(format!("a guard task ended: {r:?}")),
        Some(r) = tasks.join_next() => Err(format!("an instance task ended by itself: {r:?}")),
    };
    for control in &controls {
        // Closed: that instance has ended already.
        let _ = control.send(InputKind::Stop).await;
    }
    if tokio::time::timeout(STOP_TIMEOUT, async { while tasks.join_next().await.is_some() {} }).await.is_err() {
        error!("some instances did not stop in time");
    }
    feed.abort();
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
