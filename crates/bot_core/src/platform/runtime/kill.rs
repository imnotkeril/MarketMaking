//! Kill switch of the strategy host (F3-09, trading-live gate G2).
//!
//! Three ways in, independent of each other: an automatic breach (drawdown or
//! panic of an instance, daily loss of all of them), a call on the [`Desk`]
//! (API, F3-22) and the kill file, looked at every second by [`run_switch`],
//! which needs neither the API nor the database.
//!
//! The [`Desk`] in memory is the authority. Each runner asks its [`Enforcer`]
//! after every input what to do about it: cancel the opening orders, then close
//! the position or hold it (`on_kill`), again and again until it is flat.
//! [`run_ledger`] stores the state, so a kill survives restarts until somebody
//! clears it, and writes one line per episode to `st_events` and `alerts`. The
//! loss lock of all instances ends by itself at the next UTC midnight.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use serde_json::json;
use shared_core::market::{Execution, InstrumentId, OrderKind, OrderRequest};
use sqlx::PgPool;
use tokio::sync::{watch, Notify};
use tokio::time::MissedTickBehavior;
use tracing::{error, info, warn};

use super::config::KillPolicy;
use super::core::{InputKind, InstanceCore, State};
use super::fence::Db;
use super::store::{self, Kill};
use crate::platform::account::{Account, RiskDay};
use crate::platform::terminal::store as tm;

/// `alerts.symbol` of the host itself; instance ids are lower case.
pub const HOST_SYMBOL: &str = "HOST";
/// Daily window of all instances in `tm_risk_days`; instances are `st:<id>`.
const HOST_ACCOUNT: &str = "st-host";
/// How the core names a stop that was asked for.
const HOST_STOP: &str = "stopped by the host";
const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(1);
const DB_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
const NOTIFY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// The notify command needs none of these.
const SECRETS: [&str; 3] = ["DATABASE_URL", "JWT_SECRET", "CONTROL_PIN"];
/// Closing orders count towards the orders per second of the account, so the
/// rest of a larger portfolio goes out a second later.
const CLOSE_RETRY_MS: i64 = 1_000;
const CLOSE_RETRY_MAX_MS: i64 = 10_000;
const MAX_REASON: usize = 200;
/// First key of the advisory lock on the alarms of an instance ("f3al" in
/// ASCII), the second is a hash of the instance; see `SAVE_LOCK` in `host`.
const ALARM_LOCK: i32 = 0x6633_616c;

// ---------------------------------------------------------------- state

/// Everything that is halted right now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Halts {
    /// Global kill, until cleared.
    pub all: Kill,
    /// Daily loss of all instances, until midnight.
    pub day: Option<RiskDay>,
    /// Killed instances with the reason, until cleared.
    pub one: BTreeMap<String, String>,
}

impl Halts {
    /// The stored state, for the start of the host.
    ///
    /// # Errors
    /// On any database error.
    pub async fn load(pool: &PgPool, now: DateTime<Utc>) -> Result<Self, sqlx::Error> {
        // Not `store::instances`: a config that no longer parses must not hide a kill.
        let one = sqlx::query_as::<_, (String, Option<String>)>("SELECT id, kill_reason FROM st_instances WHERE killed").fetch_all(pool).await?;
        let one = one.into_iter().map(|(id, reason)| (id, reason.unwrap_or_default())).collect();
        let day = tm::load(pool, HOST_ACCOUNT, now.date_naive()).await?.day.filter(|d| d.lock.is_some());
        Ok(Self { all: store::host_kill(pool).await?, day, one })
    }

    /// Why `instance` must not open anything, if so.
    #[must_use]
    pub fn reason(&self, instance: &str) -> Option<String> {
        let day = || {
            let lock = self.day.as_ref()?.lock.as_ref()?;
            Some(format!("host locked until {}: {}", lock.until.format("%F %H:%M UTC"), lock.reason))
        };
        let one = || self.one.get(instance).map(|r| format!("kill switch: {r}"));
        self.all.as_ref().map(|r| format!("host kill switch: {r}")).or_else(one).or_else(day)
    }
}

/// What an alarm is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlarmKind {
    Kill,
    /// Daily loss: ends at the next UTC midnight.
    Lock,
    /// The strategy is gone; also kills the instance.
    Panic,
    /// A kill or lock is over: an event, not an alert.
    Cleared,
    /// Market data that cannot be trusted by its time.
    Late,
    /// A position nobody can close, or that nobody looks after.
    Left,
}

impl AlarmKind {
    /// `st_events.kind`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Kill => "kill",
            Self::Lock => "lock",
            Self::Panic => "panic",
            Self::Cleared => "kill_cleared",
            Self::Late => "late",
            Self::Left => "position_left",
        }
    }

    /// `alerts.severity` and `alerts.kind`.
    const fn alert(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Kill => Some(("CRITICAL", "RiskWarning")),
            Self::Lock | Self::Left => Some(("WARNING", "RiskWarning")),
            Self::Panic => Some(("CRITICAL", "System")),
            Self::Late => Some(("WARNING", "System")),
            Self::Cleared => None,
        }
    }
}

/// One episode, told once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alarm {
    /// Wall clock.
    pub at: DateTime<Utc>,
    pub kind: AlarmKind,
    /// `None`: the host.
    pub instance: Option<String>,
    pub generation: Option<u64>,
    pub reason: String,
}

/// State that must reach the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    All(Kill),
    /// Only ever written locked; the next day has its own row.
    Day(RiskDay),
    One(String, Kill),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Target {
    All,
    Day,
    One(String),
}

#[derive(Debug, Default)]
struct Inbox {
    /// Targets whose state the database does not have yet.
    dirty: BTreeSet<Target>,
    /// Alarms to store; `true` once that was tried.
    alarms: VecDeque<(Alarm, bool)>,
    file_there: bool,
    /// Already reported, until it works again.
    file_failed: bool,
    db_failed: bool,
}

#[derive(Debug)]
struct Shared {
    instances: BTreeSet<String>,
    halts: watch::Sender<Halts>,
    inbox: Mutex<Inbox>,
    /// There is something to store.
    wake: Notify,
    notifier: Notifier,
    wall: fn() -> DateTime<Utc>,
}

/// The one place that knows what is killed. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Desk(Arc<Shared>);

impl Desk {
    /// `halts` is what the database says ([`Halts::load`]). Production passes
    /// `Utc::now`.
    #[must_use]
    pub fn new(instances: BTreeSet<String>, halts: Halts, notifier: Notifier, wall: fn() -> DateTime<Utc>) -> Self {
        let (halts, _) = watch::channel(halts);
        Self(Arc::new(Shared { instances, halts, inbox: Mutex::default(), wake: Notify::new(), notifier, wall }))
    }

    /// Wakes up on every change.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<Halts> {
        self.0.halts.subscribe()
    }

    /// Why `instance` must not open anything, if so.
    #[must_use]
    pub fn reason(&self, instance: &str) -> Option<String> {
        self.0.halts.borrow().reason(instance)
    }

    /// `instance` is killed, by itself or with all others; not only locked for
    /// the day.
    #[must_use]
    pub fn is_killed(&self, instance: &str) -> bool {
        let halts = self.0.halts.borrow();
        halts.all.is_some() || halts.one.contains_key(instance)
    }

    /// Kills one instance. `false`: it was killed already, nothing changed.
    ///
    /// # Errors
    /// There is no such instance.
    pub fn kill(&self, instance: &str, reason: &str) -> Result<bool, String> {
        self.known(instance)?;
        Ok(self.kill_one(AlarmKind::Kill, instance, None, reason))
    }

    /// Kills an instance whose task failed outside its strategy (a panic in its
    /// account, the paper engine or the runner): told like a strategy panic and
    /// stored like any kill, so a restart keeps it off (F3-25 R-08).
    ///
    /// # Errors
    /// There is no such instance.
    pub(super) fn task_failed(&self, instance: &str, reason: &str) -> Result<bool, String> {
        self.known(instance)?;
        Ok(self.kill_one(AlarmKind::Panic, instance, None, reason))
    }

    /// Ends the kill of one instance. It trades on, unless its strategy is gone
    /// or it never started: then after a restart of the host.
    ///
    /// # Errors
    /// There is no such instance.
    pub fn clear(&self, instance: &str) -> Result<bool, String> {
        self.known(instance)?;
        let mut inbox = self.inbox();
        let Some(reason) = self.modify(|h| h.one.remove(instance)) else { return Ok(false) };
        inbox.dirty.insert(Target::One(instance.to_owned()));
        self.raise(&mut inbox, AlarmKind::Cleared, Some(instance), None, reason);
        Ok(true)
    }

    /// Kills every instance. `false`: that was done already.
    pub fn kill_all(&self, reason: &str) -> bool {
        let mut inbox = self.inbox();
        if self.0.halts.borrow().all.is_some() {
            return false;
        }
        let reason = clean(reason);
        self.modify(|h| h.all = Some(reason.clone()));
        inbox.dirty.insert(Target::All);
        self.raise(&mut inbox, AlarmKind::Kill, None, None, reason);
        true
    }

    /// Ends the global kill; kills of single instances and the loss lock stay.
    ///
    /// # Errors
    /// The kill file is still there.
    pub fn clear_all(&self) -> Result<bool, String> {
        let mut inbox = self.inbox();
        if inbox.file_there {
            return Err("remove the kill file first".into());
        }
        let Some(reason) = self.modify(|h| h.all.take()) else { return Ok(false) };
        inbox.dirty.insert(Target::All);
        self.raise(&mut inbox, AlarmKind::Cleared, None, None, reason);
        Ok(true)
    }

    /// Daily loss of all instances: halts them until `day` is over.
    pub fn lock_day(&self, day: RiskDay) {
        let Some(reason) = day.lock.as_ref().map(|l| l.reason.clone()) else { return };
        let mut inbox = self.inbox();
        self.modify(|h| h.day = Some(day));
        inbox.dirty.insert(Target::Day);
        self.raise(&mut inbox, AlarmKind::Lock, None, None, reason);
    }

    /// Ends the loss lock when its time is over.
    pub fn end_day(&self) {
        let now = (self.0.wall)();
        let over = |h: &Halts| h.day.as_ref().and_then(|d| d.lock.as_ref()).is_some_and(|l| l.until <= now);
        if !over(&self.0.halts.borrow()) {
            return;
        }
        let mut inbox = self.inbox();
        self.modify(|h| h.day = None);
        self.raise(&mut inbox, AlarmKind::Cleared, None, None, "a new UTC day".into());
    }

    /// Kills everything as long as `path` exists. Its first line may give the
    /// reason. Removing the file does not clear the kill.
    pub async fn check_file(&self, path: &Path) {
        let there = match tokio::fs::metadata(path).await {
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => {
                if !std::mem::replace(&mut self.inbox().file_failed, true) {
                    error!(path = %path.display(), error = %e, "kill file cannot be checked");
                }
                return;
            }
        };
        {
            let mut inbox = self.inbox();
            inbox.file_there = there;
            inbox.file_failed = false;
        }
        if there && self.0.halts.borrow().all.is_none() {
            let text = tokio::fs::read_to_string(path).await.unwrap_or_default();
            let note = text.lines().next().map(str::trim).filter(|l| !l.is_empty());
            self.kill_all(&note.map_or_else(|| "kill file".to_owned(), |n| format!("kill file: {n}")));
        }
    }

    /// Stores what is new. `false`: something failed and has to be tried again.
    pub async fn flush(&self, ledger: &mut dyn Ledger) -> bool {
        let mut failure = None;
        let dirty = self.inbox().dirty.clone();
        for target in dirty {
            let Some(change) = self.change(&target) else {
                self.inbox().dirty.remove(&target);
                continue;
            };
            let stored = tokio::time::timeout(DB_TIMEOUT, ledger.store(&change, (self.0.wall)())).await;
            match stored.unwrap_or_else(|_| Err("timeout".into())) {
                Ok(()) => {
                    let mut inbox = self.inbox();
                    // Changed meanwhile: once more.
                    if self.change(&target).as_ref() == Some(&change) {
                        inbox.dirty.remove(&target);
                    }
                }
                Err(e) => failure = Some(e),
            }
        }
        while failure.is_none() {
            let next = self.inbox().alarms.front_mut().map(|(alarm, tried)| (alarm.clone(), std::mem::replace(tried, true)));
            let Some((alarm, retry)) = next else { break };
            let stored = tokio::time::timeout(DB_TIMEOUT, ledger.alarm(&alarm, retry)).await;
            match stored.unwrap_or_else(|_| Err("timeout".into())) {
                Ok(()) => drop(self.inbox().alarms.pop_front()),
                Err(e) => failure = Some(e),
            }
        }
        let mut inbox = self.inbox();
        let failed_before = std::mem::replace(&mut inbox.db_failed, failure.is_some());
        if let (Some(e), false) = (&failure, failed_before) {
            error!(error = %e, "kill state or alarm not stored yet; it holds in memory");
        }
        failure.is_none() && inbox.dirty.is_empty()
    }

    fn inbox(&self) -> MutexGuard<'_, Inbox> {
        self.0.inbox.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Callers that change something hold the inbox, so state and dirty marks
    /// move together.
    fn modify<T>(&self, f: impl FnOnce(&mut Halts) -> T) -> T {
        let mut out = None;
        self.0.halts.send_modify(|h| out = Some(f(h)));
        out.expect("send_modify calls the closure")
    }

    fn known(&self, instance: &str) -> Result<(), String> {
        if self.0.instances.contains(instance) {
            Ok(())
        } else {
            Err(format!("unknown instance {instance:?}"))
        }
    }

    fn change(&self, target: &Target) -> Option<Change> {
        let halts = self.0.halts.borrow();
        match target {
            Target::All => Some(Change::All(halts.all.clone())),
            Target::Day => halts.day.clone().map(Change::Day),
            Target::One(id) => Some(Change::One(id.clone(), halts.one.get(id).cloned())),
        }
    }

    /// A panic is always told, a kill only when it is new.
    fn kill_one(&self, kind: AlarmKind, instance: &str, generation: Option<u64>, reason: &str) -> bool {
        let mut inbox = self.inbox();
        let reason = clean(reason);
        let new = !self.0.halts.borrow().one.contains_key(instance);
        if new {
            self.modify(|h| h.one.insert(instance.to_owned(), reason.clone()));
            inbox.dirty.insert(Target::One(instance.to_owned()));
        }
        if new || kind == AlarmKind::Panic {
            self.raise(&mut inbox, kind, Some(instance), generation, reason);
        }
        new
    }

    /// Daily lock of one instance. Its own account enforces it.
    fn instance_locked(&self, instance: &str, generation: u64, reason: &str) {
        self.raise(&mut self.inbox(), AlarmKind::Lock, Some(instance), Some(generation), clean(reason));
    }

    /// Tells that an instance gets market data it cannot use; stops nothing.
    pub(super) fn late(&self, instance: &str, generation: u64, reason: &str) {
        self.raise(&mut self.inbox(), AlarmKind::Late, Some(instance), Some(generation), clean(reason));
    }

    /// Tells about a position that stays open without anybody to manage it.
    pub fn left(&self, instance: &str, generation: Option<u64>, reason: &str) {
        self.raise(&mut self.inbox(), AlarmKind::Left, Some(instance), generation, clean(reason));
    }

    /// Alarms nobody has stored yet.
    #[cfg(test)]
    pub(super) fn raised(&self) -> Vec<Alarm> {
        self.inbox().alarms.iter().map(|(alarm, _)| alarm.clone()).collect()
    }

    fn raise(&self, inbox: &mut Inbox, kind: AlarmKind, instance: Option<&str>, generation: Option<u64>, reason: String) {
        let name = instance.unwrap_or("strategy-host");
        if let Some((severity, _)) = kind.alert() {
            error!(instance = name, kind = kind.as_str(), reason, "alarm");
            self.0.notifier.send(severity, name, &format!("{}: {reason}", kind.as_str()));
        } else {
            info!(instance = name, reason, "halt is over");
        }
        let alarm = Alarm { at: (self.0.wall)(), kind, instance: instance.map(str::to_owned), generation, reason };
        inbox.alarms.push_back((alarm, false));
        self.0.wake.notify_one();
    }
}

/// One short line: reasons come from people and end up in logs and commands.
fn clean(reason: &str) -> String {
    let line: String = reason.chars().map(|c| if c.is_control() { ' ' } else { c }).take(MAX_REASON).collect();
    if line.trim().is_empty() {
        "no reason given".into()
    } else {
        line.trim().to_owned()
    }
}

/// Watches the kill file and the end of the loss lock; never returns. Touches
/// neither the database nor the API.
pub async fn run_switch(desk: Desk, file: PathBuf) {
    let mut tick = tokio::time::interval(CHECK_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        desk.check_file(&file).await;
        desk.end_day();
    }
}

/// Stores kills and alarms as they come, again and again while the database is
/// down; never returns.
pub async fn run_ledger(desk: Desk, mut ledger: Box<dyn Ledger>) {
    loop {
        if desk.flush(ledger.as_mut()).await {
            desk.0.wake.notified().await;
        } else {
            tokio::time::sleep(CHECK_EVERY).await;
        }
    }
}

// ---------------------------------------------------------------- storage

/// Where kills and alarms are kept.
#[async_trait]
pub trait Ledger: Send {
    /// Stores the current state of one switch.
    async fn store(&mut self, change: &Change, now: DateTime<Utc>) -> Result<(), String>;

    /// Stores one alarm. With `retry`, an earlier attempt may have been
    /// committed all the same: it must not be stored twice.
    async fn alarm(&mut self, alarm: &Alarm, retry: bool) -> Result<(), String>;
}

/// [`Ledger`] in `st_instances`, `st_host`, `tm_risk_days`, `st_events` and
/// `alerts`.
#[derive(Debug, Clone)]
pub struct PgLedger(Db);

impl PgLedger {
    #[must_use]
    pub fn new(db: impl Into<Db>) -> Self {
        Self(db.into())
    }

    /// `false`: not stored, an earlier attempt may still commit.
    ///
    /// Every attempt holds a lock until it ends, so whoever gets it next sees
    /// the rows of the one before (F3-37). It is only tried, never waited for:
    /// the task that stores alarms stores the kills too.
    async fn try_alarm(&self, a: &Alarm, retry: bool) -> Result<bool, sqlx::Error> {
        let generation = a.generation.map(i64::try_from).transpose().map_err(|e| sqlx::Error::Encode(Box::new(e)))?;
        let name = a.instance.as_deref().unwrap_or(HOST_SYMBOL);
        let mut tx = self.0.begin().await?;
        let alone: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1, hashtext($2))").bind(ALARM_LOCK).bind(name).fetch_one(&mut *tx).await?;
        if !alone {
            return Ok(false);
        }
        // Both rows are one transaction: the event proves the alert.
        if retry {
            let stored: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM st_events WHERE instance IS NOT DISTINCT FROM $1 AND ts = $2 AND kind = $3)",
            )
            .bind(&a.instance)
            .bind(a.at)
            .bind(a.kind.as_str())
            .fetch_one(&mut *tx)
            .await?;
            if stored {
                // Now, not some time after the drop: the next alarm needs the lock.
                tx.rollback().await?;
                return Ok(true);
            }
        }
        sqlx::query("INSERT INTO st_events (instance, generation, ts, kind, detail) VALUES ($1, $2, $3, $4, $5::jsonb)")
            .bind(&a.instance)
            .bind(generation)
            .bind(a.at)
            .bind(a.kind.as_str())
            .bind(json!({ "reason": a.reason }).to_string())
            .execute(&mut *tx)
            .await?;
        if let Some((severity, kind)) = a.kind.alert() {
            sqlx::query("INSERT INTO alerts (severity, kind, venue, message, ts, symbol) VALUES ($1, $2, NULL, $3, $4, $5)")
                .bind(severity)
                .bind(kind)
                .bind(format!("{}: {}", a.kind.as_str(), a.reason))
                .bind(a.at)
                .bind(name)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await.map(|()| true)
    }
}

#[async_trait]
impl Ledger for PgLedger {
    async fn store(&mut self, change: &Change, now: DateTime<Utc>) -> Result<(), String> {
        let stored = async {
            let mut tx = self.0.begin().await?;
            match change {
                Change::All(kill) => store::set_host_kill(&mut *tx, kill.as_deref(), now).await?,
                Change::Day(day) => tm::upsert_risk_day(&mut *tx, HOST_ACCOUNT, day).await?,
                Change::One(id, kill) => store::set_kill(&mut *tx, id, kill.as_deref(), now).await?,
            }
            tx.commit().await
        };
        stored.await.map_err(|e: sqlx::Error| e.to_string())
    }

    async fn alarm(&mut self, alarm: &Alarm, retry: bool) -> Result<(), String> {
        match self.try_alarm(alarm, retry).await {
            Ok(true) => Ok(()),
            Ok(false) => Err("an earlier attempt to store an alarm has not ended yet".into()),
            Err(e) => Err(e.to_string()),
        }
    }
}

/// Optional command run once per alert as `<cmd> <SEVERITY> <name> <message>`,
/// the contract of `WATCHDOG_NOTIFY_CMD` in `scripts/watchdog.sh`. It reads its
/// own credentials from the environment.
#[derive(Debug, Clone, Default)]
pub struct Notifier {
    command: Vec<String>,
}

impl Notifier {
    /// Splits at white space, no shell; empty = off.
    #[must_use]
    pub fn new(command: &str) -> Self {
        Self { command: command.split_whitespace().map(str::to_owned).collect() }
    }

    /// Starts the command and does not wait for it.
    fn send(&self, severity: &str, name: &str, message: &str) {
        let Some((program, args)) = self.command.split_first() else { return };
        let mut command = tokio::process::Command::new(program);
        command.args(args).args([severity, name, message]);
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
        for secret in SECRETS {
            command.env_remove(secret);
        }
        tokio::spawn(async move {
            match tokio::time::timeout(NOTIFY_TIMEOUT, command.status()).await {
                Ok(Ok(status)) if status.success() => {}
                Ok(Ok(status)) => warn!(%status, "notify command failed"),
                Ok(Err(e)) => warn!(error = %e, "notify command did not start"),
                Err(_) => warn!("notify command took too long"),
            }
        });
    }
}

// ---------------------------------------------------------------- enforcement

/// What one runner does about kills: tells the desk about breaches of its
/// instance and turns the desk's halts into inputs of the core.
#[derive(Debug)]
pub struct Enforcer {
    instance: String,
    generation: u64,
    policy: KillPolicy,
    /// Reason the core was last given; `None` = not killed.
    killed: Option<String>,
    crashed: bool,
    /// Times of the breaches already told.
    drawdown_at: Option<DateTime<Utc>>,
    lock_at: Option<DateTime<Utc>>,
    closing: Closing,
    /// Positions that cannot be closed right now: no attempt is made for them.
    held_back: BTreeSet<InstrumentId>,
}

/// Retries of the closing orders.
#[derive(Debug, Default)]
struct Closing {
    /// Monotonic time of the next attempt.
    next: Option<DateTime<Utc>>,
    wait_ms: i64,
    /// Positions at the last attempt.
    tried: Vec<(InstrumentId, Decimal)>,
}

impl Closing {
    /// Whether to close now. Slows down while nothing changes.
    fn due(&mut self, account: &Account, held_back: &BTreeSet<InstrumentId>, mono: DateTime<Utc>) -> bool {
        let open = open_positions(account);
        if open.is_empty() {
            *self = Self::default();
            return false;
        }
        if open.iter().all(|(id, _)| held_back.contains(id)) {
            return false;
        }
        // Another attempt would cancel these.
        let in_flight = account.exec().open_orders().iter().any(|o| closes(&o.req));
        if in_flight || self.next.is_some_and(|t| mono < t) {
            return false;
        }
        self.wait_ms = if open == self.tried { (self.wait_ms * 2).min(CLOSE_RETRY_MAX_MS) } else { CLOSE_RETRY_MS };
        self.tried = open;
        self.next = Some(mono + Duration::milliseconds(self.wait_ms));
        true
    }
}

pub(super) fn open_positions(account: &Account) -> Vec<(InstrumentId, Decimal)> {
    let mut open: Vec<_> = account.exec().positions().into_iter().filter(|p| !p.qty.is_zero()).map(|p| (p.instrument, p.qty)).collect();
    open.sort_unstable();
    open
}

/// The kind of order [`InputKind::Flatten`] sends.
const fn closes(req: &OrderRequest) -> bool {
    req.reduce_only && matches!(req.kind, OrderKind::Market)
}

impl Enforcer {
    #[must_use]
    pub fn new(instance: &str, generation: u64, policy: KillPolicy) -> Self {
        Self {
            instance: instance.to_owned(),
            generation,
            policy,
            killed: None,
            crashed: false,
            drawdown_at: None,
            lock_at: None,
            closing: Closing::default(),
            held_back: BTreeSet::new(),
        }
    }

    /// What the account brought along from the last run is not told again.
    pub fn told(&mut self, account: &Account) {
        self.drawdown_at = account.drawdown_kill().map(|k| k.at);
        self.lock_at = account.risk_day().lock.as_ref().map(|l| l.at);
    }

    /// Positions that cannot be closed until this is called without them.
    pub fn hold_back(&mut self, ids: BTreeSet<InstrumentId>) {
        self.held_back = ids;
    }

    /// Reason of the kill in force.
    #[must_use]
    pub fn killed(&self) -> Option<&str> {
        self.killed.as_deref()
    }

    /// Tells the desk about a panic, a drawdown or a daily lock, each once.
    pub fn observe(&mut self, core: &InstanceCore, desk: &Desk) {
        if let (State::Stopped { reason }, false) = (core.state(), self.crashed) {
            if reason != HOST_STOP {
                self.crashed = true;
                desk.kill_one(AlarmKind::Panic, &self.instance, Some(self.generation), reason);
            }
        }
        let account = core.account();
        if let Some(kill) = account.drawdown_kill().filter(|k| self.drawdown_at != Some(k.at)) {
            self.drawdown_at = Some(kill.at);
            desk.kill_one(AlarmKind::Kill, &self.instance, Some(self.generation), &kill.reason);
        }
        if let Some(lock) = account.risk_day().lock.as_ref().filter(|l| self.lock_at != Some(l.at)) {
            self.lock_at = Some(lock.at);
            desk.instance_locked(&self.instance, self.generation, &lock.reason);
        }
    }

    /// The next input the core needs because of a kill; ask again after each.
    pub fn next(&mut self, core: &InstanceCore, desk: &Desk, mono: DateTime<Utc>) -> Option<InputKind> {
        match (desk.reason(&self.instance), self.killed.is_some()) {
            (Some(reason), false) => {
                self.killed = Some(reason.clone());
                return Some(InputKind::Kill { on: true, reason });
            }
            (None, true) => {
                self.killed = None;
                self.closing = Closing::default();
                return Some(InputKind::Kill { on: false, reason: "cleared".into() });
            }
            _ => {}
        }
        (self.must_close() && self.closing.due(core.account(), &self.held_back, mono)).then_some(InputKind::Flatten)
    }

    /// `true` while a kill still has a position to close, and can.
    #[must_use]
    pub fn is_closing(&self, account: &Account) -> bool {
        self.must_close() && open_positions(account).iter().any(|(id, _)| !self.held_back.contains(id))
    }

    /// A kill is in force and wants the position closed.
    #[must_use]
    pub const fn must_close(&self) -> bool {
        self.killed.is_some() && matches!(self.policy, KillPolicy::Flatten)
    }

    /// Turns down the orders of a killed instance before its gate sees them:
    /// refused orders count towards the order rate there, and a strategy that
    /// keeps trying would leave no room for the closing orders.
    ///
    /// # Errors
    /// Why the instance is halted.
    pub fn screen(&self, orders: &[OrderRequest], account: &Account, desk: &Desk) -> Result<(), String> {
        let Some(reason) = desk.reason(&self.instance) else { return Ok(()) };
        let passes = |o: &OrderRequest| match self.policy {
            KillPolicy::Flatten => closes(o),
            KillPolicy::Hold => account.reduces(o),
        };
        if orders.iter().all(passes) {
            Ok(())
        } else {
            Err(reason)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::time::Duration as StdDuration;

    use rust_decimal_macros::dec;
    use shared_core::market::{BookSnapshot, Instrument, MdEvent, MdPayload, Tif};
    use shared_core::types::{Level, Side};

    use super::super::config::InstanceCfg;
    use super::super::core::{build_account, Input};
    use super::super::ctx::{Ctx, NewOrder};
    use super::super::host::tests::{is_book, quotes, settle, start, tick, Fake, Rig, TempDir};
    use super::super::host::admit;
    use super::super::portfolio::{HostLimits, Portfolio};
    use super::super::strategy::Strategy;
    use super::super::testkit::{self, btc, drive, input, instrument, limit, schedules, t, Scripted};
    use super::*;
    use crate::platform::account::LockInfo;

    fn wall() -> DateTime<Utc> {
        t(0)
    }

    /// Database double.
    #[derive(Debug, Default)]
    struct Rows {
        halts: Halts,
        alarms: Vec<Alarm>,
        down: bool,
        /// Stores the next alarm, then reports an error.
        lose_answer: bool,
    }

    #[derive(Debug, Clone, Default)]
    struct FakeLedger(Arc<Mutex<Rows>>);

    impl FakeLedger {
        fn rows(&self) -> MutexGuard<'_, Rows> {
            self.0.lock().unwrap()
        }

        /// Alarms of these kinds, without the `kill_cleared` events.
        fn alerts(&self) -> Vec<(AlarmKind, Option<String>)> {
            self.rows().alarms.iter().filter(|a| a.kind.alert().is_some()).map(|a| (a.kind, a.instance.clone())).collect()
        }
    }

    #[async_trait]
    impl Ledger for FakeLedger {
        async fn store(&mut self, change: &Change, _now: DateTime<Utc>) -> Result<(), String> {
            let mut rows = self.rows();
            if rows.down {
                return Err("down".into());
            }
            match change.clone() {
                Change::All(kill) => rows.halts.all = kill,
                Change::Day(day) => rows.halts.day = Some(day),
                Change::One(id, Some(reason)) => drop(rows.halts.one.insert(id, reason)),
                Change::One(id, None) => drop(rows.halts.one.remove(&id)),
            }
            Ok(())
        }

        async fn alarm(&mut self, alarm: &Alarm, retry: bool) -> Result<(), String> {
            let mut rows = self.rows();
            if rows.down {
                return Err("down".into());
            }
            if !(retry && rows.alarms.contains(alarm)) {
                rows.alarms.push(alarm.clone());
            }
            if std::mem::take(&mut rows.lose_answer) {
                return Err("connection lost".into());
            }
            Ok(())
        }
    }

    fn desk_with(halts: Halts) -> Desk {
        Desk::new(["probe".to_owned(), "other".to_owned()].into(), halts, Notifier::default(), wall)
    }

    fn desk() -> Desk {
        desk_with(Halts::default())
    }

    async fn stored(desk: &Desk) -> FakeLedger {
        let mut ledger = FakeLedger::default();
        assert!(desk.flush(&mut ledger).await);
        ledger
    }

    fn wide() -> Portfolio {
        Portfolio::new(HostLimits { max_gross_usd: dec!(1_000_000), daily_loss_pct: dec!(1) })
    }

    fn cfg(policy: KillPolicy) -> InstanceCfg {
        InstanceCfg { on_kill: policy, ..testkit::cfg(50) }
    }

    /// Core on these instruments without latency.
    fn core_of(cfg: &InstanceCfg, catalog: &[Instrument], strategy: impl Strategy + 'static) -> InstanceCore {
        let account = build_account(cfg, catalog, schedules(), t(0)).unwrap();
        let mut core = InstanceCore::new(cfg, account, Box::new(strategy), 1, t(0)).unwrap();
        drive(&mut core, input(0, InputKind::Start { warmup: false }));
        core
    }

    fn run(cfg: InstanceCfg, strategy: impl Strategy + 'static, portfolio: Portfolio, desk: &Desk) -> Rig {
        let core = testkit::core(Box::new(strategy), 50);
        start(cfg, core, 256, None, Fake::default(), (portfolio, desk.clone()))
    }

    fn market_buy(qty: Decimal) -> NewOrder {
        NewOrder { instrument: btc(), side: Side::Buy, qty, kind: OrderKind::Market, tif: Tif::Ioc, reduce_only: false }
    }

    /// Buys 1 on the first book and then sends `spam` opening orders on every
    /// book, whatever it is told.
    fn stubborn(spam: usize) -> Scripted {
        let mut bought = false;
        Scripted::new(move |ev, ctx: &mut Ctx<'_>| {
            if is_book(ev) {
                if !std::mem::replace(&mut bought, true) {
                    ctx.submit(market_buy(dec!(1)));
                    return;
                }
                for _ in 0..spam {
                    ctx.submit(limit(Side::Buy, dec!(0.1), dec!(99.5)));
                }
            }
        })
    }

    /// Feeds a book every 100 ms, from and to in steps of 100 ms.
    async fn books(rig: &Rig, steps: std::ops::Range<i64>) {
        for i in steps {
            rig.feed(quotes(i * 100)).await;
            tokio::time::sleep(StdDuration::from_millis(100)).await;
        }
    }

    /// Waits without books until the status, published once a second, is new.
    async fn refresh(rig: &Rig, step: i64) {
        tokio::time::sleep(StdDuration::from_secs(1)).await;
        rig.feed(tick(step * 100)).await;
    }

    fn qty(rig: &Rig) -> f64 {
        rig.status().positions.iter().map(|p| p.qty).sum()
    }

    #[tokio::test(start_paused = true)]
    async fn a_killed_instance_cannot_resubmit_on_the_next_tick() {
        for policy in [KillPolicy::Flatten, KillPolicy::Hold] {
            let desk = desk();
            let rig = run(cfg(policy), stubborn(1), wide(), &desk);
            books(&rig, 1..6).await;
            refresh(&rig, 16).await;
            assert!(rig.status().open_orders > 0 && qty(&rig) > 0.0);

            assert!(desk.kill("probe", "test").unwrap());
            settle().await;
            let closing = usize::from(policy == KillPolicy::Flatten);
            let rows = rig.db.db().rows.len();
            books(&rig, 17..50).await;
            refresh(&rig, 60).await;
            let status = rig.status();
            assert_eq!(rig.db.db().rows.len(), rows, "{policy:?}: no order was sent after the kill");
            assert_eq!((status.open_orders, status.locked), (0, true), "opening orders are cancelled");
            assert_eq!(status.lock_reason.as_deref(), Some("kill switch: test"));
            assert_eq!(qty(&rig) > 0.0, closing == 0, "{policy:?}");
            assert!(status.refused >= 30);

            assert!(desk.clear("probe").unwrap());
            books(&rig, 61..65).await;
            assert!(rig.db.db().rows.len() > rows, "trades again once cleared");
            assert!(!rig.status().locked);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_burst_of_orders_does_not_keep_the_position_open() {
        // 20 orders per book use up the orders per second of the account.
        let desk = desk();
        let rig = run(cfg(KillPolicy::Flatten), stubborn(20), wide(), &desk);
        books(&rig, 1..6).await;
        assert_eq!(rig.db.fills(), 1, "bought");
        desk.kill("probe", "test").unwrap();
        // Fills, not the status: waiting for a new one would end the burst.
        books(&rig, 6..9).await;
        assert_eq!(rig.db.fills(), 1, "no room for the first close");
        books(&rig, 9..19).await;
        assert_eq!(rig.db.fills(), 2, "closed once the second has passed");
        refresh(&rig, 30).await;
        assert!(qty(&rig).abs() < f64::EPSILON, "{}", qty(&rig));
    }

    #[test]
    fn closing_goes_on_until_every_position_is_flat() {
        let ids: Vec<InstrumentId> = (0..12).map(|i| format!("binance_usdm:C{i}USDT:perp").parse().unwrap()).collect();
        let catalog: Vec<Instrument> = ids.iter().map(|id| Instrument { id: id.clone(), ..instrument() }).collect();
        let cfg = InstanceCfg { instruments: ids.clone(), ..testkit::cfg(0) };
        let strategy = Scripted::new(|ev, ctx: &mut Ctx<'_>| {
            if let Some(super::super::event::Event::Market(e)) = ev {
                ctx.submit(NewOrder { instrument: e.instrument.clone(), ..market_buy(dec!(1)) });
            }
        });
        let mut core = core_of(&cfg, &catalog, strategy);
        for (i, id) in (1_i64..).zip(&ids) {
            let side = vec![Level::new(dec!(100), dec!(50))];
            let payload = MdPayload::Book(BookSnapshot { bids: side.clone(), asks: side, sequence: None });
            let event = MdEvent { instrument: id.clone(), ts_exchange: t(i * 200), ts_local: t(i * 200), payload };
            drive(&mut core, input(i * 200, InputKind::Market(event)));
        }
        assert_eq!(open_positions(core.account()).len(), 12);

        let desk = desk();
        let mut enforcer = Enforcer::new("probe", 1, KillPolicy::Flatten);
        desk.kill("probe", "test").unwrap();
        let mut left = Vec::new();
        for ms in (5_000..7_000).step_by(100) {
            while let Some(kind) = enforcer.next(&core, &desk, t(ms)) {
                let closing = kind == InputKind::Flatten;
                drive(&mut core, input(ms, kind));
                if closing {
                    left.push((ms, open_positions(core.account()).len()));
                }
            }
        }
        assert_eq!(left, [(5_000, 2), (6_000, 0)], "10 orders per second");
        assert!(!enforcer.is_closing(core.account()));
    }

    #[test]
    fn closing_slows_down_while_nothing_changes() {
        let mut core = core_of(&testkit::cfg(0), &[instrument()], stubborn(0));
        drive(&mut core, quotes(1));
        let desk = desk();
        let mut enforcer = Enforcer::new("probe", 1, KillPolicy::Flatten);
        desk.kill("probe", "test").unwrap();
        let mut attempts = Vec::new();
        for s in 10..70 {
            while let Some(kind) = enforcer.next(&core, &desk, t(s * 1_000)) {
                if kind == InputKind::Flatten {
                    attempts.push(s - 10);
                }
                let out = core.step(Input { at: t(s * 1_000), kind }).unwrap();
                if !out.intents.is_empty() {
                    core.resume(Err("database down".into())).unwrap();
                }
            }
        }
        assert_eq!(attempts, [0, 1, 3, 7, 15, 25, 35, 45, 55]);
        assert!(enforcer.is_closing(core.account()));
    }

    #[tokio::test]
    async fn one_alert_per_episode() {
        let desk = desk();
        assert!(desk.kill("probe", "first").unwrap());
        assert!(!desk.kill("probe", "second").unwrap());
        assert!(desk.kill_all("all\n\u{7} of them "));
        assert!(!desk.kill_all("again"));
        assert!(desk.kill("nobody", "x").unwrap_err().contains("unknown instance"));
        let mut ledger = stored(&desk).await;
        assert_eq!(ledger.alerts(), [(AlarmKind::Kill, Some("probe".into())), (AlarmKind::Kill, None)]);
        assert_eq!(ledger.rows().halts.all.as_deref(), Some("all   of them"));
        assert_eq!(ledger.rows().halts.one["probe"], "first", "the first reason stays");

        // The global kill outlives the clearing of one instance and the other way round.
        assert!(desk.clear("probe").unwrap());
        assert!(!desk.clear("probe").unwrap());
        assert!(desk.reason("probe").unwrap().starts_with("host kill switch"));
        desk.kill("other", "x").unwrap();
        assert!(desk.clear_all().unwrap());
        assert!(!desk.clear_all().unwrap());
        assert_eq!((desk.reason("probe"), desk.reason("other").is_some()), (None, true));
        desk.kill("probe", "new episode").unwrap();
        assert!(desk.flush(&mut ledger).await);
        assert_eq!(ledger.alerts().len(), 4);
        assert_eq!(ledger.rows().alarms.iter().filter(|a| a.kind == AlarmKind::Cleared).count(), 2);
        assert_eq!(ledger.rows().halts.one.len(), 2);
    }

    #[tokio::test]
    async fn a_drawdown_kills_and_a_daily_loss_only_locks() {
        let mut cfg = testkit::cfg(0);
        (cfg.limits.max_drawdown_pct, cfg.limits.daily_loss_pct) = (dec!(0.001), dec!(0.0005));
        let mut core = core_of(&cfg, &[instrument()], stubborn(0));
        let desk = desk();
        let mut enforcer = Enforcer::new("probe", 3, KillPolicy::Flatten);
        let see = |enforcer: &mut Enforcer, core: &InstanceCore| (0..5).for_each(|_| enforcer.observe(core, &desk));
        drive(&mut core, quotes(1));
        see(&mut enforcer, &core);
        assert_eq!(desk.reason("probe"), None);

        // Bought 1 at 100.1 for a deposit of 10,000: -5 locks the day.
        drive(&mut core, testkit::book(2, dec!(95), dec!(95.1)));
        see(&mut enforcer, &core);
        assert_eq!(desk.reason("probe"), None, "the account enforces its daily lock itself");
        assert_eq!(enforcer.next(&core, &desk, t(2)), None);
        let mut ledger = stored(&desk).await;
        assert_eq!(ledger.alerts(), [(AlarmKind::Lock, Some("probe".into()))]);
        assert_eq!(ledger.rows().alarms[0].generation, Some(3));

        // -10: drawdown.
        drive(&mut core, testkit::book(3, dec!(90), dec!(90.1)));
        see(&mut enforcer, &core);
        assert!(desk.reason("probe").unwrap().contains("drawdown"));
        for wanted in [true, false] {
            let kind = enforcer.next(&core, &desk, t(3)).unwrap();
            assert_eq!(matches!(kind, InputKind::Kill { on: true, .. }), wanted, "cancel first, then close");
            drive(&mut core, input(3, kind));
        }
        assert!(open_positions(core.account()).is_empty());
        see(&mut enforcer, &core);

        desk.clear("probe").unwrap();
        see(&mut enforcer, &core);
        assert_eq!(desk.reason("probe"), None, "the old breach is not told again");
        let off = enforcer.next(&core, &desk, t(4)).unwrap();
        assert!(matches!(off, InputKind::Kill { on: false, .. }));
        drive(&mut core, input(4, off));
        see(&mut enforcer, &core);
        assert_eq!(core.account().drawdown_kill(), None);
        assert!(desk.flush(&mut ledger).await);
        assert_eq!(ledger.alerts().len(), 2, "one for the lock, one for the kill");
        assert!(ledger.rows().halts.one.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_panic_kills_closes_and_alerts_once() {
        for policy in [KillPolicy::Flatten, KillPolicy::Hold] {
            let desk = desk();
            let mut seen = 0;
            let strategy = Scripted::new(move |ev, ctx: &mut Ctx<'_>| {
                if is_book(ev) {
                    seen += 1;
                    if seen == 1 {
                        ctx.submit(market_buy(dec!(1)));
                    }
                    assert!(seen < 4, "bug in the plugin");
                }
            });
            let rig = run(cfg(policy), strategy, wide(), &desk);
            books(&rig, 1..20).await;
            assert_eq!(rig.status().state, "stopped");
            assert_eq!(qty(&rig) > 0.0, policy == KillPolicy::Hold);
            assert!(desk.reason("probe").unwrap().contains("bug in the plugin"));
            let (status, _) = rig.stop().await;
            assert_eq!(status.state, "stopped");
            let ledger = stored(&desk).await;
            assert_eq!(ledger.alerts(), [(AlarmKind::Panic, Some("probe".into()))], "no second alert for the kill");
            assert!(ledger.rows().halts.one.contains_key("probe"), "stays off after a restart");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_clean_stop_is_no_alarm() {
        let desk = desk();
        let rig = run(cfg(KillPolicy::Flatten), stubborn(1), wide(), &desk);
        books(&rig, 1..6).await;
        rig.stop().await;
        assert_eq!(desk.reason("probe"), None);
        assert!(stored(&desk).await.rows().alarms.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn still_killed_after_a_restart() {
        for global in [false, true] {
            let before = desk();
            if global {
                before.kill_all("test");
            } else {
                before.kill("probe", "test").unwrap();
            }
            let mut ledger = stored(&before).await;
            let saved = ledger.rows().halts.clone();

            let after = desk_with(saved);
            assert!(after.reason("probe").unwrap().contains("test"));
            assert_eq!(after.reason("other").is_some(), global);
            // Started all the same, it must not get an order out.
            let rig = run(cfg(KillPolicy::Flatten), stubborn(3), wide(), &after);
            books(&rig, 1..30).await;
            assert!(rig.db.db().rows.is_empty());
            assert!(rig.status().locked);
            assert!(after.flush(&mut ledger).await);
            assert_eq!(ledger.alerts().len(), 1, "the same episode");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_kill_file_works_without_database_and_api() {
        let dir = TempDir::new();
        let file = dir.0.join("KILL");
        let desk = desk();
        let ledger = FakeLedger::default();
        ledger.rows().down = true;
        let switch = tokio::spawn(run_switch(desk.clone(), file.clone()));
        let keeper = tokio::spawn(run_ledger(desk.clone(), Box::new(ledger.clone())));
        let rig = run(cfg(KillPolicy::Flatten), stubborn(1), wide(), &desk);
        books(&rig, 1..15).await;
        assert!(desk.reason("probe").is_none() && qty(&rig) > 0.0);

        std::fs::write(&file, "owner says stop\nmore text\n").unwrap();
        books(&rig, 15..45).await;
        assert_eq!(desk.reason("other").as_deref(), Some("host kill switch: kill file: owner says stop"));
        assert_eq!((rig.status().open_orders, qty(&rig) > 0.0), (0, false));
        assert!(ledger.alerts().is_empty());
        assert!(desk.clear_all().unwrap_err().contains("kill file"), "it would be back within a second");

        ledger.rows().down = false;
        std::fs::remove_file(&file).unwrap();
        books(&rig, 45..80).await;
        assert!(desk.reason("probe").is_some(), "removing the file does not clear the kill");
        assert_eq!(ledger.alerts(), [(AlarmKind::Kill, None)], "one alert, stored once the database was back");
        assert!(ledger.rows().halts.all.is_some());
        assert!(desk.clear_all().unwrap());
        tokio::time::sleep(StdDuration::from_secs(2)).await;
        assert!(desk.reason("probe").is_none() && ledger.rows().halts.all.is_none());
        switch.abort();
        keeper.abort();
    }

    #[tokio::test]
    async fn an_empty_kill_file_or_a_directory_of_that_name_kills_too() {
        let dir = TempDir::new();
        let desk = desk();
        desk.check_file(&dir.0.join("KILL")).await;
        assert_eq!(desk.reason("probe"), None);
        desk.check_file(&dir.0).await;
        assert_eq!(desk.reason("probe").as_deref(), Some("host kill switch: kill file"));
    }

    #[tokio::test]
    async fn a_lost_answer_does_not_store_an_alarm_twice() {
        let desk = desk();
        let mut ledger = FakeLedger::default();
        ledger.rows().down = true;
        desk.kill_all("x");
        desk.kill("probe", "y").unwrap();
        for _ in 0..3 {
            assert!(!desk.flush(&mut ledger).await);
        }
        desk.clear("probe").unwrap();
        ledger.rows().down = false;
        ledger.rows().lose_answer = true;
        assert!(!desk.flush(&mut ledger).await);
        assert!(desk.flush(&mut ledger).await);
        assert_eq!(ledger.rows().alarms.len(), 3, "two kills and one cleared");
        let halts = ledger.rows().halts.clone();
        assert_eq!((halts.all.as_deref(), halts.one.len()), (Some("x"), 0), "the latest state wins");
    }

    static CLOCK: AtomicI64 = AtomicI64::new(0);

    #[tokio::test(start_paused = true)]
    async fn the_loss_of_all_instances_halts_until_midnight() {
        const MIDNIGHT_MS: i64 = 16 * 3_600_000;
        let late = || t(CLOCK.load(Ordering::SeqCst));
        let desk = Desk::new(["probe".to_owned()].into(), Halts::default(), Notifier::default(), late);
        // 0.05 % of 10,000.
        let portfolio = Portfolio::new(HostLimits { max_gross_usd: dec!(1_000_000), daily_loss_pct: dec!(0.0005) });
        let rig = run(cfg(KillPolicy::Flatten), stubborn(1), portfolio, &desk);
        books(&rig, 1..6).await;
        refresh(&rig, 16).await;
        assert!(desk.reason("probe").is_none() && qty(&rig) > 0.0);
        rig.feed(testkit::book(1_700, dec!(94.0), dec!(94.1))).await;
        assert!(desk.reason("probe").unwrap().starts_with("host locked until 2027-01-16 00:00 UTC: daily loss of all"));
        books(&rig, 18..30).await;
        refresh(&rig, 40).await;
        assert_eq!((rig.status().open_orders, qty(&rig) > 0.0), (0, false));
        let ledger = stored(&desk).await;
        assert_eq!(ledger.alerts(), [(AlarmKind::Lock, None)]);
        assert!(ledger.rows().halts.day.as_ref().unwrap().lock.is_some());

        CLOCK.store(MIDNIGHT_MS - 1, Ordering::SeqCst);
        desk.end_day();
        assert!(desk.reason("probe").is_some());
        CLOCK.store(MIDNIGHT_MS, Ordering::SeqCst);
        desk.end_day();
        assert_eq!(desk.reason("probe"), None);
        rig.feed(tick(MIDNIGHT_MS)).await;
        assert!(!rig.status().locked);
    }

    #[tokio::test(start_paused = true)]
    async fn an_order_above_the_gross_limit_leaves_no_row() {
        let portfolio = Portfolio::new(HostLimits { max_gross_usd: dec!(120), daily_loss_pct: dec!(0.5) });
        let desk = desk();
        // 1 at 100 fits, the next 0.1 twice, then no more.
        let rig = run(cfg(KillPolicy::Flatten), stubborn(1), portfolio, &desk);
        books(&rig, 1..10).await;
        assert_eq!(rig.db.db().rows.len(), 2, "1 x 100.05 + 0.1 x 100.05; a second 0.1 would make 120.06");
        assert_eq!(desk.reason("probe"), None, "a full portfolio is no kill");
        refresh(&rig, 20).await;
        assert!(rig.status().refused > 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_notify_command_gets_severity_name_and_message() {
        let dir = TempDir::new();
        let (script, out) = (dir.0.join("notify.sh"), dir.0.join("out"));
        std::fs::write(&script, format!("printf '%s|' \"$@\" >> {}\n", out.display())).unwrap();
        let notifier = Notifier::new(&format!("sh {} -t", script.display()));
        let desk = Desk::new(["probe".to_owned()].into(), Halts::default(), notifier, wall);
        desk.kill("probe", "a \"quoted\" $reason").unwrap();
        desk.kill("probe", "again").unwrap();
        for _ in 0..100 {
            tokio::time::sleep(StdDuration::from_millis(20)).await;
            if std::fs::read_to_string(&out).is_ok_and(|s| s.ends_with('|')) {
                break;
            }
        }
        tokio::time::sleep(StdDuration::from_millis(50)).await;
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "-t|CRITICAL|probe|kill: a \"quoted\" $reason|");
        // A command that does not exist must not hurt.
        let broken = Desk::new(["probe".to_owned()].into(), Halts::default(), Notifier::new("/no/such/command"), wall);
        assert!(broken.kill("probe", "x").unwrap());
        tokio::time::sleep(StdDuration::from_millis(20)).await;
    }

    /// Scratch database only. It kills the whole host there: run alone
    /// (`--test-threads=1`).
    #[tokio::test]
    #[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
    async fn postgres_kills_survive_a_restart() {
        let pool = PgPool::connect(&std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL")).await.unwrap();
        store::ensure_schema(&pool).await.unwrap();
        // Migrations 005 and 007 without the hypertable.
        sqlx::raw_sql(
            "CREATE TABLE IF NOT EXISTS alerts (severity TEXT NOT NULL, kind TEXT NOT NULL, venue TEXT, message TEXT NOT NULL, \
             ts TIMESTAMPTZ NOT NULL, symbol TEXT)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let now = Utc::now();
        let ids = ["a", "b"].map(|s| format!("kill-{s}-{}", now.timestamp_micros()));
        let cfgs = ids.clone().map(|id| InstanceCfg { id, ..testkit::cfg(0) });
        for cfg in &cfgs {
            assert_eq!(admit(&pool, cfg, now).await.unwrap(), None);
        }
        let mut ledger = PgLedger::new(&pool);
        let new_desk = |halts| Desk::new(ids.iter().cloned().collect(), halts, Notifier::default(), Utc::now);

        let desk = new_desk(Halts::load(&pool, now).await.unwrap());
        desk.kill(&ids[0], "it's me").unwrap();
        assert!(desk.flush(&mut ledger).await);
        let saved = Halts::load(&pool, now).await.unwrap();
        assert_eq!(saved.one.get(&ids[0]).map(String::as_str), Some("it's me"));
        assert!(admit(&pool, &cfgs[0], now).await.unwrap().unwrap().contains("it's me"), "a restart does not start it");
        assert_eq!(admit(&pool, &cfgs[1], now).await.unwrap(), None);

        // The same alarm again, as after a lost answer.
        let alarm = Alarm { at: Utc::now(), kind: AlarmKind::Panic, instance: Some(ids[1].clone()), generation: Some(7), reason: "x".into() };
        ledger.alarm(&alarm, false).await.unwrap();
        ledger.alarm(&alarm, true).await.unwrap();
        let count = |symbol: String| {
            let pool = pool.clone();
            async move {
                let alerts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM alerts WHERE symbol = $1").bind(&symbol).fetch_one(&pool).await.unwrap();
                (alerts, store::events(&pool, Some(&symbol), 10).await.unwrap().len())
            }
        };
        assert_eq!((count(ids[0].clone()).await, count(ids[1].clone()).await), ((1, 1), (1, 1)));

        let lock = LockInfo { at: now, reason: "daily loss".into(), until: now + Duration::days(1) };
        desk.lock_day(RiskDay { day: now.date_naive(), start_equity: dec!(20000), lock: Some(lock) });
        desk.kill_all("everything");
        assert!(desk.flush(&mut ledger).await);
        let restarted = new_desk(Halts::load(&pool, now).await.unwrap());
        assert!(restarted.reason(&ids[1]).unwrap().contains("everything"));
        assert!(admit(&pool, &cfgs[1], now).await.unwrap().unwrap().contains("everything"));
        restarted.clear_all().unwrap();
        restarted.clear(&ids[0]).unwrap();
        assert!(restarted.flush(&mut ledger).await);
        assert!(admit(&pool, &cfgs[1], now).await.unwrap().unwrap().contains("host locked until"));
        assert_eq!(count(ids[0].clone()).await, (1, 2), "clearing is an event, not an alert");

        sqlx::query("DELETE FROM tm_risk_days WHERE account = $1").bind(HOST_ACCOUNT).execute(&pool).await.unwrap();
        assert_eq!(admit(&pool, &cfgs[0], now).await.unwrap(), None);
    }
}
