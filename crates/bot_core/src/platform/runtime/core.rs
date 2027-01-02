//! `InstanceCore`: the synchronous step function of one instance.
//!
//! A host feeds an ordered list of [`Input`]s and nothing else; the same list
//! always gives the same orders, fills and [`InstanceCore::digest`]. Live and
//! replay differ only in where the inputs come from.
//!
//! One step: advance the clock, let the paper engine activate / cancel what is
//! due, tell the strategy, fire due timers in (time, id) order, then apply the
//! input itself. Whatever the strategy asks for is executed and its results are
//! queued as further events until nothing is left.
//!
//! **Write-ahead.** Orders never execute inside [`InstanceCore::step`]: the
//! step pauses and returns them in [`StepOut::intents`]. The host stores them,
//! then calls [`InstanceCore::resume`], which may pause again with new ones:
//!
//! ```text
//! let mut out = core.step(input)?;
//! while !out.intents.is_empty() { out = core.resume(store(&out.intents))?; }
//! ```
//!
//! A host with limits of its own turns down single orders of the step with
//! [`InstanceCore::resume_screened`]; the others go on.
//!
//! Every order goes through [`Account::place`] or, as the new order of a
//! cancel-replace (F3-29), [`Account::cancel_replace`], i.e. the risk gate;
//! there is no other path to the paper engine (tested below).

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use shared_core::fees::{FeeSchedule, Role};
use shared_core::market::{
    Bbo, BookSnapshot, ExecEvent, Execution, Instrument, InstrumentId, InstrumentStatus, MdEvent, MdPayload, OrderKind, OrderRequest, Stream, Tif,
};
use shared_core::types::{Level, Regime, Side};

use super::config::InstanceCfg;
use super::ctx::{Action, Ctx, MarketView, NewOrder, Outbox, World};
use super::event::{Event, TimerId};
use super::params::FieldError;
use super::strategy::Strategy;
use crate::platform::account::{Account, RiskCfg, RiskCode};
use crate::platform::exec::{with_touch, FeeBook, PaperConfig, PaperExecution, ReplaceMode, VenueLatency};

/// Events one input may cause before the instance is stopped: a strategy that
/// answers every refusal with a new order would otherwise never finish.
pub const MAX_EVENTS_PER_STEP: usize = 1_000;

/// Terminal orders kept for lookups.
const RETAIN_TERMINAL: usize = 200;

/// One host input at a runtime-clock time. An earlier `at` than the last one
/// is treated as "now": the clock never moves backwards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Input {
    pub at: DateTime<Utc>,
    pub kind: InputKind,
}

/// What a host can tell an instance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum InputKind {
    /// Starts the strategy. With `warmup`, its orders are refused until
    /// [`Self::EndWarmup`].
    Start { warmup: bool },
    EndWarmup,
    /// `ts_local` is overwritten with the runtime clock.
    Market(MdEvent),
    /// Clock only: latency timers, strategy timers, day roll.
    Tick,
    /// The host does not trust this instrument's data any more. A new book
    /// makes it fresh again.
    Stale { instrument: InstrumentId, reason: String },
    /// The venue changed the status of this instrument. Unless it trades, its
    /// orders are cancelled, opening ones on their way are rejected and prints
    /// fill nothing. A reduce-only order still passes while it is halted.
    Status { instrument: InstrumentId, status: InstrumentStatus },
    /// Kill switch: cancels opening orders, then only reducing ones pass.
    Kill { on: bool, reason: String },
    /// Cancels everything and closes every position at market. Works on a
    /// stopped instance too.
    Flatten,
    /// Clean stop.
    Stop,
    /// A recorded regime (`md_*` replay). No live host sends it, so no capture
    /// holds one and the capture format is unchanged.
    Regime { regime: Regime, confidence: f64 },
}

/// Lifecycle of the instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum State {
    /// Market data is taken in, the strategy is not called.
    Created,
    Warmup,
    Running,
    /// The strategy is gone for good. The account lives on: cancels land,
    /// positions are valued, [`InputKind::Flatten`] works.
    Stopped { reason: String },
}

/// An order that never reached the paper engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refusal {
    pub client_id: String,
    /// Stable: `warmup`, `stopped`, `storage`, `instrument`, `stale`, the code of
    /// a [`Denial`], or the limit that refused it ([`RiskCode::as_str`]).
    pub code: String,
    pub reason: String,
}

/// Why the host turned down one order before it was stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Denial {
    /// Stable, see [`super::host`]: `killed`, `halted`, `clock`, `host_gross`, `not_ready`.
    pub code: String,
    pub reason: String,
}

/// Orders of one step the host turned down, by client id.
pub type Denials = BTreeMap<String, Denial>;

/// Decision-log line of a step with [`Denials`].
#[derive(Serialize)]
struct Screened<'a> {
    refused: &'a Denials,
    stored: &'a Result<(), String>,
}

/// Kind of a decision-log line, so a host can drop the bulky ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordKind {
    Input,
    Intent,
    /// Answer of the host's storage to the intents.
    Storage,
    Refused,
    Exec,
    /// Any other action: cancel, timer, metric, log.
    Action,
    State,
}

/// One line of the decision log. Every line is part of the digest, also those
/// the host chooses not to keep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub kind: RecordKind,
    pub line: String,
}

/// What one [`InstanceCore::step`] or [`InstanceCore::resume`] produced.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StepOut {
    /// Store these, then call [`InstanceCore::resume`].
    pub intents: Vec<OrderRequest>,
    pub executions: Vec<ExecEvent>,
    pub refused: Vec<Refusal>,
    pub metrics: Vec<(String, Decimal)>,
    pub log: Vec<Record>,
}

/// The host broke the step / resume protocol; nothing was processed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolError {
    /// `step` while intents wait for [`InstanceCore::resume`].
    AwaitingStorage,
    /// `resume` without waiting intents.
    NothingToResume,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AwaitingStorage => "step called before the intents were resumed",
            Self::NothingToResume => "resume called without waiting intents",
        })
    }
}

impl std::error::Error for ProtocolError {}

/// 64-bit FNV-1a over the decision log: stable across builds and platforms. It
/// compares two honest runs, it is not a signature.
#[derive(Debug, Clone, Copy)]
struct Digest(u64);

impl Digest {
    const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn add(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = (self.0 ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
    }
}

/// Paper account `st:<instance>` with every limit of `cfg`.
///
/// # Errors
/// The config field that cannot be honoured: an instrument missing from
/// `catalog`, a venue without a fee tier or latency, or a tier its schedule
/// does not have.
pub fn build_account(
    cfg: &InstanceCfg,
    catalog: &[Instrument],
    schedules: BTreeMap<String, FeeSchedule>,
    now: DateTime<Utc>,
) -> Result<Account, FieldError> {
    let (_, tier) = cfg.fee_tier.iter().next().ok_or_else(|| FieldError::new("fee_tier", "no venue"))?;
    let fees = cfg.fee_tier.iter().fold(FeeBook::new(schedules, tier.clone()), |f, (venue, tier)| f.with_venue_tier(venue, tier.clone()));
    let mut exec = PaperExecution::new(PaperConfig { retain_terminal: RETAIN_TERMINAL, ..PaperConfig::default() }, fees)
        .with_queue_model(cfg.paper_queue)
        .with_cross_fill(cfg.paper_cross_fill);
    for (venue, model) in &cfg.paper_impact {
        exec = exec.with_impact(venue.clone(), *model);
    }
    for (venue, l) in &cfg.latency {
        let ms = |v: u32| Duration::milliseconds(v.into());
        let latency = VenueLatency { order: ms(l.order_ms), cancel: ms(l.cancel_ms), market_data: ms(l.market_data_ms) };
        exec = exec.with_venue_latency(venue.clone(), latency);
    }
    for id in &cfg.instruments {
        let meta = catalog
            .iter()
            .find(|i| i.id == *id)
            .ok_or_else(|| FieldError::new("instruments", format!("{id} is not in the catalog")))?;
        // Without its own entry a venue would silently run on the defaults above.
        if !cfg.fee_tier.contains_key(&id.venue) {
            return Err(FieldError::new(format!("fee_tier.{}", id.venue), "missing"));
        }
        if !cfg.latency.contains_key(&id.venue) {
            return Err(FieldError::new(format!("latency.{}", id.venue), "missing"));
        }
        if exec.fees().fee(id, Role::Taker, Decimal::ONE).is_none() {
            return Err(FieldError::new(format!("fee_tier.{}", id.venue), "no such fee schedule or tier"));
        }
        exec.register(meta.clone());
    }
    let risk = RiskCfg {
        daily_loss_pct: cfg.limits.daily_loss_pct,
        max_position_usd: cfg.limits.max_position_usd,
        collar_bps: cfg.limits.collar_bps,
        max_orders_per_sec: cfg.limits.max_orders_per_sec,
        worst_case_position: true,
        instruments: Some(cfg.instruments.iter().cloned().collect()),
        max_order_usd: Some(cfg.limits.max_order_usd),
        band_bps: Some(cfg.limits.collar_bps),
        max_open_orders: Some(cfg.limits.max_open_orders),
        max_venue_orders: cfg.limits.max_venue_orders,
        order_window: cfg.limits.order_window,
        max_drawdown_pct: Some(cfg.limits.max_drawdown_pct),
        ..RiskCfg::default()
    };
    Ok(Account::new(format!("st:{}", cfg.id), cfg.deposit, exec, risk, now))
}

/// One strategy with its account, clock, timers and decision log.
pub struct InstanceCore {
    strategy: Option<Box<dyn Strategy>>,
    account: Account,
    world: World,
    outbox: Outbox,
    state: State,
    timers: BTreeMap<TimerId, DateTime<Utc>>,
    /// Instruments with a depth stream: BBO events no longer replace the book.
    has_depth: BTreeSet<InstrumentId>,
    /// Last touch of instruments with a BBO stream (F3-31): the top of their
    /// book, which the depth stream may lag (Binance `bookTicker`, F3-28).
    touch: BTreeMap<InstrumentId, Bbo>,
    kill_reason: Option<String>,
    /// Lock state the strategy was last told about.
    told_locked: bool,
    /// Events to deliver, oldest first.
    queue: VecDeque<Event>,
    /// The current input, until events and timers that precede it are done.
    todo: Option<InputKind>,
    /// Actions on hold until their orders are stored.
    awaiting: Option<Vec<Action>>,
    /// Events delivered for the current input.
    delivered: usize,
    digest: Digest,
    out: StepOut,
}

impl fmt::Debug for InstanceCore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InstanceCore")
            .field("account", &self.account.id())
            .field("state", &self.state)
            .field("now", &self.world.now)
            .finish_non_exhaustive()
    }
}

impl InstanceCore {
    /// `generation` must be new for every start (it is part of the order ids).
    ///
    /// # Errors
    /// An instrument of `cfg` that `account` does not know.
    pub fn new(
        cfg: &InstanceCfg,
        account: Account,
        strategy: Box<dyn Strategy>,
        generation: u64,
        now: DateTime<Utc>,
    ) -> Result<Self, FieldError> {
        let mut world = World::new(now, account.equity());
        for id in &cfg.instruments {
            let meta = account
                .exec()
                .instrument(id)
                .ok_or_else(|| FieldError::new("instruments", format!("{id} is not registered in the account")))?;
            world.markets.insert(id.clone(), MarketView::new(meta.clone()));
        }
        Ok(Self {
            strategy: Some(strategy),
            account,
            world,
            outbox: Outbox::new(&cfg.id, generation),
            state: State::Created,
            timers: BTreeMap::new(),
            has_depth: BTreeSet::new(),
            touch: BTreeMap::new(),
            kill_reason: None,
            told_locked: false,
            queue: VecDeque::new(),
            todo: None,
            awaiting: None,
            delivered: 0,
            digest: Digest::new(),
            out: StepOut::default(),
        })
    }

    #[must_use]
    pub const fn state(&self) -> &State {
        &self.state
    }

    #[must_use]
    pub const fn account(&self) -> &Account {
        &self.account
    }

    /// Runtime clock.
    #[must_use]
    pub const fn now(&self) -> DateTime<Utc> {
        self.world.now
    }

    /// Digest of every decision-log line so far, 16 hex digits.
    #[must_use]
    pub fn digest(&self) -> String {
        format!("{:016x}", self.digest.0)
    }

    /// State of the strategy; `None` once it is stopped.
    #[must_use]
    /// The book the strategy sees.
    #[cfg(test)]
    pub(crate) fn book(&self, id: &InstrumentId) -> Option<&BookSnapshot> {
        self.world.markets.get(id)?.book.as_ref()
    }

    pub fn snapshot(&self) -> Option<Value> {
        self.strategy.as_ref().map(|s| s.snapshot())
    }

    /// Loads a strategy snapshot (before trading starts).
    ///
    /// # Errors
    /// The strategy's reason, or that it is stopped.
    pub fn restore_strategy(&mut self, snapshot: &Value) -> Result<(), String> {
        self.strategy.as_mut().ok_or("instance is stopped")?.restore(snapshot)
    }

    /// Processes one input.
    ///
    /// # Errors
    /// [`ProtocolError::AwaitingStorage`]: call [`Self::resume`] first. The
    /// input was not taken.
    pub fn step(&mut self, input: Input) -> Result<StepOut, ProtocolError> {
        if self.awaiting.is_some() {
            return Err(ProtocolError::AwaitingStorage);
        }
        self.record(RecordKind::Input, &input);
        self.delivered = 0;
        self.world.now = self.world.now.max(input.at);
        let events = self.account.tick(self.world.now);
        self.executed(events);
        self.todo = Some(input.kind);
        Ok(self.run())
    }

    /// Continues after the host stored the last intents, or failed to
    /// (`Err(reason)`): then these orders are refused, while cancels and timers
    /// of the same callback still happen.
    ///
    /// # Errors
    /// [`ProtocolError::NothingToResume`].
    pub fn resume(&mut self, stored: Result<(), String>) -> Result<StepOut, ProtocolError> {
        self.resume_screened(&Denials::new(), stored)
    }

    /// [`Self::resume`] for a host that turned down some of the intents itself:
    /// `refused` ones were never offered to the storage, `stored` is about the
    /// others. Without refused ones it is exactly [`Self::resume`].
    ///
    /// # Errors
    /// [`ProtocolError::NothingToResume`].
    pub fn resume_screened(&mut self, refused: &Denials, stored: Result<(), String>) -> Result<StepOut, ProtocolError> {
        let actions = self.awaiting.take().ok_or(ProtocolError::NothingToResume)?;
        if refused.is_empty() {
            self.record(RecordKind::Storage, &stored);
        } else {
            self.record(RecordKind::Storage, &Screened { refused, stored: &stored });
        }
        let refuse = stored.err();
        self.execute(actions, refused, refuse.as_deref().map(|reason| ("storage", reason)));
        Ok(self.run())
    }

    /// Works until everything is settled or orders wait for storage.
    fn run(&mut self) -> StepOut {
        while self.awaiting.is_none() {
            if let Some(event) = self.queue.pop_front() {
                self.deliver(&event);
            } else if let Some(id) = self.next_due_timer() {
                self.timers.remove(&id);
                self.queue.push_back(Event::Timer(id));
            } else if let Some(kind) = self.todo.take() {
                self.apply(kind);
            } else {
                break;
            }
        }
        std::mem::take(&mut self.out)
    }

    /// There is a book of `id`, and no reason to distrust it.
    #[must_use]
    pub fn is_fresh(&self, id: &InstrumentId) -> bool {
        self.world.markets.get(id).is_some_and(|m| m.fresh)
    }

    fn next_due_timer(&self) -> Option<TimerId> {
        self.timers.iter().filter(|(_, at)| **at <= self.world.now).min_by_key(|(id, at)| (**at, **id)).map(|(id, _)| *id)
    }

    fn deliver(&mut self, event: &Event) {
        if !matches!(self.state, State::Warmup | State::Running) {
            return;
        }
        self.delivered += 1;
        if self.delivered > MAX_EVENTS_PER_STEP {
            self.halt(format!("event loop: more than {MAX_EVENTS_PER_STEP} events caused by one input"));
            return;
        }
        if let Some(actions) = self.call(|s, ctx| s.on_event(event, ctx)) {
            self.plan(actions, false);
        }
    }

    /// Runs one strategy callback. `None`: it panicked and the instance is now
    /// stopped; what it had queued is dropped.
    fn call(&mut self, f: impl FnOnce(&mut dyn Strategy, &mut Ctx<'_>)) -> Option<Vec<Action>> {
        self.refresh_world();
        let strategy = self.strategy.as_mut()?;
        let mut ctx = Ctx::new(&self.world, &mut self.outbox);
        let result = catch_unwind(AssertUnwindSafe(|| f(strategy.as_mut(), &mut ctx)));
        let actions = self.outbox.drain();
        match result {
            Ok(()) => Some(actions),
            Err(panic) => {
                self.halt(format!("strategy panic: {}", panic_text(panic.as_ref())));
                None
            }
        }
    }

    fn refresh_world(&mut self) {
        let exec = self.account.exec();
        self.world.positions = exec.positions().into_iter().map(|p| (p.instrument.clone(), p)).collect();
        self.world.open_orders = exec.open_orders().into_iter().map(|o| (o.req.client_id.clone(), o)).collect();
        self.world.equity = self.account.equity();
        self.world.locked = self.account.locked();
    }

    /// Executes actions, or holds them until their orders are stored. `host`
    /// orders (flatten) are not muted by the warmup.
    fn plan(&mut self, actions: Vec<Action>, host: bool) {
        let orders: Vec<OrderRequest> = actions
            .iter()
            .filter_map(|a| match a {
                Action::Submit(req) | Action::CancelReplace { order: req, .. } => Some(req.clone()),
                _ => None,
            })
            .collect();
        for req in &orders {
            self.record(RecordKind::Intent, req);
        }
        if self.state == State::Warmup && !host {
            self.execute(actions, &Denials::new(), Some(("warmup", "orders are muted during warmup")));
        } else if orders.is_empty() {
            self.execute(actions, &Denials::new(), None);
        } else {
            self.out.intents = orders;
            self.awaiting = Some(actions);
        }
    }

    /// Runs actions in call order; `denied` turns down single orders, `refuse`
    /// (code, reason) all the others.
    fn execute(&mut self, actions: Vec<Action>, denied: &Denials, refuse: Option<(&str, &str)>) {
        let now = self.world.now;
        for action in actions {
            if !matches!(action, Action::Submit(_)) {
                self.record(RecordKind::Action, &action);
            }
            match action {
                Action::Submit(req) => match denied.get(&req.client_id).map(|d| (d.code.as_str(), d.reason.as_str())).or(refuse) {
                    Some((code, reason)) => self.refuse(req.client_id, code, reason.to_owned()),
                    None => self.submit(req),
                },
                Action::CancelReplace { cancel, order, mode } => {
                    match denied.get(&order.client_id).map(|d| (d.code.as_str(), d.reason.as_str())).or(refuse) {
                        Some((code, reason)) => {
                            self.refuse(order.client_id, code, reason.to_owned());
                            let events = self.account.cancel(&cancel, now);
                            self.executed(events);
                        }
                        None => self.cancel_replace(&cancel, order, mode),
                    }
                }
                Action::Cancel { client_id } => {
                    let events = self.account.cancel(&client_id, now);
                    self.executed(events);
                }
                Action::CancelAll { instrument } => {
                    let events = self.account.cancel_all(instrument.as_ref(), now);
                    self.executed(events);
                }
                Action::SetTimer { id, at } => {
                    self.timers.insert(id, at);
                }
                Action::CancelTimer { id } => {
                    self.timers.remove(&id);
                }
                Action::Metric { name, value } => self.out.metrics.push((name, value)),
                Action::Log { .. } => {}
            }
        }
    }

    fn submit(&mut self, req: OrderRequest) {
        let id = req.client_id.clone();
        let Some(market) = self.world.markets.get(&req.instrument) else {
            let reason = format!("{} is not an instrument of this instance", req.instrument);
            return self.refuse(id, RiskCode::Instrument.as_str(), reason);
        };
        if !market.fresh && !self.account.reduces(&req) {
            return self.refuse(id, "stale", format!("no fresh market data for {}", req.instrument));
        }
        match self.account.place(req, self.world.now) {
            Ok(events) => self.executed(events),
            Err(r) => self.refuse(id, r.code.as_str(), r.reason),
        }
    }

    /// [`Self::submit`] for the new order of a cancel-replace. Refused, the
    /// old order is still cancelled: the strategy wanted it gone.
    fn cancel_replace(&mut self, cancel: &str, req: OrderRequest, mode: ReplaceMode) {
        let id = req.client_id.clone();
        let refusal = match self.world.markets.get(&req.instrument) {
            None => Some((RiskCode::Instrument.as_str().to_owned(), format!("{} is not an instrument of this instance", req.instrument))),
            Some(m) if !m.fresh && !self.account.reduces(&req) => Some(("stale".to_owned(), format!("no fresh market data for {}", req.instrument))),
            Some(_) => match self.account.cancel_replace(cancel, req, mode, self.world.now) {
                Ok(events) => return self.executed(events),
                Err(r) => Some((r.code.as_str().to_owned(), r.reason)),
            },
        };
        if let Some((code, reason)) = refusal {
            self.refuse(id, &code, reason);
            let events = self.account.cancel(cancel, self.world.now);
            self.executed(events);
        }
    }

    fn refuse(&mut self, client_id: String, code: &str, reason: String) {
        let refusal = Refusal { client_id, code: code.to_owned(), reason };
        self.record(RecordKind::Refused, &refusal);
        let Refusal { client_id, code, reason } = refusal.clone();
        self.queue.push_back(Event::Refused { client_id, code, reason });
        self.out.refused.push(refusal);
    }

    /// Reports engine events, then a change of the lock they may have caused.
    fn executed(&mut self, events: Vec<ExecEvent>) {
        for event in events {
            self.record(RecordKind::Exec, &event);
            self.queue.push_back(Event::Exec(event.clone()));
            self.out.executions.push(event);
        }
        let locked = self.account.locked();
        if locked != self.told_locked {
            self.told_locked = locked;
            self.queue.push_back(if locked { Event::Locked { reason: self.lock_reason() } } else { Event::Unlocked });
        }
    }

    fn lock_reason(&self) -> String {
        let drawdown = || self.account.drawdown_kill().map(|k| k.reason.clone());
        let day = || self.account.risk_day().lock.as_ref().map(|l| l.reason.clone());
        self.kill_reason.clone().or_else(drawdown).or_else(day).unwrap_or_default()
    }

    fn apply(&mut self, kind: InputKind) {
        match kind {
            InputKind::Start { warmup } if self.state == State::Created => {
                self.set_state(if warmup { State::Warmup } else { State::Running });
                if let Some(actions) = self.call(|s, ctx| s.on_start(ctx)) {
                    self.plan(actions, false);
                }
            }
            InputKind::EndWarmup if self.state == State::Warmup => self.set_state(State::Running),
            InputKind::Start { .. } | InputKind::EndWarmup | InputKind::Tick => {}
            InputKind::Market(event) => self.on_market(event),
            InputKind::Stale { instrument, .. } => self.mark_stale(&instrument),
            InputKind::Status { instrument, status } => self.set_status(&instrument, status),
            InputKind::Kill { on, reason } => {
                self.kill_reason = on.then_some(reason);
                let events = self.account.set_killed(on, self.world.now);
                self.executed(events);
            }
            InputKind::Flatten => self.flatten(),
            InputKind::Regime { regime, confidence } => self.queue.push_back(Event::Regime { regime, confidence }),
            InputKind::Stop => {
                if matches!(self.state, State::Warmup | State::Running) {
                    // The runtime cleans up; a last-second order would outlive its owner.
                    if let Some(actions) = self.call(|s, ctx| s.on_stop(ctx)) {
                        self.execute(actions, &Denials::new(), Some(("stopped", "the instance is stopping")));
                        self.halt("stopped by the host".into());
                    }
                } else if self.state == State::Created {
                    self.halt("stopped by the host".into());
                }
            }
        }
    }

    fn on_market(&mut self, mut event: MdEvent) {
        event.ts_local = self.world.now;
        let id = event.instrument.clone();
        if !self.world.markets.contains_key(&id) {
            return;
        }
        // A resting order is at the venue until its cancel arrives, but nobody
        // trades there. The clock of the account has moved already.
        let halted = self.world.markets.get(&id).is_some_and(|m| m.meta.status != InstrumentStatus::Trading);
        if !(halted && matches!(event.payload, MdPayload::Trade(_))) {
            let events = self.account.on_market(&event);
            self.executed(events);
        }
        match &event.payload {
            MdPayload::Book(book) => {
                self.has_depth.insert(id.clone());
                let book = match self.touch.get(&id) {
                    Some(t) => {
                        let (bids, asks) = with_touch(&book.bids, &book.asks, t);
                        BookSnapshot { bids, asks, sequence: book.sequence }
                    }
                    None => book.clone(),
                };
                self.set_book(&id, book);
            }
            MdPayload::Bbo(b) => {
                self.touch.insert(id.clone(), *b);
                let book = match self.world.markets.get(&id).and_then(|m| m.book.as_ref()).filter(|_| self.has_depth.contains(&id)) {
                    // Prefer the touch, keep the depth behind it.
                    Some(depth) => {
                        let (bids, asks) = with_touch(&depth.bids, &depth.asks, b);
                        BookSnapshot { bids, asks, sequence: depth.sequence }
                    }
                    None => BookSnapshot {
                        bids: vec![Level::new(b.bid, b.bid_size)],
                        asks: vec![Level::new(b.ask, b.ask_size)],
                        sequence: None,
                    },
                };
                self.set_book(&id, book);
            }
            MdPayload::Mark(mark) => {
                if let Some(m) = self.world.markets.get_mut(&id) {
                    m.mark = Some(*mark);
                }
            }
            // Lost prints are as bad as a lost book: fills would be missed.
            MdPayload::Gap(gap) if matches!(gap.stream, Stream::Book | Stream::Bbo | Stream::Trades) => {
                // A touch from before the gap may be newer than the depth after it.
                self.touch.remove(&id);
                self.mark_stale(&id);
            }
            _ => {}
        }
        self.queue.push_back(Event::Market(event));
    }

    /// A two-sided book makes the instrument fresh.
    fn set_book(&mut self, id: &InstrumentId, book: BookSnapshot) {
        let Some(market) = self.world.markets.get_mut(id) else { return };
        let revived = !market.fresh && book.mid().is_some();
        market.book = Some(book);
        if revived {
            market.fresh = true;
            self.queue.push_back(Event::Fresh(id.clone()));
        }
    }

    fn mark_stale(&mut self, id: &InstrumentId) {
        let Some(market) = self.world.markets.get_mut(id) else { return };
        let was_fresh = std::mem::replace(&mut market.fresh, false);
        let events = self.account.cancel_all(Some(id), self.world.now);
        self.executed(events);
        if was_fresh {
            self.queue.push_back(Event::Stale(id.clone()));
        }
    }

    fn set_status(&mut self, id: &InstrumentId, status: InstrumentStatus) {
        let Some(market) = self.world.markets.get_mut(id) else { return };
        market.meta.status = status;
        self.account.set_status(id, status);
        if status != InstrumentStatus::Trading {
            let events = self.account.cancel_all(Some(id), self.world.now);
            self.executed(events);
        }
    }

    fn flatten(&mut self) {
        let events = self.account.cancel_all(None, self.world.now);
        self.executed(events);
        self.refresh_world();
        let mut ctx = Ctx::new(&self.world, &mut self.outbox);
        for p in self.world.positions.values().filter(|p| !p.qty.is_zero()) {
            ctx.submit(NewOrder {
                instrument: p.instrument.clone(),
                side: if p.qty > Decimal::ZERO { Side::Sell } else { Side::Buy },
                qty: p.qty.abs(),
                kind: OrderKind::Market,
                tif: Tif::Ioc,
                reduce_only: true,
            });
        }
        let actions = self.outbox.drain();
        self.plan(actions, true);
    }

    /// Drops the strategy and cancels its orders. The current input is still
    /// applied, so the account misses nothing.
    fn halt(&mut self, reason: String) {
        self.strategy = None;
        self.queue.clear();
        self.timers.clear();
        self.set_state(State::Stopped { reason });
        let events = self.account.cancel_all(None, self.world.now);
        self.executed(events);
    }

    fn set_state(&mut self, state: State) {
        self.record(RecordKind::State, &state);
        self.state = state;
    }

    fn record<T: Serialize>(&mut self, kind: RecordKind, data: &T) {
        // Only maps with non-text keys can fail, and none of these types has one.
        let json = serde_json::to_string(data).unwrap_or_else(|e| format!("unserializable: {e}"));
        let line = format!("{} {kind:?} {json}", self.world.now.to_rfc3339());
        self.digest.add(line.as_bytes());
        self.digest.add(b"\n");
        self.out.log.push(Record { kind, line });
    }
}

fn panic_text(panic: &(dyn Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(ToString::to_string)
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::account::OrderWindow;
    use crate::platform::exec::QueueModel;
    use crate::platform::runtime::config::LimitsCfg;
    use crate::platform::runtime::testkit::{
        book, btc, cfg, core, drive, input, instrument, limit, market, schedules, t, trade, Scripted,
    };
    use rust_decimal_macros::dec;
    use shared_core::market::{ExecKind, StreamGap};

    /// Started core with a book 100.0 / 100.1.
    fn running(strategy: Scripted) -> InstanceCore {
        let mut c = core(Box::new(strategy), 0);
        drive(&mut c, input(0, InputKind::Start { warmup: false }));
        drive(&mut c, book(1, dec!(100), dec!(100.1)));
        c
    }

    /// Submits `order` once, on timer 1, set at start for t = 10 ms.
    fn once(order: NewOrder) -> Scripted {
        Scripted::new(move |ev, ctx| match ev {
            None => ctx.set_timer(1, t(10)),
            Some(Event::Timer(1)) => {
                ctx.submit(order.clone());
            }
            _ => {}
        })
    }

    fn stopped_reason(c: &InstanceCore) -> &str {
        match c.state() {
            State::Stopped { reason } => reason,
            other => panic!("still {other:?}"),
        }
    }

    #[test]
    fn should_return_intents_before_anything_executes() {
        let mut c = running(once(limit(Side::Buy, dec!(1), dec!(99.5))));
        let out = c.step(input(10, InputKind::Tick)).unwrap();
        assert_eq!(out.intents.iter().map(|o| o.client_id.as_str()).collect::<Vec<_>>(), ["probe-1-1"]);
        assert!(c.account().exec().order("probe-1-1").is_none(), "nothing may execute before storage");
        assert_eq!(c.step(input(11, InputKind::Tick)), Err(ProtocolError::AwaitingStorage));
        let out = c.resume(Ok(())).unwrap();
        assert!(out.intents.is_empty());
        assert!(matches!(out.executions[0].kind, ExecKind::Ack));
        assert_eq!(c.resume(Ok(())), Err(ProtocolError::NothingToResume));
    }

    #[test]
    fn should_refuse_orders_but_still_cancel_when_storage_fails() {
        let strategy = Scripted::new(|ev, ctx| match ev {
            Some(Event::Fresh(_)) => {
                ctx.submit(limit(Side::Buy, dec!(1), dec!(99.5)));
            }
            Some(Event::Timer(1)) => {
                ctx.submit(limit(Side::Buy, dec!(1), dec!(98)));
                ctx.cancel_all(None);
            }
            None => ctx.set_timer(1, t(10)),
            _ => {}
        });
        let seen = strategy.seen();
        let mut c = running(strategy);
        assert_eq!(c.account().exec().open_orders().len(), 1);
        c.step(input(10, InputKind::Tick)).unwrap();
        let out = c.resume(Err("disk full".into())).unwrap();
        assert_eq!((out.refused[0].code.as_str(), out.refused[0].reason.as_str()), ("storage", "disk full"));
        assert!(c.account().exec().open_orders().is_empty());
        assert!(c.account().exec().order("probe-1-2").is_none());
        assert!(seen.lock().unwrap().iter().any(|e| matches!(e, Event::Refused { code, .. } if code == "storage")));
    }

    #[test]
    fn should_refuse_single_orders_of_the_host_and_execute_the_others() {
        let three = || {
            Scripted::new(|ev, ctx| {
                if matches!(ev, Some(Event::Fresh(_))) {
                    for price in [dec!(99.5), dec!(99.4), dec!(99.3)] {
                        ctx.submit(limit(Side::Buy, dec!(1), price));
                    }
                }
            })
        };
        let denied = |id: &str| Denials::from([(id.to_owned(), Denial { code: "host_gross".into(), reason: "full".into() })]);
        // The books of `running` fill the first pause: rebuild it by hand.
        let paused = |strategy| {
            let mut c = core(Box::new(strategy), 0);
            drive(&mut c, input(0, InputKind::Start { warmup: false }));
            assert_eq!(c.step(book(1, dec!(100), dec!(100.1))).unwrap().intents.len(), 3);
            c
        };
        let open = |c: &InstanceCore| c.account().exec().open_orders().into_iter().map(|o| o.req.client_id).collect::<Vec<_>>();
        let codes = |out: &StepOut| out.refused.iter().map(|r| format!("{} {}", r.client_id, r.code)).collect::<Vec<_>>();

        let mut c = paused(three());
        let out = c.resume_screened(&denied("probe-1-2"), Ok(())).unwrap();
        assert_eq!((codes(&out), open(&c)), (vec!["probe-1-2 host_gross".to_owned()], vec!["probe-1-1".to_owned(), "probe-1-3".to_owned()]));

        let mut c = paused(three());
        let out = c.resume_screened(&denied("probe-1-2"), Err("disk full".into())).unwrap();
        assert_eq!(codes(&out), ["probe-1-1 storage", "probe-1-2 host_gross", "probe-1-3 storage"], "each with its own reason");
        assert!(open(&c).is_empty());

        // Nothing refused: the same log, so captures of such runs keep their digest.
        let (mut a, mut b) = (paused(three()), paused(three()));
        a.resume(Ok(())).unwrap();
        b.resume_screened(&Denials::new(), Ok(())).unwrap();
        assert_eq!(a.digest(), b.digest());
    }

    #[test]
    fn should_not_open_anything_on_an_instrument_that_stopped_trading() {
        let status = |ms, status| input(ms, InputKind::Status { instrument: btc(), status });
        let open = |c: &InstanceCore| c.account().exec().open_orders().len();
        let held = |c: &InstanceCore| c.account().exec().position(&btc()).qty;
        for stopped in [InstrumentStatus::Halted, InstrumentStatus::PreLaunch, InstrumentStatus::Delisted] {
            // One order rests, another one is sent 10 ms before the halt.
            let mut c = core(
                Box::new(Scripted::new(|ev, ctx| match ev {
                    None => {
                        ctx.set_timer(1, t(200));
                        ctx.set_timer(2, t(1_000));
                    }
                    Some(Event::Fresh(_)) => drop(ctx.submit(limit(Side::Buy, dec!(1), dec!(99.5)))),
                    Some(Event::Timer(_)) => drop(ctx.submit(limit(Side::Buy, dec!(1), dec!(100.1)))),
                    _ => {}
                })),
                50,
            );
            drive(&mut c, input(0, InputKind::Start { warmup: false }));
            drive(&mut c, book(1, dec!(100), dec!(100.1)));
            drive(&mut c, input(200, InputKind::Tick));
            assert_eq!(open(&c), 2);
            drive(&mut c, status(210, stopped));
            // The cancel has not arrived yet: a late print must not fill.
            let out = drive(&mut c, trade(220, dec!(99), dec!(5), Side::Sell));
            assert!(out.executions.is_empty(), "{out:?}");
            let out = drive(&mut c, input(300, InputKind::Tick));
            let kinds: Vec<_> = out.executions.iter().map(|e| &e.kind).collect();
            assert!(matches!(kinds[..], [ExecKind::Reject { .. }, ExecKind::Cancelled { .. }]), "{kinds:?}");
            assert_eq!((open(&c), held(&c)), (0, dec!(0)));

            drive(&mut c, status(900, InstrumentStatus::Trading));
            drive(&mut c, input(1_000, InputKind::Tick));
            drive(&mut c, input(1_100, InputKind::Tick));
            assert_eq!(held(&c), dec!(1), "trades again");
        }
    }

    #[test]
    fn should_stop_every_order_the_gate_refuses_before_the_engine() {
        // Limit: 1,000 USD per order; 60 x 100.05 = 6,003.
        let mut c = running(once(limit(Side::Buy, dec!(60), dec!(100))));
        let out = drive(&mut c, input(10, InputKind::Tick));
        assert_eq!(out.refused[0].code, "max_order");
        assert!(out.refused[0].reason.contains("max 1000"), "{}", out.refused[0].reason);
        assert!(c.account().exec().order("probe-1-1").is_none());
    }

    /// Started core with these limits and a book 100.0 / 100.1.
    fn limited(strategy: Scripted, limits: LimitsCfg) -> InstanceCore {
        let cfg = InstanceCfg { limits, ..cfg(0) };
        let account = build_account(&cfg, &[instrument()], schedules(), t(0)).unwrap();
        let mut c = InstanceCore::new(&cfg, account, Box::new(strategy), 1, t(0)).unwrap();
        drive(&mut c, input(0, InputKind::Start { warmup: false }));
        drive(&mut c, book(1, dec!(100), dec!(100.1)));
        c
    }

    #[test]
    fn should_enforce_every_order_limit_of_the_config_and_tell_the_strategy_which() {
        let d = LimitsCfg::default;
        let bid = |qty, price| limit(Side::Buy, qty, price);
        for (limits, orders, code) in [
            (d(), vec![bid(dec!(9.9), dec!(100)), bid(dec!(10), dec!(100))], "max_order"),
            (d(), vec![bid(dec!(1), dec!(99.1)), bid(dec!(1), dec!(99))], "collar"),
            (d(), vec![bid(dec!(1), dec!(101)), bid(dec!(1), dec!(101.1))], "collar"),
            (LimitsCfg { max_open_orders: 2, ..d() }, vec![bid(dec!(1), dec!(99.5)); 3], "max_open_orders"),
            (LimitsCfg { max_venue_orders: Some(2), ..d() }, vec![bid(dec!(1), dec!(99.5)); 3], "max_venue_orders"),
            (LimitsCfg { max_orders_per_sec: 2, ..d() }, vec![bid(dec!(1), dec!(99.5)); 3], "order_rate"),
            (
                LimitsCfg { order_window: Some(OrderWindow { max_orders: 2, secs: 10 }), ..d() },
                vec![bid(dec!(1), dec!(99.5)); 3],
                "order_window",
            ),
            (LimitsCfg { max_position_usd: dec!(1500), ..d() }, vec![bid(dec!(7), dec!(99.5)); 3], "max_position"),
        ] {
            let passing = orders.len() - 1;
            let strategy = Scripted::new(move |ev, ctx| {
                if matches!(ev, Some(Event::Fresh(_))) {
                    for order in &orders {
                        ctx.submit(order.clone());
                    }
                }
            });
            let seen = strategy.seen();
            let c = limited(strategy, limits);
            let last = format!("probe-1-{}", passing + 1);
            let refused: Vec<_> = seen
                .lock()
                .unwrap()
                .iter()
                .filter_map(|e| if let Event::Refused { client_id, code, .. } = e { Some((client_id.clone(), code.clone())) } else { None })
                .collect();
            assert_eq!(refused, [(last, code.to_owned())], "only the last order is over the limit");
            assert!(c.account().exec().order(&format!("probe-1-{passing}")).is_some());
        }
    }

    #[test]
    fn should_kill_on_drawdown_tell_the_strategy_and_trade_again_once_cleared() {
        let strategy = Scripted::new(|ev, ctx| match ev {
            Some(Event::Fresh(_)) => {
                ctx.submit(limit(Side::Buy, dec!(9), dec!(100.1)));
            }
            Some(Event::Locked { .. } | Event::Unlocked) => {
                ctx.submit(limit(Side::Buy, dec!(1), dec!(89.5)));
            }
            _ => {}
        });
        let seen = strategy.seen();
        let limits = LimitsCfg { max_drawdown_pct: dec!(0.005), ..LimitsCfg::default() };
        let mut c = limited(strategy, limits);
        // 9 x -10 = -90 USD of 10,000.
        let out = drive(&mut c, book(11, dec!(90), dec!(90.1)));
        assert_eq!(out.refused[0].code, "locked");
        assert!(c.account().drawdown_kill().is_some());
        assert!(seen.lock().unwrap().iter().any(|e| matches!(e, Event::Locked { reason } if reason.contains("drawdown"))));
        drive(&mut c, input(12, InputKind::Kill { on: false, reason: String::new() }));
        assert!(!c.account().locked());
        assert_eq!(c.account().exec().open_orders().len(), 1);
    }

    #[test]
    fn should_have_no_path_to_the_engine_around_the_gate() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/platform");
        let mut checked = 0;
        // Recursive: plugins may live in subdirectories (`strategies/mm/`).
        let mut dirs = vec![dir.join("runtime"), dir.join("strategies")];
        while let Some(d) = dirs.pop() {
            for entry in std::fs::read_dir(d).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                let text = std::fs::read_to_string(&path).unwrap();
                let code = text.split("#[cfg(test)]").next().unwrap();
                // `exec_mut` is the account's unguarded door; `exec` is `&`, and submit needs `&mut`.
                assert!(!code.contains("exec_mut"), "{} reaches the engine directly", path.display());
                assert!(!code.contains("exec.submit"), "{} submits past the gate", path.display());
                checked += 1;
            }
        }
        assert!(checked > 20, "checked only {checked} files");
    }

    #[test]
    fn should_cut_an_event_loop_between_plugin_and_engine() {
        // Answers each refusal with the same hopeless order.
        let strategy = Scripted::new(|ev, ctx| {
            if matches!(ev, Some(Event::Fresh(_) | Event::Refused { .. })) {
                ctx.submit(limit(Side::Buy, dec!(60), dec!(100)));
            }
        });
        let c = running(strategy);
        assert!(stopped_reason(&c).contains("event loop"));
    }

    #[test]
    fn should_cut_a_timer_that_re_arms_itself_for_now() {
        let mut c = core(Box::new(Scripted::new(|_, ctx| ctx.set_timer(1, ctx.now()))), 0);
        drive(&mut c, input(0, InputKind::Start { warmup: false }));
        assert!(stopped_reason(&c).contains("event loop"));
    }

    #[test]
    fn should_stop_only_this_instance_on_panic_and_cancel_its_orders() {
        let strategy = || {
            Scripted::new(|ev, ctx| match ev {
                None => ctx.set_timer(1, t(10)),
                Some(Event::Fresh(_)) => {
                    ctx.submit(limit(Side::Buy, dec!(1), dec!(99.5)));
                }
                Some(Event::Timer(1)) => {
                    ctx.submit(limit(Side::Buy, dec!(1), dec!(98)));
                    panic!("boom {}", 1);
                }
                _ => {}
            })
        };
        let mut c = running(strategy());
        let out = drive(&mut c, input(10, InputKind::Tick));
        assert_eq!(stopped_reason(&c), "strategy panic: boom 1");
        assert!(out.executions.iter().any(|e| matches!(e.kind, ExecKind::Cancelled { .. })));
        assert!(c.account().exec().open_orders().is_empty());
        assert!(c.account().exec().order("probe-1-2").is_none(), "orders of the failed callback are dropped");
        assert!(c.snapshot().is_none());
        // The account lives on.
        drive(&mut c, book(11, dec!(50), dec!(50.1)));
        assert_eq!(c.account().exec().reference_price(&btc()), Some(dec!(50.05)));
    }

    #[test]
    fn should_mute_orders_in_warmup_and_trade_after_it() {
        let strategy = Scripted::new(|ev, ctx| {
            if matches!(ev, Some(Event::Market(_))) {
                ctx.submit(limit(Side::Buy, dec!(1), dec!(99.5)));
            }
        });
        let mut c = core(Box::new(strategy), 0);
        drive(&mut c, input(0, InputKind::Start { warmup: true }));
        let out = c.step(book(1, dec!(100), dec!(100.1))).unwrap();
        assert!(out.intents.is_empty(), "muted orders are not stored");
        assert_eq!(out.refused[0].code, "warmup");
        assert!(c.account().exec().open_orders().is_empty());
        drive(&mut c, input(2, InputKind::EndWarmup));
        drive(&mut c, book(3, dec!(100), dec!(100.1)));
        assert_eq!(c.account().exec().open_orders().len(), 1);
    }

    #[test]
    fn should_fire_due_timers_by_time_then_id_before_the_input() {
        let strategy = Scripted::new(|ev, ctx| {
            if ev.is_none() {
                for (id, ms) in [(5, 10), (3, 20), (2, 10), (9, 5), (7, 99), (4, 6)] {
                    ctx.set_timer(id, t(ms));
                }
                ctx.cancel_timer(4);
            }
        });
        let seen = strategy.seen();
        let mut c = core(Box::new(strategy), 0);
        drive(&mut c, input(0, InputKind::Start { warmup: false }));
        drive(&mut c, trade(20, dec!(100), dec!(1), Side::Sell));
        let seen = seen.lock().unwrap();
        assert_eq!(seen[..4], [Event::Timer(9), Event::Timer(2), Event::Timer(5), Event::Timer(3)]);
        assert!(matches!(seen[4], Event::Market(_)));
        assert_eq!(seen.len(), 5);
    }

    #[test]
    fn should_never_move_the_clock_backwards() {
        let mut c = running(Scripted::new(|_, _| {}));
        drive(&mut c, input(100, InputKind::Tick));
        drive(&mut c, input(50, InputKind::Tick));
        assert_eq!(c.now(), t(100));
    }

    #[test]
    fn should_report_fills_to_the_strategy_with_the_updated_position() {
        let strategy = Scripted::new(|ev, ctx| match ev {
            None => ctx.set_timer(1, t(10)),
            Some(Event::Timer(1)) => {
                ctx.submit(limit(Side::Buy, dec!(1), dec!(99.5)));
            }
            Some(Event::Exec(e)) if matches!(e.kind, ExecKind::Fill(_)) => ctx.metric("pos", ctx.position_qty(&btc())),
            _ => {}
        });
        let mut c = running(strategy);
        drive(&mut c, input(10, InputKind::Tick));
        let out = drive(&mut c, trade(11, dec!(98.9), dec!(5), Side::Sell));
        assert_eq!(out.metrics, [("pos".to_owned(), dec!(1))]);
    }

    #[test]
    fn should_cancel_and_refuse_opening_orders_while_stale() {
        let strategy = Scripted::new(|ev, ctx| {
            if matches!(ev, Some(Event::Fresh(_) | Event::Stale(_))) {
                ctx.submit(limit(Side::Buy, dec!(1), dec!(99.5)));
            }
        });
        let seen = strategy.seen();
        let mut c = running(strategy);
        let gap = MdPayload::Gap(StreamGap { stream: Stream::Trades, reason: "reconnect".into() });
        let out = drive(&mut c, market(5, gap));
        assert_eq!(out.refused[0].code, "stale");
        assert!(c.account().exec().open_orders().is_empty());
        drive(&mut c, book(6, dec!(100), dec!(100.1)));
        assert_eq!(c.account().exec().open_orders().len(), 1);
        let stale = InputKind::Stale { instrument: btc(), reason: "old".into() };
        drive(&mut c, input(7, stale));
        assert!(c.account().exec().open_orders().is_empty());
        let count = |want: &Event| seen.lock().unwrap().iter().filter(|e| *e == want).count();
        assert_eq!((count(&Event::Stale(btc())), count(&Event::Fresh(btc()))), (2, 2));
    }

    fn long(ms: i64) -> InstanceCore {
        let mut c = running(once(limit(Side::Buy, dec!(1), dec!(100.1))));
        drive(&mut c, input(ms, InputKind::Tick));
        assert_eq!(c.account().exec().position(&btc()).qty, dec!(1));
        c
    }

    #[test]
    fn should_lock_on_kill_and_unlock_after() {
        let strategy = Scripted::new(|ev, ctx| {
            if matches!(ev, Some(Event::Fresh(_) | Event::Locked { .. })) {
                ctx.submit(limit(Side::Buy, dec!(1), dec!(99.5)));
            }
        });
        let seen = strategy.seen();
        let mut c = running(strategy);
        let out = drive(&mut c, input(5, InputKind::Kill { on: true, reason: "kill file".into() }));
        assert_eq!(out.refused[0].code, "locked");
        assert!(c.account().exec().open_orders().is_empty());
        drive(&mut c, input(6, InputKind::Kill { on: false, reason: String::new() }));
        let seen = seen.lock().unwrap();
        assert!(seen.contains(&Event::Locked { reason: "kill file".into() }) && seen.contains(&Event::Unlocked));
    }

    #[test]
    fn should_tell_the_strategy_about_the_daily_loss_lock() {
        let strategy = Scripted::new(|ev, ctx| {
            if matches!(ev, Some(Event::Fresh(_))) {
                for _ in 0..4 {
                    ctx.submit(limit(Side::Buy, dec!(9.9), dec!(100.1)));
                }
            }
        });
        let seen = strategy.seen();
        let mut c = running(strategy);
        // 39.6 x -10 = -396 USD, limit 3 % of 10,000.
        drive(&mut c, book(11, dec!(90), dec!(90.1)));
        assert!(seen.lock().unwrap().iter().any(|e| matches!(e, Event::Locked { reason } if reason.contains("daily loss"))));
    }

    #[test]
    fn should_flatten_also_when_killed_and_stopped() {
        let mut c = long(10);
        drive(&mut c, input(11, InputKind::Kill { on: true, reason: "test".into() }));
        drive(&mut c, input(12, InputKind::Stop));
        let out = c.step(input(13, InputKind::Flatten)).unwrap();
        assert_eq!(out.intents.len(), 1, "host orders are stored first too");
        assert!(out.intents[0].reduce_only);
        c.resume(Ok(())).unwrap();
        assert!(c.account().exec().position(&btc()).qty.is_zero());
    }

    #[test]
    fn should_cancel_orders_and_refuse_new_ones_on_a_clean_stop() {
        let mut c = running(Scripted::new(|ev, ctx| {
            if matches!(ev, Some(Event::Fresh(_))) {
                ctx.submit(limit(Side::Buy, dec!(1), dec!(99.5)));
            }
        }));
        drive(&mut c, input(5, InputKind::Stop));
        assert_eq!(stopped_reason(&c), "stopped by the host");
        assert!(c.account().exec().open_orders().is_empty());
        drive(&mut c, input(6, InputKind::Start { warmup: false }));
        assert!(matches!(c.state(), State::Stopped { .. }), "a stopped core never starts again");
    }

    #[test]
    fn should_give_the_same_digest_for_the_same_inputs_only() {
        let run = |price: Decimal, stored: Result<(), String>| {
            let mut c = running(once(limit(Side::Buy, dec!(1), dec!(99.5))));
            c.step(input(10, InputKind::Tick)).unwrap();
            c.resume(stored).unwrap();
            drive(&mut c, trade(11, price, dec!(5), Side::Sell));
            c.digest()
        };
        let base = run(dec!(98.9), Ok(()));
        assert_eq!(run(dec!(98.9), Ok(())), base);
        assert_ne!(run(dec!(98.8), Ok(())), base);
        assert_ne!(run(dec!(98.9), Err("down".into())), base);
    }

    #[test]
    fn should_keep_inputs_exact_through_msgpack() {
        for i in [book(1, dec!(100.10), dec!(100.2)), input(2, InputKind::Start { warmup: true }), input(3, InputKind::Tick)] {
            let back: Input = rmp_serde::from_slice(&rmp_serde::to_vec_named(&i).unwrap()).unwrap();
            assert_eq!(serde_json::to_string(&back).unwrap(), serde_json::to_string(&i).unwrap());
        }
    }

    #[test]
    fn should_give_the_paper_venue_the_configured_queue_model() {
        let meta = [instrument()];
        let a = build_account(&cfg(0), &meta, schedules(), t(0)).unwrap();
        assert_eq!(a.exec().queue_model(), QueueModel::CancelsBehind);
        let c = InstanceCfg { paper_queue: QueueModel::ProRata, ..cfg(0) };
        assert_eq!(build_account(&c, &meta, schedules(), t(0)).unwrap().exec().queue_model(), QueueModel::ProRata);
        assert!(!a.exec().cross_fill());
        let c = InstanceCfg { paper_cross_fill: true, ..cfg(0) };
        assert!(build_account(&c, &meta, schedules(), t(0)).unwrap().exec().cross_fill());
    }

    #[test]
    fn should_refuse_settings_the_engine_cannot_honour() {
        let meta = [instrument()];
        let field = |c: &InstanceCfg, metas: &[Instrument]| build_account(c, metas, schedules(), t(0)).unwrap_err().field;
        let mut c = cfg(0);
        assert!(build_account(&c, &meta, schedules(), t(0)).is_ok());
        assert_eq!(field(&c, &[]), "instruments");
        c.latency.clear();
        assert_eq!(field(&c, &meta), "latency.binance_usdm");
        let mut c = cfg(0);
        c.fee_tier.values_mut().for_each(|tier| *tier = "no_such_tier".into());
        assert_eq!(field(&c, &meta), "fee_tier.binance_usdm");
        c.fee_tier.clear();
        assert_eq!(field(&c, &meta), "fee_tier");
    }

    /// Two venues that differ in order, cancel and data latency and in tier.
    #[test]
    fn should_give_every_venue_its_own_latency_and_fee_tier() {
        let c = InstanceCfg::from_yaml(
            "id: two\nstrategy: mm\ninstruments: [\"binance_usdm:BTCUSDT:perp\", \"bybit_linear:BTCUSDT:perp\"]\n\
             fee_tier: { binance_usdm: retail, bybit_linear: mm3 }\n\
             latency:\n  binance_usdm: { order_ms: 10, cancel_ms: 20, market_data_ms: 5 }\n  \
             bybit_linear: { order_ms: 100, cancel_ms: 200 }\n",
        )
        .unwrap();
        let metas = c.instruments.iter().map(|id| Instrument { id: id.clone(), ..instrument() }).collect::<Vec<_>>();
        let mut a = build_account(&c, &metas, schedules(), t(0)).unwrap();
        let tiers = c.instruments.iter().map(|i| a.exec().fees().tier_of(&i.venue).to_owned()).collect::<Vec<_>>();
        assert_eq!(tiers, ["retail", "mm3"]);

        for id in &c.instruments {
            let InputKind::Market(event) = book(0, dec!(100), dec!(100.1)).kind else { unreachable!() };
            a.on_market(&MdEvent { instrument: id.clone(), ..event });
            let NewOrder { side, qty, kind, tif, reduce_only, .. } = limit(Side::Buy, dec!(1), dec!(99.5));
            a.place(OrderRequest { client_id: id.to_string(), instrument: id.clone(), side, qty, kind, tif, reduce_only }, t(0)).unwrap();
        }
        // Data delay is added to the way of the order and of the cancel.
        let who = |events: Vec<ExecEvent>| events.into_iter().map(|e| e.instrument.venue.as_str().to_owned()).collect::<Vec<_>>();
        assert!(a.tick(t(14)).is_empty());
        assert_eq!(who(a.tick(t(15))), ["binance_usdm"]);
        assert!(a.tick(t(99)).is_empty());
        assert_eq!(who(a.tick(t(100))), ["bybit_linear"]);
        assert!(a.cancel_all(None, t(1_000)).is_empty());
        assert!(a.tick(t(1_024)).is_empty());
        assert_eq!(who(a.tick(t(1_025))), ["binance_usdm"]);
        assert_eq!(who(a.tick(t(1_200))), ["bybit_linear"]);
    }

    /// On the first fresh book: `a` at 99.5, then a cancel-replace of `a` by
    /// `b` at 99.4, in one callback.
    fn replacing() -> Scripted {
        Scripted::new(|ev, ctx| {
            if matches!(ev, Some(Event::Fresh(_))) {
                let a = ctx.submit(limit(Side::Buy, dec!(1), dec!(99.5)));
                ctx.cancel_replace(a, limit(Side::Buy, dec!(1), dec!(99.4)), ReplaceMode::StopOnFailure);
            }
        })
    }

    #[test]
    fn should_replace_an_order_with_one_unit_of_the_order_budget_and_without_a_second_open_order_slot() {
        let limits = LimitsCfg { max_orders_per_sec: 2, max_open_orders: 1, ..LimitsCfg::default() };

        let c = limited(replacing(), limits);

        let exec = c.account().exec();
        assert_eq!(exec.order("probe-1-1").unwrap().status, shared_core::market::OrderStatus::Cancelled);
        let open: Vec<String> = exec.open_orders().into_iter().map(|o| o.req.client_id).collect();
        assert_eq!(open, ["probe-1-2"]);
    }

    #[test]
    fn should_still_cancel_the_old_order_when_the_gate_refuses_the_new_one() {
        let strategy = replacing();
        let seen = strategy.seen();
        let limits = LimitsCfg { max_orders_per_sec: 1, ..LimitsCfg::default() };

        let c = limited(strategy, limits);

        let refused: Vec<_> = seen
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| if let Event::Refused { client_id, code, .. } = e { Some((client_id.clone(), code.clone())) } else { None })
            .collect();
        assert_eq!(refused, [("probe-1-2".to_owned(), "order_rate".to_owned())]);
        assert_eq!(c.account().exec().order("probe-1-1").unwrap().status, shared_core::market::OrderStatus::Cancelled);
        assert!(c.account().exec().open_orders().is_empty());
    }
}
