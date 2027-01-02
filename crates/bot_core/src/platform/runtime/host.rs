//! Live `StrategyHost` (F3-06): the parts between the venues, the database and
//! the synchronous [`InstanceCore`]. The binary `strategy_host` wires them.
//!
//! One feed task ([`run_feed`]) stamps every market event and every 100 ms tick
//! once and fans it out, so equal instances see equal inputs. One [`Runner`]
//! task per instance steps its core, stores orders before they are executed
//! (write-ahead) and their results after, and can capture its inputs.
//!
//! Nothing is dropped silently: an instance that falls behind is cut off,
//! marked stale and resynced by the next book. A database that fails stops new
//! orders, never cancels.
//!
//! Limits over all instances ([`Portfolio`]) and the kill switch ([`Desk`])
//! are checked before the write-ahead, so a refused order leaves no row. So is
//! the [`Health`] of the venues: with a clock that cannot be trusted or an
//! instrument that does not trade, orders may only reduce. Each order is judged
//! alone: the closing order of a step passes although its opening one does not.
//!
//! A killed instance that still holds a position runs closing-only after a
//! restart ([`Spec::closing`]): its strategy is never called, its core stays in
//! [`State::Created`], and the only orders are those of the kill. They wait for
//! a fresh book of an instrument that trades. Once flat it stays stopped;
//! nothing here ends a kill.
//!
//! PAPER ONLY: [`HostCfg::from_yaml`] refuses any other execution mode.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use config::{Config, File, FileFormat};
use dashboard_api::strategies::{StInstanceDto, StPositionDto};
use futures_util::stream::{self, BoxStream, StreamExt};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_core::market::{
    ExecEvent, ExecKind, Execution, Instrument, InstrumentId, InstrumentStatus, MarketData, MdEvent, MdPayload, OrderRequest,
    OrderView, Position, Stream, Subscription, VenueId,
};
use shared_core::math::decimal::to_f64;
use sqlx::{PgConnection, Postgres, Transaction};
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior};
use tracing::{error, info, warn};

use super::capture::{Capture, Frame};
use super::config::InstanceCfg;
use super::core::{Denial, Denials, Input, InputKind, InstanceCore, State, StepOut};
use super::fence::Db;
use super::health::{not_trading, FundingWatch, Health, HealthSection, Trouble};
use super::journal::JournalCfg;
use super::kill::{open_positions, Desk, Enforcer, Halts};
use super::latency::{Latency, Sample};
use super::params::FieldError;
use super::portfolio::{HostLimits, Member, Portfolio};
use super::replay::{StaleWatch, TICK_MS};
use super::restore::{ClosingOnly, Held, Saved};
use super::stats::{Stats, Totals};
use super::store::{self, DesiredState, EquityPoint, EventRow, IntentError, Lifecycle, Markout, Snapshot};
use crate::config::ExecutionMode;
use crate::platform::connectors::SpotMdFormat;
use crate::platform::strategies::registry;
use crate::platform::terminal::{store as tm, RiskDay};

/// Longest wait for one database call of a running instance.
const DB_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
/// First key of the advisory lock on an account ("f3sv" in ASCII), the second
/// is a hash of the account. Two-key locks never meet the one-key ones, as that
/// of the running host.
const SAVE_LOCK: i32 = 0x6633_7376;
/// A failed write is tried again at most this often.
const RETRY_EVERY_MS: i64 = 1_000;
/// How long a stopping instance waits for its cancels to land.
const STOP_WAIT_MS: i64 = 3_000;
/// Longest wait at the stop for results a background writer holds.
const SETTLE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
const PUBLISH_EVERY_MS: i64 = 1_000;
/// State for a restart; also stored after every execution and at the end.
const SNAPSHOT_EVERY_MS: i64 = 10_000;

/// A larger step of the wall clock is worth a warning.
const CLOCK_STEP_WARN_MS: i64 = 1_000;

/// Codes of the orders the host turns down itself ([`Denial`]). None of them was
/// stored, so none has a row to close.
const KILLED: &str = "killed";
const HALTED: &str = "halted";
const CLOCK: &str = "clock";
const HOST_GROSS: &str = "host_gross";
/// Nobody can close this position right now.
const NOT_READY: &str = "not_ready";

// ---------------------------------------------------------------- config

/// API listener, like the other binaries.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiSection {
    pub host: String,
    pub port: u16,
    pub allowed_origins: Vec<String>,
    pub allowed_hosts: Vec<String>,
}

/// Own section type: here `mode` has no default and must be written out.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionSection {
    pub mode: ExecutionMode,
}

/// Which instances write their inputs to disk, and how much.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureSection {
    pub instances: Vec<String>,
    pub dir: String,
    pub max_mb: u64,
    pub max_mins: u32,
}

/// Limits over all instances and the kill file. The defaults are deliberately
/// small.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RiskSection {
    /// Positions plus resting orders, the worse side, quote units.
    pub max_gross_usd: Decimal,
    /// Fraction of the summed day-start equity; halts until the next UTC midnight.
    pub daily_loss_pct: Decimal,
    /// Kills every instance while it exists.
    pub kill_file: PathBuf,
}

impl Default for RiskSection {
    fn default() -> Self {
        Self { max_gross_usd: Decimal::from(10_000), daily_loss_pct: Decimal::new(3, 2), kill_file: "config/KILL".into() }
    }
}

impl RiskSection {
    #[must_use]
    pub const fn limits(&self) -> HostLimits {
        HostLimits { max_gross_usd: self.max_gross_usd, daily_loss_pct: self.daily_loss_pct }
    }

    fn validate(&self) -> Result<(), String> {
        if self.max_gross_usd <= Decimal::ZERO {
            return Err("risk.max_gross_usd must be > 0".into());
        }
        if self.daily_loss_pct <= Decimal::ZERO || self.daily_loss_pct > Decimal::ONE {
            return Err("risk.daily_loss_pct must be in (0, 1]".into());
        }
        // Else a wrong path would look like "no kill file" forever.
        let dir = self.kill_file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        if self.kill_file.file_name().is_none() || !dir.is_dir() {
            return Err(format!("risk.kill_file: {} is not a directory", dir.display()));
        }
        Ok(())
    }
}

/// `config/strategies.yaml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostCfg {
    pub execution: ExecutionSection,
    pub api: ApiSection,
    /// One YAML file per instance.
    pub instances_dir: String,
    pub fees_dir: String,
    /// Messages an instance may fall behind before it is resynced.
    pub queue: usize,
    #[serde(default)]
    pub risk: RiskSection,
    #[serde(default)]
    pub health: HealthSection,
    #[serde(default)]
    pub capture: Option<CaptureSection>,
    /// Write-ahead of the orders to a local file (F3-30); without it each step
    /// waits for its database write.
    #[serde(default)]
    pub journal: Option<JournalCfg>,
    /// Wire format of Binance spot market data: `json` (default) or `sbe` (CODE-04; needs a build with the cargo
    /// feature `sbe`, else the host refuses to start).
    #[serde(default)]
    pub binance_spot_md: SpotMdFormat,
}

impl HostCfg {
    /// Parses the host file.
    ///
    /// # Errors
    /// Bad YAML, an unknown or missing field, a limit that limits nothing, or an
    /// execution mode other than paper.
    pub fn from_yaml(text: &str) -> Result<Self, String> {
        let cfg: Self = Config::builder()
            .add_source(File::from_str(text, FileFormat::Yaml))
            .build()
            .and_then(Config::try_deserialize)
            .map_err(|e| e.to_string())?;
        if cfg.execution.mode != ExecutionMode::Paper {
            return Err("execution.mode must be paper: strategy_host has no live execution".into());
        }
        if cfg.queue == 0 {
            return Err("queue must be > 0".into());
        }
        if cfg.health.max_clock_offset_ms == 0 {
            return Err("health.max_clock_offset_ms must be > 0".into());
        }
        cfg.risk.validate()?;
        cfg.binance_spot_md.ensure_available().map_err(|e| format!("binance_spot_md: {e}"))?;
        if let Some(journal) = &cfg.journal {
            journal.validate()?;
        }
        Ok(cfg)
    }
}

/// Streams wanted per instrument.
pub type Wants = BTreeMap<InstrumentId, BTreeSet<Stream>>;

/// Currencies worth one US dollar. Accounts and the portfolio add the `PnL` of all
/// instruments up as one currency, so any other money would give wrong totals
/// without a word. The same list as the catalog's private `USD_QUOTES`.
const USD_UNITS: [&str; 5] = ["USDT", "USDC", "USD", "FDUSD", "USDE"];

/// An instrument whose prices or margin are not in US dollars.
#[derive(Debug, thiserror::Error)]
#[error("instance {instance}: {instrument} has {role} currency {currency:?}, which is not a USD unit")]
struct NotUsd {
    instance: String,
    instrument: InstrumentId,
    role: &'static str,
    currency: String,
}

fn in_usd(instance: &str, listed: &Instrument) -> Result<(), NotUsd> {
    let money = [("quote", &listed.quote), ("settle", &listed.settle)];
    let Some((role, currency)) = money.into_iter().find(|(_, c)| !USD_UNITS.contains(&c.as_str())) else {
        return Ok(());
    };
    Err(NotUsd { instance: instance.into(), instrument: listed.id.clone(), role, currency: currency.clone() })
}

/// A configured instance and the market data its strategy asks for.
#[derive(Debug, Clone)]
pub struct Planned {
    pub cfg: InstanceCfg,
    pub wants: Wants,
}

impl Planned {
    /// Validates `cfg` against its strategy.
    ///
    /// # Errors
    /// The offending field.
    pub fn new(cfg: InstanceCfg) -> Result<Self, FieldError> {
        let mut wants = Wants::new();
        for sub in registry::build(&cfg)?.subscriptions() {
            for id in sub.instruments {
                if !cfg.instruments.contains(&id) {
                    return Err(FieldError::new("instruments", format!("the strategy also needs {id}")));
                }
                wants.entry(id).or_default().extend(sub.streams.iter().copied());
            }
        }
        Ok(Self { cfg, wants })
    }

    /// Why this instance cannot run with the venues as they are now, if so.
    #[must_use]
    pub fn refusal(&self, catalog: &[Instrument], supported: &BTreeMap<VenueId, Vec<Stream>>) -> Option<String> {
        for id in &self.cfg.instruments {
            let Some(listed) = catalog.iter().find(|i| i.id == *id) else {
                return Some(format!("{id} is not listed by its venue"));
            };
            // Asked before trading only: a position held from before can still be closed.
            if let Err(error) = in_usd(&self.cfg.id, listed) {
                return Some(error.to_string());
            }
            if let Some(trouble) = not_trading(listed.status) {
                return Some(format!("{id}: {trouble}"));
            }
        }
        self.wants.iter().find_map(|(id, streams)| {
            let has = supported.get(&id.venue).map_or(&[][..], Vec::as_slice);
            streams.iter().find(|s| !has.contains(s)).map(|s| format!("{} does not provide the stream {s}", id.venue))
        })
    }
}

/// Reads every `*.yaml` of `dir`, in file name order.
///
/// # Errors
/// An unreadable directory or file, an invalid instance, or an id used twice:
/// the host must not start with a config that says something else than meant.
pub fn load_instances(dir: &Path) -> Result<Vec<Planned>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut paths = entries.map(|e| e.map(|e| e.path())).collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?;
    paths.retain(|p| p.extension().is_some_and(|e| e == "yaml"));
    paths.sort();
    let mut out: Vec<Planned> = Vec::new();
    for path in paths {
        let fail = |e: String| format!("{}: {e}", path.display());
        let text = std::fs::read_to_string(&path).map_err(|e| fail(e.to_string()))?;
        let planned = InstanceCfg::from_yaml(&text).and_then(Planned::new).map_err(|e| fail(e.to_string()))?;
        if out.iter().any(|p| p.cfg.id == planned.cfg.id) {
            return Err(fail(format!("instance id {:?} is used twice", planned.cfg.id)));
        }
        out.push(planned);
    }
    Ok(out)
}

/// One subscription per venue that covers every instance. It can be wider than
/// what one instance asked for; [`Route`] filters.
#[must_use]
pub fn subscriptions<'a>(wants: impl IntoIterator<Item = &'a Wants>) -> BTreeMap<VenueId, Subscription> {
    let mut sets: BTreeMap<VenueId, (BTreeSet<InstrumentId>, BTreeSet<Stream>)> = BTreeMap::new();
    for (id, streams) in wants.into_iter().flatten() {
        let (ids, all) = sets.entry(id.venue.clone()).or_default();
        ids.insert(id.clone());
        all.extend(streams);
    }
    sets.into_iter()
        .map(|(venue, (ids, all))| {
            (venue, Subscription { instruments: ids.into_iter().collect(), streams: all.into_iter().collect() })
        })
        .collect()
}

// ---------------------------------------------------------------- clock

/// Monotonic and wall clock of the host. Follows tokio's test clock.
#[derive(Debug, Clone, Copy)]
pub struct HostClock {
    start: Instant,
    base: DateTime<Utc>,
    wall: fn() -> DateTime<Utc>,
}

impl HostClock {
    /// Production passes `Utc::now`.
    #[must_use]
    pub fn new(wall: fn() -> DateTime<Utc>) -> Self {
        Self { start: Instant::now(), base: wall(), wall }
    }

    /// Never jumps; only differences mean something.
    #[must_use]
    pub fn mono(&self) -> DateTime<Utc> {
        self.base + Duration::from_std(self.start.elapsed()).unwrap_or(Duration::MAX)
    }

    #[must_use]
    pub fn wall(&self) -> DateTime<Utc> {
        (self.wall)()
    }
}

/// Stamps of one source of inputs (a venue, or the ticks). The clock of an
/// instance never goes back, so after a step back of the wall clock every input
/// would be "now" for as long as the step was, and neither an order nor a
/// cancel nor the closing order of a kill would arrive. Instead the stamps go on
/// at half the speed of the monotonic clock until the wall clock is reached
/// again: never back, never stopped. A step forward is followed at once.
///
/// One per source: venues whose clocks differ must not push each other.
#[derive(Debug, Default)]
struct Stamps {
    /// Last time asked for, last time given, and when.
    last: Option<(DateTime<Utc>, DateTime<Utc>, DateTime<Utc>)>,
}

impl Stamps {
    /// Stamp for an input at wall clock time `raw`, and how far `raw` stepped
    /// against the monotonic clock since the last call.
    fn next(&mut self, raw: DateTime<Utc>, mono: DateTime<Utc>) -> (DateTime<Utc>, Duration) {
        let (at, step) = self.last.map_or((raw, Duration::zero()), |(last_raw, last_at, last_mono)| {
            let passed = mono - last_mono;
            (raw.max(last_at + passed / 2), raw - last_raw - passed)
        });
        self.last = Some((raw, at, mono));
        (at, step)
    }
}

/// `step` is seen between two ticks; a smaller one than a tick stops nothing.
fn log_step(step: Duration) {
    let step_ms = step.num_milliseconds();
    let what = if step_ms < 0 { "stepped back: instances run at half speed until it is reached again" } else { "stepped forward" };
    if step_ms.abs() > CLOCK_STEP_WARN_MS {
        warn!(step_ms, "runtime clock {what}");
    } else if step_ms.abs() >= TICK_MS {
        info!(step_ms, "runtime clock {what}");
    }
}

// ---------------------------------------------------------------- late data

/// Late data of one instrument is one episode until it was in time for so long.
const LATE_EPISODE: Duration = Duration::minutes(1);

/// Finds market data that comes too late to trade on. A connection that does
/// not keep up delivers everything, at the usual rate and ever later: judged by
/// its arrival a book is fresh, and shows the market of half a minute ago. Data
/// from the future is no better: then our clock or its offset is wrong, and
/// nobody knows how late the data is.
///
/// Every late event is dropped at once. The alarm waits until the lateness has
/// lasted `limit` (`stale_ms`) by the venue times of the late events themselves,
/// with no event of the same kind in time between them: a connection that falls
/// behind delivers everything late, so it lasts; a single old print (Coinbase
/// sends one with a venue time minutes old several times a day) or a burst of
/// them at one moment does not. Measured by time and not by count, the rule is
/// the same for a quiet instrument and a busy one, and it is the time the data
/// may be stale before an instrument counts as stale anyway.
#[derive(Debug, Default)]
struct Late {
    /// Last late print per instrument. The spot feeds stamp a book with its
    /// arrival; what they know of the delay is the venue time of the prints on
    /// the same socket.
    prints: BTreeMap<InstrumentId, (DateTime<Utc>, Duration)>,
    /// Since when prints (`false`) or books (`true`) of an instrument come late,
    /// without one of the same kind in time. A spot book is stamped on arrival,
    /// so it is never late itself, and no sign that the prints are in time again.
    since: BTreeMap<(InstrumentId, bool), DateTime<Utc>>,
    /// Last late event of the episode, and whether it was told.
    last: BTreeMap<InstrumentId, (DateTime<Utc>, bool)>,
}

impl Late {
    /// How far `event`, received at venue time `now`, is behind (or ahead, below
    /// zero), if by more than `limit`; with `true` when that is to be told now,
    /// once an episode. A late print stands for `limit` or until the next one in
    /// time.
    fn check(&mut self, event: &MdEvent, now: DateTime<Utc>, limit: Duration) -> Option<(Duration, bool)> {
        let id = &event.instrument;
        let own = Some(now - event.ts_exchange).filter(|behind| behind.abs() > limit);
        let books = match event.payload {
            MdPayload::Trade(_) => false,
            MdPayload::Book(_) | MdPayload::Bbo(_) => true,
            _ => return None,
        };
        let episode = match self.last.get(id) {
            Some((last, told)) if now - *last <= LATE_EPISODE => *told,
            _ => {
                self.since.retain(|(of, _), _| of != id);
                false
            }
        };
        if own.is_some() {
            self.since.entry((id.clone(), books)).or_insert(now);
        } else {
            self.since.remove(&(id.clone(), books));
        }
        let behind = match event.payload {
            MdPayload::Trade(_) => {
                if let Some(behind) = own {
                    self.prints.insert(id.clone(), (now, behind));
                } else {
                    self.prints.remove(id);
                }
                own
            }
            MdPayload::Book(_) | MdPayload::Bbo(_) => {
                own.or_else(|| self.prints.get(id).filter(|(at, _)| now - *at <= limit).map(|(_, behind)| *behind))
            }
            _ => None,
        }?;
        let lasted = self.since.get(&(id.clone(), books)).is_some_and(|since| own.is_some() && now - *since >= limit);
        let tell = lasted && !episode;
        self.last.insert(id.clone(), (now, episode || tell));
        Some((behind, tell))
    }
}

// ---------------------------------------------------------------- feed

/// One host input, stamped once for all instances.
#[derive(Debug, Clone)]
pub struct Msg {
    /// Runtime clock: exchange time as far as the venue offset is known.
    pub at: DateTime<Utc>,
    /// [`HostClock::mono`] at receipt.
    pub mono: DateTime<Utc>,
    /// `None` = clock tick.
    pub event: Option<Arc<MdEvent>>,
}

/// Feed side of one instance.
#[derive(Debug, Clone)]
pub struct Route {
    wants: Wants,
    tx: mpsc::Sender<Msg>,
    lagged: Arc<AtomicBool>,
}

impl Route {
    fn wants(&self, event: &MdEvent) -> bool {
        let stream = match &event.payload {
            MdPayload::Gap(gap) => Some(gap.stream),
            _ => event.stream(),
        };
        self.wants.get(&event.instrument).zip(stream).is_some_and(|(all, s)| all.contains(&s))
    }

    /// Hands the message over without waiting. When the queue is full the
    /// instance gets nothing more until it has resynced.
    pub fn send(&self, msg: &Msg) {
        if msg.event.as_ref().is_some_and(|e| !self.wants(e)) || self.lagged.load(Ordering::SeqCst) {
            return;
        }
        if let Err(mpsc::error::TrySendError::Full(_)) = self.tx.try_send(msg.clone()) {
            self.lagged.store(true, Ordering::SeqCst);
        }
    }
}

/// An open subscription.
pub struct VenueFeed {
    pub source: Arc<dyn MarketData>,
    pub rx: mpsc::Receiver<MdEvent>,
}

/// Runtime clock of a tick: the wall clock corrected by the smallest venue
/// offset, so a tick is never ahead of any venue's events.
#[must_use]
pub fn tick_at<'a>(clock: &HostClock, venues: impl IntoIterator<Item = &'a VenueId>, health: &Health) -> DateTime<Utc> {
    clock.wall() + venues.into_iter().map(|v| health.offset(v)).min().unwrap_or_else(Duration::zero)
}

/// Feeds every route until a venue closes its stream; returns that venue.
/// Without venues (every instance blocked) it only ticks, forever.
pub async fn run_feed(venues: Vec<VenueFeed>, routes: Vec<Route>, clock: HostClock, health: Health) -> VenueId {
    let mut ids = Vec::new();
    let mut streams: Vec<BoxStream<'static, (usize, Option<MdEvent>)>> = Vec::new();
    for (i, VenueFeed { source, mut rx }) in venues.into_iter().enumerate() {
        ids.push(source.venue().clone());
        // `select_all` forgets ended streams: mark the end.
        let events = stream::poll_fn(move |cx| rx.poll_recv(cx)).map(move |e| (i, Some(e)));
        streams.push(events.chain(stream::once(async move { (i, None) })).boxed());
    }
    let live = !streams.is_empty();
    let mut events = stream::select_all(streams);
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(TICK_MS.unsigned_abs()));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut ticks = Stamps::default();
    let mut venues: Vec<Stamps> = ids.iter().map(|_| Stamps::default()).collect();
    loop {
        let msg = tokio::select! {
            Some((i, event)) = events.next(), if live => {
                let Some(event) = event else { return ids[i].clone() };
                let mono = clock.mono();
                let (at, _) = venues[i].next(event.ts_local + health.offset(&ids[i]), mono);
                Msg { at, mono, event: Some(Arc::new(event)) }
            }
            _ = tick.tick() => {
                let mono = clock.mono();
                let (at, step) = ticks.next(tick_at(&clock, &ids, &health), mono);
                log_step(step);
                Msg { at, mono, event: None }
            }
        };
        for route in &routes {
            route.send(&msg);
        }
    }
}

// ---------------------------------------------------------------- storage

/// Something an instance did that must reach the database, in order. The
/// journal keeps it as one line until it is stored (LAT-09e).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Write {
    /// Engine events of one step with the current views of what they touched;
    /// stored in one transaction.
    Exec { events: Vec<ExecEvent>, orders: Vec<OrderView>, positions: Vec<Position> },
    /// A written-ahead order that never reached the paper engine.
    Reject { client_id: String, reason: String, at: DateTime<Utc> },
    RiskDay(RiskDay),
    /// State the next start goes on from ([`Saved`]).
    Snapshot { at: DateTime<Utc>, data: Value },
    /// One minute of the equity curve.
    Equity(EquityPoint),
    Markouts(Vec<Markout>),
    /// Line of the instance's event log.
    Event { at: DateTime<Utc>, kind: String, detail: Value },
}

/// Storage of one instance.
#[async_trait]
pub trait Storage: Send {
    /// Stores one step's orders, all or none, before they are executed.
    async fn write_ahead(&mut self, orders: &[OrderRequest], now: DateTime<Utc>) -> Result<(), IntentError>;

    /// Stores one result. With `retry`, an earlier attempt failed but may have
    /// been committed all the same: it must not be stored twice.
    async fn save(&mut self, write: &Write, retry: bool) -> Result<(), String>;

    /// Waits until every result `save` took is in the database. A storage that
    /// stores in `save` itself has nothing to wait for.
    ///
    /// # Errors
    /// How many results are not stored and why.
    async fn settle(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// Whether a file has every result `save` took that is not in the database:
    /// the next start stores them from it.
    fn keeps_unsaved(&self) -> bool {
        false
    }

    /// Makes the results `save` took since the last call durable (one write
    /// for all of them, LAT-09e); the runner calls it at the end of each flush.
    fn sync(&mut self) {}
}

/// [`Storage`] in `tm_*` (account `st:<instance>`) and `st_events`.
///
/// What must not be stored twice goes through [`Self::exclusive`]: an attempt
/// given up on may still commit later (2026-12-17: two fills stored twice), so
/// its retry waits for the end of it before looking for its rows (F3-36).
#[derive(Debug, Clone)]
pub struct PgStorage {
    db: Db,
    instance: String,
    account: String,
    generation: u64,
}

impl PgStorage {
    #[must_use]
    pub fn new(db: impl Into<Db>, instance: &str, generation: u64) -> Self {
        Self { db: db.into(), instance: instance.to_owned(), account: store::account_id(instance), generation }
    }

    /// A transaction that holds the lock of the account until it ends. An
    /// attempt whose COMMIT was sent has the lock, so whoever gets it next sees
    /// its rows; one given up on earlier is rolled back.
    ///
    /// The lock is a statement of its own, not part of the BEGIN: sqlx rolls
    /// back a transaction dropped while it waits only once the BEGIN is through.
    async fn exclusive(&self) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        let mut tx = self.db.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1, hashtext($2))").bind(SAVE_LOCK).bind(&self.account).execute(&mut *tx).await?;
        Ok(tx)
    }

    async fn stored(&self, tx: &mut PgConnection, client_id: &str, ts: DateTime<Utc>, detail: String) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM tm_events WHERE account = $1 AND client_id = $2 AND ts = $3 AND detail = $4::jsonb)",
        )
        .bind(&self.account)
        .bind(client_id)
        .bind(ts)
        .bind(detail)
        .fetch_one(tx)
        .await
    }

    async fn event_stored(&self, tx: &mut PgConnection, at: DateTime<Utc>, kind: &str, detail: &Value) -> Result<bool, sqlx::Error> {
        let generation = i64::try_from(self.generation).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
        let detail = serde_json::to_string(detail).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM st_events WHERE instance = $1 AND generation = $2 AND ts = $3 AND kind = $4 \
             AND detail = $5::jsonb)",
        )
        .bind(&self.instance)
        .bind(generation)
        .bind(at)
        .bind(kind)
        .bind(detail)
        .fetch_one(tx)
        .await
    }

    /// Stores one result; with `retry` one that is in the database already
    /// is not stored again (every kind is either checked or idempotent).
    ///
    /// # Errors
    /// On any database error.
    pub(crate) async fn try_save(&self, write: &Write, retry: bool) -> Result<(), sqlx::Error> {
        match write {
            Write::Exec { events, orders, positions } => {
                let Some(first) = events.first() else { return Ok(()) };
                let mut tx = self.exclusive().await?;
                // One transaction: one event stored means all of them are.
                if retry {
                    let detail = serde_json::to_string(first).map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
                    if self.stored(&mut tx, &first.client_id, first.ts, detail).await? {
                        return Ok(());
                    }
                }
                tm::record_on(&mut tx, &self.account, events, orders, positions).await?;
                tx.commit().await
            }
            Write::Reject { client_id, reason, at } => {
                let mut tx = self.exclusive().await?;
                // One transaction: the event proves the update.
                if retry && self.stored(&mut tx, client_id, *at, json!({ "reason": reason }).to_string()).await? {
                    return Ok(());
                }
                tm::record_reject_on(&mut tx, &self.account, client_id, reason, *at).await?;
                tx.commit().await
            }
            Write::RiskDay(day) => {
                let mut tx = self.db.begin().await?;
                store::save_risk_day(&mut *tx, &self.account, day).await?;
                tx.commit().await
            }
            Write::Snapshot { at, data } => {
                let snapshot = Snapshot { generation: self.generation, ts: *at, data: data.clone() };
                let mut tx = self.db.begin().await?;
                let newest = store::save_snapshot(&mut *tx, &self.instance, &snapshot).await?;
                tx.commit().await?;
                if !newest {
                    error!(instance = %self.instance, generation = self.generation, "snapshot not stored: a newer run owns this instance");
                }
                Ok(())
            }
            Write::Equity(point) => {
                let mut tx = self.db.begin().await?;
                store::save_equity(&mut *tx, &self.instance, point).await?;
                tx.commit().await
            }
            Write::Markouts(all) => {
                let mut tx = self.db.begin().await?;
                for m in all {
                    store::save_markout(&mut *tx, &self.instance, m).await?;
                }
                tx.commit().await
            }
            Write::Event { at, kind, detail } => {
                let mut tx = self.exclusive().await?;
                // The same instance, run, time, kind and detail is the same event.
                if retry && self.event_stored(&mut tx, *at, kind, detail).await? {
                    return Ok(());
                }
                let row = EventRow {
                    instance: Some(self.instance.clone()),
                    generation: Some(self.generation),
                    ts: *at,
                    kind: kind.clone(),
                    detail: detail.clone(),
                };
                store::log_event(&mut *tx, &row).await?;
                tx.commit().await
            }
        }
    }
}

#[async_trait]
impl Storage for PgStorage {
    async fn write_ahead(&mut self, orders: &[OrderRequest], now: DateTime<Utc>) -> Result<(), IntentError> {
        store::write_intents(&self.db, &self.account, orders, now).await
    }

    async fn save(&mut self, write: &Write, retry: bool) -> Result<(), String> {
        self.try_save(write, retry).await.map_err(|e| e.to_string())
    }
}

/// Registers the instance and says why it must not start, if so. The first
/// registration makes it a running paper instance; later the stored lifecycle
/// and wish of the owner win.
///
/// # Errors
/// On any database error.
pub async fn admit(db: impl Into<Db>, cfg: &InstanceCfg, now: DateTime<Utc>) -> Result<Option<String>, sqlx::Error> {
    let db = db.into();
    let pool = db.pool();
    let before = store::instance(pool, &cfg.id).await?;
    store::register_instance(&db, cfg, now).await?;
    // A crash right after the registration leaves a candidate that never ran.
    if before.is_none_or(|r| r.lifecycle == Lifecycle::Candidate && r.generation == 0) {
        let mut tx = db.begin().await?;
        store::set_lifecycle(&mut *tx, &cfg.id, Lifecycle::Paper, now).await?;
        store::set_desired(&mut *tx, &cfg.id, DesiredState::Running, now).await?;
        tx.commit().await?;
    }
    let row = store::instance(pool, &cfg.id).await?.ok_or(sqlx::Error::RowNotFound)?;
    if let Some(reason) = Halts::load(pool, now).await?.reason(&cfg.id) {
        return Ok(Some(reason));
    }
    if row.lifecycle != Lifecycle::Paper {
        return Ok(Some(format!("lifecycle is {:?}", row.lifecycle).to_lowercase()));
    }
    if row.desired == DesiredState::Stopped {
        return Ok(Some("stopped by the owner".into()));
    }
    let day = tm::load(pool, &store::account_id(&cfg.id), now.date_naive()).await?.day;
    Ok(day.and_then(|d| d.lock).map(|l| format!("locked until {}: {}", l.until.format("%F %H:%M UTC"), l.reason)))
}

// ---------------------------------------------------------------- runner

#[derive(Debug)]
enum CaptureState {
    Off,
    On(Capture),
    Done,
    Failed,
}

impl CaptureState {
    const fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On(_) => "on",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug)]
struct Pending {
    write: Write,
    retry: bool,
}

#[derive(Debug, Default)]
struct Counters {
    orders: u64,
    fills: u64,
    refused: u64,
    stale: u64,
    lags: u64,
    /// Touched orders whose view the engine no longer had (F3-35).
    lost_views: u64,
}

/// What [`launch`] needs for one instance.
pub struct Spec {
    pub planned: Planned,
    /// Just created, not started.
    pub core: InstanceCore,
    pub generation: u64,
    /// Stats of the earlier runs, see [`super::restore::Start`].
    pub stats: Option<Totals>,
    /// Only deals with the position of a killed instance, never trades.
    pub closing: Option<ClosingOnly>,
    pub storage: Box<dyn Storage>,
    pub capture: Option<Capture>,
    pub clock: HostClock,
    /// Capacity of the input queue.
    pub queue: usize,
    /// Shared by all instances.
    pub portfolio: Portfolio,
    pub desk: Desk,
    pub health: Health,
}

/// The host's ends of one running instance.
pub struct Handle {
    pub route: Route,
    /// Stop, kill and the like; taken before market data.
    pub control: mpsc::Sender<InputKind>,
    pub status: watch::Receiver<Arc<StInstanceDto>>,
}

/// Why a position cannot be closed right now.
enum Obstacle {
    NotTrading(Trouble),
    /// After a restart nobody knows the price before the first book.
    NoBook,
}

/// What keeps a kill from closing.
#[derive(Debug, Default)]
struct Hindered {
    /// Nothing that is left can be closed until its venue trades it again.
    stuck: Option<String>,
    /// Instruments without a fresh book.
    unseen: Vec<String>,
    /// Told already, until it can be closed.
    told: BTreeSet<InstrumentId>,
}

/// The task of one instance.
pub struct Runner {
    cfg: InstanceCfg,
    core: InstanceCore,
    storage: Box<dyn Storage>,
    rx: mpsc::Receiver<Msg>,
    control: mpsc::Receiver<InputKind>,
    lagged: Arc<AtomicBool>,
    clock: HostClock,
    stale_after: Duration,
    watch: StaleWatch,
    late: Late,
    capture: CaptureState,
    backlog: VecDeque<Pending>,
    /// Monotonic time of the last failed write of an outage.
    failed_at: Option<DateTime<Utc>>,
    risk_day: Option<RiskDay>,
    /// Version of the strategy, part of its snapshots.
    version: u32,
    /// Last snapshot of the strategy: it outlives the strategy itself.
    memory: Option<Value>,
    remembered: Option<DateTime<Utc>>,
    /// Executions since the last snapshot.
    executed: bool,
    portfolio: Member,
    desk: Desk,
    enforcer: Enforcer,
    closing: Option<ClosingOnly>,
    hindered: Hindered,
    /// State and reason of a run that only closes, as last told.
    shown: Option<(&'static str, String)>,
    health: Health,
    /// Instruments in trouble, as last written to the event log.
    troubles: BTreeMap<InstrumentId, Trouble>,
    funding: FundingWatch,
    stats: Stats,
    /// The portfolio has not seen the account as it is now.
    unreported: bool,
    state: State,
    count: Counters,
    /// Order path latency (F3-31).
    latency: Latency,
    /// Monotonic time the feed received the market event being handled.
    received: Option<DateTime<Utc>>,
    /// Fields that never change are filled once.
    status: StInstanceDto,
    published: Option<DateTime<Utc>>,
    status_tx: watch::Sender<Arc<StInstanceDto>>,
}

/// Status of an instance without a task.
#[must_use]
pub fn blocked(cfg: &InstanceCfg, reason: String, now: DateTime<Utc>) -> StInstanceDto {
    StInstanceDto {
        id: cfg.id.clone(),
        strategy: cfg.strategy.clone(),
        params_hash: store::params_hash(&cfg.strategy, &cfg.params),
        state: "blocked".into(),
        reason: Some(reason),
        instruments: cfg.instruments.iter().map(ToString::to_string).collect(),
        deposit: to_f64(cfg.deposit),
        capture: "off".into(),
        updated_at: now,
        ..StInstanceDto::default()
    }
}

/// Like [`blocked`], with what the instance left open.
#[must_use]
pub fn blocked_holding(cfg: &InstanceCfg, reason: String, held: &Held, now: DateTime<Utc>) -> StInstanceDto {
    StInstanceDto {
        equity: to_f64(held.equity),
        unrealized: to_f64(held.unrealized),
        positions: held.positions.iter().map(position_dto).collect(),
        ..blocked(cfg, reason, now)
    }
}

fn position_dto(p: &Position) -> StPositionDto {
    StPositionDto {
        instrument: p.instrument.to_string(),
        qty: to_f64(p.qty),
        avg_entry: to_f64(p.avg_entry),
        realized: to_f64(p.realized),
        fees: to_f64(p.fees),
        funding: to_f64(p.funding),
    }
}

/// Wires one instance; the caller spawns [`Runner::run`].
#[must_use]
pub fn launch(spec: Spec) -> (Runner, Handle) {
    let Spec { planned: Planned { cfg, wants }, core, generation, stats, closing, storage, capture, clock, queue, portfolio, desk, health } =
        spec;
    let (tx, rx) = mpsc::channel(queue);
    let (control_tx, control) = mpsc::channel(16);
    let lagged = Arc::new(AtomicBool::new(false));
    let status = StInstanceDto { generation, state: "created".into(), reason: None, ..blocked(&cfg, String::new(), clock.wall()) };
    let (status_tx, status_rx) = watch::channel(Arc::new(status.clone()));
    let stale_after = Duration::milliseconds(cfg.stale_ms.into());
    let mut enforcer = Enforcer::new(&cfg.id, generation, cfg.on_kill);
    enforcer.told(core.account());
    let runner = Runner {
        state: core.state().clone(),
        // The config was built once already, see [`Planned::new`].
        version: registry::build(&cfg).map_or(0, |s| s.meta().version),
        enforcer,
        closing,
        hindered: Hindered::default(),
        shown: None,
        portfolio: portfolio.join(&cfg.id),
        desk,
        health,
        troubles: BTreeMap::new(),
        funding: FundingWatch::default(),
        stats: Stats::new(&cfg, &core, stats),
        unreported: true,
        cfg,
        core,
        storage,
        rx,
        control,
        lagged: Arc::clone(&lagged),
        clock,
        stale_after,
        watch: StaleWatch::new(stale_after),
        late: Late::default(),
        capture: capture.map_or(CaptureState::Off, CaptureState::On),
        backlog: VecDeque::new(),
        failed_at: None,
        risk_day: None,
        memory: None,
        remembered: None,
        executed: false,
        count: Counters::default(),
        latency: Latency::default(),
        received: None,
        status,
        published: None,
        status_tx,
    };
    (runner, Handle { route: Route { wants, tx, lagged }, control: control_tx, status: status_rx })
}

impl Runner {
    /// Runs until [`InputKind::Stop`] arrives or the feed ends, then closes the
    /// capture and the event log.
    pub async fn run(mut self) {
        let mut halts = self.desk.subscribe();
        self.enforce().await;
        if self.closing.is_none() {
            self.input(self.core.now(), InputKind::Start { warmup: false }).await;
            self.enforce().await;
        }
        self.remember(false).await;
        self.tell().await;
        self.publish(true);
        let mut controlled = true;
        let mut stop_by: Option<DateTime<Utc>> = None;
        loop {
            if stop_by.is_some_and(|t| self.settled() || self.clock.mono() >= t) {
                break;
            }
            if self.lagged.load(Ordering::SeqCst) {
                self.resync().await;
            }
            tokio::select! {
                biased;
                kind = self.control.recv(), if controlled => match kind {
                    Some(kind) => {
                        if kind == InputKind::Stop {
                            stop_by = Some(self.clock.mono() + Duration::milliseconds(STOP_WAIT_MS));
                            self.memorize();
                        }
                        self.input(self.core.now(), kind).await;
                    }
                    None => controlled = false,
                },
                // `self.desk` keeps the sender alive.
                _ = halts.changed() => {}
                msg = self.rx.recv() => if let Some(msg) = msg {
                    self.message(msg).await;
                } else {
                    if stop_by.is_none() {
                        self.memorize();
                        self.input(self.core.now(), InputKind::Stop).await;
                    }
                    break;
                },
            }
            self.enforce().await;
            self.remember(false).await;
            self.tell().await;
            self.publish(false);
        }
        self.finish().await;
    }

    /// Takes the state of the strategy while there is one.
    fn memorize(&mut self) {
        match catch_unwind(AssertUnwindSafe(|| self.core.snapshot())) {
            Ok(Some(state)) => self.memory = Some(state),
            Ok(None) => {}
            Err(_) => error!(instance = %self.cfg.id, "the strategy panicked in its snapshot; the last one is kept"),
        }
    }

    /// Stores what a restart needs, behind the results it belongs to: every 10 s
    /// and right after an execution.
    async fn remember(&mut self, force: bool) {
        let now = self.clock.mono();
        let due = self.remembered.is_none_or(|t| now - t >= Duration::milliseconds(SNAPSHOT_EVERY_MS));
        if !(force || due || self.executed) {
            return;
        }
        self.remembered = Some(now);
        self.executed = false;
        self.memorize();
        let mut saved = Saved::new(&self.cfg, self.version, self.memory.clone(), self.core.account(), self.stats.totals());
        if let Some(closing) = &self.closing {
            let Some(kept) = closing.keep(saved) else { return };
            saved = kept;
        }
        // Only the latest counts: an outage must not pile them up.
        self.backlog.retain(|p| !matches!(p.write, Write::Snapshot { .. }));
        self.queue(Write::Snapshot { at: self.core.now(), data: json!(saved) });
        self.flush(false).await;
    }

    /// Nothing is left to wait for before the end.
    fn settled(&self) -> bool {
        self.open_orders() == 0 && !self.enforcer.is_closing(self.core.account())
    }

    /// Reports the account, then does what the kill switch asks for.
    async fn enforce(&mut self) {
        loop {
            if std::mem::take(&mut self.unreported) {
                if let Some(day) = self.portfolio.report(self.core.account(), self.core.now()) {
                    self.desk.lock_day(day);
                }
            }
            self.enforcer.observe(&self.core, &self.desk);
            self.look_at_positions();
            let Some(kind) = self.enforcer.next(&self.core, &self.desk, self.clock.mono()) else { return };
            info!(instance = %self.cfg.id, input = ?kind, "kill switch");
            self.input(self.core.now(), kind).await;
            self.publish(true);
        }
    }

    /// Why the kill cannot close its position in `id` right now, if so. A run
    /// that traded until the kill has prices and does not wait; the engine takes
    /// its order for an instrument that is only halted.
    fn obstacle(&self, id: &InstrumentId) -> Option<Obstacle> {
        let only = self.closing.is_some();
        match self.health.trouble(id) {
            Some(t @ Trouble::NotTrading(s)) if only || s != InstrumentStatus::Halted => Some(Obstacle::NotTrading(t)),
            _ if only && !self.core.is_fresh(id) => Some(Obstacle::NoBook),
            _ => None,
        }
    }

    /// Finds the positions a kill has to leave open for now, so that it does not
    /// try in vain, and tells once about those no order can close.
    fn look_at_positions(&mut self) {
        let open = if self.enforcer.must_close() { open_positions(self.core.account()) } else { Vec::new() };
        let (mut held_back, mut stuck, mut unseen) = (BTreeSet::new(), Vec::new(), Vec::new());
        for (id, qty) in &open {
            match self.obstacle(id) {
                None => continue,
                Some(Obstacle::NoBook) => unseen.push(id.to_string()),
                Some(Obstacle::NotTrading(trouble)) => {
                    stuck.push(format!("{id}: {trouble}"));
                    if self.hindered.told.insert(id.clone()) {
                        let why = format!("killed, but {qty} of {id} cannot be closed: {trouble}");
                        self.desk.left(&self.cfg.id, Some(self.status.generation), &why);
                    }
                }
            }
            held_back.insert(id.clone());
        }
        self.hindered.told.retain(|id| held_back.contains(id));
        self.hindered.stuck = (!stuck.is_empty() && stuck.len() == open.len()).then(|| format!("its position cannot be closed, {}", stuck.join(", ")));
        self.hindered.unseen = unseen;
        self.enforcer.hold_back(held_back);
    }

    /// State and reason of a run that only closes.
    fn closing_state(&self) -> (&'static str, String) {
        let flat = open_positions(self.core.account()).is_empty();
        if self.enforcer.killed().is_none() {
            let left = if flat { "" } else { "its position stays and is only valued; " };
            return ("stopped", format!("the kill is cleared: {left}it trades again after a restart of the host"));
        }
        if flat {
            return ("stopped", "killed, its position is closed; it trades again once the kill is cleared and the host restarted".into());
        }
        if !self.enforcer.must_close() {
            return ("stopped", "killed, on_kill is hold: its position stays and is only valued".into());
        }
        if let Some(why) = &self.hindered.stuck {
            return ("stuck", why.clone());
        }
        let unseen = &self.hindered.unseen;
        ("closing", if unseen.is_empty() { "killed, closing its position".into() } else { format!("killed, waits for a fresh book of {}", unseen.join(", ")) })
    }

    /// Writes a change of [`Self::closing_state`] to the log, once.
    async fn tell(&mut self) {
        if self.closing.is_none() || *self.core.state() != State::Created {
            return;
        }
        let now = self.closing_state();
        if self.shown.as_ref() == Some(&now) {
            return;
        }
        let (state, reason) = &now;
        info!(instance = %self.cfg.id, state, reason, "only closing");
        self.queue(Write::Event { at: self.core.now(), kind: "state".into(), detail: json!({ "type": state, "reason": reason }) });
        self.shown = Some(now);
        self.flush(false).await;
        self.publish(true);
    }

    fn open_orders(&self) -> usize {
        self.core.account().exec().open_orders().len()
    }

    async fn message(&mut self, msg: Msg) {
        if self.clock.mono() - msg.mono > self.stale_after {
            // A slow database can hold us up without filling the queue.
            self.resync().await;
            return;
        }
        for instrument in self.watch.check(msg.mono) {
            self.count.stale += 1;
            let reason = format!("no quotes for {} ms", self.cfg.stale_ms);
            self.input(msg.at, InputKind::Stale { instrument, reason }).await;
        }
        // Before any print or book that follows the change.
        for (instrument, status) in self.status_changes() {
            self.input(msg.at, InputKind::Status { instrument, status }).await;
        }
        if msg.event.as_ref().is_some_and(|event| self.too_late(event)) {
            return;
        }
        let kind = if let Some(event) = msg.event {
            self.received = Some(msg.mono);
            self.watch.observe(&event, msg.mono);
            self.funding.observe(&event);
            InputKind::Market(Arc::unwrap_or_clone(event))
        } else {
            self.unreported = true;
            self.check_health();
            InputKind::Tick
        };
        self.input(msg.at, kind).await;
    }

    /// Quotes and prints older than `stale_ms` at their arrival are dropped as if
    /// they had not come; without any in time the instrument goes stale. The
    /// time of arrival is the one of the event, not the message's: after a step
    /// back of the wall clock that one runs ahead for a while ([`Stamps`]).
    fn too_late(&mut self, event: &MdEvent) -> bool {
        let received = event.ts_local + self.health.offset(&event.instrument.venue);
        let Some((behind, tell)) = self.late.check(event, received, self.stale_after) else { return false };
        if tell {
            let (ms, id) = (behind.num_milliseconds(), &event.instrument);
            let why = if ms > 0 {
                format!("{id}: market data comes {ms} ms late and is not used")
            } else {
                format!("{id}: market data is {} ms ahead of our clock, whose offset must be wrong; it is not used", -ms)
            };
            self.desk.late(&self.cfg.id, self.status.generation, &why);
        }
        true
    }

    /// Writes trouble to the event log, one line per episode, and funding that
    /// nobody could book. The orders are checked in [`Self::screen`].
    fn check_health(&mut self) {
        let at = self.core.now();
        for id in self.cfg.instruments.clone() {
            let (kind, trouble) = match (self.troubles.get(&id).copied(), self.health.trouble(&id)) {
                (Some(old), Some(new)) if old.same_kind(new) => continue,
                (_, Some(new)) => {
                    self.troubles.insert(id.clone(), new);
                    ("trouble", new)
                }
                (Some(old), None) => {
                    self.troubles.remove(&id);
                    ("trouble_over", old)
                }
                (None, None) => continue,
            };
            warn!(instance = %self.cfg.id, instrument = %id, kind, %trouble, "orders may only reduce while in trouble");
            let detail = json!({ "instrument": id.to_string(), "why": trouble.to_string() });
            self.queue(Write::Event { at, kind: kind.into(), detail });
        }
        for missed in self.funding.check(self.core.account(), at) {
            warn!(instance = %self.cfg.id, instrument = %missed.instrument, qty = %missed.qty, "funding not booked: no predicted rate was seen");
            let detail = json!({ "instrument": missed.instrument.to_string(), "settled_at": missed.at, "qty": missed.qty });
            self.queue(Write::Event { at, kind: "funding_unknown".into(), detail });
        }
    }

    /// Instruments whose status at the venue is not the one the core knows.
    fn status_changes(&self) -> Vec<(InstrumentId, InstrumentStatus)> {
        let exec = self.core.account().exec();
        let changed = |id: &InstrumentId| {
            let now = if let Some(Trouble::NotTrading(s)) = self.health.trouble(id) { s } else { InstrumentStatus::Trading };
            (exec.instrument(id)?.status != now).then(|| (id.clone(), now))
        };
        self.cfg.instruments.iter().filter_map(changed).collect()
    }

    /// Forgets the queue and distrusts every instrument until its next book.
    /// The flag is cleared before the `Stale` inputs, so whatever the feed
    /// dropped is always followed by one.
    async fn resync(&mut self) {
        let mut dropped = 0_u64;
        while self.rx.try_recv().is_ok() {
            dropped += 1;
        }
        self.lagged.store(false, Ordering::SeqCst);
        self.count.lags += 1;
        warn!(instance = %self.cfg.id, dropped, "instance fell behind the feed; resyncing");
        let at = self.core.now();
        for instrument in self.cfg.instruments.clone() {
            self.input(at, InputKind::Stale { instrument, reason: "lagged".into() }).await;
        }
        self.queue(Write::Event { at, kind: "lag".into(), detail: json!({ "dropped": dropped }) });
    }

    /// One input through the core, with every order stored before it executes.
    async fn input(&mut self, at: DateTime<Utc>, kind: InputKind) {
        if matches!(&self.capture, CaptureState::On(c) if c.is_full(self.core.now())) {
            self.close_capture();
        }
        let input = Input { at, kind };
        if matches!(self.capture, CaptureState::On(_)) {
            self.capture(&Frame::Input(input.clone()));
        }
        // Receive -> decision -> send of a market event that sends orders (F3-31).
        let received = if matches!(input.kind, InputKind::Market(_)) { self.received.take() } else { None };
        self.stats.before(&input, &self.core);
        let started = self.clock.mono();
        let mut step = self.core.step(input);
        let mut timing = received.map(|r| (r, started, self.clock.mono()));
        let mut rejects = false;
        loop {
            let out = match step {
                Ok(out) => out,
                Err(e) => {
                    error!(instance = %self.cfg.id, error = %e, "step protocol broken");
                    break;
                }
            };
            self.stats.after(&out, &self.core);
            self.collect(&out, rejects);
            self.flush(false).await;
            if out.intents.is_empty() {
                break;
            }
            let (passed, refused) = self.screen(out.intents);
            let stored;
            (stored, rejects) = if passed.is_empty() { (Ok(()), false) } else { self.write_ahead(&passed).await };
            let error = stored.clone().err();
            self.capture(&if refused.is_empty() { Frame::Storage(error) } else { Frame::Screened { refused: refused.clone(), error } });
            step = self.core.resume_screened(&refused, stored);
            if let Some((received, started, decided)) = timing.take() {
                let sent = self.clock.mono();
                self.latency.record(Sample::new(received, started, decided, sent), sent);
            }
        }
        if let Some(detail) = self.latency.report(self.clock.mono()) {
            self.report_latency(detail);
        }
        let account = self.core.account();
        if self.risk_day.as_ref() != Some(account.risk_day()) {
            let day = account.risk_day().clone();
            self.risk_day = Some(day.clone());
            self.queue(Write::RiskDay(day));
        }
        for point in self.stats.take_points() {
            self.queue(Write::Equity(point));
        }
        let markouts = self.stats.take_markouts();
        if !markouts.is_empty() {
            self.queue(Write::Markouts(markouts));
        }
        if *self.core.state() != self.state {
            self.state = self.core.state().clone();
            info!(instance = %self.cfg.id, state = ?self.state, "state changed");
            self.queue(Write::Event { at: self.core.now(), kind: "state".into(), detail: json!(self.state) });
            self.publish(true);
        }
        self.flush(false).await;
    }

    /// Queues what one step or resume produced. `rejects`: a `storage` refusal
    /// may have left its order row behind.
    fn collect(&mut self, out: &StepOut, rejects: bool) {
        let at = self.core.now();
        self.unreported |= !out.intents.is_empty() || !out.executions.is_empty();
        self.count.orders += out.intents.len() as u64;
        self.count.refused += out.refused.len() as u64;
        self.count.fills += out.executions.iter().filter(|e| matches!(e.kind, ExecKind::Fill(_))).count() as u64;
        if !out.executions.is_empty() {
            self.executed = true;
            let exec = self.core.account().exec();
            let touched: BTreeSet<&str> = out.executions.iter().map(|e| e.client_id.as_str()).collect();
            let (mut orders, mut lost) = (Vec::with_capacity(touched.len()), Vec::new());
            for id in touched {
                match exec.order(id) {
                    Some(view) => orders.push(view),
                    None => lost.push(id.to_owned()),
                }
            }
            let write = Write::Exec { events: out.executions.clone(), orders, positions: exec.positions() };
            self.queue(write);
            if !lost.is_empty() {
                // Its row keeps an older state and the restore audit will refuse it.
                self.count.lost_views += lost.len() as u64;
                error!(instance = %self.cfg.id, ?lost, total = self.count.lost_views, "order views gone before their write: rows lag their events");
                self.queue(Write::Event { at, kind: "lost_order_view".into(), detail: json!({ "client_ids": lost }) });
            }
        }
        for r in &out.refused {
            let has_row = match r.code.as_str() {
                "warmup" | "stopped" | KILLED | HALTED | CLOCK | HOST_GROSS | NOT_READY => false,
                "storage" => rejects,
                _ => true,
            };
            if has_row {
                let reason = format!("{}: {}", r.code, r.reason);
                self.queue(Write::Reject { client_id: r.client_id.clone(), reason, at });
            }
        }
    }

    /// Kill switch, health of the venues and limits over all instances, order by
    /// order: what may be stored, and why the others may not.
    fn screen(&self, orders: Vec<OrderRequest>) -> (Vec<OrderRequest>, Denials) {
        let (mut passed, mut refused) = (Vec::with_capacity(orders.len()), Denials::new());
        for order in orders {
            if let Some((code, reason)) = self.denial(&order, &passed) {
                refused.insert(order.client_id, Denial { code: code.into(), reason });
            } else {
                passed.push(order);
            }
        }
        (passed, refused)
    }

    /// Code and reason if `order` must not follow the orders of its step that
    /// `passed`.
    fn denial(&self, order: &OrderRequest, passed: &[OrderRequest]) -> Option<(&'static str, String)> {
        let account = self.core.account();
        let one = std::slice::from_ref(order);
        // Holds whatever the desk says by now.
        if self.closing.is_some() && !account.reduces(order) {
            return Some((KILLED, "this run only closes a position".into()));
        }
        if let Err(reason) = self.enforcer.screen(one, account, &self.desk) {
            return Some((KILLED, reason));
        }
        if self.enforcer.must_close() {
            let wait = match self.obstacle(&order.instrument) {
                Some(Obstacle::NotTrading(trouble)) => Some(trouble.to_string()),
                Some(Obstacle::NoBook) => Some("no fresh book".into()),
                None => None,
            };
            if let Some(reason) = wait {
                return Some((NOT_READY, format!("{}: {reason}", order.instrument)));
            }
        }
        if let Err(reason) = self.health.screen(one, account) {
            let halted = matches!(self.health.trouble(&order.instrument), Some(Trouble::NotTrading(_)));
            return Some((if halted { HALTED } else { CLOCK }, reason));
        }
        // The exposure of a step is that of its orders together. What reduces
        // passes whatever the others do; the gate looks at their sum again.
        if account.reduces(order) {
            return None;
        }
        let together: Vec<OrderRequest> = passed.iter().chain(one).cloned().collect();
        self.portfolio.admit(account, &together).err().map(|reason| (HOST_GROSS, reason))
    }

    /// Stores the orders of a step. The flag says whether rows may exist
    /// although the orders are refused.
    async fn write_ahead(&mut self, orders: &[OrderRequest]) -> (Result<(), String>, bool) {
        if !self.backlog.is_empty() {
            return (Err(format!("{} earlier results are not stored yet", self.backlog.len())), false);
        }
        let now = self.core.now();
        let (reason, rows) = match tokio::time::timeout(DB_TIMEOUT, self.storage.write_ahead(orders, now)).await {
            Ok(Ok(())) => return (Ok(()), false),
            // Somebody else's rows: hands off. The journal took nothing, so
            // there is no row.
            Ok(Err(e @ (IntentError::ReusedClientId(_) | IntentError::Journal(_)))) => (e.to_string(), false),
            Ok(Err(e)) => (e.to_string(), true),
            Err(_) => ("database: timeout".to_owned(), true),
        };
        warn!(instance = %self.cfg.id, reason, orders = orders.len(), "orders not stored, refused");
        (Err(reason), rows)
    }

    fn queue(&mut self, write: Write) {
        self.backlog.push_back(Pending { write, retry: false });
    }

    /// Writes the backlog in order; after a failure waits before the next try.
    async fn flush(&mut self, force: bool) {
        let now = self.clock.mono();
        if !force && self.failed_at.is_some_and(|t| now - t < Duration::milliseconds(RETRY_EVERY_MS)) {
            return;
        }
        while let Some(next) = self.backlog.front_mut() {
            let saved = tokio::time::timeout(DB_TIMEOUT, self.storage.save(&next.write, next.retry)).await;
            if let Err(e) = saved.unwrap_or_else(|_| Err("timeout".into())) {
                next.retry = true;
                if self.failed_at.is_none() {
                    warn!(instance = %self.cfg.id, error = %e, "results not stored; new orders are refused until they are");
                }
                self.failed_at = Some(self.clock.mono());
                self.storage.sync();
                return;
            }
            self.backlog.pop_front();
        }
        self.storage.sync();
        if self.failed_at.take().is_some() {
            info!(instance = %self.cfg.id, "results stored again");
        }
    }

    fn capture(&mut self, frame: &Frame) {
        if let CaptureState::On(capture) = &mut self.capture {
            if let Err(e) = capture.push(frame) {
                error!(instance = %self.cfg.id, error = %format!("{e:#}"), "capture given up");
                self.capture = CaptureState::Failed;
            }
        }
    }

    fn close_capture(&mut self) {
        match std::mem::replace(&mut self.capture, CaptureState::Done) {
            CaptureState::On(capture) => {
                let digest = self.core.digest();
                if let Err(e) = capture.finish(&digest) {
                    error!(instance = %self.cfg.id, error = %format!("{e:#}"), "capture not finished");
                    self.capture = CaptureState::Failed;
                } else {
                    info!(instance = %self.cfg.id, digest, "capture finished");
                }
            }
            other => self.capture = other,
        }
    }

    fn report_latency(&mut self, detail: Value) {
        info!(instance = %self.cfg.id, latency = %detail, "order path latency");
        self.queue(Write::Event { at: self.core.now(), kind: "latency".into(), detail });
    }

    async fn finish(&mut self) {
        self.close_capture();
        if !self.latency.is_empty() {
            let detail = self.latency.take(self.clock.mono());
            self.report_latency(detail);
        }
        self.queue(Write::Equity(self.stats.point(self.core.account())));
        self.remember(true).await;
        let detail = json!({ "digest": self.core.digest(), "open_orders": self.open_orders() });
        self.queue(Write::Event { at: self.core.now(), kind: "stop".into(), detail });
        self.flush(true).await;
        // Results a background writer still holds (LAT-09d).
        let settled = tokio::time::timeout(SETTLE_WAIT, self.storage.settle()).await;
        if let Err(e) = settled.unwrap_or_else(|_| Err("timeout".into())) {
            if self.storage.keeps_unsaved() {
                warn!(instance = %self.cfg.id, error = %e, "results not stored before the stop: the next start stores them from the journal");
            } else {
                error!(instance = %self.cfg.id, error = %e, "results lost: the database did not take them before the stop");
            }
        }
        if !self.backlog.is_empty() {
            error!(instance = %self.cfg.id, lost = self.backlog.len(), "results lost: the database did not take them before the stop");
        }
        self.publish(true);
        info!(instance = %self.cfg.id, digest = %self.core.digest(), "instance ended");
    }

    fn publish(&mut self, force: bool) {
        let now = self.clock.mono();
        if !force && self.published.is_some_and(|t| now - t < Duration::milliseconds(PUBLISH_EVERY_MS)) {
            return;
        }
        self.published = Some(now);
        let account = self.core.account();
        let exec = account.exec();
        let (state, reason) = match self.core.state() {
            State::Created => self.shown.as_ref().map_or(("created", None), |(state, reason)| (*state, Some(reason.clone()))),
            State::Warmup => ("warmup", None),
            State::Running => ("running", self.hindered.stuck.clone()),
            State::Stopped { reason } => ("stopped", Some(reason.clone())),
        };
        let dto = StInstanceDto {
            state: state.into(),
            reason,
            locked: account.locked(),
            lock_reason: self
                .enforcer
                .killed()
                .map(str::to_owned)
                .or_else(|| account.risk_day().lock.as_ref().map(|l| l.reason.clone())),
            equity: to_f64(account.equity()),
            unrealized: to_f64(account.unrealized()),
            positions: exec.positions().iter().map(position_dto).collect(),
            open_orders: exec.open_orders().len(),
            orders: self.count.orders,
            fills: self.count.fills,
            refused: self.count.refused,
            stale_events: self.count.stale,
            lags: self.count.lags,
            unsaved_writes: self.backlog.len(),
            capture: self.capture.as_str().into(),
            digest: self.core.digest(),
            clock: Some(self.core.now()),
            updated_at: self.clock.wall(),
            ..self.status.clone()
        };
        self.status_tx.send_replace(Arc::new(dto));
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::atomic::AtomicU64;
    use std::sync::Mutex;
    use std::time::Duration as StdDuration;

    use rust_decimal_macros::dec;
    use shared_core::market::{Bbo, OrderKind, OrderStatus, StreamGap, Tif};
    use shared_core::types::{BotError, Side};

    use super::super::capture::{Caps, Header};
    use super::super::config::KillPolicy;
    use super::super::core::build_account;
    use super::super::ctx::Ctx;
    use super::super::event::Event;
    use super::super::kill::{AlarmKind, Notifier};
    use super::super::replay::replay_capture;
    use super::super::restore::StartState;
    use super::super::strategy::Strategy;
    use super::super::testkit::{self, book, btc, instrument, limit, schedules, t, Scripted};
    use super::*;

    const HOST: &str = "execution: { mode: paper }\napi: { host: 0.0.0.0, port: 1, allowed_origins: [], allowed_hosts: [] }\n\
                        instances_dir: a\nfees_dir: b\nqueue: 8\n";
    /// The default kill file is relative to the repository root, tests run in the crate.
    const RISK: &str = "risk: { max_gross_usd: 1, daily_loss_pct: 0.1, kill_file: KILL }\n";

    fn wall() -> DateTime<Utc> {
        t(0)
    }

    pub(crate) fn is_book(ev: Option<&Event>) -> bool {
        matches!(ev, Some(Event::Market(MdEvent { payload: MdPayload::Book(_), .. })))
    }

    fn is_trade(ev: Option<&Event>) -> bool {
        matches!(ev, Some(Event::Market(MdEvent { payload: MdPayload::Trade(_), .. })))
    }

    /// Own directory, removed at the end.
    pub(crate) struct TempDir(pub(crate) PathBuf);

    impl TempDir {
        pub(crate) fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let name = format!("mm-host-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst));
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn stamps_never_go_back_nor_stop_nor_run_away() {
        let mut stamps = Stamps::default();
        let ms = Duration::milliseconds;
        assert_eq!(stamps.next(t(5_000), t(0)), (t(5_000), ms(0)));
        assert_eq!(stamps.next(t(5_100), t(100)), (t(5_100), ms(0)));
        // 2 s back: half speed until the wall clock is there again, 4 s later.
        assert_eq!(stamps.next(t(3_200), t(200)), (t(5_150), ms(-2_000)));
        let mut last = t(5_150);
        for passed in (300..=4_000).step_by(100) {
            let raw = t(3_000 + passed);
            let (at, step) = stamps.next(raw, t(passed));
            assert!(at > last && at >= raw && at <= t(5_100 + passed / 2), "{passed}: {at}");
            assert_eq!(step, ms(0), "told once");
            last = at;
        }
        assert_eq!(stamps.next(t(7_300), t(4_300)), (t(7_300), ms(0)), "reached");
        // Forward at once; a second step back on the way is no trouble either.
        assert_eq!(stamps.next(t(17_400), t(4_400)), (t(17_400), ms(10_000)));
        assert_eq!(stamps.next(t(7_500), t(4_500)), (t(17_450), ms(-10_000)));
        assert_eq!(stamps.next(t(2_600), t(4_600)), (t(17_500), ms(-5_000)));
    }

    /// Database double: what it stored, in order.
    #[derive(Default)]
    pub(crate) struct Db {
        pub(crate) rows: BTreeSet<String>,
        saved: Vec<Write>,
        /// `intent <id>` / event kinds, in order of arrival.
        log: Vec<String>,
        pub(crate) down: bool,
        /// Commits, then reports an error, this many times.
        lose_answer: u32,
        tries: u32,
        /// The end finds results not stored; `true`: a file has them.
        unsettled: Option<bool>,
        /// Every call takes this long.
        slow: StdDuration,
    }

    #[derive(Clone, Default)]
    pub(crate) struct Fake(Arc<Mutex<Db>>);

    impl Fake {
        async fn work(&self) {
            let slow = self.db().slow;
            if !slow.is_zero() {
                tokio::time::sleep(slow).await;
            }
        }

        pub(crate) fn db(&self) -> std::sync::MutexGuard<'_, Db> {
            self.0.lock().unwrap()
        }

        pub(crate) fn fills(&self) -> usize {
            let fills = |w: &Write| match w {
                Write::Exec { events, .. } => events.iter().filter(|e| matches!(e.kind, ExecKind::Fill(_))).count(),
                _ => 0,
            };
            self.db().saved.iter().map(fills).sum()
        }

        fn rejects(&self) -> Vec<String> {
            let db = self.db();
            db.saved.iter().filter_map(|w| if let Write::Reject { reason, .. } = w { Some(reason.clone()) } else { None }).collect()
        }

        fn last_status(&self) -> Option<OrderStatus> {
            let db = self.db();
            db.saved.iter().rev().find_map(|w| if let Write::Exec { orders, .. } = w { orders.first().map(|o| o.status) } else { None })
        }
    }

    #[async_trait]
    impl Storage for Fake {
        async fn write_ahead(&mut self, orders: &[OrderRequest], _now: DateTime<Utc>) -> Result<(), IntentError> {
            self.work().await;
            let mut db = self.db();
            if db.down {
                return Err(IntentError::Db(sqlx::Error::PoolTimedOut));
            }
            let used: Vec<String> = orders.iter().map(|o| o.client_id.clone()).filter(|id| db.rows.contains(id)).collect();
            if !used.is_empty() {
                return Err(IntentError::ReusedClientId(used));
            }
            for o in orders {
                db.rows.insert(o.client_id.clone());
                db.log.push(format!("intent {}", o.client_id));
            }
            Ok(())
        }

        async fn save(&mut self, write: &Write, retry: bool) -> Result<(), String> {
            self.work().await;
            let mut db = self.db();
            db.tries += 1;
            if db.down {
                return Err("down".into());
            }
            if !(retry && db.saved.contains(write)) {
                db.saved.push(write.clone());
                if let Write::Exec { events, .. } = write {
                    db.log.extend(events.iter().map(|e| format!("exec {}", e.client_id)));
                }
            }
            if db.lose_answer > 0 {
                db.lose_answer -= 1;
                return Err("connection lost".into());
            }
            Ok(())
        }

        async fn settle(&mut self) -> Result<(), String> {
            self.db().unsettled.map_or(Ok(()), |_| Err("3 results not stored".into()))
        }

        fn keeps_unsaved(&self) -> bool {
            self.db().unsettled == Some(true)
        }
    }

    pub(crate) struct Rig {
        pub(crate) handle: Handle,
        pub(crate) db: Fake,
        task: tokio::task::JoinHandle<()>,
        clock: HostClock,
    }

    /// Limits nobody reaches, nothing killed.
    fn free() -> (Portfolio, Desk) {
        let limits = HostLimits { max_gross_usd: dec!(1_000_000), daily_loss_pct: dec!(1) };
        (Portfolio::new(limits), Desk::new(["probe".to_owned()].into(), Halts::default(), Notifier::default(), wall))
    }

    /// [`FakeVenue`], where everything is fine.
    fn healthy() -> Health {
        let venue = btc().venue;
        let source: Arc<dyn MarketData> = Arc::new(FakeVenue(venue.clone()));
        Health::new(BTreeMap::from([(venue, source)]), &[instrument()], 30_000)
    }

    fn wants() -> Wants {
        [(btc(), [Stream::Book, Stream::Trades].into())].into()
    }

    fn rig_with(strategy: impl Strategy + 'static, queue: usize, capture: Option<Capture>, db: Fake) -> Rig {
        let core = testkit::core(Box::new(strategy), 50);
        start(testkit::cfg(50), core, queue, capture, db, free())
    }

    /// Runner of `core`, which must have been built from `cfg`.
    pub(crate) fn start(
        cfg: InstanceCfg,
        core: InstanceCore,
        queue: usize,
        capture: Option<Capture>,
        db: Fake,
        (portfolio, desk): (Portfolio, Desk),
    ) -> Rig {
        let clock = HostClock::new(wall);
        let planned = Planned { cfg, wants: wants() };
        let storage = Box::new(db.clone());
        let spec = Spec { planned, core, generation: 1, stats: None, closing: None, storage, capture, clock, queue, portfolio, desk, health: healthy() };
        let (runner, handle) = launch(spec);
        Rig { handle, db, task: tokio::spawn(runner.run()), clock }
    }

    fn rig(strategy: impl Strategy + 'static, queue: usize) -> Rig {
        rig_with(strategy, queue, None, Fake::default())
    }

    impl Rig {
        fn msg(&self, input: Input) -> Msg {
            let event = if let InputKind::Market(e) = input.kind { Some(Arc::new(e)) } else { None };
            Msg { at: input.at, mono: self.clock.mono(), event }
        }

        /// Sends without letting the runner work.
        pub(crate) fn push(&self, input: Input) {
            self.handle.route.send(&self.msg(input));
        }

        /// Sends and waits until the runner is idle again.
        pub(crate) async fn feed(&self, input: Input) {
            self.push(input);
            settle().await;
        }

        pub(crate) fn status(&self) -> Arc<StInstanceDto> {
            Arc::clone(&self.handle.status.borrow())
        }

        pub(crate) async fn stop(self) -> (Arc<StInstanceDto>, Fake) {
            self.handle.control.send(InputKind::Stop).await.unwrap();
            for i in 0..50 {
                if self.task.is_finished() {
                    break;
                }
                self.push(tick(1_000_000 + i * 100));
                tokio::time::sleep(StdDuration::from_millis(100)).await;
            }
            self.task.await.unwrap();
            let status = Arc::clone(&self.handle.status.borrow());
            (status, self.db)
        }
    }

    pub(crate) async fn settle() {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
    }

    pub(crate) fn tick(ms: i64) -> Input {
        testkit::input(ms, InputKind::Tick)
    }

    pub(crate) fn quotes(ms: i64) -> Input {
        book(ms, dec!(100.0), dec!(100.1))
    }

    /// Buys 1 at `price` on the first book.
    fn buys_at(price: rust_decimal::Decimal) -> Scripted {
        let mut sent = false;
        Scripted::new(move |ev, ctx: &mut Ctx<'_>| {
            if is_book(ev) && !sent {
                sent = true;
                ctx.submit(limit(Side::Buy, dec!(1), price));
            }
        })
    }

    #[test]
    fn non_paper_mode_refuses_to_start() {
        let paper = format!("{HOST}{RISK}");
        HostCfg::from_yaml(&paper).unwrap();
        let live = HostCfg::from_yaml(&paper.replace("mode: paper", "mode: live")).unwrap_err();
        assert!(live.contains("must be paper"), "{live}");
        for bad in ["mode: shadow", ""] {
            HostCfg::from_yaml(&paper.replace("mode: paper", bad)).unwrap_err();
        }
        HostCfg::from_yaml(&paper.replace("execution: { mode: paper }\n", "")).unwrap_err();
    }

    #[test]
    fn host_limits_must_limit_and_the_kill_file_needs_its_directory() {
        let dir = TempDir::new();
        let file = dir.0.join("KILL").display().to_string().replace('\\', "/");
        let with = |gross: &str, loss: &str, file: &str| {
            HostCfg::from_yaml(&format!("{HOST}risk: {{ max_gross_usd: {gross}, daily_loss_pct: {loss}, kill_file: \"{file}\" }}\n"))
        };
        let risk = with("20000", "0.03", &file).unwrap().risk;
        assert_eq!(risk.limits(), HostLimits { max_gross_usd: dec!(20000), daily_loss_pct: dec!(0.03) });
        let health = |ms| HostCfg::from_yaml(&format!("{HOST}{RISK}health: {{ max_clock_offset_ms: {ms} }}\n"));
        assert_eq!(health(500).unwrap().health.max_clock_offset_ms, 500);
        assert!(health(0).unwrap_err().contains("max_clock_offset_ms"));
        assert!(with("0", "0.03", &file).unwrap_err().contains("max_gross_usd"));
        for loss in ["0", "1.01", "-0.1"] {
            assert!(with("20000", loss, &file).unwrap_err().contains("daily_loss_pct"), "{loss}");
        }
        assert!(with("20000", "0.03", &format!("{file}/no/KILL")).unwrap_err().contains("kill_file"));
    }

    #[test]
    fn instance_files_are_all_valid_or_the_host_does_not_start() {
        let dir = TempDir::new();
        let yaml = |id: &str| serde_json::to_string(&InstanceCfg { id: id.into(), ..testkit::cfg(50) }).unwrap();
        std::fs::write(dir.0.join("a.yaml"), yaml("a")).unwrap();
        std::fs::write(dir.0.join("b.yaml"), yaml("b")).unwrap();
        std::fs::write(dir.0.join("notes.txt"), "x").unwrap();
        let planned = load_instances(&dir.0).unwrap();
        assert_eq!(planned.iter().map(|p| p.cfg.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(planned[0].wants, wants());

        std::fs::write(dir.0.join("c.yaml"), yaml("a")).unwrap();
        assert!(load_instances(&dir.0).unwrap_err().contains("used twice"));
        std::fs::write(dir.0.join("c.yaml"), "id: c").unwrap();
        load_instances(&dir.0).unwrap_err();
    }

    #[test]
    fn an_instance_the_venue_cannot_serve_is_refused_alone() {
        let planned = Planned::new(testkit::cfg(50)).unwrap();
        let venue = btc().venue;
        let both = BTreeMap::from([(venue.clone(), vec![Stream::Book, Stream::Trades])]);
        assert_eq!(planned.refusal(&[instrument()], &both), None);
        assert!(planned.refusal(&[], &both).unwrap().contains("not listed"));
        let books = BTreeMap::from([(venue, vec![Stream::Book])]);
        assert!(planned.refusal(&[instrument()], &books).unwrap().contains("trades"));
        let warm = Planned { cfg: InstanceCfg { warmup_mins: 5, ..planned.cfg.clone() }, ..planned };
        assert_eq!(warm.refusal(&[instrument()], &both), None);
    }

    #[test]
    fn an_instrument_that_is_not_in_us_dollars_is_refused_by_name() {
        let planned = Planned::new(testkit::cfg(50)).unwrap();
        let streams = BTreeMap::from([(btc().venue, vec![Stream::Book, Stream::Trades])]);
        let listed = |quote: &str, settle: &str| [Instrument { quote: quote.into(), settle: settle.into(), ..instrument() }];
        // JPY-quoted, coin-settled, and a settle currency the venue left empty.
        for (quote, settle, named) in [
            ("JPY", "JPY", "quote currency \"JPY\""),
            ("USD", "BTC", "settle currency \"BTC\""),
            ("JPY", "USDT", "quote currency \"JPY\""),
            ("USDT", "", "settle currency \"\""),
        ] {
            let reason = planned.refusal(&listed(quote, settle), &streams).expect("refused");
            assert_eq!(reason, format!("instance probe: {} has {named}, which is not a USD unit", btc()));
        }
        for unit in ["USDT", "USDC", "USD", "FDUSD", "USDE"] {
            assert_eq!(planned.refusal(&listed(unit, unit), &streams), None, "{unit}");
        }
    }

    #[test]
    fn every_shipped_instance_loads_and_passes_the_currency_guard() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/strategies");
        let shipped = load_instances(&dir).unwrap();
        assert!(!shipped.is_empty());
        for planned in shipped {
            let catalog: Vec<Instrument> = planned
                .cfg
                .instruments
                .iter()
                .map(|id| {
                    // Offline: the currency is the one the symbol ends with.
                    let unit = ["USDT", "USDC", "USD"].into_iter().find(|u| id.symbol.ends_with(u));
                    let unit = unit.unwrap_or_else(|| panic!("{id}: no USD unit in the symbol"));
                    Instrument { id: id.clone(), quote: unit.into(), settle: unit.into(), ..instrument() }
                })
                .collect();
            let mut supported: BTreeMap<VenueId, Vec<Stream>> = BTreeMap::new();
            for (id, streams) in &planned.wants {
                supported.entry(id.venue.clone()).or_default().extend(streams.iter().copied());
            }
            assert_eq!(planned.refusal(&catalog, &supported), None, "{}", planned.cfg.id);
        }
    }

    #[test]
    fn one_subscription_per_venue_covers_all_instances() {
        let eth: InstrumentId = "binance_usdm:ETHUSDT:perp".parse().unwrap();
        let okx: InstrumentId = "okx_swap:BTC-USDT-SWAP:perp".parse().unwrap();
        let a: Wants = [(btc(), [Stream::Book].into()), (okx.clone(), [Stream::Bbo].into())].into();
        let b: Wants = [(btc(), [Stream::Trades].into()), (eth.clone(), [Stream::Book].into())].into();
        let subs = subscriptions([&a, &b]);
        assert_eq!(subs.len(), 2);
        let binance = &subs[&btc().venue];
        assert_eq!((&binance.instruments, &binance.streams), (&vec![btc(), eth], &vec![Stream::Book, Stream::Trades]));
        assert_eq!(subs[&okx.venue].instruments, [okx]);
    }

    #[tokio::test(start_paused = true)]
    async fn order_row_exists_before_its_first_event() {
        let rig = rig(buys_at(dec!(100.1)), 64);
        rig.feed(quotes(1)).await;
        assert_eq!(rig.db.db().log.len(), 1, "stored while the order is still on its way");
        rig.feed(quotes(60)).await;
        let log = rig.db.db().log.clone();
        let id = log[0].strip_prefix("intent ").unwrap();
        assert!(log.len() > 1 && log[1..].iter().all(|l| *l == format!("exec {id}")), "{log:?}");
        assert_eq!(rig.db.fills(), 1);
        let (status, _) = rig.stop().await;
        assert_eq!((status.state.as_str(), status.orders, status.fills), ("stopped", 1, 1));
        assert!(status.positions[0].qty > 0.0);
    }

    #[tokio::test(start_paused = true)]
    async fn equal_instances_get_equal_fills_from_one_feed() {
        let a = rig(buys_at(dec!(100.1)), 64);
        let b = rig(buys_at(dec!(100.1)), 64);
        let (tx, rx) = mpsc::channel(64);
        let venues = vec![VenueFeed { source: Arc::new(FakeVenue(btc().venue)), rx }];
        let feed = tokio::spawn(run_feed(venues, vec![a.handle.route.clone(), b.handle.route.clone()], a.clock, healthy()));
        for ms in [1, 60, 200, 350] {
            let InputKind::Market(event) = quotes(ms).kind else { unreachable!() };
            tx.send(event).await.unwrap();
            tokio::time::sleep(StdDuration::from_millis(130)).await;
        }
        drop(tx);
        assert_eq!(feed.await.unwrap(), btc().venue, "a closed venue ends the feed");
        assert_eq!((a.db.fills(), b.db.fills()), (1, 1));
        let ((a, _), (b, _)) = (a.stop().await, b.stop().await);
        assert_eq!(a.digest, b.digest);
        // Offset of the fake venue: 7 ms.
        assert!(a.clock.unwrap() > t(350));
    }

    /// Bought 1 at 99.5 after 1.5 s, the mid stays at 100.05.
    #[tokio::test(start_paused = true)]
    async fn equity_and_markouts_reach_the_storage() {
        let rig = rig(buys_at(dec!(99.5)), 64);
        rig.feed(quotes(1)).await;
        rig.feed(quotes(1_000)).await;
        rig.feed(testkit::trade(1_500, dec!(99.4), dec!(5), Side::Sell)).await;
        rig.feed(quotes(7_000)).await;
        rig.db.db().down = true;
        rig.feed(quotes(59_000)).await;
        rig.feed(quotes(61_000)).await;
        rig.db.db().down = false;
        tokio::time::sleep(StdDuration::from_millis(1_100)).await;
        rig.feed(tick(62_000)).await;
        let (status, db) = rig.stop().await;
        assert_eq!((status.fills, status.unsaved_writes), (1, 0));

        let db = db.db();
        let points: Vec<&EquityPoint> = db.saved.iter().filter_map(|w| if let Write::Equity(p) = w { Some(p) } else { None }).collect();
        assert_eq!(points.iter().map(|p| p.ts).collect::<Vec<_>>(), [t(0), t(60_000)], "the first minute and the stop");
        let last = points[1];
        assert!((last.equity - Decimal::from(10_000)).abs() < Decimal::ONE && last.equity_retail == Some(last.equity), "{last:?}");
        assert_eq!(last.detail["unattributed"], json!("0"), "{last:?}");
        let markouts = db.saved.iter().filter_map(|w| if let Write::Markouts(m) = w { Some(m) } else { None }).flatten();
        let got: Vec<_> = markouts.map(|m| (m.horizon_s, m.fill_no, m.price, m.mid, m.fill_ts)).collect();
        assert_eq!(got, [5, 30].map(|h| (h, 0, dec!(99.5), dec!(100.05), t(1_500))), "each once, the outage loses none");
        let state = db.saved.iter().rev().find_map(|w| if let Write::Snapshot { data, .. } = w { Some(data) } else { None }).unwrap();
        assert_eq!((&state["stats"]["fills"], &state["stats"]["maker_fills"]), (&json!(1), &json!(1)));
    }

    struct FakeVenue(VenueId);

    #[async_trait]
    impl MarketData for FakeVenue {
        fn venue(&self) -> &VenueId {
            &self.0
        }
        fn supported_streams(&self) -> &[Stream] {
            &Stream::ALL
        }
        async fn instruments(&self) -> Result<Vec<Instrument>, BotError> {
            Ok(vec![instrument()])
        }
        async fn server_time(&self) -> Result<DateTime<Utc>, BotError> {
            Ok(t(0))
        }
        fn clock_offset_ms(&self) -> Option<i64> {
            Some(7)
        }
        async fn subscribe(&self, _sub: Subscription) -> Result<mpsc::Receiver<MdEvent>, BotError> {
            Ok(mpsc::channel(1).1)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn events_are_stamped_with_the_venue_offset_and_filtered() {
        let (tx, mut rx) = mpsc::channel(64);
        let route = Route { wants: wants(), tx, lagged: Arc::default() };
        let (md, md_rx) = mpsc::channel(8);
        let venues = vec![VenueFeed { source: Arc::new(FakeVenue(btc().venue)), rx: md_rx }];
        let feed = tokio::spawn(run_feed(venues, vec![route], HostClock::new(wall), healthy()));
        let event = |payload| MdEvent { instrument: btc(), ts_exchange: t(10), ts_local: t(10), payload };
        let gap = |stream| event(MdPayload::Gap(StreamGap { stream, reason: "x".into() }));
        let bbo = Bbo { bid: dec!(1), bid_size: dec!(1), ask: dec!(2), ask_size: dec!(1) };
        for e in [event(MdPayload::Bbo(bbo)), gap(Stream::Mark), gap(Stream::Book)] {
            md.send(e).await.unwrap();
        }
        drop(md);
        feed.await.unwrap();
        let mut got = Vec::new();
        while let Ok(m) = rx.try_recv() {
            assert_eq!(m.at, if m.event.is_some() { t(17) } else { t(7) });
            got.extend(m.event);
        }
        assert_eq!(got.iter().map(|e| e.payload.clone()).collect::<Vec<_>>(), [gap(Stream::Book).payload]);
    }

    #[tokio::test(start_paused = true)]
    async fn overflow_makes_the_instance_stale_until_the_next_book() {
        // Tries to trade on every print.
        let strategy = Scripted::new(|ev, ctx: &mut Ctx<'_>| {
            if is_trade(ev) {
                ctx.submit(limit(Side::Buy, dec!(0.1), dec!(99.5)));
            }
        });
        let rig = rig(strategy, 4);
        let print = |ms| testkit::trade(ms, dec!(100), dec!(1), Side::Buy);
        rig.feed(quotes(1)).await;
        for ms in 2..10 {
            rig.push(quotes(ms));
        }
        assert!(rig.handle.route.lagged.load(Ordering::SeqCst));
        settle().await;
        assert!(!rig.handle.route.lagged.load(Ordering::SeqCst), "fed again after the resync");
        rig.feed(print(20)).await;
        assert_eq!(rig.db.rejects().len(), 1, "stale: no trading on the old book");
        assert!(rig.db.rejects()[0].starts_with("stale"));
        rig.feed(quotes(30)).await;
        rig.feed(print(40)).await;
        assert_eq!(rig.db.rejects().len(), 1, "fresh again");
        let (status, db) = rig.stop().await;
        assert_eq!(status.lags, 1);
        assert!(db.db().saved.iter().any(|w| matches!(w, Write::Event { kind, .. } if kind == "lag")));
    }

    #[tokio::test(start_paused = true)]
    async fn an_old_queue_is_not_traded_on() {
        let rig = rig(buys_at(dec!(100.1)), 64);
        settle().await;
        let old = rig.msg(quotes(1));
        tokio::time::sleep(StdDuration::from_secs(6)).await;
        rig.handle.route.send(&old);
        settle().await;
        assert_eq!(rig.stop().await.0.orders, 0);
    }

    /// F3-40: a database that answers, but slowly, holds the runner up until the
    /// rest of its queue is too old. That costs the queue, once, and not the
    /// instance: it takes the next book and trades on.
    #[tokio::test(start_paused = true)]
    async fn a_slow_database_costs_the_queue_but_not_the_instance() {
        let prints = Arc::new(AtomicU64::new(0));
        let seen = Arc::clone(&prints);
        let strategy = Scripted::new(move |ev, ctx: &mut Ctx<'_>| {
            if is_book(ev) {
                ctx.submit(limit(Side::Buy, dec!(0.1), dec!(99.5)));
            } else if is_trade(ev) {
                seen.fetch_add(1, Ordering::SeqCst);
            }
        });
        let rig = rig(strategy, 1_024);
        let print = |ms| testkit::trade(ms, dec!(100), dec!(1), Side::Buy);
        rig.db.db().slow = StdDuration::from_millis(300);
        for ms in 1..=200 {
            rig.push(quotes(ms));
        }
        rig.push(print(201));
        assert!(!rig.handle.route.lagged.load(Ordering::SeqCst), "the queue has room for all of it");
        tokio::time::sleep(StdDuration::from_mins(1)).await;
        let before = rig.db.db().rows.len();
        assert!((1..200).contains(&before), "{before} orders");
        assert_eq!(prints.load(Ordering::SeqCst), 0, "the print was dropped with the queue");

        rig.push(quotes(60_000));
        rig.push(print(60_001));
        tokio::time::sleep(StdDuration::from_secs(5)).await;
        assert_eq!((rig.db.db().rows.len(), prints.load(Ordering::SeqCst)), (before + 1, 1), "it goes on");
        assert_eq!(rig.stop().await.0.lags, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_hole_in_the_quotes_makes_the_instrument_stale() {
        let rig = rig(buys_at(dec!(99.5)), 64);
        rig.feed(quotes(1)).await;
        tokio::time::sleep(StdDuration::from_millis(5_100)).await;
        rig.feed(tick(5_101)).await;
        assert_eq!(rig.stop().await.0.stale_events, 1);
    }

    /// `input` as a socket delivers it that is `ms` behind the venue.
    fn behind(ms: i64, mut input: Input) -> Input {
        let InputKind::Market(event) = &mut input.kind else { panic!("market data") };
        event.ts_exchange -= Duration::milliseconds(ms);
        input
    }

    /// Counts the books it is shown.
    fn counts_books() -> (Arc<AtomicU64>, Scripted) {
        let seen = Arc::new(AtomicU64::new(0));
        let books = Arc::clone(&seen);
        (seen, Scripted::new(move |ev, _: &mut Ctx<'_>| {
            books.fetch_add(u64::from(is_book(ev)), Ordering::SeqCst);
        }))
    }

    /// 2026-12-14: for hours the books came 34 s late, at the usual rate.
    #[tokio::test(start_paused = true)]
    async fn books_that_come_too_late_are_not_shown_and_count_as_a_hole() {
        let (seen, strategy) = counts_books();
        let (portfolio, desk) = free();
        let core = testkit::core(Box::new(strategy), 50);
        let rig = start(testkit::cfg(50), core, 64, None, Fake::default(), (portfolio, desk.clone()));
        rig.feed(quotes(1)).await;
        for ms in (200..=6_000).step_by(200) {
            tokio::time::sleep(StdDuration::from_millis(200)).await;
            rig.feed(behind(34_000, quotes(ms))).await;
        }
        assert_eq!(seen.load(Ordering::SeqCst), 1, "only the one in time");
        tokio::time::sleep(StdDuration::from_millis(200)).await;
        rig.feed(behind(400, quotes(6_200))).await;
        assert_eq!(seen.load(Ordering::SeqCst), 2, "back in time");
        rig.feed(behind(-34_000, quotes(6_201))).await;
        assert_eq!(seen.load(Ordering::SeqCst), 2, "from the future: our clock is wrong");
        assert_eq!(rig.stop().await.0.stale_events, 1);
        let alarms = desk.raised();
        // The clock of the fake venue is 7 ms ahead of ours.
        assert!(alarms.len() == 1 && alarms[0].reason.contains("34007 ms late"), "told once: {alarms:?}");
    }

    /// Coinbase sends a print with a venue time minutes old several times a
    /// day. It is dropped, and there is nothing to tell.
    #[tokio::test(start_paused = true)]
    async fn a_single_old_print_is_dropped_without_an_alarm() {
        let (seen, strategy) = counts_books();
        let (portfolio, desk) = free();
        let rig = start(testkit::cfg(50), testkit::core(Box::new(strategy), 50), 64, None, Fake::default(), (portfolio, desk.clone()));
        let print = |ms| testkit::trade(ms, dec!(100), dec!(1), Side::Buy);
        let mut ms = 0;
        for old in [15, 43, 5, 30] {
            for _ in 0..30 {
                ms += 200;
                tokio::time::sleep(StdDuration::from_millis(200)).await;
                rig.feed(if ms % 400 == 0 { quotes(ms) } else { print(ms) }).await;
            }
            // Alone, and as a burst within a second.
            for n in 0..if old == 5 { 4 } else { 1 } {
                rig.feed(behind(old * 60_000 + n, print(ms + n))).await;
            }
        }
        let shown = seen.load(Ordering::SeqCst);
        rig.feed(quotes(ms + 1)).await;
        assert_eq!(seen.load(Ordering::SeqCst), shown, "the book after an old print is not trusted either");
        rig.stop().await;
        assert_eq!(desk.raised(), [], "no alarm");
    }

    /// A spot socket that falls behind: its books carry the time they arrived,
    /// only the prints say how late they are.
    #[tokio::test(start_paused = true)]
    async fn late_prints_that_last_raise_the_alarm_once() {
        let (seen, strategy) = counts_books();
        let (portfolio, desk) = free();
        let rig = start(testkit::cfg(50), testkit::core(Box::new(strategy), 50), 64, None, Fake::default(), (portfolio, desk.clone()));
        let print = |ms| testkit::trade(ms, dec!(100), dec!(1), Side::Buy);
        rig.feed(quotes(1)).await;
        let mut alarms = Vec::new();
        for ms in (100..=12_000).step_by(100) {
            tokio::time::sleep(StdDuration::from_millis(100)).await;
            rig.feed(if ms % 200 == 0 { quotes(ms) } else { behind(34_000, print(ms)) }).await;
            alarms.push(desk.raised().len());
        }
        assert_eq!(seen.load(Ordering::SeqCst), 1, "no book next to a late print is shown");
        // The first late print came at 100 ms; 5 s after it, the alarm.
        assert_eq!(alarms.iter().position(|n| *n == 1), Some(50), "{alarms:?}");
        assert_eq!(alarms.last(), Some(&1), "once");
        assert!(desk.raised()[0].reason.contains("34007 ms late"), "{:?}", desk.raised());
        rig.stop().await;
    }

    /// The spot feeds know no venue time of a book, but that of the prints on
    /// the same socket.
    #[tokio::test(start_paused = true)]
    async fn a_late_print_makes_the_books_of_its_instrument_late() {
        let (seen, strategy) = counts_books();
        let rig = rig(strategy, 64);
        let print = |ms| testkit::trade(ms, dec!(100), dec!(1), Side::Buy);
        rig.feed(quotes(1)).await;
        rig.feed(behind(34_000, print(100))).await;
        rig.feed(quotes(101)).await;
        assert_eq!(seen.load(Ordering::SeqCst), 1);
        rig.feed(print(200)).await;
        rig.feed(quotes(201)).await;
        assert_eq!(seen.load(Ordering::SeqCst), 2, "the socket has caught up");
        rig.feed(behind(34_000, print(300))).await;
        rig.feed(quotes(5_301)).await;
        assert_eq!(seen.load(Ordering::SeqCst), 3, "an old sign of it counts no longer than a quote does");
        rig.stop().await;
    }

    /// Rests an order on the first book, cancels it on the third and sends
    /// another one then.
    fn rests_then_cancels() -> Scripted {
        let mut books = 0;
        let mut id = String::new();
        Scripted::new(move |ev, ctx: &mut Ctx<'_>| {
            if is_book(ev) {
                books += 1;
                if books == 1 {
                    id = ctx.submit(limit(Side::Buy, dec!(1), dec!(99.5)));
                } else if books == 3 {
                    ctx.cancel(id.clone());
                    ctx.submit(limit(Side::Buy, dec!(1), dec!(99.4)));
                }
            }
        })
    }

    #[tokio::test(start_paused = true)]
    async fn the_host_limit_turns_down_single_orders_of_a_step() {
        // About 100 USD each at most; 160 are allowed.
        let sizes = [dec!(1), dec!(1), dec!(0.5)];
        let mut sent = false;
        let strategy = Scripted::new(move |ev, ctx: &mut Ctx<'_>| {
            if is_book(ev) && !std::mem::replace(&mut sent, true) {
                for qty in sizes {
                    ctx.submit(limit(Side::Buy, qty, dec!(99.5)));
                }
            }
        });
        let seen = strategy.seen();
        let (_, desk) = free();
        let portfolio = Portfolio::new(HostLimits { max_gross_usd: dec!(160), daily_loss_pct: dec!(1) });
        let rig = start(testkit::cfg(50), testkit::core(Box::new(strategy), 50), 64, None, Fake::default(), (portfolio, desk));
        rig.feed(quotes(1)).await;
        rig.feed(quotes(100)).await;
        assert_eq!(rig.db.db().rows, BTreeSet::from(["probe-1-1".to_owned(), "probe-1-3".to_owned()]), "what fits is stored");
        assert_eq!(rig.db.last_status(), Some(OrderStatus::Open), "and rests");
        let seen = seen.lock().unwrap();
        let refused: Vec<_> = seen.iter().filter_map(|e| if let Event::Refused { client_id, code, .. } = e { Some((client_id.as_str(), code.as_str())) } else { None }).collect();
        assert_eq!(refused, [("probe-1-2", "host_gross")]);
        assert!(rig.db.rejects().is_empty(), "no row, nothing to close");
    }

    /// F3-35: an order resting while more than the retained number of
    /// younger ones end is closed by its last fill; that write must carry it.
    #[tokio::test(start_paused = true)]
    async fn the_write_of_a_last_fill_carries_an_order_older_than_the_retained_ones() {
        const YOUNGER: usize = 201;
        let (mut books, mut last) = (0, None::<String>);
        let strategy = Scripted::new(move |ev, ctx: &mut Ctx<'_>| {
            if !is_book(ev) {
                return;
            }
            books += 1;
            if books == 1 {
                ctx.submit(limit(Side::Buy, dec!(1), dec!(99.5)));
            } else if books <= YOUNGER + 2 {
                if let Some(id) = last.take() {
                    ctx.cancel(id);
                }
                if books <= YOUNGER + 1 {
                    last = Some(ctx.submit(limit(Side::Buy, dec!(0.1), dec!(99.3))));
                }
            }
        });
        let rig = rig(strategy, 1024);
        let mut ms = 1;
        for _ in 0..YOUNGER + 2 {
            rig.feed(quotes(ms)).await;
            ms += 1_000;
        }
        rig.feed(testkit::trade(ms, dec!(99.4), dec!(1), Side::Sell)).await;
        rig.feed(quotes(ms + 1_000)).await;
        let (_, db) = rig.stop().await;
        let db = db.db();
        let cancelled = db
            .saved
            .iter()
            .filter_map(|w| if let Write::Exec { events, .. } = w { Some(events) } else { None })
            .flatten()
            .filter(|e| matches!(e.kind, ExecKind::Cancelled { .. }))
            .count();
        assert_eq!(cancelled, YOUNGER, "every younger order ended before the fill");
        let filled = db
            .saved
            .iter()
            .rev()
            .find_map(|w| match w {
                Write::Exec { events, orders, .. } if events.iter().any(|e| e.client_id == "probe-1-1" && matches!(e.kind, ExecKind::Fill(_))) => Some(orders),
                _ => None,
            })
            .expect("the fill was written");
        let row = filled.iter().find(|o| o.req.client_id == "probe-1-1").expect("the order row goes with its last fill");
        assert_eq!((row.status, row.filled_qty), (OrderStatus::Filled, dec!(1)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_dead_database_stops_orders_but_not_cancels() {
        let rig = rig(rests_then_cancels(), 64);
        rig.feed(quotes(1)).await;
        rig.feed(quotes(100)).await;
        assert_eq!(rig.db.last_status(), Some(OrderStatus::Open));
        rig.db.db().down = true;
        rig.feed(quotes(200)).await;
        rig.feed(tick(300)).await;
        tokio::time::sleep(StdDuration::from_millis(1_100)).await;
        rig.feed(tick(1_400)).await;
        let status = rig.status();
        assert_eq!((status.open_orders, status.refused), (0, 1), "cancelled at the paper venue, new order refused");
        assert!(status.unsaved_writes > 0);
        assert_eq!(rig.db.last_status(), Some(OrderStatus::Open));

        rig.db.db().down = false;
        tokio::time::sleep(StdDuration::from_millis(1_100)).await;
        rig.feed(tick(2_600)).await;
        assert_eq!(rig.db.last_status(), Some(OrderStatus::Cancelled), "stored once the database is back");
        // The insert was tried and may have left a row: closed as well.
        assert_eq!(rig.db.rejects().len(), 1);
        assert_eq!(rig.stop().await.0.unsaved_writes, 0);
    }

    /// What the log says about the results at a stop.
    async fn told_at_the_stop(prepare: impl FnOnce(&mut Db)) -> Vec<String> {
        #[derive(Clone, Default)]
        struct Log(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Log {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().write(buf)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt().with_ansi(false).with_writer(move || writer.clone()).finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        let rig = rig(rests_then_cancels(), 64);
        rig.feed(quotes(1)).await;
        prepare(&mut rig.db.db());
        rig.stop().await;
        let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        let about = |l: &&str| l.contains("before the stop");
        text.lines().filter(about).map(|l| l.split_whitespace().skip(1).collect::<Vec<_>>().join(" ")).collect()
    }

    /// F3-37: with a journal nothing is lost, the next start stores it.
    #[tokio::test(start_paused = true)]
    async fn a_stop_says_results_are_lost_only_when_no_file_has_them() {
        assert!(told_at_the_stop(|_| ()).await.is_empty());
        let kept = told_at_the_stop(|db| db.unsettled = Some(true)).await;
        assert!(kept.len() == 1 && kept[0].starts_with("WARN") && kept[0].contains("the next start stores them from the journal"), "{kept:?}");
        let lost = told_at_the_stop(|db| db.unsettled = Some(false)).await;
        assert!(lost.len() == 1 && lost[0].starts_with("ERROR") && lost[0].contains("results lost"), "{lost:?}");
        // Results the storage never took are in no file.
        let refused = told_at_the_stop(|db| db.down = true).await;
        assert!(refused.len() == 1 && refused[0].starts_with("ERROR") && refused[0].contains("results lost"), "{refused:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn an_unsaved_result_refuses_new_orders_without_touching_the_database() {
        let rig = rig(rests_then_cancels(), 64);
        rig.feed(quotes(1)).await;
        rig.db.db().down = true;
        rig.feed(quotes(100)).await; // the acknowledgement cannot be stored
        let tries = rig.db.db().tries;
        rig.feed(quotes(200)).await;
        assert_eq!(rig.db.db().tries, tries, "retried at most once a second");
        rig.db.db().down = false;
        tokio::time::sleep(StdDuration::from_millis(1_100)).await;
        rig.feed(tick(1_300)).await;
        assert_eq!(rig.status().refused, 1);
        assert!(rig.db.rejects().is_empty(), "its row was never written");
    }

    #[tokio::test(start_paused = true)]
    async fn a_retry_does_not_store_a_fill_twice() {
        let rig = rig(buys_at(dec!(100.1)), 64);
        rig.feed(quotes(1)).await;
        rig.db.db().lose_answer = 1;
        rig.feed(quotes(60)).await;
        assert_eq!((rig.db.fills(), rig.db.db().lose_answer), (1, 0));
        tokio::time::sleep(StdDuration::from_millis(1_100)).await;
        rig.feed(tick(1_200)).await;
        let (status, db) = rig.stop().await;
        assert_eq!((status.unsaved_writes, db.fills()), (0, 1));
    }

    #[tokio::test(start_paused = true)]
    async fn a_reused_client_id_does_not_touch_the_old_order() {
        let first = rig(buys_at(dec!(99.5)), 64);
        first.feed(quotes(1)).await;
        let (_, db) = first.stop().await;
        let saved = db.db().saved.len();
        // Same generation again: must never happen, but then nothing may break.
        let again = rig_with(buys_at(dec!(99.5)), 64, None, db.clone());
        again.feed(quotes(1)).await;
        assert_eq!(again.stop().await.0.refused, 1);
        let later = db.db().saved.split_off(saved);
        assert!(!later.iter().any(|w| matches!(w, Write::Reject { .. } | Write::Exec { .. })), "{later:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn the_order_path_latency_is_reported_by_segment() {
        let rig = rig(buys_at(dec!(99.5)), 64);
        rig.feed(quotes(1)).await;
        rig.feed(quotes(2)).await;
        let (_, db) = rig.stop().await;
        let reports: Vec<Value> = db
            .db()
            .saved
            .iter()
            .filter_map(|w| match w {
                Write::Event { kind, detail, .. } if kind == "latency" => Some(detail.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(reports.len(), 1, "one report at the stop: {reports:?}");
        let r = &reports[0];
        assert_eq!((r["steps"].as_u64(), r["unit"].as_str()), (Some(1), Some("us")), "only the step that sent an order");
        for segment in ["queue", "decide", "send", "total"] {
            assert!(r[segment]["p50"].as_i64().is_some_and(|v| v >= 0) && r[segment]["p99"].is_i64(), "{segment}: {r}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn stop_waits_for_cancels_and_a_dead_feed_stops_too() {
        let rig = rig(buys_at(dec!(99.5)), 64);
        rig.feed(quotes(1)).await;
        rig.feed(quotes(100)).await;
        let (status, db) = rig.stop().await;
        assert_eq!((status.state.as_str(), status.open_orders), ("stopped", 0));
        assert_eq!(db.last_status(), Some(OrderStatus::Cancelled));
        assert!(matches!(db.db().saved.last(), Some(Write::Event { kind, .. }) if kind == "stop"));

        let Rig { handle: Handle { route, control, status }, task, .. } = self::rig(buys_at(dec!(99.5)), 64);
        drop(route);
        task.await.unwrap();
        assert_eq!(status.borrow().state, "stopped");
        drop(control);
    }

    #[tokio::test(start_paused = true)]
    async fn a_captured_run_replays_to_the_same_digest() {
        let dir = TempDir::new();
        let path = dir.0.join("probe-g1.mmcap");
        let cfg = testkit::cfg(50);
        let header = Header::new(&cfg, 1, t(0), vec![instrument()], schedules(), "test");
        let caps = Caps { max_bytes: 1 << 20, max_time: Duration::hours(1) };
        let capture = Capture::create(&path, &header, caps).unwrap();
        let strategy = registry::build(&cfg).unwrap();
        let core = testkit::core(strategy, 50);
        let (portfolio, desk) = free();
        let rig = start(cfg.clone(), core, 64, Some(capture), Fake::default(), (portfolio, desk.clone()));
        for s in 0..180_i64 {
            rig.db.db().down = (70..75).contains(&s);
            // A kill with its closing orders and refusals must replay as well.
            if s == 130 {
                desk.kill("probe", "drill").unwrap();
            } else if s == 150 {
                desk.clear("probe").unwrap();
            }
            rig.feed(quotes(s * 1_000)).await;
            tokio::time::sleep(StdDuration::from_secs(1)).await;
        }
        let (status, _) = rig.stop().await;
        assert!(status.orders > 0, "the probe must have traded");
        assert_eq!(status.capture, "done");
        let summary = replay_capture(&path, Some(&cfg), &dir.0.join("out")).unwrap();
        assert_eq!(summary.live_digest.as_deref(), Some(status.digest.as_str()));
        assert_eq!(summary.digest, status.digest);
    }

    // ------------------------------------------------------------ closing only

    /// Venue whose one instrument has the status the test gives it.
    struct Moody(VenueId, Mutex<InstrumentStatus>);

    #[async_trait]
    impl MarketData for Moody {
        fn venue(&self) -> &VenueId {
            &self.0
        }
        fn supported_streams(&self) -> &[Stream] {
            &Stream::ALL
        }
        async fn instruments(&self) -> Result<Vec<Instrument>, BotError> {
            Ok(vec![Instrument { status: *self.1.lock().unwrap(), ..instrument() }])
        }
        async fn server_time(&self) -> Result<DateTime<Utc>, BotError> {
            Ok(t(0))
        }
        fn clock_offset_ms(&self) -> Option<i64> {
            Some(0)
        }
        async fn subscribe(&self, _sub: Subscription) -> Result<mpsc::Receiver<MdEvent>, BotError> {
            Ok(mpsc::channel(1).1)
        }
    }

    /// A killed instance after a restart, long 1 from 100.
    struct Closer {
        rig: Rig,
        venue: Arc<Moody>,
        health: Health,
        desk: Desk,
        portfolio: Portfolio,
        seen: Arc<Mutex<Vec<Event>>>,
        /// 100 ms each.
        step: i64,
    }

    fn held_start() -> StartState {
        let position = Position { qty: dec!(1), avg_entry: dec!(100), ..Position::flat(btc(), Decimal::ONE) };
        StartState {
            positions: vec![position],
            open_orders: Vec::new(),
            marks: [(btc().to_string(), dec!(99))].into(),
            day: None,
            equity: Some(dec!(9999)),
            peak_equity: Some(dec!(10000)),
            state: None,
            stats: None,
        }
    }

    fn old_snapshot() -> Saved {
        Saved {
            strategy: "older".into(),
            version: 9,
            state: Some(json!({ "entry": 1 })),
            deposit: dec!(10000),
            equity: dec!(9999),
            peak_equity: dec!(10000),
            drawdown_kill: true,
            marks: BTreeMap::new(),
            stats: None,
        }
    }

    fn closing_parts(on_kill: KillPolicy, status: InstrumentStatus, capture: Option<Capture>) -> (Runner, Closer) {
        let cfg = InstanceCfg { on_kill, ..testkit::cfg(50) };
        // Would buy at every book, if it was ever asked.
        let mut strategy = Scripted::new(|ev, ctx: &mut Ctx<'_>| {
            if is_book(ev) {
                ctx.submit(limit(Side::Buy, dec!(1), dec!(100.1)));
            }
        });
        let seen = strategy.seen();
        let mut account = build_account(&cfg, &[instrument()], schedules(), t(0)).unwrap();
        held_start().apply(&mut account, &mut strategy, t(0)).unwrap();
        let core = InstanceCore::new(&cfg, account, Box::new(strategy), 2, t(0)).unwrap();
        let venue = Arc::new(Moody(btc().venue, Mutex::new(status)));
        let source: Arc<dyn MarketData> = Arc::clone(&venue) as _;
        let listed = Instrument { status, ..instrument() };
        let health = Health::new(BTreeMap::from([(btc().venue, source)]), &[listed], 30_000);
        let (portfolio, desk) = free();
        desk.kill("probe", "test").unwrap();
        let (db, clock) = (Fake::default(), HostClock::new(wall));
        let (runner, handle) = launch(Spec {
            planned: Planned { cfg, wants: wants() },
            core,
            generation: 2,
            stats: None,
            closing: Some(ClosingOnly { saved: Some(old_snapshot()) }),
            storage: Box::new(db.clone()),
            capture,
            clock,
            queue: 64,
            portfolio: portfolio.clone(),
            desk: desk.clone(),
            health: health.clone(),
        });
        // Set when it runs.
        let task = tokio::spawn(std::future::ready(()));
        (runner, Closer { rig: Rig { handle, db, task, clock }, venue, health, desk, portfolio, seen, step: 0 })
    }

    impl Closer {
        fn start(on_kill: KillPolicy, status: InstrumentStatus, capture: Option<Capture>) -> Self {
            let (runner, mut closer) = closing_parts(on_kill, status, capture);
            closer.rig.task = tokio::spawn(runner.run());
            closer
        }

        async fn go(&mut self, steps: i64, input: fn(i64) -> Input) {
            for _ in 0..steps {
                self.step += 1;
                self.rig.feed(input(self.step * 100)).await;
                tokio::time::sleep(StdDuration::from_millis(100)).await;
            }
        }

        async fn set(&self, status: InstrumentStatus) {
            *self.venue.1.lock().unwrap() = status;
            self.health.refresh().await;
        }

        fn shows(&self) -> (String, String, f64) {
            let status = self.rig.status();
            (status.state.clone(), status.reason.clone().unwrap_or_default(), status.positions[0].qty)
        }

        fn sent(&self) -> Vec<String> {
            self.rig.db.db().rows.iter().cloned().collect()
        }

        /// Kinds of the alarms after the kill itself.
        fn alarms(&self) -> Vec<(AlarmKind, String)> {
            self.desk.raised().into_iter().skip(1).map(|a| (a.kind, a.reason)).collect()
        }

        /// States written to the event log.
        fn told(&self) -> Vec<String> {
            let db = self.rig.db.db();
            let state = |w: &Write| if let Write::Event { kind, detail, .. } = w { (kind == "state").then(|| detail["type"].as_str().unwrap().to_owned()) } else { None };
            db.saved.iter().filter_map(state).collect()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_killed_position_is_closed_at_the_first_fresh_book_and_nothing_else_happens() {
        let mut c = Closer::start(KillPolicy::Flatten, InstrumentStatus::Trading, None);
        c.go(100, tick).await;
        let (state, reason, qty) = c.shows();
        assert!(state == "closing" && reason.contains("fresh book of") && qty > 0.0, "{state} {reason}");
        assert_eq!((c.sent(), c.rig.status().refused), (vec![], 0), "no price, no attempt");
        assert_eq!(c.portfolio.totals().gross, dec!(99), "counts in the limits of the host");

        c.go(1, quotes).await;
        assert_eq!(c.sent(), ["probe-2-1"]);
        c.go(100, quotes).await;
        let (state, reason, qty) = c.shows();
        assert!(state == "stopped" && reason.contains("position is closed") && qty.abs() < f64::EPSILON, "{state} {reason} {qty}");
        assert_eq!((c.sent().len(), c.rig.db.fills()), (1, 1), "once");
        assert!(c.seen.lock().unwrap().is_empty(), "the strategy is never called");
        assert_eq!(c.told(), ["closing", "closing", "stopped"], "waits, closes, is done");
        assert_eq!(c.desk.reason("probe").as_deref(), Some("kill switch: test"), "still killed");
        assert_eq!(c.alarms(), []);

        // The state of the strategy is still that of the run before.
        let saved = {
            let db = c.rig.db.db();
            let last = db.saved.iter().rev().find_map(|w| if let Write::Snapshot { data, .. } = w { Some(data.clone()) } else { None });
            serde_json::from_value::<Saved>(last.unwrap()).unwrap()
        };
        let old = old_snapshot();
        assert_eq!((saved.strategy, saved.version, saved.state, saved.drawdown_kill), (old.strategy, old.version, old.state, true));
        assert_eq!(saved.equity, dec!(9999.95), "sold at 100.0 with a fee of 5 bp");

        c.desk.clear("probe").unwrap();
        c.go(20, quotes).await;
        assert!(c.shows().1.contains("after a restart"), "{:?}", c.shows());
        assert_eq!(c.sent().len(), 1, "trades nothing in this run");
        assert_eq!(c.rig.stop().await.0.state, "stopped");
    }

    #[tokio::test(start_paused = true)]
    async fn a_position_in_an_instrument_that_does_not_trade_waits_and_is_told_once() {
        for status in [InstrumentStatus::Halted, InstrumentStatus::Delisted, InstrumentStatus::PreLaunch] {
            let mut c = Closer::start(KillPolicy::Flatten, status, None);
            c.go(600, quotes).await;
            let (state, reason, qty) = c.shows();
            assert!(state == "stuck" && reason.contains("not trading") && qty > 0.0, "{state} {reason}");
            assert_eq!((c.sent(), c.rig.status().refused), (vec![], 0), "no retries");
            assert_eq!(c.told(), ["stuck"], "one line");
            let alarms = c.alarms();
            assert!(alarms.len() == 1 && alarms[0].0 == AlarmKind::Left && alarms[0].1.contains("cannot be closed"), "{alarms:?}");
            // An end does not have to wait for it.
            let before = tokio::time::Instant::now();
            if status == InstrumentStatus::Delisted {
                c.rig.stop().await;
                assert!(before.elapsed() < StdDuration::from_secs(1));
                continue;
            }
            c.set(InstrumentStatus::Trading).await;
            c.go(30, quotes).await;
            assert_eq!((c.shows().0.as_str(), c.rig.db.fills()), ("stopped", 1), "{status:?}: trades again");
            assert_eq!(c.alarms().len(), 1);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn hold_and_a_cleared_kill_leave_the_position_and_value_it() {
        for policy in [KillPolicy::Hold, KillPolicy::Flatten] {
            let mut c = Closer::start(policy, InstrumentStatus::Trading, None);
            let cleared = policy == KillPolicy::Flatten;
            if cleared {
                c.go(3, tick).await;
                c.desk.clear("probe").unwrap();
            }
            c.go(30, |ms| book(ms, dec!(109.9), dec!(110.1))).await;
            c.go(1, tick).await;
            let (state, reason, qty) = c.shows();
            assert!(state == "stopped" && reason.contains("only valued") && qty > 0.0, "{state} {reason}");
            assert_eq!((c.sent().len(), c.seen.lock().unwrap().len()), (0, 0));
            assert!((c.rig.status().unrealized - 10.0).abs() < 1e-9, "{:?}", c.rig.status());
            assert_eq!(c.portfolio.totals().gross, dec!(110));
            // Killed again: closes, if it may.
            if cleared {
                c.desk.kill("probe", "again").unwrap();
                c.go(20, quotes).await;
                assert_eq!((c.shows().2.abs() < f64::EPSILON, c.rig.db.fills()), (true, 1));
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_stale_book_stops_the_closing_until_the_next_one() {
        let mut c = Closer::start(KillPolicy::Flatten, InstrumentStatus::Trading, None);
        c.rig.db.db().down = true;
        c.go(3, quotes).await;
        c.go(80, tick).await;
        assert!(c.shows().1.contains("fresh book"), "{:?}", c.shows());
        c.rig.db.db().down = false;
        c.go(30, tick).await;
        assert_eq!(c.sent().len(), 0);
        c.go(40, quotes).await;
        assert_eq!((c.shows().0.as_str(), c.rig.db.fills()), ("stopped", 1));
    }

    /// Whatever the desk says and whoever sends it.
    #[tokio::test]
    async fn a_closing_run_refuses_everything_that_does_not_reduce() {
        let (runner, closer) = closing_parts(KillPolicy::Flatten, InstrumentStatus::Trading, None);
        let order = |side, reduce_only| OrderRequest {
            client_id: "x".into(),
            instrument: btc(),
            side,
            qty: dec!(1),
            kind: OrderKind::Market,
            tif: Tif::Ioc,
            reduce_only,
        };
        for killed in [true, false] {
            if !killed {
                closer.desk.clear("probe").unwrap();
            }
            let opening = runner.denial(&order(Side::Buy, false), &[]).expect("refused");
            assert_eq!((opening.0, opening.1.contains("only closes")), (KILLED, true), "killed: {killed}");
            assert!(runner.denial(&order(Side::Sell, true), &[]).is_none(), "killed: {killed}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_delisted_position_of_a_running_instance_is_not_tried_for_ever() {
        let mut c = {
            let (mut runner, mut closer) = closing_parts(KillPolicy::Flatten, InstrumentStatus::Trading, None);
            runner.closing = None;
            closer.desk.clear("probe").unwrap();
            closer.rig.task = tokio::spawn(runner.run());
            closer
        };
        c.go(1, tick).await;
        assert_eq!((c.shows().0.as_str(), c.shows().1.as_str()), ("running", ""));
        c.set(InstrumentStatus::Delisted).await;
        c.desk.kill("probe", "test").unwrap();
        c.go(50, tick).await;
        let (state, reason, _) = c.shows();
        assert!(state == "running" && reason.contains("cannot be closed"), "{state} {reason}");
        assert!(c.sent().is_empty());
        let left = c.desk.raised().iter().filter(|a| a.kind == AlarmKind::Left).count();
        assert_eq!(left, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_capture_of_a_closing_run_replays_to_the_same_digest() {
        let dir = TempDir::new();
        let path = dir.0.join("probe-g2.mmcap");
        let cfg = testkit::cfg(50);
        let header = Header { start: Some(held_start()), ..Header::new(&cfg, 2, t(0), vec![instrument()], schedules(), "test") };
        let capture = Capture::create(&path, &header, Caps { max_bytes: 1 << 20, max_time: Duration::hours(1) }).unwrap();
        let mut c = Closer::start(KillPolicy::Flatten, InstrumentStatus::Trading, Some(capture));
        c.go(5, tick).await;
        c.go(30, quotes).await;
        let (status, db) = c.rig.stop().await;
        assert_eq!((db.fills(), status.capture.as_str()), (1, "done"));
        let summary = replay_capture(&path, Some(&cfg), &dir.0.join("out")).unwrap();
        assert_eq!(summary.digest, status.digest);
    }

    /// Scratch database only, like the tests of `store`.
    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn postgres_start_trade_and_retry() {
        let pool = sqlx::PgPool::connect(&std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL")).await.unwrap();
        store::ensure_schema(&pool).await.unwrap();
        let now = Utc::now();
        let id = format!("host-{}", now.timestamp_micros());
        let cfg = InstanceCfg { id: id.clone(), ..testkit::cfg(0) };
        let account = store::account_id(&id);

        assert_eq!(admit(&pool, &cfg, now).await.unwrap(), None);
        store::set_kill(&pool, &id, Some("test"), now).await.unwrap();
        assert!(admit(&pool, &cfg, now).await.unwrap().unwrap().contains("test"));
        store::set_kill(&pool, &id, None, now).await.unwrap();
        store::set_desired(&pool, &id, DesiredState::Stopped, now).await.unwrap();
        assert!(admit(&pool, &cfg, now).await.unwrap().unwrap().contains("owner"));
        let generation = store::bump_generation(&pool, &id, now).await.unwrap();

        // One resting and one filled order, results sent twice as after a lost answer.
        let built = super::super::core::build_account(&cfg, &[instrument()], schedules(), t(0)).unwrap();
        let script = Scripted::new(|ev, ctx: &mut Ctx<'_>| {
            if is_book(ev) && ctx.open_orders().next().is_none() {
                ctx.submit(limit(Side::Buy, dec!(1), dec!(99.5)));
                ctx.submit(limit(Side::Buy, dec!(1), dec!(100.1)));
            }
        });
        let mut core = InstanceCore::new(&cfg, built, Box::new(script), generation, t(0)).unwrap();
        let mut pg = PgStorage::new(pool.clone(), &id, generation);
        testkit::drive(&mut core, testkit::input(0, InputKind::Start { warmup: false }));
        for ms in [1, 2] {
            let out = testkit::drive(&mut core, quotes(ms));
            pg.write_ahead(&out.intents, core.now()).await.unwrap();
            if out.executions.is_empty() {
                continue;
            }
            let exec = core.account().exec();
            let ids: BTreeSet<&str> = out.executions.iter().map(|e| e.client_id.as_str()).collect();
            let orders = ids.into_iter().filter_map(|i| exec.order(i)).collect();
            let write = Write::Exec { events: out.executions.clone(), orders, positions: exec.positions() };
            pg.save(&write, false).await.unwrap();
            pg.save(&write, true).await.unwrap();
        }
        assert_eq!(tm::fills(&pool, &account, t(0), 10).await.unwrap().len(), 1);
        let reject = Write::Reject { client_id: "nobody".into(), reason: "risk: x".into(), at: now };
        pg.save(&reject, false).await.unwrap();
        pg.save(&reject, true).await.unwrap();
        let rejects: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tm_events WHERE account = $1 AND kind = 'risk_reject'")
            .bind(&account)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(rejects, 1);
    }
}
