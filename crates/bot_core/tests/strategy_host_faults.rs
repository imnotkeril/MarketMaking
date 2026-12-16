//! Fault injection for the strategy host (F3-10): a fake venue and a fake
//! store around the real feed task and the real runners, on tokio's test clock.
//!
//! One test per row of the failure table in docs/plan.md, except two rows that
//! belong to other tasks: "restart mid-order" (F3-11) and "one leg of a pair
//! filled" (the `pairs` plugin, F3-20, tested there).

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use bot_core::platform::runtime::core::{build_account, InputKind, InstanceCore};
use bot_core::platform::runtime::health::{missing_history, Health};
use bot_core::platform::runtime::host::{launch, run_feed, Handle, HostClock, Planned, Spec, Storage, VenueFeed, Wants, Write};
use bot_core::platform::runtime::kill::{Alarm, AlarmKind, Change, Desk, Halts, Ledger, Notifier};
use bot_core::platform::runtime::portfolio::{HostLimits, Portfolio};
use bot_core::platform::runtime::store::IntentError;
use bot_core::platform::runtime::testkit::{self, btc, instrument, limit, schedules, t, Scripted};
use bot_core::platform::runtime::{Event, InstanceCfg, KillPolicy, NewOrder};
use chrono::{DateTime, Utc};
use dashboard_api::strategies::StInstanceDto;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use shared_core::market::{
    BookSnapshot, ExecKind, Funding, Instrument, InstrumentStatus, MarketData, MdEvent, MdPayload, OrderKind, OrderRequest, OrderStatus,
    Stream, StreamGap, Subscription, Tif, TradePrint, VenueId,
};
use shared_core::types::{BotError, Level, Side};
use tokio::sync::mpsc;
use tokio::time::{sleep, Instant};

/// `HealthSection::default()`.
const MAX_OFFSET_MS: u32 = 30_000;
const UNKNOWN: i64 = i64::MIN;

// ---------------------------------------------------------------- wall clock

thread_local! {
    static START: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Added to the wall clock, milliseconds.
    static SHIFT: Cell<i64> = const { Cell::new(0) };
}

/// Wall clock of a test: [`t`] plus the (paused) time since [`set_wall`].
fn wall() -> DateTime<Utc> {
    let start = START.with(Cell::get).expect("set_wall first");
    t(SHIFT.with(Cell::get) + i64::try_from(start.elapsed().as_millis()).unwrap())
}

fn set_wall(ms: i64) {
    START.with(|s| s.set(Some(Instant::now())));
    SHIFT.with(|s| s.set(ms));
}

fn jump_wall(ms: i64) {
    SHIFT.with(|s| s.set(s.get() + ms));
}

// ---------------------------------------------------------------- fake venue

struct Venue {
    id: VenueId,
    offset: AtomicI64,
    status: Mutex<InstrumentStatus>,
    listed: AtomicBool,
    down: AtomicBool,
}

impl Venue {
    fn set(&self, status: InstrumentStatus) {
        *self.status.lock().unwrap() = status;
    }

    fn catalog(&self) -> Vec<Instrument> {
        let one = Instrument { status: *self.status.lock().unwrap(), ..instrument() };
        // Never empty: an empty catalog is a broken answer, not a mass delisting.
        let other = Instrument { id: "binance_usdm:ETHUSDT:perp".parse().unwrap(), ..instrument() };
        if self.listed.load(Ordering::SeqCst) { vec![one, other] } else { vec![other] }
    }
}

#[async_trait]
impl MarketData for Venue {
    fn venue(&self) -> &VenueId {
        &self.id
    }
    fn supported_streams(&self) -> &[Stream] {
        &Stream::ALL
    }
    async fn instruments(&self) -> Result<Vec<Instrument>, BotError> {
        if self.down.load(Ordering::SeqCst) {
            // Neither an answer nor an error.
            std::future::pending::<()>().await;
        }
        Ok(self.catalog())
    }
    async fn server_time(&self) -> Result<DateTime<Utc>, BotError> {
        Ok(wall())
    }
    fn clock_offset_ms(&self) -> Option<i64> {
        Some(self.offset.load(Ordering::SeqCst)).filter(|o| *o != UNKNOWN)
    }
    async fn subscribe(&self, _sub: Subscription) -> Result<mpsc::Receiver<MdEvent>, BotError> {
        Ok(mpsc::channel(1).1)
    }
}

// ---------------------------------------------------------------- fake store

#[derive(Clone, Copy, Default, PartialEq)]
enum Mode {
    #[default]
    Up,
    /// Answers with an error.
    Down,
    /// Does not answer at all.
    Hangs,
}

#[derive(Default)]
struct Rows {
    mode: Mode,
    intents: Vec<String>,
    writes: Vec<Write>,
}

#[derive(Clone, Default)]
struct Store(Arc<Mutex<Rows>>);

impl Store {
    fn rows(&self) -> MutexGuard<'_, Rows> {
        self.0.lock().unwrap()
    }

    fn set(&self, mode: Mode) {
        self.rows().mode = mode;
    }

    async fn reach(&self) -> Result<(), String> {
        let mode = self.rows().mode;
        match mode {
            Mode::Up => Ok(()),
            Mode::Down => Err("connection refused".into()),
            Mode::Hangs => std::future::pending().await,
        }
    }

    fn intents(&self) -> usize {
        self.rows().intents.len()
    }

    fn fills(&self) -> usize {
        let fills = |w: &Write| match w {
            Write::Exec { events, .. } => events.iter().filter(|e| matches!(e.kind, ExecKind::Fill(_))).count(),
            _ => 0,
        };
        self.rows().writes.iter().map(fills).sum()
    }

    /// Stored status of every order, oldest first.
    fn orders(&self) -> Vec<OrderStatus> {
        let rows = self.rows();
        let mut last = BTreeMap::new();
        for w in &rows.writes {
            if let Write::Exec { orders, .. } = w {
                last.extend(orders.iter().map(|o| (o.req.client_id.clone(), o.status)));
            }
        }
        rows.intents.iter().filter_map(|id| last.get(id).copied()).collect()
    }

    fn qty(&self) -> Decimal {
        let rows = self.rows();
        let last = rows.writes.iter().rev().find_map(|w| if let Write::Exec { positions, .. } = w { positions.first() } else { None });
        last.map_or(Decimal::ZERO, |p| p.qty)
    }

    /// `detail` of every event of this kind.
    fn events(&self, kind: &str) -> Vec<serde_json::Value> {
        let rows = self.rows();
        let of_kind = |w: &Write| if let Write::Event { kind: k, detail, .. } = w { (k == kind).then(|| detail.clone()) } else { None };
        rows.writes.iter().filter_map(of_kind).collect()
    }
}

#[async_trait]
impl Storage for Store {
    async fn write_ahead(&mut self, orders: &[OrderRequest], _now: DateTime<Utc>) -> Result<(), IntentError> {
        self.reach().await.map_err(|_| IntentError::Db(sqlx::Error::PoolTimedOut))?;
        self.rows().intents.extend(orders.iter().map(|o| o.client_id.clone()));
        Ok(())
    }

    async fn save(&mut self, write: &Write, _retry: bool) -> Result<(), String> {
        self.reach().await?;
        self.rows().writes.push(write.clone());
        Ok(())
    }
}

#[derive(Default)]
struct Alarms(Vec<Alarm>);

#[async_trait]
impl Ledger for Alarms {
    async fn store(&mut self, _change: &Change, _now: DateTime<Utc>) -> Result<(), String> {
        Ok(())
    }
    async fn alarm(&mut self, alarm: &Alarm, _retry: bool) -> Result<(), String> {
        self.0.push(alarm.clone());
        Ok(())
    }
}

// ---------------------------------------------------------------- strategy

/// What the strategy does on the next print.
enum Cmd {
    Submit(NewOrder),
    /// Several orders in one step.
    Batch(Vec<NewOrder>),
    CancelAll,
    Panic,
    /// Answers every refusal with the same bad order.
    Loop,
    /// Blocks its thread.
    Block(Duration),
}

type Cmds = Arc<Mutex<VecDeque<Cmd>>>;

fn puppet(cmds: Cmds) -> Scripted {
    let mut looping = false;
    // Far outside the price band.
    let bad = || limit(Side::Buy, dec!(1), dec!(10));
    Scripted::new(move |ev, ctx| match ev {
        Some(Event::Market(MdEvent { payload: MdPayload::Trade(_), .. })) => {
            let next = cmds.lock().unwrap().pop_front();
            match next {
                Some(Cmd::Submit(order)) => drop(ctx.submit(order)),
                Some(Cmd::Batch(orders)) => orders.into_iter().for_each(|o| drop(ctx.submit(o))),
                Some(Cmd::CancelAll) => ctx.cancel_all(None),
                Some(Cmd::Panic) => panic!("injected"),
                Some(Cmd::Loop) => {
                    looping = true;
                    ctx.submit(bad());
                }
                Some(Cmd::Block(time)) => std::thread::sleep(time),
                None => {}
            }
        }
        Some(Event::Refused { .. }) if looping => drop(ctx.submit(bad())),
        _ => {}
    })
}

fn bid() -> NewOrder {
    limit(Side::Buy, dec!(1), dec!(99.5))
}

fn rest() -> Cmd {
    Cmd::Submit(bid())
}

fn taker(side: Side, reduce_only: bool) -> NewOrder {
    NewOrder { instrument: btc(), side, qty: dec!(1), kind: OrderKind::Market, tif: Tif::Ioc, reduce_only }
}

fn market(side: Side, reduce_only: bool) -> Cmd {
    Cmd::Submit(taker(side, reduce_only))
}

// ---------------------------------------------------------------- rig

struct Instance {
    store: Store,
    cmds: Cmds,
    seen: Arc<Mutex<Vec<Event>>>,
    handle: Handle,
    task: tokio::task::JoinHandle<()>,
}

impl Instance {
    fn status(&self) -> Arc<StInstanceDto> {
        Arc::clone(&self.handle.status.borrow())
    }

    /// `code: reason` of every refusal the strategy was told.
    fn refusals(&self) -> Vec<String> {
        let text = |e: &Event| if let Event::Refused { code, reason, .. } = e { Some(format!("{code}: {reason}")) } else { None };
        self.seen.lock().unwrap().iter().filter_map(text).collect()
    }

    fn last_refusal(&self) -> String {
        self.refusals().pop().unwrap_or_default()
    }
}

struct Rig {
    venue: Arc<Venue>,
    md: mpsc::Sender<MdEvent>,
    health: Health,
    desk: Desk,
    instances: Vec<Instance>,
    wall: fn() -> DateTime<Utc>,
}

fn cfg(id: &str) -> InstanceCfg {
    InstanceCfg { id: id.into(), ..testkit::cfg(50) }
}

fn wants(streams: &[Stream]) -> Wants {
    [(btc(), streams.iter().copied().collect())].into()
}

const QUOTES: [Stream; 2] = [Stream::Book, Stream::Trades];

fn venue() -> Arc<Venue> {
    let (listed, down) = (AtomicBool::new(true), AtomicBool::new(false));
    Arc::new(Venue { id: btc().venue, offset: AtomicI64::new(7), status: Mutex::new(InstrumentStatus::Trading), listed, down })
}

fn health(venue: &Arc<Venue>) -> Health {
    let source: Arc<dyn MarketData> = Arc::clone(venue) as _;
    Health::new(BTreeMap::from([(venue.id.clone(), source)]), &venue.catalog(), MAX_OFFSET_MS)
}

impl Rig {
    /// Every instance runs a [`puppet`] on one common feed, with a first book.
    async fn start(planned: Vec<(InstanceCfg, Wants)>, wall: fn() -> DateTime<Utc>, queue: usize) -> Self {
        let venue = venue();
        let health = health(&venue);
        let clock = HostClock::new(wall);
        let ids = planned.iter().map(|(c, _)| c.id.clone()).collect();
        let desk = Desk::new(ids, Halts::default(), Notifier::default(), wall);
        let portfolio = Portfolio::new(HostLimits { max_gross_usd: dec!(1_000_000), daily_loss_pct: Decimal::ONE });
        let mut instances = Vec::new();
        for (cfg, wants) in planned {
            let (store, cmds) = (Store::default(), Cmds::default());
            let strategy = puppet(Arc::clone(&cmds));
            let seen = strategy.seen();
            let account = build_account(&cfg, &[instrument()], schedules(), wall()).unwrap();
            let core = InstanceCore::new(&cfg, account, Box::new(strategy), 1, wall()).unwrap();
            let (runner, handle) = launch(Spec {
                planned: Planned { cfg, wants },
                core,
                generation: 1,
                stats: None,
                closing: None,
                storage: Box::new(store.clone()),
                capture: None,
                clock,
                queue,
                portfolio: portfolio.clone(),
                desk: desk.clone(),
                health: health.clone(),
            });
            instances.push(Instance { store, cmds, seen, handle, task: tokio::spawn(runner.run()) });
        }
        let (md, rx) = mpsc::channel(1_024);
        let feeds = vec![VenueFeed { source: Arc::clone(&venue) as _, rx }];
        let routes = instances.iter().map(|i| i.handle.route.clone()).collect();
        tokio::spawn(run_feed(feeds, routes, clock, health.clone()));
        let rig = Self { venue, md, health, desk, instances, wall };
        rig.book().await;
        rig
    }

    async fn one() -> Self {
        set_wall(0);
        Self::start(vec![(cfg("a"), wants(&QUOTES))], wall, 8_192).await
    }

    async fn send(&self, payload: MdPayload) {
        let now = (self.wall)();
        self.md.send(MdEvent { instrument: btc(), ts_exchange: now, ts_local: now, payload }).await.unwrap();
        // The paused clock moves only when every task is idle.
        sleep(Duration::from_millis(1)).await;
    }

    async fn book(&self) {
        let side = |price| vec![Level::new(price, dec!(50))];
        self.send(MdPayload::Book(BookSnapshot { bids: side(dec!(100.0)), asks: side(dec!(100.1)), sequence: None })).await;
    }

    async fn print(&self, price: Decimal) {
        self.send(MdPayload::Trade(TradePrint { price, qty: dec!(100), aggressor: Side::Sell, trade_id: "1".into() })).await;
    }

    /// The strategy of one instance does `cmd` now; then its order has time to
    /// reach the paper venue.
    async fn act(&self, i: usize, cmd: Cmd) {
        self.instances[i].cmds.lock().unwrap().push_back(cmd);
        self.print(dec!(100.0)).await;
        sleep(Duration::from_millis(200)).await;
    }

    /// Time passes with a live book.
    async fn live(&self, ms: u64) {
        for _ in 0..ms / 250 {
            self.book().await;
            sleep(Duration::from_millis(249)).await;
        }
    }

    async fn alarms(&self) -> Vec<Alarm> {
        let mut alarms = Alarms::default();
        assert!(self.desk.flush(&mut alarms).await);
        alarms.0
    }
}

// ---------------------------------------------------------------- failure table

/// Socket down or book older than `stale_ms`.
#[tokio::test(start_paused = true)]
async fn should_cancel_and_refuse_when_quotes_stop_until_a_new_book() {
    let rig = Rig::one().await;
    let a = &rig.instances[0];
    rig.act(0, rest()).await;
    assert_eq!(a.store.orders(), [OrderStatus::Open]);

    // The watchdog runs on the monotonic clock: a jump of the wall clock is no hole.
    jump_wall(600_000);
    rig.live(1_500).await;
    assert_eq!((a.status().stale_events, a.store.orders()), (0, vec![OrderStatus::Open]));

    sleep(Duration::from_millis(5_400)).await;
    assert_eq!(a.store.orders(), [OrderStatus::Cancelled], "resting order cancelled");
    // Prints go on while the book is dead: that is not fresh data.
    rig.act(0, rest()).await;
    assert!(a.last_refusal().starts_with("stale"), "{}", a.last_refusal());
    assert_eq!(a.status().stale_events, 1, "told once per hole");

    rig.book().await;
    rig.act(0, rest()).await;
    assert_eq!((a.refusals().len(), a.store.orders().last()), (1, Some(&OrderStatus::Open)), "fresh after a new book");
}

/// Sequence gap, hole in history: never filled across.
#[tokio::test(start_paused = true)]
async fn should_treat_a_gap_like_stale_data_and_not_fill_across_it() {
    for stream in [Stream::Book, Stream::Trades] {
        let rig = Rig::one().await;
        let a = &rig.instances[0];
        rig.act(0, rest()).await;
        rig.send(MdPayload::Gap(StreamGap { stream, reason: "sequence".into() })).await;
        sleep(Duration::from_millis(200)).await;
        assert_eq!(a.store.orders(), [OrderStatus::Cancelled], "{stream}");
        // Would have filled the order that rested before the gap.
        rig.print(dec!(99.0)).await;
        sleep(Duration::from_millis(200)).await;
        assert_eq!(a.store.fills(), 0, "{stream}");
        rig.act(0, rest()).await;
        assert!(a.last_refusal().starts_with("stale"), "{stream}");
        rig.book().await;
        rig.act(0, rest()).await;
        assert_eq!(a.store.orders().last(), Some(&OrderStatus::Open), "{stream}");
    }
}

/// Clock offset unknown or above the limit: no start.
#[tokio::test(start_paused = true)]
async fn should_not_start_when_the_clock_offset_is_unknown_or_too_large() {
    let (venue, cfg) = (venue(), cfg("a"));
    let health = health(&venue);
    let limit = i64::from(MAX_OFFSET_MS);
    for good in [0, 7, limit, -limit] {
        venue.offset.store(good, Ordering::SeqCst);
        assert_eq!(health.refusal(&cfg), None, "{good}");
    }
    for bad in [UNKNOWN, limit + 1, -limit - 1] {
        venue.offset.store(bad, Ordering::SeqCst);
        let reason = health.refusal(&cfg).unwrap();
        assert!(reason.contains("clock offset"), "{reason}");
    }
}

/// Clock offset unknown or above the limit while running.
#[tokio::test(start_paused = true)]
async fn should_only_reduce_while_the_clock_is_not_trusted() {
    for bad in [UNKNOWN, 40_000, -40_000] {
        let rig = Rig::one().await;
        let a = &rig.instances[0];
        rig.act(0, market(Side::Buy, false)).await;
        assert_eq!(a.store.qty(), dec!(1));
        rig.venue.offset.store(bad, Ordering::SeqCst);

        rig.act(0, rest()).await;
        assert!(a.last_refusal().contains("clock offset"), "{bad}: {}", a.last_refusal());
        assert_eq!(a.store.intents(), 1, "{bad}: refused before the write-ahead");
        // A bad offset must not stop the clock of the instance either, or no order would ever arrive.
        rig.act(0, market(Side::Sell, true)).await;
        assert_eq!(a.store.qty(), Decimal::ZERO, "{bad}: reducing is allowed");

        rig.venue.offset.store(7, Ordering::SeqCst);
        rig.act(0, rest()).await;
        assert_eq!(a.store.orders().last(), Some(&OrderStatus::Open), "{bad}: trusted again");
        assert_eq!((a.store.events("trouble").len(), a.store.events("trouble_over").len()), (1, 1), "{bad}: one line per episode");
    }
}

/// One refused order does not take the rest of its step with it.
#[tokio::test(start_paused = true)]
async fn should_refuse_only_the_orders_that_open_not_the_whole_step() {
    set_wall(0);
    let holds = InstanceCfg { on_kill: KillPolicy::Hold, ..cfg("killed") };
    let rig = Rig::start([cfg("clock"), holds].map(|c| (c, wants(&QUOTES))).into(), wall, 8_192).await;
    for (i, code) in [(0, "clock: "), (1, "killed: ")] {
        let a = &rig.instances[i];
        rig.act(i, market(Side::Buy, false)).await;
        assert_eq!(a.store.qty(), dec!(1));
        if i == 0 {
            rig.venue.offset.store(UNKNOWN, Ordering::SeqCst);
        } else {
            rig.desk.kill("killed", "drill").unwrap();
        }
        rig.act(i, Cmd::Batch(vec![bid(), taker(Side::Sell, true)])).await;
        rig.venue.offset.store(7, Ordering::SeqCst);
        assert_eq!(a.store.qty(), Decimal::ZERO, "{code}the closing order of the same step must pass");
        let refusals = a.refusals();
        assert!(refusals.len() == 1 && refusals[0].starts_with(code), "{refusals:?}");
        assert_eq!(a.store.intents(), 2, "{code}a refused order leaves no row");
        assert!(!a.store.rows().writes.iter().any(|w| matches!(w, Write::Reject { .. })), "{code}nor the rejection of one");
    }
}

/// Strategy panic or event loop.
#[tokio::test(start_paused = true)]
async fn should_stop_only_the_broken_instance_and_flatten_or_hold() {
    set_wall(0);
    let holds = InstanceCfg { on_kill: KillPolicy::Hold, ..cfg("holds") };
    let all = [cfg("flattens"), holds, cfg("loops"), cfg("healthy")];
    let rig = Rig::start(all.map(|c| (c, wants(&QUOTES))).into(), wall, 8_192).await;
    for i in 0..4 {
        rig.act(i, market(Side::Buy, false)).await;
        assert_eq!(rig.instances[i].store.qty(), dec!(1));
    }
    rig.act(0, Cmd::Panic).await;
    rig.act(1, Cmd::Panic).await;
    rig.act(2, Cmd::Loop).await;
    rig.live(2_000).await;

    for (i, qty, why) in [(0, dec!(0), "injected"), (1, dec!(1), "injected"), (2, dec!(0), "event loop")] {
        let broken = &rig.instances[i];
        let status = broken.status();
        assert_eq!((status.state.as_str(), broken.store.qty()), ("stopped", qty), "{}", status.id);
        let state = broken.store.events("state").pop().unwrap().to_string();
        assert!(state.contains("stopped") && state.contains(why), "{state}");
    }
    let alarms = rig.alarms().await;
    let told: Vec<_> = alarms.iter().map(|a| (a.kind, a.instance.as_deref().unwrap())).collect();
    assert_eq!(told, [(AlarmKind::Panic, "flattens"), (AlarmKind::Panic, "holds"), (AlarmKind::Panic, "loops")], "one row each");

    let healthy = &rig.instances[3];
    rig.act(3, rest()).await;
    assert_eq!((healthy.status().state.as_str(), healthy.store.orders().last()), ("running", Some(&OrderStatus::Open)));
}

/// Database unavailable: whether it refuses or does not answer at all.
#[tokio::test(start_paused = true)]
async fn should_refuse_orders_but_cancel_while_the_database_is_away() {
    for mode in [Mode::Down, Mode::Hangs] {
        let rig = Rig::one().await;
        let a = &rig.instances[0];
        rig.act(0, rest()).await;
        a.store.set(mode);

        rig.act(0, market(Side::Buy, false)).await;
        rig.act(0, Cmd::CancelAll).await;
        // Let the retries run; a live book keeps coming.
        rig.live(10_000).await;
        let status = a.status();
        assert_eq!((status.open_orders, status.fills), (0, 0), "cancelled at the paper venue, nothing opened");
        assert!(a.last_refusal().starts_with("storage"), "{}", a.last_refusal());
        assert!(status.unsaved_writes > 0);

        a.store.set(Mode::Up);
        rig.live(5_000).await;
        assert_eq!((a.status().unsaved_writes, a.store.orders()), (0, vec![OrderStatus::Cancelled]), "stored once it is back");
        rig.act(0, market(Side::Buy, false)).await;
        assert_eq!(a.store.qty(), dec!(1), "trades again after a successful write");
    }
}

/// The wall clock of the host steps back: orders, cancels and the closing
/// orders of a kill still arrive, at most twice as late.
#[tokio::test(start_paused = true)]
async fn should_not_stand_still_when_the_wall_clock_steps_back() {
    let rig = Rig::one().await;
    let a = &rig.instances[0];
    rig.live(1_000).await;
    rig.act(0, market(Side::Buy, false)).await;
    rig.act(0, rest()).await;
    assert_eq!((a.store.qty(), a.store.orders().last()), (dec!(1), Some(&OrderStatus::Open)));
    let before = wall();

    jump_wall(-60_000);
    rig.live(1_000).await;
    rig.act(0, Cmd::CancelAll).await;
    assert_eq!(a.store.orders().last(), Some(&OrderStatus::Cancelled));
    rig.desk.kill("a", "drill").unwrap();
    rig.live(1_000).await;
    assert_eq!(a.store.qty(), Decimal::ZERO, "the kill switch closed the position");

    // The clocks meet again after twice the step, and from then on they agree.
    rig.live(116_000).await;
    let clock = a.status().clock.unwrap();
    assert!(clock > before + chrono::Duration::seconds(58) && clock < before + chrono::Duration::seconds(62), "{before} {clock}");
    rig.live(10_000).await;
    let ahead = a.status().clock.unwrap() - wall();
    assert!(ahead.abs() < chrono::Duration::milliseconds(1_100), "{ahead}");
}

/// A kill needs no database: the opening orders go at once.
#[tokio::test(start_paused = true)]
async fn should_cancel_on_a_kill_while_the_database_hangs() {
    let rig = Rig::one().await;
    rig.act(0, rest()).await;
    rig.instances[0].store.set(Mode::Hangs);
    rig.desk.kill("a", "drill").unwrap();
    rig.live(5_000).await;
    let status = rig.instances[0].status();
    assert_eq!(status.open_orders, 0);
    assert_eq!(status.lock_reason.as_deref(), Some("kill switch: drill"));
}

/// Instrument not trading: no start.
#[tokio::test(start_paused = true)]
async fn should_not_start_on_an_instrument_that_does_not_trade() {
    let venue = venue();
    let planned = Planned { cfg: cfg("a"), wants: wants(&QUOTES) };
    let streams = BTreeMap::from([(venue.id.clone(), Stream::ALL.to_vec())]);
    assert_eq!(planned.refusal(&venue.catalog(), &streams), None);
    for (status, word) in
        [(InstrumentStatus::Halted, "halted"), (InstrumentStatus::PreLaunch, "prelaunch"), (InstrumentStatus::Delisted, "delisted")]
    {
        venue.set(status);
        let reason = planned.refusal(&venue.catalog(), &streams).unwrap();
        assert!(reason.contains(word), "{reason}");
        assert!(health(&venue).refusal(&planned.cfg).unwrap().contains(word));
    }
}

/// Instrument halted while running.
#[tokio::test(start_paused = true)]
async fn should_only_reduce_and_cancel_while_the_instrument_is_halted() {
    let rig = Rig::one().await;
    let a = &rig.instances[0];
    rig.act(0, market(Side::Buy, false)).await;
    rig.act(0, rest()).await;
    rig.venue.set(InstrumentStatus::Halted);
    rig.health.refresh().await;

    rig.act(0, rest()).await;
    assert!(a.last_refusal().contains("halted"), "{}", a.last_refusal());
    rig.act(0, market(Side::Sell, true)).await;
    assert_eq!(a.store.qty(), Decimal::ZERO, "reducing is allowed");
    rig.act(0, Cmd::CancelAll).await;
    assert_eq!(a.store.orders(), [OrderStatus::Filled, OrderStatus::Cancelled, OrderStatus::Filled], "cancelling is allowed");

    // A catalog that cannot be read says nothing new.
    rig.venue.down.store(true, Ordering::SeqCst);
    rig.venue.set(InstrumentStatus::Trading);
    rig.health.refresh().await;
    rig.book().await;
    rig.act(0, rest()).await;
    assert_eq!(a.refusals().len(), 2, "still halted");

    rig.venue.down.store(false, Ordering::SeqCst);
    rig.health.refresh().await;
    rig.book().await;
    rig.act(0, rest()).await;
    assert_eq!((a.refusals().len(), a.store.orders().last()), (2, Some(&OrderStatus::Open)), "trades again");

    rig.venue.listed.store(false, Ordering::SeqCst);
    rig.health.refresh().await;
    rig.act(0, rest()).await;
    assert!(a.last_refusal().contains("delisted"), "gone from the catalog: {}", a.last_refusal());
}

/// Paper must not fill what a halted venue cannot: neither a resting order nor
/// one on its way.
#[tokio::test(start_paused = true)]
async fn should_take_the_orders_off_a_halted_instrument() {
    let rig = Rig::one().await;
    let a = &rig.instances[0];
    rig.act(0, rest()).await;
    rig.venue.set(InstrumentStatus::Halted);
    rig.health.refresh().await;
    // Decided right before the host looks at the catalog again.
    a.cmds.lock().unwrap().push_back(market(Side::Buy, false));
    sleep(Duration::from_millis(200)).await;
    assert_eq!(a.store.orders(), [OrderStatus::Cancelled], "the strategy did not ask for it");
    rig.print(dec!(99.0)).await;
    sleep(Duration::from_millis(200)).await;
    assert_eq!(a.store.fills(), 0);
    assert!(a.last_refusal().starts_with("halted: "), "{}", a.last_refusal());

    rig.venue.set(InstrumentStatus::Trading);
    rig.health.refresh().await;
    sleep(Duration::from_millis(200)).await;
    rig.act(0, rest()).await;
    assert_eq!(a.store.orders().last(), Some(&OrderStatus::Open));
    rig.print(dec!(99.0)).await;
    assert_eq!(a.store.fills(), 1, "trades again");
}

/// Funding time while holding a perp.
#[tokio::test(start_paused = true)]
async fn should_accrue_the_last_predicted_rate_or_flag_that_none_was_seen() {
    // Ten seconds before the settlement at 16:00 UTC.
    set_wall(8 * 3_600_000 - 10_000);
    let funded = wants(&[Stream::Book, Stream::Trades, Stream::Funding]);
    let all = vec![(cfg("told"), funded.clone()), (cfg("blind"), wants(&QUOTES)), (cfg("flat"), wants(&QUOTES))];
    let rig = Rig::start(all, wall, 8_192).await;
    let predicted = |rate, at| MdPayload::Funding(Funding { rate, funding_time: Some(at), predicted: true });
    rig.send(predicted(dec!(0.0003), t(8 * 3_600_000))).await;
    rig.send(predicted(dec!(0.0001), t(8 * 3_600_000))).await;
    for i in [0, 1] {
        rig.act(i, market(Side::Buy, false)).await;
    }
    rig.live(12_000).await;
    rig.send(predicted(dec!(0.0005), t(16 * 3_600_000))).await;
    rig.live(2_000).await;

    let funding = |i: usize| rig.instances[i].status().positions[0].funding;
    // 0.01 % of one coin at the mid price, paid by the long side.
    assert!((funding(0) + 0.010_005).abs() < 1e-9, "{}", funding(0));
    assert!(funding(1).abs() < 1e-12, "not guessed");
    let flags = |i: usize| rig.instances[i].store.events("funding_unknown");
    assert_eq!((flags(0).len(), flags(1).len(), flags(2).len()), (0, 1, 0));
    assert_eq!(flags(1)[0]["instrument"], btc().to_string());
}

/// No rows in the warmup window: no start.
#[test]
fn should_not_start_without_history_for_the_warmup() {
    let wants = wants(&[Stream::Book, Stream::Trades, Stream::Funding]);
    let both = BTreeSet::from([(btc(), Stream::Book), (btc(), Stream::Trades)]);
    assert_eq!(missing_history(&wants, &both), None, "funding is too rare to demand");
    for stream in QUOTES {
        let mut one = both.clone();
        one.remove(&(btc(), stream));
        let reason = missing_history(&wants, &one).unwrap();
        assert!(reason.contains(stream.as_str()) && reason.contains("BTCUSDT"), "{reason}");
    }
}

/// An instance that waits for its database does not delay the others.
#[tokio::test(start_paused = true)]
async fn should_not_delay_the_others_when_one_instance_is_slow() {
    set_wall(0);
    let rig = Rig::start(vec![(cfg("slow"), wants(&QUOTES)), (cfg("fast"), wants(&QUOTES))], wall, 16).await;
    let (slow, fast) = (&rig.instances[0], &rig.instances[1]);
    slow.store.set(Mode::Hangs);
    for round in 1..=10 {
        rig.act(0, rest()).await;
        rig.act(1, market(if round % 2 == 1 { Side::Buy } else { Side::Sell }, false)).await;
        assert_eq!(fast.store.fills(), round, "filled 200 ms after the decision");
        rig.live(1_000).await;
    }
    assert!(slow.status().lags > 0, "the slow one was cut off");
    assert_eq!((fast.status().lags, fast.status().stale_events), (0, 0));
}

/// Nor does one that blocks its thread. Real time: the test clock has one thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn should_not_delay_the_others_when_one_strategy_blocks_its_thread() {
    let rig = Rig::start(vec![(cfg("slow"), wants(&QUOTES)), (cfg("fast"), wants(&QUOTES))], Utc::now, 8_192).await;
    sleep(Duration::from_millis(50)).await;
    rig.act(0, Cmd::Block(Duration::from_secs(3))).await;
    let started = std::time::Instant::now();
    rig.act(1, market(Side::Buy, false)).await;
    while rig.instances[1].store.fills() == 0 {
        assert!(started.elapsed() < Duration::from_secs(2), "held up by the other instance");
        sleep(Duration::from_millis(20)).await;
    }
    for i in &rig.instances {
        i.handle.control.send(InputKind::Stop).await.unwrap();
    }
    for i in rig.instances {
        i.task.await.unwrap();
    }
}
