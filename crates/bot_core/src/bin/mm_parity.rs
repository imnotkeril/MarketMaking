//! `mm_parity`: does the `mm` plug-in take the same decisions as the engine of
//! the `bot`? (docs/plan.md F3-16, parity level L2)
//!
//! ```text
//! MM_SYMBOL=ETH/USDT mm_parity --instance config/strategies/mm-eth.yaml \
//!     --from 2026-11-23T03:00:00Z --to 2026-11-23T09:00:00Z --out DIR \
//!     [--warmup-mins 30] [--md-schema golden|public] [--config config/config.yaml] \
//!     [--db-url URL] [--param name=value] [--old-clock us|ms]
//! ```
//!
//! Open loop, four runs over the same rows ([`MdSource`], recorded regimes):
//! 1. *old*: the real async [`QuotingEngine`] on the bus, in simulated time, fed
//!    like `backtest` feeds it. Its commands pass the real [`RiskManager`] (loss
//!    limits off), as in the router. Fills come from a script: a print strictly
//!    through one of its resting prices fills `min(print, rest)`. No paper venue
//!    takes part, so their different fill rules cannot show here.
//! 2. *plugin*: the real strategy behind its real [`Ctx`], timers and stale
//!    watch as in `HistoryHost`. It gets the fills of run 1 whatever it quotes.
//!    Ticks and lots are 0, so its orders are the commands before rounding.
//! 3. *control*: run 2 again, every row handed over at the simulated time and on
//!    the side of the cycle at which the old engine got it. A mismatch of run 2
//!    that is gone here was caused by the moment of delivery and nothing else;
//!    one that stays is a real difference.
//! 4. *rounded*: run 2 with the ticks and lots of the venues, to size the effect
//!    of the rounding.
//!
//! Tokio timers have a resolution of 1 ms, the rows one of 1 us. `--old-clock ms`
//! runs the old engine as `backtest` does: a row less than 1 ms before a cycle
//! reaches it together with the cycle, the plug-in before it. That is an error of
//! the simulated clock, not of the port, so the default `us` stretches the Tokio
//! time of run 1 by 1000 ([`SimClock`]) and both sides get every row at its own
//! microsecond.
//!
//! One order in about a hundred is refused by the "venue", the same one on every
//! side, so the reject backoff is compared too.
//!
//! The `bot` has no cap per venue, the platform has one (F3-34). The plug-in is
//! compared without its cut to that cap (`venue_room: false`); the summary says so.
//!
//! Compared per `(cycle, venue, side)`: price and size of every order, every
//! refusal by the position cap, every cancel that has something to cancel. The
//! old engine also cancels venues where nothing rests (every cycle while a venue
//! is stale); these are dropped and counted, because they change nothing.
//!
//! Exit code 0: at least [`MIN_MATCH`] identical and nothing unexplained.
//! Paper only: nothing here can reach a venue.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use anyhow::{anyhow, bail, ensure, Context};
use bot_core::bus::{Bus, PlaceReject};
use bot_core::clock::{as_fn, Clock, SharedClock};
use bot_core::config::{AppConfig, ExecutionMode};
use bot_core::platform::connectors::legacy_spot::venue_name;
use bot_core::platform::runtime::replay::{StaleWatch, TICK_MS};
use bot_core::platform::runtime::source_md::{Item, MdRow, MdSource, BACKTEST_CHUNK_MINS};
use bot_core::platform::runtime::source_pf::connect_read_only;
use bot_core::platform::runtime::{Action, Ctx, Event, InstanceCfg, MarketView, Outbox, Strategy, TimerId, World};
use bot_core::platform::strategies::registry;
use bot_core::restore::RestoredState;
use bot_core::risk::limits::data_age_ms;
use bot_core::risk::RiskManager;
use bot_core::supervisor::{build_quoting_engine, build_risk_manager};
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use shared_core::fees::Role;
use shared_core::market::{
    ExecEvent, ExecKind, FillInfo, Instrument, InstrumentId, InstrumentStatus, MdEvent, MdPayload, OrderKind, OrderRequest, Position,
    TradePrint,
};
use shared_core::types::{BotError, Fill, OrderCmd, Orderbook, PlaceOrderCmd, Regime, RegimeState, Side, Trade, Venue, VenueStatus};
use uuid::Uuid;

/// Tolerance of level L2 (docs/plan.md, F3 parity table).
const MIN_MATCH: f64 = 0.999;
/// A run with fewer compared commands or fills proves nothing.
const MIN_COMMANDS: usize = 1_000;
const MIN_FILLS: usize = 20;
/// The "venue" refuses one order in this many.
const REFUSE_ONE_IN: u64 = 101;
const SIDES: [Side; 2] = [Side::Buy, Side::Sell];

const fn side_index(side: Side) -> usize {
    match side {
        Side::Buy => 0,
        Side::Sell => 1,
    }
}

const fn venue_index(venue: Venue) -> usize {
    match venue {
        Venue::Binance => 0,
        Venue::Coinbase => 1,
        Venue::Kraken => 2,
    }
}

/// What was commanded. Sides and venues as indexes: their types have no order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Cancel,
    Place(usize),
    /// Stopped by the position cap before it was sent.
    Refused(usize),
}

impl Kind {
    fn name(self) -> String {
        let of = |text: &str, s: usize| format!("{text}_{}", if s == 0 { "buy" } else { "sell" });
        match self {
            Self::Cancel => "cancel".to_owned(),
            Self::Place(s) => of("place", s),
            Self::Refused(s) => of("refused", s),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    cycle: i64,
    venue: usize,
    kind: Kind,
}

/// Price and size of an order, zeros for the rest.
type Terms = (Decimal, Decimal);

/// Commands of one run.
#[derive(Debug, Clone, Default, PartialEq)]
struct Commands {
    by_key: BTreeMap<Key, Terms>,
    /// Commands between two cycles or twice in one: the keys would lie.
    odd: u64,
}

/// Maps times to cycles.
#[derive(Debug, Clone, Copy)]
struct Grid {
    start: DateTime<Utc>,
    cycle_ms: i64,
}

impl Grid {
    /// Cycle at `at`, if one is due exactly then.
    fn cycle(&self, at: DateTime<Utc>) -> Option<i64> {
        let us = (at - self.start).num_microseconds()?;
        let step = self.cycle_ms * 1_000;
        (us % step == 0).then_some(us / step)
    }

    /// The cycle a command at `at` belongs to.
    fn index(&self, at: DateTime<Utc>) -> i64 {
        (at - self.start).num_milliseconds() / self.cycle_ms
    }

    fn time(&self, cycle: i64) -> DateTime<Utc> {
        self.start + Duration::milliseconds(cycle * self.cycle_ms)
    }
}

impl Commands {
    fn add(&mut self, grid: Grid, at: DateTime<Utc>, venue: Venue, kind: Kind, terms: Terms) {
        let key = Key { cycle: grid.index(at), venue: venue_index(venue), kind };
        self.odd += u64::from(grid.cycle(at).is_none());
        if self.by_key.insert(key, terms).is_some() {
            self.odd += 1;
        }
    }

    /// Drops the last, possibly half-run cycle.
    fn before(mut self, cycle: i64) -> Self {
        self.by_key.retain(|k, _| k.cycle < cycle);
        self
    }
}

/// The scripted venue refusal: a pure function of the decision, so every run
/// meets it at the same place.
fn refused_by_venue(cycle: i64, venue: Venue, side: Side) -> bool {
    let n = cycle.unsigned_abs() * 6 + (venue_index(venue) * 2 + side_index(side)) as u64;
    (n.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32).is_multiple_of(REFUSE_ONE_IN)
}

/// One fill of the script.
#[derive(Debug, Clone, PartialEq)]
struct ScriptFill {
    /// Delivered right after this row.
    row: usize,
    venue: Venue,
    side: Side,
    price: Decimal,
    size: Decimal,
    left: Decimal,
}

/// When the old engine got a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Delivery {
    at: DateTime<Utc>,
    /// The cycle due at `at` had already run.
    after_cycle: bool,
}

/// Book or print of `venue` in the types of the `bot`.
fn venue_of(id: &InstrumentId) -> Option<Venue> {
    Venue::ALL.into_iter().find(|v| id.venue.as_str() == venue_name(*v))
}

// ---- old engine -----------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Resting {
    id: Uuid,
    price: Decimal,
    left: Decimal,
}

/// [`TokioClock`](bot_core::clock::TokioClock) with a finer resolution: `stretch`
/// Tokio milliseconds are one simulated millisecond. Only the cycle timer of the
/// engine runs on Tokio time, everything else there reads this clock.
#[derive(Debug, Clone, Copy)]
struct SimClock {
    start_utc: DateTime<Utc>,
    start: tokio::time::Instant,
    stretch: u32,
}

impl SimClock {
    /// The resolution of `backtest`.
    const MS: u32 = 1;
    /// The resolution of the recorded rows.
    const US: u32 = 1_000;

    fn starting_at(start_utc: DateTime<Utc>, stretch: u32) -> Self {
        Self { start_utc, start: tokio::time::Instant::now(), stretch }
    }

    fn instant_at(&self, at: DateTime<Utc>) -> tokio::time::Instant {
        self.start + (at - self.start_utc).to_std().unwrap_or_default() * self.stretch
    }
}

impl Clock for SimClock {
    fn now(&self) -> DateTime<Utc> {
        let elapsed = tokio::time::Instant::now().saturating_duration_since(self.start) / self.stretch;
        self.start_utc + Duration::from_std(elapsed).unwrap_or_else(|_| Duration::zero())
    }
}

/// Stands where router and venues are in the `bot`.
struct OldVenue {
    grid: Grid,
    clock: SimClock,
    bus: Bus,
    risk: RiskManager,
    stale_ms: u64,
    books: [Option<Orderbook>; 3],
    resting: [[Option<Resting>; 2]; 3],
    /// Orders the scripted venue refuses, until its answer.
    unanswered: Vec<PlaceOrderCmd>,
    commands: Commands,
    script: Vec<ScriptFill>,
    idle_cancels: u64,
    /// Refusals of the risk manager by limit.
    refused: BTreeMap<String, u64>,
}

impl OldVenue {
    fn on_cmd(&mut self, cmd: &OrderCmd) {
        let now = self.clock.now();
        match cmd {
            OrderCmd::Place(p) => self.on_place(p, cmd, now),
            OrderCmd::CancelAllVenue(venue) => {
                let slots = &mut self.resting[venue_index(*venue)];
                if slots.iter().any(Option::is_some) {
                    *slots = [None, None];
                    self.risk.untrack_all_on(*venue);
                    self.commands.add(self.grid, now, *venue, Kind::Cancel, Terms::default());
                } else {
                    self.idle_cancels += 1;
                }
            }
            // The engine cancels whole venues only.
            OrderCmd::Cancel(_) => self.commands.odd += 1,
        }
    }

    fn on_place(&mut self, p: &PlaceOrderCmd, cmd: &OrderCmd, now: DateTime<Utc>) {
        let side = side_index(p.side);
        let book = self.books[venue_index(p.venue)].as_ref();
        let mid = book.and_then(Orderbook::mid_price).unwrap_or(Decimal::ZERO);
        let touch = book.and_then(|b| Some((b.best_bid()?.price, b.best_ask()?.price)));
        let age = book.map_or(u64::MAX, |b| data_age_ms(b.timestamp, now));
        let status = if age > self.stale_ms { VenueStatus::Down } else { VenueStatus::Connected };
        if let Err(e) = self.risk.check_order_with_book(cmd, mid, age, status, touch) {
            let name = match &e {
                BotError::RiskLimitBreached { limit, .. } => limit.clone(),
                other => other.to_string(),
            };
            *self.refused.entry(name).or_default() += 1;
            self.commands.add(self.grid, now, p.venue, Kind::Refused(side), Terms::default());
            self.reject(p, &e.to_string());
            return;
        }
        self.commands.add(self.grid, now, p.venue, Kind::Place(side), (p.price, p.size));
        // As the router: an order counts against the cap from the moment it is
        // sent, a refused one until the venue has answered.
        self.risk.track_open(p.venue, p.side, p.size, &p.client_order_id.to_string());
        if refused_by_venue(self.grid.index(now), p.venue, p.side) {
            self.unanswered.push(p.clone());
            return;
        }
        let slot = &mut self.resting[venue_index(p.venue)][side];
        self.commands.odd += u64::from(slot.is_some());
        *slot = Some(Resting { id: p.client_order_id, price: p.price, left: p.size });
    }

    /// The refusals of the scripted venue, after the commands of the cycle.
    fn answer(&mut self) {
        for p in std::mem::take(&mut self.unanswered) {
            self.risk.untrack_order(&p.client_order_id.to_string());
            self.reject(&p, "scripted refusal");
        }
    }

    fn reject(&self, p: &PlaceOrderCmd, reason: &str) {
        let reject = PlaceReject { venue: p.venue, side: p.side, client_order_id: p.client_order_id, reason: reason.to_owned() };
        let _ = self.bus.place_reject_tx.send(reject);
    }

    /// The fill script: a print strictly through our price fills what it can.
    fn on_print(&mut self, row: usize, venue: Venue, print: &TradePrint) {
        let side = print.aggressor.opposite();
        let slot = &mut self.resting[venue_index(venue)][side_index(side)];
        let Some(order) = slot else { return };
        let through = match side {
            Side::Buy => print.price < order.price,
            Side::Sell => print.price > order.price,
        };
        if !through {
            return;
        }
        let size = print.qty.min(order.left);
        order.left -= size;
        let Resting { id, price, left } = *order;
        if left.is_zero() {
            *slot = None;
        }
        self.script.push(ScriptFill { row, venue, side, price, size, left });
        let fill = Fill {
            fill_id: row.to_string(),
            venue,
            side,
            size,
            price,
            fee: Decimal::ZERO,
            pnl: None,
            order_id: id.to_string(),
            timestamp: self.clock.now(),
            mid_at_quote: None,
            mid_at_fill: None,
        };
        let mid = self.books[venue_index(venue)].as_ref().and_then(Orderbook::mid_price).unwrap_or(price);
        self.risk.on_fill(&fill, mid);
        // As the publisher of the `bot`: the position follows its fill at once.
        let _ = self.bus.fill_tx.send(fill);
        let _ = self.bus.position_tx.send(self.risk.position_snapshot());
    }
}

struct OldRun {
    commands: Commands,
    script: Vec<ScriptFill>,
    deliveries: Vec<Delivery>,
    idle_cancels: u64,
    refused: BTreeMap<String, u64>,
}

fn lock(venue: &Mutex<OldVenue>) -> MutexGuard<'_, OldVenue> {
    venue.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Run 1. Call it on a current-thread runtime with paused time.
async fn run_old(cfg: &AppConfig, (grid, end): (Grid, DateTime<Utc>), rows: &[MdRow], stretch: u32) -> OldRun {
    let mut cfg = cfg.clone();
    // Read by the timer of the engine and by nothing else.
    cfg.quoting.cycle_interval_ms *= u64::from(stretch);
    // As `backtest --loss-halt off`: the script must not stop the comparison.
    cfg.risk.daily_loss_pct = Decimal::ONE;
    cfg.risk.max_drawdown_pct = 1.0;
    let clock = SimClock::starting_at(grid.start, stretch);
    let shared: SharedClock = Arc::new(clock);
    let (bus, mut cmd_rx, _persist) = Bus::new();
    let mut quotes = bus.subscribe_quotes();
    let engine = tokio::spawn(build_quoting_engine(&cfg, &bus).with_clock(Arc::clone(&shared)).run());
    let venue = Arc::new(Mutex::new(OldVenue {
        grid,
        clock,
        bus: bus.clone(),
        risk: build_risk_manager(&cfg, &bus, &RestoredState::default()).with_clock(as_fn(&shared)),
        stale_ms: cfg.market_data.stale_threshold_ms,
        books: [None, None, None],
        resting: [[None; 2]; 3],
        unanswered: Vec::new(),
        commands: Commands::default(),
        script: Vec::new(),
        idle_cancels: 0,
        refused: BTreeMap::new(),
    }));
    let router = tokio::spawn({
        let venue = Arc::clone(&venue);
        async move {
            while let Some(cmd) = cmd_rx.recv().await {
                let mut venue = lock(&venue);
                venue.on_cmd(&cmd);
                while let Ok(cmd) = cmd_rx.try_recv() {
                    venue.on_cmd(&cmd);
                }
                venue.answer();
            }
        }
    });
    tokio::task::yield_now().await; // the engine subscribes when it first runs

    let mut deliveries = Vec::with_capacity(rows.len());
    let mut last_cycle = None;
    for (i, row) in rows.iter().enumerate() {
        // Same as `feed` of the backtest.
        let target = clock.instant_at(row.at);
        if target > tokio::time::Instant::now() {
            tokio::time::sleep_until(target).await;
        } else {
            tokio::task::yield_now().await;
        }
        let is_print = matches!(&row.item, Item::Market(MdEvent { payload: MdPayload::Trade(_), .. }));
        if is_print {
            // The script looks at what rests: a cycle of this instant first gets
            // its commands through. Prints themselves are nothing to the engine.
            for _ in 0..3 {
                tokio::task::yield_now().await;
            }
        }
        let now = clock.now();
        while let Ok(q) = quotes.try_recv() {
            last_cycle = Some(q.timestamp);
        }
        deliveries.push(Delivery { at: now, after_cycle: last_cycle == Some(now) });
        send_row(&bus, &venue, &cfg, i, row);
    }
    tokio::time::sleep_until(clock.instant_at(end)).await;
    engine.abort();
    router.abort();
    let mut v = lock(&venue);
    OldRun {
        commands: std::mem::take(&mut v.commands).before(grid.index(end)),
        script: std::mem::take(&mut v.script),
        deliveries,
        idle_cancels: v.idle_cancels,
        refused: std::mem::take(&mut v.refused),
    }
}

/// One row on the bus, in the types of the `bot`.
fn send_row(bus: &Bus, venue: &Mutex<OldVenue>, cfg: &AppConfig, index: usize, row: &MdRow) {
    match &row.item {
        Item::Regime { regime, confidence } => {
            let m = match regime {
                Regime::Ranging => &cfg.regime.multipliers.ranging,
                Regime::Trending => &cfg.regime.multipliers.trending,
                Regime::Chaotic => &cfg.regime.multipliers.chaotic,
            };
            let state =
                RegimeState { regime: *regime, confidence: *confidence, spread_mult: m.spread_mult, size_mult: m.size_mult, timestamp: row.at };
            let _ = bus.regime_tx.send(state);
        }
        Item::Market(ev) => {
            let Some(v) = venue_of(&ev.instrument) else { return };
            match &ev.payload {
                MdPayload::Book(b) => {
                    let book = Orderbook { venue: v, bids: b.bids.clone(), asks: b.asks.clone(), timestamp: ev.ts_exchange, sequence: 0 };
                    lock(venue).books[venue_index(v)] = Some(book.clone());
                    let _ = bus.orderbook_tx.send(book);
                }
                MdPayload::Trade(t) => {
                    let trade = Trade {
                        trade_id: t.trade_id.clone(),
                        venue: v,
                        side: t.aggressor,
                        size: t.qty,
                        price: t.price,
                        timestamp: ev.ts_exchange,
                        is_our_fill: false,
                    };
                    let _ = bus.trade_tx.send(trade);
                    lock(venue).on_print(index, v, t);
                }
                _ => {}
            }
        }
    }
}

// ---- plug-in --------------------------------------------------------------

/// The plug-in behind the interface it has in the runtime, without account,
/// risk gate and paper engine: their part is played by the script.
struct PluginHost {
    grid: Grid,
    strategy: Box<dyn Strategy>,
    world: World,
    outbox: Outbox,
    timers: BTreeMap<TimerId, DateTime<Utc>>,
    queue: VecDeque<Event>,
    watch: StaleWatch,
    next_tick: DateTime<Utc>,
    /// Client ids of the orders at rest.
    live: [[Option<String>; 2]; 3],
    commands: Commands,
    /// Log lines of orders the plug-in held back, by reason.
    held_back: BTreeMap<String, u64>,
    /// Fills of the script for which the plug-in had no order.
    foreign_fills: u64,
    stale: u64,
}

impl PluginHost {
    fn new(cfg: &InstanceCfg, catalog: &[Instrument], grid: Grid) -> anyhow::Result<Self> {
        let mut world = World::new(grid.start, cfg.deposit);
        for i in catalog {
            world.markets.insert(i.id.clone(), MarketView::new(i.clone()));
        }
        let mut host = Self {
            grid,
            strategy: registry::build(cfg)?,
            world,
            outbox: Outbox::new(&cfg.id, 1),
            timers: BTreeMap::new(),
            queue: VecDeque::new(),
            watch: StaleWatch::new(Duration::milliseconds(cfg.stale_ms.into())),
            next_tick: grid.start + Duration::milliseconds(TICK_MS),
            live: Default::default(),
            commands: Commands::default(),
            held_back: BTreeMap::new(),
            foreign_fills: 0,
            stale: 0,
        };
        host.call(None);
        host.settle();
        Ok(host)
    }

    fn call(&mut self, event: Option<&Event>) {
        let mut ctx = Ctx::new(&self.world, &mut self.outbox);
        match event {
            Some(e) => self.strategy.on_event(e, &mut ctx),
            None => self.strategy.on_start(&mut ctx),
        }
        for action in self.outbox.drain() {
            self.carry_out(action);
        }
    }

    /// Order of `InstanceCore::run`: what is queued, then timers that are due.
    fn settle(&mut self) {
        loop {
            if let Some(event) = self.queue.pop_front() {
                self.call(Some(&event));
                continue;
            }
            let due = self.timers.iter().filter(|(_, at)| **at <= self.world.now).min_by_key(|(id, at)| (**at, **id)).map(|(id, _)| *id);
            let Some(id) = due else { return };
            self.timers.remove(&id);
            self.queue.push_back(Event::Timer(id));
        }
    }

    fn carry_out(&mut self, action: Action) {
        let now = self.world.now;
        match action {
            Action::Submit(req) => self.submit(req),
            Action::CancelAll { instrument } => {
                for v in Venue::ALL {
                    if instrument.as_ref().is_none_or(|i| venue_of(i) == Some(v)) {
                        self.live[venue_index(v)] = [None, None];
                        self.commands.add(self.grid, now, v, Kind::Cancel, Terms::default());
                    }
                }
            }
            Action::SetTimer { id, at } => {
                self.timers.insert(id, at);
            }
            Action::CancelTimer { id } => {
                self.timers.remove(&id);
            }
            Action::Log { message } => self.held_back(&message),
            // The plug-in cancels whole venues only.
            Action::Cancel { .. } | Action::CancelReplace { .. } => self.commands.odd += 1,
            Action::Metric { .. } => {}
        }
    }

    /// An order the plug-in holds back shows only in its log:
    /// `<venue> <side> not sent: <reason>`.
    fn held_back(&mut self, message: &str) {
        let Some((order, reason)) = message.split_once(" not sent: ") else { return };
        for venue in Venue::ALL {
            for side in SIDES {
                if order == format!("{venue} {side:?}") {
                    let kind = if reason.starts_with("net position") { "net position cap" } else { reason };
                    *self.held_back.entry(kind.to_owned()).or_default() += 1;
                    self.commands.add(self.grid, self.world.now, venue, Kind::Refused(side_index(side)), Terms::default());
                    return;
                }
            }
        }
        self.commands.odd += 1;
    }

    fn submit(&mut self, req: OrderRequest) {
        let (Some(venue), OrderKind::Limit { price }) = (venue_of(&req.instrument), req.kind) else {
            self.commands.odd += 1;
            return;
        };
        let now = self.world.now;
        self.commands.add(self.grid, now, venue, Kind::Place(side_index(req.side)), (price, req.qty));
        if refused_by_venue(self.grid.index(now), venue, req.side) {
            let kind = ExecKind::Reject { reason: "scripted refusal".into() };
            self.queue.push_back(Event::Exec(ExecEvent { ts: now, client_id: req.client_id, instrument: req.instrument, side: req.side, kind }));
            return;
        }
        let slot = &mut self.live[venue_index(venue)][side_index(req.side)];
        self.commands.odd += u64::from(slot.is_some());
        *slot = Some(req.client_id);
    }

    /// Everything the clock causes up to `to`, as `HistoryHost::advance`. With
    /// `inclusive` off a tick due exactly at `to` waits.
    fn advance(&mut self, to: DateTime<Utc>, inclusive: bool) {
        while self.next_tick < to || (inclusive && self.next_tick == to) {
            self.world.now = self.next_tick;
            self.next_tick += Duration::milliseconds(TICK_MS);
            for id in self.watch.check(self.world.now) {
                self.mark_stale(&id);
                self.settle();
            }
            self.settle();
        }
        self.world.now = self.world.now.max(to);
    }

    /// The runtime takes the orders of a silent instrument off the book.
    fn mark_stale(&mut self, id: &InstrumentId) {
        self.stale += 1;
        if let Some(m) = self.world.markets.get_mut(id) {
            m.fresh = false;
        }
        if let Some(v) = venue_of(id) {
            for side in SIDES {
                if let Some(client_id) = self.live[venue_index(v)][side_index(side)].take() {
                    let kind = ExecKind::Cancelled { reason: "stale".into() };
                    self.queue.push_back(Event::Exec(ExecEvent { ts: self.world.now, client_id, instrument: id.clone(), side, kind }));
                }
            }
        }
        self.queue.push_back(Event::Stale(id.clone()));
    }

    fn row(&mut self, item: &Item) {
        let event = match item {
            Item::Regime { regime, confidence } => Event::Regime { regime: *regime, confidence: *confidence },
            Item::Market(ev) => {
                let mut ev = ev.clone();
                ev.ts_local = self.world.now;
                self.watch.observe(&ev, self.world.now);
                if let (MdPayload::Book(b), Some(m)) = (&ev.payload, self.world.markets.get_mut(&ev.instrument)) {
                    m.fresh |= b.mid().is_some();
                    m.book = Some(b.clone());
                }
                Event::Market(ev)
            }
        };
        self.queue.push_back(event);
        self.settle();
    }

    fn fill(&mut self, f: &ScriptFill) {
        let Some(id) = self.world.markets.keys().find(|i| venue_of(i) == Some(f.venue)).cloned() else { return };
        let p = self.world.positions.entry(id.clone()).or_insert_with(|| Position {
            instrument: id.clone(),
            qty: Decimal::ZERO,
            avg_entry: Decimal::ZERO,
            realized: Decimal::ZERO,
            fees: Decimal::ZERO,
            funding: Decimal::ZERO,
            contract_size: Decimal::ONE,
        });
        p.qty += f.size * Decimal::from(f.side.sign());
        let slot = &mut self.live[venue_index(f.venue)][side_index(f.side)];
        let client_id = slot.clone().unwrap_or_else(|| {
            self.foreign_fills += 1;
            "script".to_owned()
        });
        if f.left.is_zero() {
            *slot = None;
        }
        let info = FillInfo { price: f.price, qty: f.size, role: Role::Maker, fee: Decimal::ZERO, remaining: f.left };
        self.queue.push_back(Event::Exec(ExecEvent { ts: self.world.now, client_id, instrument: id, side: f.side, kind: ExecKind::Fill(info) }));
        self.settle();
    }
}

/// When the plug-in gets the rows.
#[derive(Clone, Copy)]
enum Timing<'a> {
    /// At their arrival, after the cycle of the same instant: the platform.
    Own,
    /// As the old engine got them.
    Old(&'a [Delivery]),
}

/// Runs 2 to 4.
fn run_plugin(
    cfg: &InstanceCfg,
    catalog: &[Instrument],
    (grid, end): (Grid, DateTime<Utc>),
    rows: &[MdRow],
    script: &[ScriptFill],
    timing: Timing<'_>,
) -> anyhow::Result<PluginHost> {
    let mut host = PluginHost::new(cfg, catalog, grid)?;
    let mut fills = script.iter().peekable();
    for (i, row) in rows.iter().enumerate() {
        let d = match timing {
            Timing::Own => Delivery { at: row.at, after_cycle: true },
            Timing::Old(d) => d[i],
        };
        host.advance(d.at, d.after_cycle);
        host.row(&row.item);
        while let Some(f) = fills.next_if(|f| f.row == i) {
            host.fill(f);
        }
    }
    host.advance(end, true);
    host.commands = std::mem::take(&mut host.commands).before(grid.index(end));
    Ok(host)
}

// ---- comparison -----------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Cause {
    /// A row came at the tick of the old clock at which this cycle ran, and the
    /// two sides took row and cycle in a different order.
    SameTick,
    /// No such row at this cycle, but the quotes still differ from an earlier one.
    FollowsSameTick,
    /// Stays when both get every row at the same moment.
    Unexplained,
}

#[derive(Debug, Clone, PartialEq)]
struct Mismatch {
    key: Key,
    old: Option<Terms>,
    plugin: Option<Terms>,
    cause: Cause,
}

/// Number of compared keys and the keys that differ.
fn differing(a: &Commands, b: &Commands) -> (usize, Vec<Key>) {
    let keys: BTreeSet<Key> = a.by_key.keys().chain(b.by_key.keys()).copied().collect();
    let total = keys.len();
    (total, keys.into_iter().filter(|k| a.by_key.get(k) != b.by_key.get(k)).collect())
}

/// Cycles that a row changed sides of between [`Timing::Own`] and
/// [`Timing::Old`]. Prints count only when they filled something.
fn swapped_cycles(grid: Grid, rows: &[MdRow], deliveries: &[Delivery], script: &[ScriptFill]) -> BTreeSet<i64> {
    let filled: BTreeSet<usize> = script.iter().map(|f| f.row).collect();
    let mut out = BTreeSet::new();
    for (i, (row, d)) in rows.iter().zip(deliveries).enumerate() {
        let is_print = matches!(&row.item, Item::Market(MdEvent { payload: MdPayload::Trade(_), .. }));
        if is_print && !filled.contains(&i) {
            continue;
        }
        // Own order: a row at the instant of the cycle comes after it.
        if let Some(cycle) = grid.cycle(d.at) {
            let own_after = row.at >= d.at;
            if own_after != d.after_cycle {
                out.insert(cycle);
            }
        }
    }
    out
}

/// Every difference between run 1 and run 2 with its cause, proven by run 3.
fn explain(old: &Commands, plugin: &Commands, control: &Commands, swapped: &BTreeSet<i64>) -> (usize, Vec<Mismatch>) {
    let (total, keys) = differing(old, plugin);
    let mut out: Vec<Mismatch> = Vec::with_capacity(keys.len());
    for key in keys {
        let get = |c: &Commands| c.by_key.get(&key).copied();
        let cause = if get(old) != get(control) {
            Cause::Unexplained
        } else if swapped.contains(&key.cycle) {
            Cause::SameTick
        } else if swapped.range(..key.cycle).next().is_some() && out.iter().any(|m| m.cause == Cause::SameTick) {
            Cause::FollowsSameTick
        } else {
            Cause::Unexplained
        };
        out.push(Mismatch { key, old: get(old), plugin: get(plugin), cause });
    }
    (total, out)
}

/// Effect of ticks and lots on the orders of the plug-in.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
struct Rounding {
    /// Orders sent in both runs.
    orders: u64,
    price_moved: u64,
    size_cut: u64,
    /// Over all orders.
    mean_price_bps: f64,
    max_price_bps: f64,
    mean_size_bps: f64,
    max_size_bps: f64,
    /// Orders only one of the two runs sent.
    sent_in_one_run_only: u64,
}

fn rounding(exact: &Commands, rounded: &Commands) -> Rounding {
    let bps = |a: Decimal, b: Decimal| {
        if b.is_zero() { 0.0 } else { shared_core::math::to_f64((a - b).abs() * Decimal::from(10_000) / b) }
    };
    let mut r = Rounding::default();
    let (mut price_sum, mut size_sum) = (0.0, 0.0);
    let is_order = |k: &Key| matches!(k.kind, Kind::Place(_));
    for (key, (price, size)) in exact.by_key.iter().filter(|(k, _)| is_order(k)) {
        let Some((p, s)) = rounded.by_key.get(key) else {
            r.sent_in_one_run_only += 1;
            continue;
        };
        r.orders += 1;
        r.price_moved += u64::from(p != price);
        r.size_cut += u64::from(s != size);
        let (dp, ds) = (bps(*p, *price), bps(*s, *size));
        price_sum += dp;
        size_sum += ds;
        r.max_price_bps = r.max_price_bps.max(dp);
        r.max_size_bps = r.max_size_bps.max(ds);
    }
    r.sent_in_one_run_only += rounded.by_key.keys().filter(|k| is_order(k) && !exact.by_key.contains_key(k)).count() as u64;
    if r.orders > 0 {
        r.mean_price_bps = price_sum / r.orders as f64;
        r.mean_size_bps = size_sum / r.orders as f64;
    }
    r
}

#[derive(Debug, Serialize)]
struct Summary {
    instance: String,
    symbol: String,
    start: DateTime<Utc>,
    to: DateTime<Utc>,
    rows: usize,
    /// Whether the plug-in cut its quotes to the cap of each venue.
    venue_room: &'static str,
    /// Resolution of the clock of the old engine.
    old_clock: &'static str,
    /// Rows and fills that old engine and plug-in took on different sides of a cycle.
    swapped_cycles: usize,
    compared: usize,
    old_orders: usize,
    matched_pct: f64,
    /// Same with every row handed over as to the old engine.
    control_matched_pct: f64,
    mismatches: BTreeMap<Cause, usize>,
    pass: bool,
    fills: usize,
    partial_fills: usize,
    /// Fills the plug-in got without having that order.
    foreign_fills: u64,
    /// Orders refused by the scripted venue.
    venue_refusals: usize,
    old_refused: BTreeMap<String, u64>,
    plugin_held_back: BTreeMap<String, u64>,
    /// Cancels of the old engine with nothing to cancel, not compared.
    old_idle_cancels: u64,
    stale_events: u64,
    odd_commands: u64,
    rounding: Rounding,
}

/// All runs over `rows`.
fn compare(
    cfg: &AppConfig,
    instance: &InstanceCfg,
    real: &[Instrument],
    span: (Grid, DateTime<Utc>),
    rows: &[MdRow],
    stretch: u32,
) -> anyhow::Result<(Summary, Vec<Mismatch>)> {
    let (grid, end) = span;
    let exact: Vec<Instrument> =
        real.iter().map(|i| Instrument { tick_size: Decimal::ZERO, lot_size: Decimal::ZERO, ..i.clone() }).collect();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build()?;
    let old = rt.block_on(run_old(cfg, span, rows, stretch));
    let plugin = run_plugin(instance, &exact, span, rows, &old.script, Timing::Own)?;
    let control = run_plugin(instance, &exact, span, rows, &old.script, Timing::Old(&old.deliveries))?;
    let rounded = run_plugin(instance, real, span, rows, &old.script, Timing::Own)?;

    let swapped = swapped_cycles(grid, rows, &old.deliveries, &old.script);
    let (compared, mismatches) = explain(&old.commands, &plugin.commands, &control.commands, &swapped);
    let share = |bad: usize, all: usize| if all == 0 { 0.0 } else { 1.0 - bad as f64 / all as f64 };
    let (control_total, control_bad) = differing(&old.commands, &control.commands);
    let mut causes = BTreeMap::new();
    for m in &mismatches {
        *causes.entry(m.cause).or_default() += 1;
    }
    let orders = |c: &Commands| c.by_key.keys().filter(|k| matches!(k.kind, Kind::Place(_))).count();
    let refused = |k: &&Key| matches!(k.kind, Kind::Place(s) if refused_by_venue(k.cycle, Venue::ALL[k.venue], SIDES[s]));
    let odd = old.commands.odd + plugin.commands.odd + control.commands.odd + rounded.commands.odd;
    let matched = share(mismatches.len(), compared);
    let enough = compared >= MIN_COMMANDS && old.script.len() >= MIN_FILLS && odd == 0;
    let summary = Summary {
        instance: instance.id.clone(),
        symbol: cfg.trading.symbol.clone(),
        start: grid.start,
        to: end,
        rows: rows.len(),
        venue_room: if instance.params.get("venue_room") == Some(&false.into()) {
            "false: compared without the cut to the cap per venue, which the bot does not have"
        } else {
            "true: the cut to the cap per venue counts as a difference"
        },
        old_clock: if stretch == SimClock::MS { "ms" } else { "us" },
        swapped_cycles: swapped.len(),
        compared,
        old_orders: orders(&old.commands),
        matched_pct: matched * 100.0,
        control_matched_pct: share(control_bad.len(), control_total) * 100.0,
        pass: enough && matched >= MIN_MATCH && !causes.contains_key(&Cause::Unexplained),
        mismatches: causes,
        fills: old.script.len(),
        partial_fills: old.script.iter().filter(|f| !f.left.is_zero()).count(),
        foreign_fills: plugin.foreign_fills,
        venue_refusals: old.commands.by_key.keys().filter(refused).count(),
        old_refused: old.refused,
        plugin_held_back: plugin.held_back,
        old_idle_cancels: old.idle_cancels,
        stale_events: plugin.stale,
        odd_commands: odd,
        rounding: rounding(&plugin.commands, &rounded.commands),
    };
    Ok((summary, mismatches))
}

// ---- command line ---------------------------------------------------------

/// Ticks and lots published by the venues, read on 2026-12-14 (Binance
/// `exchangeInfo`, Coinbase `products`, Kraken `AssetPairs`). Fixed here so that
/// the check needs no network and gives the same numbers tomorrow.
fn venue_steps(venue: Venue, base: &str) -> Option<(Decimal, Decimal)> {
    Some(match (venue, base) {
        (Venue::Binance, "ETH") => (Decimal::new(1, 2), Decimal::new(1, 4)),
        (Venue::Binance, "BTC") => (Decimal::new(1, 2), Decimal::new(1, 5)),
        (Venue::Coinbase, "ETH" | "BTC") | (Venue::Kraken, "ETH") => (Decimal::new(1, 2), Decimal::new(1, 8)),
        (Venue::Kraken, "BTC") => (Decimal::new(1, 1), Decimal::new(1, 8)),
        _ => return None,
    })
}

fn catalog(cfg: &InstanceCfg, symbol: &str) -> anyhow::Result<Vec<Instrument>> {
    let (base, quote) = symbol.split_once('/').ok_or_else(|| anyhow!("bad symbol {symbol:?}"))?;
    cfg.instruments
        .iter()
        .map(|id| {
            let pair = id.symbol.replace(['-', '/'], "");
            ensure!(pair == format!("{base}{quote}"), "{id} is not {symbol}: MM_SYMBOL and --instance must name one pair");
            let venue = venue_of(id).ok_or_else(|| anyhow!("{id}: not a venue of the bot"))?;
            let (tick_size, lot_size) = venue_steps(venue, base).ok_or_else(|| anyhow!("{id}: no tick and lot known"))?;
            Ok(Instrument {
                id: id.clone(),
                base: base.to_owned(),
                quote: quote.to_owned(),
                settle: quote.to_owned(),
                tick_size,
                lot_size,
                min_notional: None,
                contract_size: Decimal::ONE,
                funding_interval_h: None,
                status: InstrumentStatus::Trading,
                listed_at: None,
            })
        })
        .collect()
}

const OPTIONS: [&str; 10] = ["instance", "config", "from", "to", "warmup-mins", "out", "md-schema", "db-url", "param", "old-clock"];

fn parse(raw: impl Iterator<Item = String>) -> anyhow::Result<BTreeMap<String, String>> {
    let mut raw = raw;
    let mut out = BTreeMap::new();
    while let Some(arg) = raw.next() {
        let key = arg.strip_prefix("--").filter(|k| OPTIONS.contains(k)).ok_or_else(|| anyhow!("unknown argument {arg:?}"))?;
        let value = raw.next().ok_or_else(|| anyhow!("--{key} needs a value"))?;
        ensure!(out.insert(key.to_owned(), value).is_none(), "--{key} given twice");
    }
    Ok(out)
}

/// The instance with recorded regimes, without the cut to the cap per venue,
/// and, for a negative control, with one parameter that differs from the `bot`.
fn instance(path: &str, param: Option<&String>) -> anyhow::Result<InstanceCfg> {
    let mut cfg = InstanceCfg::from_yaml(&std::fs::read_to_string(path).with_context(|| format!("read {path}"))?)?;
    cfg.params.insert("regime_source".into(), "recorded".into());
    cfg.params.insert("venue_room".into(), false.into());
    if let Some(text) = param {
        let (name, value) = text.split_once('=').ok_or_else(|| anyhow!("--param must be name=value"))?;
        cfg.params.insert(name.to_owned(), serde_json::from_str(value).unwrap_or_else(|_| value.into()));
    }
    Ok(cfg)
}

async fn load(url: &str, schema: &str, symbol: &str, ids: &[InstrumentId], span: (DateTime<Utc>, DateTime<Utc>)) -> anyhow::Result<Vec<MdRow>> {
    let conn = connect_read_only(url).await?;
    let chunk = Duration::minutes(BACKTEST_CHUNK_MINS);
    let mut source = MdSource::new(conn, schema.parse()?, symbol, ids.to_vec(), true, span, chunk);
    let mut rows = Vec::new();
    while let Some(chunk) = source.next_chunk().await? {
        rows.extend(chunk);
    }
    Ok(rows)
}

fn mismatch_csv(grid: Grid, mismatches: &[Mismatch]) -> String {
    let mut s = String::from("cycle_ts,venue,command,old_price,old_size,plugin_price,plugin_size,cause\n");
    for m in mismatches {
        let terms = |t: Option<Terms>| match t {
            None => "-,-".to_owned(),
            Some((p, q)) => format!("{},{}", p.normalize(), q.normalize()),
        };
        let ts = grid.time(m.key.cycle).to_rfc3339_opts(SecondsFormat::Millis, true);
        let _ = writeln!(s, "{ts},{},{},{},{},{:?}", Venue::ALL[m.key.venue], m.key.kind.name(), terms(m.old), terms(m.plugin), m.cause);
    }
    s
}

fn main() -> anyhow::Result<ExitCode> {
    let args = parse(std::env::args().skip(1))?;
    let get = |key: &str| args.get(key).map(String::as_str);
    let need = |key: &str| get(key).ok_or_else(|| anyhow!("--{key} is required"));
    let time = |key: &str| -> anyhow::Result<DateTime<Utc>> { need(key)?.parse().with_context(|| format!("--{key}: bad timestamp")) };
    let cfg = AppConfig::load_from(get("config").unwrap_or("config/config.yaml")).map_err(|e| anyhow!("config: {e}"))?;
    if !matches!(cfg.execution.mode, ExecutionMode::Paper) {
        bail!("mm_parity is paper only: execution.mode must be paper");
    }
    // Commands are told apart by their cycle.
    ensure!(!cfg.quoting.event_driven, "mm_parity compares the engine on its cycle: quoting.event_driven must be off");
    let instance = instance(need("instance")?, args.get("param"))?;
    let warmup: u32 = get("warmup-mins").unwrap_or("30").parse().context("--warmup-mins must be a whole number")?;
    let (from, to) = (time("from")?, time("to")?);
    ensure!(from < to, "--to must be after --from");
    let grid = Grid { start: from - Duration::minutes(warmup.into()), cycle_ms: i64::try_from(cfg.quoting.cycle_interval_ms)? };
    let real = catalog(&instance, &cfg.trading.symbol)?;
    let stretch = match get("old-clock") {
        None | Some("us") => SimClock::US,
        Some("ms") => SimClock::MS,
        Some(other) => bail!("--old-clock must be us or ms, not {other:?}"),
    };
    let url = match get("db-url") {
        Some(url) => url.to_owned(),
        None => std::env::var("DATABASE_URL").map_err(|_| anyhow!("--db-url or DATABASE_URL is required"))?,
    };
    let schema = get("md-schema").unwrap_or("golden");
    let rows = tokio::runtime::Runtime::new()?.block_on(load(&url, schema, &cfg.trading.symbol, &instance.instruments, (grid.start, to)))?;

    let (summary, mismatches) = compare(&cfg, &instance, &real, (grid, to), &rows, stretch)?;
    let out = PathBuf::from(need("out")?);
    write_out(&out, &summary, &mismatch_csv(grid, &mismatches))?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(if summary.pass { ExitCode::SUCCESS } else { ExitCode::from(3) })
}

fn write_out(dir: &Path, summary: &Summary, csv: &str) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    std::fs::write(dir.join("summary.json"), serde_json::to_string_pretty(summary)? + "\n").context("write summary.json")?;
    std::fs::write(dir.join("mismatches.csv"), csv).context("write mismatches.csv")
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::market::BookSnapshot;
    use shared_core::types::Level;

    fn t0() -> DateTime<Utc> {
        "2026-11-26T10:00:00Z".parse().unwrap()
    }

    const GRID_MS: i64 = 500;

    fn grid() -> Grid {
        Grid { start: t0(), cycle_ms: GRID_MS }
    }

    fn app_config() -> AppConfig {
        // Loading requires the variables to exist; nothing here uses them.
        for (k, v) in [
            ("DATABASE_URL", "postgres://test"),
            ("REDIS_URL", "redis://test"),
            ("AUTH_PASSWORD_HASH", "hash"),
            ("JWT_SECRET", "test-value-used-by-no-service-0123"),
            ("CONTROL_PIN", "482916"),
        ] {
            std::env::set_var(k, v);
        }
        AppConfig::load_from(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/config.yaml")).expect("config")
    }

    fn eth(param: Option<&str>) -> InstanceCfg {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../config/strategies/mm-eth.yaml");
        instance(path, param.map(str::to_owned).as_ref()).unwrap()
    }

    /// Seeded random walk of 60 s or more: books every 250 ms per venue at
    /// `offset_us` after the grid, prints through the touch, a regime a second.
    /// Binance is silent for 3 s once, so it goes stale.
    fn market(secs: i64, offset_us: i64) -> Vec<MdRow> {
        let mut seed: u64 = 7;
        let mut rnd = move |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let ids = eth(None).instruments;
        let mut mid = dec!(3000);
        let mut rows = Vec::new();
        for i in 0..secs * 4 {
            let at = t0() + Duration::microseconds(i * 250_000 + offset_us);
            mid += (Decimal::from(rnd(21)) - dec!(10)) / dec!(10);
            for (v, id) in ids.iter().enumerate() {
                let mut push = |payload| {
                    let event = MdEvent { instrument: id.clone(), ts_exchange: at, ts_local: at, payload };
                    rows.push(MdRow { at, item: Item::Market(event) });
                };
                if v == 0 && (80..92).contains(&i) {
                    continue;
                }
                let level = |sign: Decimal, k: i64| Level::new(mid + sign * (dec!(0.05) + Decimal::from(k) / dec!(10)), dec!(0.5123));
                let side = |sign: Decimal| (0..10).map(|k| level(sign, k)).collect();
                push(MdPayload::Book(BookSnapshot { bids: side(dec!(-1)), asks: side(dec!(1)), sequence: None }));
                let aggressor = if rnd(2) == 0 { Side::Buy } else { Side::Sell };
                let off = Decimal::from(rnd(30)) / dec!(10) * Decimal::from(aggressor.sign());
                let qty = Decimal::from(1 + rnd(30)) / dec!(100);
                push(MdPayload::Trade(TradePrint { price: mid + off, qty, aggressor, trade_id: format!("{v}-{i}") }));
            }
            if i % 4 == 0 {
                let regime = [Regime::Ranging, Regime::Trending, Regime::Chaotic][usize::try_from(i / 40).unwrap() % 3];
                rows.push(MdRow { at, item: Item::Regime { regime, confidence: 1.0 } });
            }
        }
        rows
    }

    fn on_rows(param: Option<&str>, secs: i64, rows: &[MdRow], stretch: u32) -> (Summary, Vec<Mismatch>) {
        let (cfg, inst) = (app_config(), eth(param));
        let real = catalog(&inst, "ETH/USDT").unwrap();
        compare(&cfg, &inst, &real, (grid(), t0() + Duration::seconds(secs)), rows, stretch).unwrap()
    }

    fn compared(param: Option<&str>, secs: i64, offset_us: i64) -> (Summary, Vec<Mismatch>) {
        on_rows(param, secs, &market(secs, offset_us), SimClock::US)
    }

    /// Rows 10 ms after the grid never meet a cycle: the decisions must be equal.
    #[test]
    fn should_find_no_difference_when_no_row_meets_a_cycle() {
        let (s, mismatches) = compared(None, 900, 10_000);
        assert!(mismatches.is_empty(), "{s:#?}\n{:#?}", &mismatches[..mismatches.len().min(5)]);
        assert!(s.pass && s.compared > 2_000, "{s:#?}");
        assert!(s.venue_room.starts_with("false"), "{}", s.venue_room);
        // The script reached every path that is compared.
        assert!(s.fills > 100 && s.partial_fills > 10 && s.venue_refusals > 5 && s.stale_events == 1, "{s:#?}");
        assert_eq!((s.foreign_fills, s.odd_commands), (0, 0));
        assert!(s.old_idle_cancels >= 3, "the stale venue is cancelled again every cycle");
    }

    /// Books are 240 ms old at a cycle and 740 ms in the hole: only a stale limit
    /// outside that range changes a decision here. Quotes follow the market long
    /// before 20 s, so the quote life has to be short too.
    #[test]
    fn should_fail_when_the_plugin_decides_differently() {
        for param in ["requote_threshold_bps=\"1.5\"", "max_skew_bps=\"24\"", "stale_threshold_ms=200", "max_quote_life_ms=500"] {
            let (s, _) = compared(Some(param), 900, 10_000);
            assert!(!s.pass && s.mismatches[&Cause::Unexplained] > 0, "{param}: {s:#?}");
        }
    }

    /// Half a millisecond before the cycle: the plug-in knows the book, the old
    /// engine gets it at the millisecond of the cycle.
    #[test]
    fn should_prove_the_one_millisecond_rows_by_the_control_run() {
        let (s, mismatches) = on_rows(None, 900, &market(900, 249_500), SimClock::MS);
        assert!((s.control_matched_pct - 100.0).abs() < 1e-9, "{s:#?}");
        assert!(s.mismatches.get(&Cause::SameTick).is_some_and(|n| *n > 0), "nothing to prove: {s:#?}");
        assert!(mismatches.iter().all(|m| m.cause != Cause::Unexplained), "{s:#?}");
    }

    /// The same rows on the fine clock: both sides get them before the cycle.
    #[test]
    fn should_not_differ_on_the_microsecond_clock_when_rows_come_just_before_a_cycle() {
        for offset_us in [249_500, 249_999, 1] {
            let (s, mismatches) = compared(None, 900, offset_us);
            assert!(mismatches.is_empty() && s.swapped_cycles == 0 && s.pass, "{offset_us}: {s:#?}");
        }
    }

    /// The cap of the net position is checked by different code on the two sides.
    /// The real one is never reached on the golden windows, so it is lowered here.
    #[test]
    fn should_agree_on_the_orders_refused_by_the_position_cap() {
        let (mut cfg, mut inst) = (app_config(), eth(None));
        cfg.risk.max_position_pct = dec!(0.05); // of 10 000 USD
        inst.limits.max_position_usd = dec!(500);
        let real = catalog(&inst, "ETH/USDT").unwrap();
        let span = (grid(), t0() + Duration::seconds(900));
        let (s, mismatches) = compare(&cfg, &inst, &real, span, &market(900, 10_000), SimClock::US).unwrap();
        assert!(mismatches.is_empty() && s.pass, "{s:#?}\n{:#?}", &mismatches[..mismatches.len().min(5)]);
        let (old, plugin) = (s.old_refused.get("max_position_pct"), s.plugin_held_back.get("net position cap"));
        assert!(old.is_some_and(|n| *n > 50) && old == plugin, "{s:#?}");
        assert_eq!((s.old_refused.len(), s.plugin_held_back.len()), (1, 1), "{s:#?}");
    }

    #[test]
    fn should_name_unexplained_what_the_control_run_does_not_repair() {
        let key = |cycle| Key { cycle, venue: 0, kind: Kind::Place(0) };
        let stream = |prices: &[(i64, Decimal)]| Commands { by_key: prices.iter().map(|(c, p)| (key(*c), (*p, dec!(1)))).collect(), odd: 0 };
        let old = stream(&[(1, dec!(10)), (2, dec!(10)), (3, dec!(10)), (4, dec!(10))]);
        let plugin = stream(&[(1, dec!(11)), (2, dec!(11)), (3, dec!(11)), (5, dec!(10))]);
        let control = stream(&[(1, dec!(10)), (2, dec!(10)), (3, dec!(10)), (5, dec!(10))]);
        let (total, found) = explain(&old, &plugin, &control, &BTreeSet::from([2]));
        let causes: Vec<_> = found.iter().map(|m| (m.key.cycle, m.cause)).collect();
        assert_eq!(total, 5);
        assert_eq!(
            causes,
            [
                (1, Cause::Unexplained), // repaired, but nothing happened before it
                (2, Cause::SameTick),
                (3, Cause::FollowsSameTick),
                (4, Cause::Unexplained), // the control run differs too
                (5, Cause::Unexplained),
            ]
        );
    }

    #[test]
    fn should_measure_the_rounding_of_orders_only() {
        let key = |kind| Key { cycle: 1, venue: 0, kind };
        let exact = Commands { by_key: [(key(Kind::Place(0)), (dec!(100), dec!(2))), (key(Kind::Cancel), Terms::default())].into(), odd: 0 };
        let rounded = Commands { by_key: [(key(Kind::Place(0)), (dec!(99), dec!(1.9))), (key(Kind::Place(1)), (dec!(1), dec!(1)))].into(), odd: 0 };
        let r = rounding(&exact, &rounded);
        assert_eq!((r.orders, r.price_moved, r.size_cut, r.sent_in_one_run_only), (1, 1, 1, 1));
        assert!((r.mean_price_bps - 100.0).abs() < 1e-9 && (r.max_size_bps - 500.0).abs() < 1e-9, "{r:?}");
    }

    #[test]
    fn should_map_times_to_cycles_and_count_odd_commands() {
        let at = |us: i64| t0() + Duration::microseconds(us);
        assert_eq!((grid().cycle(at(1_000_000)), grid().cycle(at(1_000_001))), (Some(2), None));
        assert_eq!((grid().index(at(1_499_999)), grid().time(3)), (2, at(1_500_000)));
        let mut c = Commands::default();
        c.add(grid(), at(500_000), Venue::Binance, Kind::Cancel, Terms::default());
        assert_eq!(c.odd, 0);
        c.add(grid(), at(500_000), Venue::Binance, Kind::Cancel, Terms::default());
        c.add(grid(), at(700_000), Venue::Kraken, Kind::Cancel, Terms::default());
        assert_eq!(c.odd, 2, "one twice, one between two cycles");
    }

    #[test]
    fn should_refuse_bad_options_and_another_pair() {
        let args = |a: &[&str]| parse(a.iter().map(ToString::to_string));
        assert!(args(&["--from", "x", "--out", "y"]).is_ok());
        for bad in [&["--form", "x"][..], &["--from"][..], &["--out", "a", "--out", "b"][..]] {
            assert!(args(bad).is_err(), "{bad:?}");
        }
        assert!(catalog(&eth(None), "BTC/USDT").is_err());
        assert_eq!(catalog(&eth(None), "ETH/USDT").unwrap().len(), 3);
    }
}
