//! Control part of the strategy host (F3-22): carries out what the API asks for
//! and puts together what it shows.
//!
//! Halts belong to the [`Desk`]: a kill goes straight there and waits for
//! nothing, least of all for the database. Start, stop and lifecycle are wishes
//! of the owner, kept in `st_instances`. A stop also ends the task at once.
//! There is no start inside the running process: what is stopped, blocked or only
//! closing its position comes back with the next start of the host.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use dashboard_api::strategies::{
    StCommand, StCommandDto, StEquityDto, StError, StEventDto, StFillDto, StHost, StHostDto, StInstanceDetailDto, StInstanceDto,
    StLifecycle, StOrderDto, StPage, StPageDto, StStateDto, StStrategyDto,
};
use serde_json::json;
use shared_core::math::decimal::to_f64;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinError;
use tokio::time::MissedTickBehavior;
use tracing::warn;

use super::config::{InstanceCfg, KillPolicy};
use super::core::InputKind;
use super::kill::{Desk, Halts};
use super::portfolio::Portfolio;
use super::records::{name, Facts, Records};
use super::store::{DesiredState, Lifecycle};
use crate::platform::strategies::registry;

/// One question to the database; a command asks at most three and the API waits 10 s.
const DB_TIMEOUT: Duration = Duration::from_secs(2);
const FACTS_EVERY: Duration = Duration::from_secs(5);

const NOW: &str = "now";
const AFTER_RESTART: &str = "after_restart";

type StResult<T> = Result<T, StError>;

/// One configured instance, as the host hands it over.
pub struct Part {
    pub cfg: InstanceCfg,
    /// The sender lives as long as the instance runs or the host still tries to
    /// start it.
    pub status: watch::Receiver<Arc<StInstanceDto>>,
    /// `None`: not started, maybe later ([`Control::started`]).
    pub control: Option<mpsc::Sender<InputKind>>,
}

struct Task {
    control: mpsc::Sender<InputKind>,
    since: DateTime<Utc>,
}

struct Slot {
    cfg: InstanceCfg,
    status: watch::Receiver<Arc<StInstanceDto>>,
    /// Set once: no instance starts twice in one process.
    task: OnceLock<Task>,
    /// The owner wants it stopped.
    asked: AtomicBool,
}

impl Slot {
    fn alive(&self) -> bool {
        self.task.get().is_some_and(|t| !t.control.is_closed())
    }

    /// Its venue does not answer yet: the host starts it when it does.
    fn waiting(&self) -> bool {
        self.task.get().is_none() && self.status.has_changed().is_ok()
    }

    fn asked(&self) -> bool {
        self.asked.load(Ordering::SeqCst)
    }

    /// Trades, as far as nothing halts it. A strategy that panicked is stopped
    /// while its task goes on, and so is one whose task only closes a position.
    fn runs(&self) -> bool {
        self.alive() && !self.asked() && !matches!(self.status.borrow().state.as_str(), "stopped" | "closing" | "stuck")
    }

    /// Why no order can close what it holds, if so: the instruments do not trade.
    fn stuck(&self) -> Option<String> {
        let status = self.status.borrow();
        // A running instance has no other reason to give one.
        matches!(status.state.as_str(), "stuck" | "running").then(|| status.reason.clone()).flatten()
    }

    /// Stops the task. `false`: there is none any more.
    fn send_stop(&self) -> bool {
        // The queue only ever holds a few stops: it cannot be full.
        self.task.get().is_some_and(|t| t.control.try_send(InputKind::Stop).is_ok())
    }

    fn holds(&self) -> bool {
        self.status.borrow().positions.iter().any(|p| p.qty.abs() > 0.0)
    }

    /// When and how it trades again if nothing is in its way.
    fn outlook(&self) -> (&'static str, &'static str) {
        if self.runs() {
            (NOW, "it is running")
        } else if self.waiting() {
            (NOW, "it starts as soon as its venue answers")
        } else {
            (AFTER_RESTART, "it comes back with the next start of the host")
        }
    }
}

/// What a command did.
struct Done {
    changed: bool,
    effect: &'static str,
    message: String,
}

fn done(changed: bool, effect: &'static str, message: impl Into<String>) -> Done {
    Done { changed, effect, message: message.into() }
}

fn conflict<T>(code: &'static str, message: impl Into<String>) -> StResult<T> {
    Err(StError::Conflict { code, message: message.into() })
}

/// The answer of the database, or why there is none in time.
async fn in_time<T>(call: impl std::future::Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::time::timeout(DB_TIMEOUT, call).await.unwrap_or_else(|_| Err("timeout".into()))
}

/// What the database said last.
#[derive(Default)]
struct Known {
    at: DateTime<Utc>,
    facts: BTreeMap<String, Facts>,
}

/// [`StHost`] of the strategy host.
pub struct Control {
    /// In config order.
    slots: Vec<Slot>,
    desk: Desk,
    halts: watch::Receiver<Halts>,
    portfolio: Portfolio,
    records: Arc<dyn Records>,
    wall: fn() -> DateTime<Utc>,
    known: Mutex<Known>,
    /// Held by whoever reads or stores wishes, so the last one wins and
    /// [`Known`] never goes back. Nothing that stops trading waits for it.
    turn: tokio::sync::Mutex<()>,
}

impl Control {
    /// Production passes `Utc::now`.
    #[must_use]
    pub fn new(parts: Vec<Part>, desk: Desk, portfolio: Portfolio, records: Arc<dyn Records>, wall: fn() -> DateTime<Utc>) -> Arc<Self> {
        let slot = |Part { cfg, status, control }: Part| {
            let since = status.borrow().updated_at;
            let task = control.map_or_else(OnceLock::new, |control| OnceLock::from(Task { control, since }));
            Slot { cfg, status, task, asked: AtomicBool::new(false) }
        };
        let halts = desk.subscribe();
        let slots = parts.into_iter().map(slot).collect();
        Arc::new(Self { slots, desk, halts, portfolio, records, wall, known: Mutex::default(), turn: tokio::sync::Mutex::default() })
    }

    /// An instance that had to wait for its venue has a task now.
    pub fn started(&self, id: &str, control: mpsc::Sender<InputKind>, since: DateTime<Utc>) {
        let Ok(slot) = self.slot(id) else { return };
        let _ = slot.task.set(Task { control, since });
        // The owner stopped it while it was starting.
        if slot.asked() {
            slot.send_stop();
        }
    }

    /// Why the end of the task of instance `id` must end the host, if so. Only
    /// the owner may stop a single one. A task that failed (a panic outside the
    /// strategy) kills its instance first: the host stores the kill on its way
    /// out, and a restart does not trade that instance again.
    #[must_use]
    pub fn unexpected_end(&self, id: &str, ended: Result<(), JoinError>) -> Option<String> {
        match ended {
            Ok(()) if self.slot(id).is_ok_and(Slot::asked) => None,
            Ok(()) => Some(format!("instance {id} ended by itself")),
            Err(e) => {
                let reason = format!("its task failed: {e}");
                if let Err(unknown) = self.desk.task_failed(id, &reason) {
                    warn!(id, unknown, "a failed task without its instance");
                }
                Some(format!("instance {id}: {reason}"))
            }
        }
    }

    fn slot(&self, id: &str) -> StResult<&Slot> {
        self.slots.iter().find(|s| s.cfg.id == id).ok_or(StError::UnknownInstance)
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the facts; the caller has the [`Self::turn`].
    async fn read(&self) -> Result<(), String> {
        let at = (self.wall)();
        let facts = in_time(self.records.facts(at)).await?;
        *self.known() = Known { at, facts };
        Ok(())
    }

    async fn refresh(&self) -> Result<(), String> {
        let _turn = self.turn.lock().await;
        self.read().await
    }

    /// What the database says right now; the caller has the [`Self::turn`].
    async fn fresh(&self, id: &str) -> StResult<Facts> {
        self.read().await.map_err(StError::Database)?;
        self.known().facts.get(id).copied().ok_or_else(|| StError::Database(format!("{id} is not in st_instances")))
    }

    fn stored(&self, id: &str, change: impl FnOnce(&mut Facts)) {
        if let Some(facts) = self.known().facts.get_mut(id) {
            change(facts);
        }
    }

    fn instance(&self, slot: &Slot, halts: &Halts, known: &Known) -> StInstanceDto {
        let id = &slot.cfg.id;
        let mut dto = StInstanceDto::clone(&slot.status.borrow());
        dto.alive = slot.alive();
        dto.started_at = slot.task.get().map(|t| t.since);
        dto.killed = halts.all.is_some() || halts.one.contains_key(id);
        dto.halt_reason = halts.reason(id);
        let Some(facts) = known.facts.get(id) else { return dto };
        dto.lifecycle = name(&facts.lifecycle);
        dto.desired_state = name(&facts.desired);
        dto.equity_retail = facts.equity_retail;
        dto.fills_1h = Some(facts.fills_1h);
        if dto.generation == 0 {
            // Never started by this process: what the last one left. With a
            // position the host has valued it already.
            dto.generation = facts.generation;
            if !slot.holds() {
                dto.equity = facts.equity.unwrap_or(dto.equity);
            }
        } else if known.at.date_naive() == (self.wall)().date_naive() {
            dto.day_pnl = facts.day_start.map(|start| dto.equity - start);
            dto.day_loss_limit = facts.day_start.map(|start| start * to_f64(slot.cfg.limits.daily_loss_pct));
        }
        dto
    }

    // -------------------------------------------------------- commands

    async fn stop(&self, slot: &Slot) -> StResult<Done> {
        let id = &slot.cfg.id;
        let holds = slot.holds();
        let closes = slot.cfg.on_kill == KillPolicy::Flatten && self.desk.reason(id).is_some();
        if slot.alive() && !slot.asked() && holds && closes && slot.stuck().is_none() {
            return conflict("closing", "the kill switch is still closing its position; stop it when that is done");
        }
        // First what needs no database.
        let stopping = !slot.asked.swap(true, Ordering::SeqCst) && slot.send_stop();
        let _turn = self.turn.lock().await;
        let before = self.known().facts.get(id).map(|f| f.desired);
        if let Err(e) = in_time(self.records.set_desired(id, DesiredState::Stopped, (self.wall)())).await {
            warn!(instance = %id, error = %e, "stop not stored");
            return Err(StError::NotStored("it stops, but a restart of the host would start it again: send the stop again".into()));
        }
        self.stored(id, |f| f.desired = DesiredState::Stopped);
        let message = match (stopping, holds) {
            (true, true) => "it stops; its open position stays and is not valued until it runs again",
            (true, false) => "it stops",
            (false, _) => "it stays stopped, also after a restart of the host",
        };
        Ok(done(stopping || before != Some(DesiredState::Stopped), NOW, message))
    }

    async fn start(&self, slot: &Slot) -> StResult<Done> {
        let id = &slot.cfg.id;
        let _turn = self.turn.lock().await;
        let facts = self.fresh(id).await?;
        let killed = {
            let halts = self.halts.borrow();
            halts.all.is_some() || halts.one.contains_key(id)
        };
        if killed {
            return conflict("killed", "it is killed: clear the kill first");
        }
        if facts.lifecycle != Lifecycle::Paper {
            return conflict("not_paper", format!("its lifecycle is {}: make it paper first", name(&facts.lifecycle)));
        }
        let changed = facts.desired != DesiredState::Running;
        if changed {
            in_time(self.records.set_desired(id, DesiredState::Running, (self.wall)())).await.map_err(StError::Database)?;
            self.stored(id, |f| f.desired = DesiredState::Running);
        }
        if slot.waiting() {
            slot.asked.store(false, Ordering::SeqCst);
        }
        let (effect, message) = slot.outlook();
        Ok(done(changed, effect, message))
    }

    async fn lifecycle(&self, slot: &Slot, to: StLifecycle) -> StResult<Done> {
        let id = &slot.cfg.id;
        let to = match to {
            StLifecycle::Candidate => Lifecycle::Candidate,
            StLifecycle::Paper => Lifecycle::Paper,
            StLifecycle::Retired => Lifecycle::Retired,
        };
        let _turn = self.turn.lock().await;
        let facts = self.fresh(id).await?;
        if facts.lifecycle == to {
            return Ok(done(false, NOW, format!("it is {} already", name(&to))));
        }
        if to != Lifecycle::Paper && (slot.alive() || (slot.waiting() && !slot.asked())) {
            return conflict("still_running", "it is running: stop it first");
        }
        if to == Lifecycle::Candidate && facts.generation == 0 {
            return conflict("never_started", "it never ran: the next start of the host would make it paper again");
        }
        in_time(self.records.set_lifecycle(id, to, (self.wall)())).await.map_err(StError::Database)?;
        self.stored(id, |f| f.lifecycle = to);
        Ok(if to != Lifecycle::Paper {
            done(true, NOW, "the host does not start it any more")
        } else if facts.desired == DesiredState::Running {
            done(true, AFTER_RESTART, "it comes back with the next start of the host")
        } else {
            done(true, AFTER_RESTART, "it may run again; it is still stopped by the owner")
        })
    }

    fn kill(&self, slot: &Slot, reason: &str) -> StResult<Done> {
        let changed = self.desk.kill(&slot.cfg.id, reason).map_err(|_| StError::UnknownInstance)?;
        let message = match (slot.alive(), slot.cfg.on_kill) {
            (true, KillPolicy::Flatten) if slot.stuck().is_some() => "its position cannot be closed while its instrument does not trade",
            (true, KillPolicy::Flatten) => "its orders are cancelled and its position is closed",
            (true, KillPolicy::Hold) => "its orders are cancelled, its position stays",
            (false, KillPolicy::Flatten) if slot.holds() && slot.waiting() => {
                "it is not running: as soon as its venue answers, its position is closed and nothing else"
            }
            (false, KillPolicy::Flatten) if slot.holds() => {
                "it is not running, so nothing is closed now; the next start of the host closes its position if it is a running paper instance"
            }
            (false, _) => "it is not running, so nothing is closed; it does not start until the kill is cleared",
        };
        Ok(done(changed, NOW, message))
    }

    fn clear_kill(&self, slot: &Slot) -> StResult<Done> {
        let changed = self.desk.clear(&slot.cfg.id).map_err(|_| StError::UnknownInstance)?;
        let (effect, mut message) = slot.outlook();
        if slot.alive() && !slot.runs() && slot.holds() {
            message = "its position stays and is only valued; it trades again with the next start of the host";
        }
        Ok(match self.desk.reason(&slot.cfg.id) {
            Some(reason) => done(changed, effect, format!("still halted, {reason}")),
            None => done(changed, effect, message),
        })
    }

    fn clear_kill_all(&self) -> StResult<Done> {
        let changed = self.desk.clear_all().or_else(|e| conflict("kill_file", e))?;
        let later: Vec<&str> = self.slots.iter().filter(|s| s.outlook().0 != NOW).map(|s| s.cfg.id.as_str()).collect();
        let effect = if later.len() == self.slots.len() { AFTER_RESTART } else { NOW };
        let mut message = vec!["single kills stay".to_owned()];
        if !later.is_empty() {
            message.push(format!("only after a restart of the host: {}", later.join(", ")));
        }
        if let Some(lock) = self.halts.borrow().day.as_ref().and_then(|d| d.lock.as_ref()) {
            message.push(format!("the daily loss lock holds until {}", lock.until.format("%F %H:%M UTC")));
        }
        Ok(done(changed, effect, message.join("; ")))
    }
}

/// Keeps what the API shows from the database a few seconds old; never returns.
pub async fn run_facts(control: Arc<Control>) {
    let mut tick = tokio::time::interval(FACTS_EVERY);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut failed = false;
    loop {
        tick.tick().await;
        let result = control.refresh().await;
        if let (Err(e), false) = (&result, failed) {
            warn!(error = %e, "the state for the API cannot be read, the last one stays");
        }
        failed = result.is_err();
    }
}

#[async_trait]
impl StHost for Control {
    fn strategies(&self) -> Vec<StStrategyDto> {
        let one = |entry: &registry::Entry| {
            let meta = (entry.meta)();
            StStrategyDto {
                name: meta.name.into(),
                category: name(&meta.category),
                version: meta.version,
                description: meta.description.into(),
                params_schema: meta.params_schema(),
                instances: self.slots.iter().filter(|s| s.cfg.strategy == meta.name).map(|s| s.cfg.id.clone()).collect(),
            }
        };
        registry::ALL.iter().map(one).collect()
    }

    fn state(&self) -> StStateDto {
        let halts = self.halts.borrow().clone();
        let totals = self.portfolio.totals();
        let day_lock = halts.day.as_ref().and_then(|d| d.lock.as_ref());
        let host = StHostDto {
            killed: halts.all.is_some(),
            kill_reason: halts.all.clone(),
            day_lock_reason: day_lock.map(|l| l.reason.clone()),
            day_lock_until: day_lock.map(|l| l.until),
            gross_usd: to_f64(totals.gross),
            max_gross_usd: to_f64(totals.max_gross),
            day_start_equity: to_f64(totals.start),
            day_pnl: to_f64(totals.pnl),
            day_loss_limit: to_f64(totals.loss_limit),
            updated_at: (self.wall)(),
        };
        let known = self.known();
        StStateDto { host, instances: self.slots.iter().map(|s| self.instance(s, &halts, &known)).collect() }
    }

    fn stores(&self) -> bool {
        self.records.is_up()
    }

    async fn command(&self, command: StCommand) -> StResult<StCommandDto> {
        let (id, action) = (command.instance().map(str::to_owned), command.action().to_owned());
        let Done { changed, effect, message } = match command {
            StCommand::Start { id } => self.start(self.slot(&id)?).await?,
            StCommand::Stop { id } => self.stop(self.slot(&id)?).await?,
            StCommand::Lifecycle { id, lifecycle } => self.lifecycle(self.slot(&id)?, lifecycle).await?,
            StCommand::Kill { id, reason } => self.kill(self.slot(&id)?, &reason)?,
            StCommand::ClearKill { id } => self.clear_kill(self.slot(&id)?)?,
            StCommand::KillAll { reason } => done(self.desk.kill_all(&reason), NOW, "every instance is halted until the kill is cleared"),
            StCommand::ClearKillAll => self.clear_kill_all()?,
        };
        Ok(StCommandDto { id, action, changed, effect: effect.into(), message })
    }

    async fn detail(&self, id: &str) -> StResult<StInstanceDetailDto> {
        let slot = self.slot(id)?;
        let stored = self.records.stored(id).await?;
        let halts = self.halts.borrow().clone();
        let instance = self.instance(slot, &halts, &self.known());
        Ok(StInstanceDetailDto {
            instance,
            config: json!(slot.cfg),
            snapshot: stored.snapshot,
            snapshot_at: stored.snapshot_at,
            report: stored.report,
        })
    }

    async fn equity(&self, id: &str, page: StPage) -> StResult<StPageDto<StEquityDto>> {
        self.records.equity(id, page).await
    }

    async fn fills(&self, id: &str, page: StPage) -> StResult<StPageDto<StFillDto>> {
        self.records.fills(id, page).await
    }

    async fn orders(&self, id: &str, page: StPage) -> StResult<StPageDto<StOrderDto>> {
        self.records.orders(id, page).await
    }

    async fn events(&self, id: &str, page: StPage) -> StResult<StPageDto<StEventDto>> {
        self.records.events(id, page).await
    }
}

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;
    use shared_core::types::Side;

    use super::super::host::blocked;
    use super::super::host::tests::{is_book, quotes, settle, start, tick, Fake, Rig, TempDir};
    use super::super::kill::{AlarmKind, Notifier};
    use super::super::portfolio::HostLimits;
    use super::super::records::Stored;
    use super::super::testkit::{self, limit, t, Scripted};
    use super::*;

    fn wall() -> DateTime<Utc> {
        t(0)
    }

    const FACTS: Facts = Facts {
        lifecycle: Lifecycle::Paper,
        desired: DesiredState::Running,
        generation: 3,
        day_start: Some(9_900.0),
        equity: Some(9_950.0),
        equity_retail: Some(9_800.0),
        fills_1h: 7,
    };

    /// Database double.
    #[derive(Default)]
    struct Rows {
        facts: BTreeMap<String, Facts>,
        down: bool,
        /// Does not answer at all.
        hangs: bool,
    }

    #[derive(Clone, Default)]
    struct FakeRecords(Arc<Mutex<Rows>>);

    impl FakeRecords {
        fn rows(&self) -> MutexGuard<'_, Rows> {
            self.0.lock().unwrap()
        }

        fn of(&self, id: &str) -> Facts {
            self.rows().facts[id]
        }

        async fn change(&self, id: &str, f: impl FnOnce(&mut Facts) + Send) -> Result<(), String> {
            self.answer().await?;
            f(self.rows().facts.get_mut(id).ok_or("no row")?);
            Ok(())
        }

        async fn answer(&self) -> Result<(), String> {
            if self.rows().hangs {
                std::future::pending::<()>().await;
            }
            if self.rows().down { Err("down".into()) } else { Ok(()) }
        }
    }

    #[async_trait]
    impl Records for FakeRecords {
        async fn facts(&self, _now: DateTime<Utc>) -> Result<BTreeMap<String, Facts>, String> {
            self.answer().await?;
            Ok(self.rows().facts.clone())
        }
        async fn set_desired(&self, id: &str, desired: DesiredState, _now: DateTime<Utc>) -> Result<(), String> {
            self.change(id, |f| f.desired = desired).await
        }
        async fn set_lifecycle(&self, id: &str, lifecycle: Lifecycle, _now: DateTime<Utc>) -> Result<(), String> {
            self.change(id, |f| f.lifecycle = lifecycle).await
        }
        async fn stored(&self, _id: &str) -> Result<Stored, StError> {
            Ok(Stored { snapshot: json!({ "regime": "ranging" }), ..Stored::default() })
        }
        async fn equity(&self, _id: &str, _page: StPage) -> StResult<StPageDto<StEquityDto>> {
            Err(StError::BadCursor)
        }
        async fn fills(&self, _id: &str, _page: StPage) -> StResult<StPageDto<StFillDto>> {
            Err(StError::BadCursor)
        }
        async fn orders(&self, _id: &str, _page: StPage) -> StResult<StPageDto<StOrderDto>> {
            Err(StError::BadCursor)
        }
        async fn events(&self, _id: &str, _page: StPage) -> StResult<StPageDto<StEventDto>> {
            Err(StError::BadCursor)
        }
    }

    /// `probe` runs for real and buys 1 on the first book, or rests a bid far
    /// below it; `other` is blocked.
    struct Scene {
        control: Arc<Control>,
        records: FakeRecords,
        desk: Desk,
        rig: Rig,
        /// Next book.
        step: i64,
    }

    fn named(id: &str, on_kill: KillPolicy) -> InstanceCfg {
        InstanceCfg { id: id.into(), on_kill, ..testkit::cfg(50) }
    }

    async fn scene(buys: bool, on_kill: KillPolicy) -> Scene {
        let records = FakeRecords::default();
        records.rows().facts = [("probe".to_owned(), FACTS), ("other".to_owned(), FACTS)].into();
        let desk = Desk::new(["probe".to_owned(), "other".to_owned()].into(), Halts::default(), Notifier::default(), wall);
        let portfolio = Portfolio::new(HostLimits { max_gross_usd: dec!(1_000_000), daily_loss_pct: dec!(0.5) });
        let price = if buys { dec!(100.1) } else { dec!(99.5) };
        let mut sent = false;
        let strategy = Scripted::new(move |ev, ctx| {
            if is_book(ev) && !std::mem::replace(&mut sent, true) {
                ctx.submit(limit(Side::Buy, dec!(1), price));
            }
        });
        let core = testkit::core(Box::new(strategy), 50);
        let cfg = named("probe", on_kill);
        let rig = start(cfg.clone(), core, 256, None, Fake::default(), (portfolio.clone(), desk.clone()));
        let other = named("other", on_kill);
        let parts = vec![
            Part { status: rig.handle.status.clone(), control: Some(rig.handle.control.clone()), cfg },
            Part { status: watch::channel(Arc::new(blocked(&other, "no history".into(), wall()))).1, control: None, cfg: other },
        ];
        let control = Control::new(parts, desk.clone(), portfolio, Arc::new(records.clone()), wall);
        control.refresh().await.unwrap();
        let mut scene = Scene { control, records, desk, rig, step: 1 };
        scene.go(20).await;
        scene
    }

    impl Scene {
        /// Books every 100 ms.
        async fn go(&mut self, books: i64) {
            for _ in 0..books {
                self.rig.feed(quotes(self.step * 100)).await;
                tokio::time::sleep(Duration::from_millis(100)).await;
                self.step += 1;
            }
            self.rig.feed(tick(self.step * 100)).await;
        }

        fn show(&self, id: &str) -> StInstanceDto {
            self.control.state().instances.into_iter().find(|i| i.id == id).unwrap()
        }

        async fn send(&self, command: StCommand) -> Result<(bool, String), StError> {
            let action = command.action();
            let answer = self.control.command(command).await?;
            assert_eq!(answer.action, action);
            assert!(!answer.message.is_empty());
            Ok((answer.changed, answer.effect))
        }
    }

    fn stop(id: &str) -> StCommand {
        StCommand::Stop { id: id.into() }
    }

    fn go(id: &str) -> StCommand {
        StCommand::Start { id: id.into() }
    }

    fn kill(id: &str) -> StCommand {
        StCommand::Kill { id: id.into(), reason: "test".into() }
    }

    fn clear(id: &str) -> StCommand {
        StCommand::ClearKill { id: id.into() }
    }

    fn lifecycle(id: &str, lifecycle: StLifecycle) -> StCommand {
        StCommand::Lifecycle { id: id.into(), lifecycle }
    }

    /// What [`Scene::send`] gives.
    #[allow(clippy::unnecessary_wraps)]
    fn says(changed: bool, effect: &str) -> Result<(bool, String), StError> {
        Ok((changed, effect.to_owned()))
    }

    /// Code of a refusal.
    fn code(answer: Result<(bool, String), StError>) -> &'static str {
        match answer {
            Err(StError::Conflict { code, .. }) => code,
            other => panic!("not refused: {other:?}"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_ends_one_instance_and_is_remembered() {
        let mut s = scene(false, KillPolicy::Flatten).await;
        assert_eq!((s.show("probe").open_orders, s.show("probe").alive), (1, true));
        assert_eq!(s.control.unexpected_end("probe", Ok(())).as_deref(), Some("instance probe ended by itself"));

        assert_eq!(s.send(stop("probe")).await, says(true, NOW));
        s.go(5).await;
        let shown = s.show("probe");
        assert_eq!((shown.state.as_str(), shown.open_orders, shown.alive), ("stopped", 0, false));
        assert_eq!((shown.desired_state.as_str(), s.records.of("probe").desired), ("stopped", DesiredState::Stopped));
        assert_eq!(s.control.unexpected_end("probe", Ok(())), None, "the host goes on");

        assert_eq!(s.send(stop("probe")).await, says(false, NOW), "repeated");
        assert_eq!(s.send(stop("other")).await, says(true, NOW), "a blocked one must not start either");
        assert_eq!(s.send(stop("other")).await, says(false, NOW));
        assert_eq!(s.send(stop("nobody")).await, Err(StError::UnknownInstance));
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_works_without_the_database_and_says_so() {
        for hangs in [false, true] {
            let mut s = scene(false, KillPolicy::Flatten).await;
            (s.records.rows().down, s.records.rows().hangs) = (!hangs, hangs);
            assert!(matches!(s.send(stop("probe")).await, Err(StError::NotStored(_))), "hangs: {hangs}");
            s.go(5).await;
            assert!(!s.show("probe").alive);
            assert_eq!(s.records.of("probe").desired, DesiredState::Running);
            (s.records.rows().down, s.records.rows().hangs) = (false, false);
            assert_eq!(s.send(stop("probe")).await, says(true, NOW));
            assert_eq!(s.records.of("probe").desired, DesiredState::Stopped);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_waits_until_a_kill_has_closed_the_position() {
        let mut s = scene(true, KillPolicy::Flatten).await;
        assert!(s.show("probe").positions.iter().any(|p| p.qty > 0.0));
        assert_eq!(s.send(kill("probe")).await, says(true, NOW));
        assert_eq!(code(s.send(stop("probe")).await), "closing");
        assert_eq!(s.records.of("probe").desired, DesiredState::Running, "nothing was changed");
        s.go(30).await;
        assert!(s.show("probe").alive && s.show("probe").positions.iter().all(|p| p.qty.abs() < 1e-9), "{:?}", s.show("probe"));
        assert_eq!(s.send(stop("probe")).await, says(true, NOW));

        // Held on purpose: nothing to wait for.
        let s = scene(true, KillPolicy::Hold).await;
        assert_eq!(s.send(kill("probe")).await, says(true, NOW));
        assert_eq!(s.send(stop("probe")).await, says(true, NOW));
    }

    #[tokio::test(start_paused = true)]
    async fn a_kill_waits_for_nothing() {
        let s = scene(false, KillPolicy::Flatten).await;
        s.records.rows().hangs = true;
        let control = Arc::clone(&s.control);
        let slow = tokio::spawn(async move { control.command(go("probe")).await });
        settle().await;
        let before = tokio::time::Instant::now();
        assert_eq!(s.send(kill("probe")).await, says(true, NOW));
        assert_eq!(s.send(StCommand::KillAll { reason: "test".into() }).await, says(true, NOW));
        assert_eq!(before.elapsed(), Duration::ZERO);
        assert!(!slow.is_finished(), "the start still waits for the database");
        assert_eq!(slow.await.unwrap(), Err(StError::Database("timeout".into())));
    }

    #[tokio::test(start_paused = true)]
    async fn kills_are_repeatable_and_clearing_says_when_it_trades_again() {
        let mut s = scene(false, KillPolicy::Flatten).await;
        for (id, effect) in [("probe", NOW), ("other", AFTER_RESTART)] {
            assert_eq!(s.send(kill(id)).await, says(true, NOW));
            assert_eq!(s.send(kill(id)).await, says(false, NOW));
            assert!(s.show(id).killed && s.show(id).halt_reason.unwrap().contains("test"));
            assert_eq!(s.send(clear(id)).await, says(true, effect));
            assert_eq!(s.send(clear(id)).await, says(false, effect));
            assert!(!s.show(id).killed && s.show(id).halt_reason.is_none());
        }

        // Both switches: one of them stays.
        s.send(kill("probe")).await.unwrap();
        assert_eq!(s.send(StCommand::KillAll { reason: "all".into() }).await, says(true, NOW));
        assert_eq!(s.send(StCommand::KillAll { reason: "all".into() }).await, says(false, NOW));
        assert!(s.control.state().host.killed && s.show("other").killed);
        let answer = s.control.command(clear("probe")).await.unwrap();
        assert!(answer.changed && answer.message.contains("host kill switch: all"), "{answer:?}");
        assert_eq!(s.send(StCommand::ClearKillAll).await, says(true, NOW));
        assert_eq!(s.send(StCommand::ClearKillAll).await, says(false, NOW));

        // Stopped by the owner: clearing does not bring it back.
        s.send(stop("probe")).await.unwrap();
        s.go(5).await;
        s.send(kill("probe")).await.unwrap();
        assert_eq!(s.send(clear("probe")).await, says(true, AFTER_RESTART));
        assert_eq!(s.send(StCommand::ClearKillAll).await, says(false, AFTER_RESTART), "nothing runs");
        assert_eq!(s.send(kill("nobody")).await, Err(StError::UnknownInstance));
    }

    #[tokio::test(start_paused = true)]
    async fn the_kill_file_must_go_first() {
        let (s, dir) = (scene(false, KillPolicy::Flatten).await, TempDir::new());
        let file = dir.0.join("KILL");
        std::fs::write(&file, "drill").unwrap();
        s.desk.check_file(&file).await;
        assert_eq!(s.control.state().host.kill_reason.as_deref(), Some("kill file: drill"));
        assert_eq!(code(s.send(StCommand::ClearKillAll).await), "kill_file");
        std::fs::remove_file(&file).unwrap();
        s.desk.check_file(&file).await;
        assert_eq!(s.send(StCommand::ClearKillAll).await, says(true, NOW));
    }

    #[tokio::test(start_paused = true)]
    async fn a_start_stores_the_wish_for_the_next_start_of_the_host() {
        let mut s = scene(false, KillPolicy::Flatten).await;
        assert_eq!(s.send(go("probe")).await, says(false, NOW), "runs already");
        s.send(stop("probe")).await.unwrap();
        s.go(5).await;

        s.send(kill("probe")).await.unwrap();
        assert_eq!(code(s.send(go("probe")).await), "killed");
        s.send(clear("probe")).await.unwrap();
        s.records.rows().facts.get_mut("probe").unwrap().lifecycle = Lifecycle::Retired;
        assert_eq!(code(s.send(go("probe")).await), "not_paper", "the database counts, not what was read before");
        s.records.rows().facts.get_mut("probe").unwrap().lifecycle = Lifecycle::Paper;
        s.records.rows().down = true;
        assert_eq!(s.send(go("probe")).await, Err(StError::Database("down".into())));
        s.records.rows().down = false;
        assert_eq!(s.records.of("probe").desired, DesiredState::Stopped, "a refused start changes nothing");

        assert_eq!(s.send(go("probe")).await, says(true, AFTER_RESTART));
        assert_eq!(s.records.of("probe").desired, DesiredState::Running);
        assert_eq!(s.show("probe").desired_state, "running");
        assert_eq!(s.send(go("probe")).await, says(false, AFTER_RESTART));
        assert!(!s.show("probe").alive, "nothing starts inside the process");
    }

    #[tokio::test(start_paused = true)]
    async fn a_lifecycle_changes_only_while_nothing_runs() {
        let s = scene(false, KillPolicy::Flatten).await;
        assert_eq!(s.send(lifecycle("probe", StLifecycle::Paper)).await, says(false, NOW));
        assert_eq!(code(s.send(lifecycle("probe", StLifecycle::Retired)).await), "still_running");
        assert_eq!(s.send(lifecycle("other", StLifecycle::Retired)).await, says(true, NOW));
        assert_eq!((s.records.of("other").lifecycle, s.show("other").lifecycle.as_str()), (Lifecycle::Retired, "retired"));
        assert_eq!(s.send(lifecycle("other", StLifecycle::Candidate)).await, says(true, NOW));
        assert_eq!(s.send(lifecycle("other", StLifecycle::Paper)).await, says(true, AFTER_RESTART));
        s.records.rows().facts.get_mut("other").unwrap().generation = 0;
        assert_eq!(code(s.send(lifecycle("other", StLifecycle::Candidate)).await), "never_started");
        s.records.rows().down = true;
        assert_eq!(s.send(lifecycle("other", StLifecycle::Retired)).await, Err(StError::Database("down".into())));
        assert_eq!(s.records.of("other").lifecycle, Lifecycle::Paper);
    }

    /// An instance whose venue does not answer is started later by the host.
    #[tokio::test]
    async fn an_instance_that_waits_for_its_venue_can_be_started_and_stopped() {
        let records = FakeRecords::default();
        records.rows().facts = [("probe".to_owned(), Facts { desired: DesiredState::Stopped, ..FACTS })].into();
        let desk = Desk::new(["probe".to_owned()].into(), Halts::default(), Notifier::default(), wall);
        let portfolio = Portfolio::new(HostLimits { max_gross_usd: dec!(1), daily_loss_pct: dec!(1) });
        let cfg = named("probe", KillPolicy::Flatten);
        let (status_tx, status) = watch::channel(Arc::new(blocked(&cfg, "maintenance".into(), wall())));
        let control = Control::new(vec![Part { cfg, status, control: None }], desk, portfolio, Arc::new(records.clone()), wall);
        let send = |command| async { control.command(command).await.map(|a| (a.changed, a.effect)) };

        assert_eq!(send(go("probe")).await, says(true, NOW), "the host will start it without a restart");
        assert_eq!(code(send(lifecycle("probe", StLifecycle::Retired)).await), "still_running");
        assert!(!control.state().instances[0].alive);
        // The stop comes while the host is starting it.
        assert_eq!(send(stop("probe")).await, says(true, NOW));
        let (tx, mut rx) = mpsc::channel(16);
        control.started("probe", tx, t(5));
        assert_eq!(rx.recv().await, Some(InputKind::Stop));
        let shown = control.state().instances.remove(0);
        assert_eq!((shown.alive, shown.started_at), (true, Some(t(5))));
        assert_eq!(control.unexpected_end("probe", Ok(())), None);
        drop((rx, status_tx));
        assert!(!control.state().instances[0].alive);
        assert_eq!(send(go("probe")).await, says(true, AFTER_RESTART));
    }

    /// R-08 (F3-25): a panic outside the strategy (account, paper engine) ends
    /// the task; its instance is killed in the desk, which the host stores on
    /// its way out, so a restart does not trade it again.
    #[tokio::test]
    async fn a_failed_task_kills_its_instance_before_the_host_ends() {
        let desk = Desk::new(["probe".to_owned()].into(), Halts::default(), Notifier::default(), wall);
        let portfolio = Portfolio::new(HostLimits { max_gross_usd: dec!(1), daily_loss_pct: dec!(1) });
        let cfg = named("probe", KillPolicy::Flatten);
        let (_status_tx, status) = watch::channel(Arc::new(blocked(&cfg, "maintenance".into(), wall())));
        let control = Control::new(vec![Part { cfg, status, control: None }], desk.clone(), portfolio, Arc::new(FakeRecords::default()), wall);
        let failed = tokio::spawn(async { panic!("order exists") }).await.unwrap_err();

        let end = control.unexpected_end("probe", Err(failed)).expect("the host ends");
        assert!(end.contains("probe") && end.contains("order exists"), "{end}");
        assert!(desk.is_killed("probe"));
        assert!(desk.reason("probe").is_some_and(|r| r.contains("order exists")), "{:?}", desk.reason("probe"));
        let alarms = desk.raised();
        assert_eq!(alarms.iter().map(|a| (a.kind, a.instance.as_deref())).collect::<Vec<_>>(), [(AlarmKind::Panic, Some("probe"))]);

        let unknown = tokio::spawn(async { panic!("lost") }).await.unwrap_err();
        assert!(control.unexpected_end("", Err(unknown)).is_some(), "still ends the host");
        assert_eq!(desk.raised().len(), 1, "nothing killed without an instance");
    }

    #[tokio::test(start_paused = true)]
    async fn the_state_joins_the_tasks_the_halts_and_the_database() {
        let mut s = scene(true, KillPolicy::Flatten).await;
        let state = s.control.state();
        assert_eq!(state.instances.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["probe", "other"], "config order");
        assert_eq!((state.host.gross_usd, state.host.max_gross_usd), (100.05, 1_000_000.0), "1 at the mid");
        assert_eq!((state.host.day_start_equity, state.host.day_loss_limit), (10_000.0, 5_000.0));

        let probe = &state.instances[0];
        assert_eq!((probe.generation, probe.state.as_str(), probe.alive), (1, "running", true));
        assert!(probe.started_at.is_some());
        assert!((probe.day_pnl.unwrap() - (probe.equity - 9_900.0)).abs() < 1e-9);
        assert!((state.host.day_pnl - (probe.equity - 10_000.0)).abs() < 1e-6, "{:?}", state.host);
        // 3 % of the start of the day.
        assert!((probe.day_loss_limit.unwrap() - 297.0).abs() < 1e-9);
        assert_eq!((probe.fills_1h, probe.equity_retail, probe.lifecycle.as_str()), (Some(7), Some(9_800.0), "paper"));

        let other = &state.instances[1];
        assert_eq!((other.generation, other.state.as_str(), other.alive, other.started_at), (3, "blocked", false, None));
        assert_eq!((other.equity, other.day_pnl), (9_950.0, None), "what the last run left");

        // Yesterday's numbers are no numbers of today.
        s.control.known().at = t(-24 * 3_600_000);
        assert_eq!(s.show("probe").day_pnl, None);
        // The database is away: the last facts stay, except that nobody read any in a new process.
        s.records.rows().down = true;
        assert!(s.control.refresh().await.is_err());
        assert_eq!(s.show("other").generation, 3);
        *s.control.known() = Known::default();
        assert_eq!((s.show("other").lifecycle.as_str(), s.show("other").fills_1h), ("", None));
        s.go(1).await;
    }

    #[tokio::test(start_paused = true)]
    async fn strategies_and_details_come_with_their_configuration() {
        let s = scene(false, KillPolicy::Flatten).await;
        let all = s.control.strategies();
        assert_eq!(all.len(), registry::ALL.len());
        let probe = all.iter().find(|x| x.name == "probe").unwrap();
        assert_eq!((probe.category.as_str(), probe.instances.as_slice()), ("diagnostic", &["probe".to_owned(), "other".to_owned()][..]));
        assert!(probe.params_schema.is_object());

        let detail = s.control.detail("other").await.unwrap();
        assert_eq!((detail.instance.id.as_str(), detail.config["id"].as_str()), ("other", Some("other")));
        assert_eq!(detail.snapshot["regime"], "ranging");
        assert_eq!(s.control.detail("nobody").await, Err(StError::UnknownInstance));
    }
}
