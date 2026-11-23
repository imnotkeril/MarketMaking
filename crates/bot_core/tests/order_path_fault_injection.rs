//! H-Q1: tier-A integration tests on the order path (trading-live router step
//! 7). Real quoting engine + router + risk manager + supervisor against three
//! paper venues; the only fakes are the market-data feed (the test publishes
//! books/trades) and the in-memory kill store / order event sink.
//!
//! Fault injection: stale feed, single-venue disconnect, all venues down,
//! clock skew, restart mid-order (crash with orders resting), restore across
//! UTC midnight, duplicate client id after a restart, and a property test
//! "position never exceeds the limit / orders at the venue == orders intended".

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bot_core::bus::{Bus, OrderCmdReceiver};
use bot_core::market_data::ClockOffsetEstimator;
use bot_core::persistence::order_events::{OrderEvent, OrderEventKind, OrderEventSink, SinkError};
use bot_core::quoting::{QuotingConfigValues, QuotingEngine, QuotingEngineConfig};
use bot_core::restore::{self, RestoredState};
use bot_core::risk::{AllVenuesDown, KillSwitch, RiskLimitsConfig, RiskManager};
use bot_core::routing::router::spawn_fill_forwarder;
use bot_core::routing::Router;
use bot_core::supervisor::{start_trading, trip_on_trigger, StateLoader, Supervisor, TradingFactory, TradingTasks};
use chrono::{DateTime, Utc};
use dashboard_api::halt::{HaltState, KillStore, MemoryKillStore};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use shared_core::types::{Fill, Level, OpenOrder, OrderCmd, Orderbook, PlaceOrderCmd, RunMode, Side, Trade, Venue};
use shared_core::venues::{PaperVenueClient, VenueClient};
use tokio::task::AbortHandle;
use uuid::Uuid;

const SYMBOL: &str = "ETH/USDT";
const STALE_MS: u64 = 1_000;
const ALL: [Venue; 3] = [Venue::Binance, Venue::Coinbase, Venue::Kraken];

// ---------------------------------------------------------------- fixtures

fn limits() -> RiskLimitsConfig {
    // 50% of $10k = $5000 = 2.5 ETH at mid 2000; daily loss 3% = $300.
    RiskLimitsConfig {
        capital_usd: dec!(10000),
        max_position_pct: dec!(0.50),
        daily_loss_pct: dec!(0.03),
        max_drawdown_pct: 0.20,
        stale_threshold_ms: STALE_MS,
    }
}

fn engine_cfg() -> QuotingEngineConfig {
    QuotingEngineConfig {
        quoting: QuotingConfigValues {
            cycle_interval_ms: 50,
            base_spread_bps: dec!(10),
            max_skew_bps: dec!(25),
            quote_notional_pct: dec!(0.05),
            requote_threshold_bps: dec!(2),
            max_quote_life_ms: 30_000,
        },
        capital_usd: dec!(10000),
        max_position_pct: dec!(0.50),
        stale_threshold_ms: STALE_MS,
    }
}

fn book(venue: Venue, mid: Decimal) -> Orderbook {
    Orderbook {
        venue,
        bids: vec![Level::new(mid - dec!(0.5), dec!(5))],
        asks: vec![Level::new(mid + dec!(0.5), dec!(5))],
        timestamp: Utc::now(),
        sequence: 1,
    }
}

fn trade(venue: Venue, side: Side, price: Decimal, size: Decimal) -> Trade {
    Trade {
        trade_id: Uuid::new_v4().to_string(),
        venue,
        side,
        size,
        price,
        timestamp: Utc::now(),
        is_our_fill: false,
    }
}

fn place(venue: Venue, side: Side, price: Decimal, size: Decimal) -> OrderCmd {
    OrderCmd::Place(PlaceOrderCmd {
        client_order_id: Uuid::new_v4(),
        venue,
        side,
        price,
        size,
        post_only: true,
        mid_at_quote: None,
    })
}

fn fill(venue: Venue, side: Side, size: Decimal, price: Decimal, ts: DateTime<Utc>) -> Fill {
    Fill {
        fill_id: Uuid::new_v4().to_string(),
        venue,
        side,
        size,
        price,
        fee: Decimal::ZERO,
        pnl: None,
        order_id: Uuid::new_v4().to_string(),
        timestamp: ts,
        mid_at_quote: None,
        mid_at_fill: None,
    }
}

/// Order event log in memory; optionally enforces the unique client id the
/// real `order_events` table has.
#[derive(Default)]
struct RecSink {
    events: Mutex<Vec<OrderEvent>>,
    unique_created: bool,
}

impl RecSink {
    fn all(&self) -> Vec<OrderEvent> {
        self.events.lock().expect("sink").clone()
    }
    fn count(&self, kind: OrderEventKind) -> usize {
        self.all().iter().filter(|e| e.kind == kind).count()
    }
    fn count_for(&self, kind: OrderEventKind, venue: Venue) -> usize {
        self.all().iter().filter(|e| e.kind == kind && e.venue == venue).count()
    }
}

#[async_trait]
impl OrderEventSink for RecSink {
    async fn record(&self, event: &OrderEvent) -> Result<(), SinkError> {
        let mut guard = self.events.lock().expect("sink");
        if self.unique_created
            && event.kind == OrderEventKind::Created
            && guard.iter().any(|e| e.kind == OrderEventKind::Created && e.client_order_id == event.client_order_id)
        {
            return Err(SinkError::Duplicate);
        }
        guard.push(event.clone());
        Ok(())
    }
}

/// Polls `cond` every 10 ms (wall clock) until it holds or `ms` elapse.
async fn eventually<F, Fut>(ms: u64, what: &str, cond: F)
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_millis(ms);
    while !cond().await {
        assert!(Instant::now() < deadline, "not within {ms} ms: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

type Clients = HashMap<Venue, Arc<dyn VenueClient>>;

fn paper_clients(bus: &Bus) -> Clients {
    ALL.iter()
        .map(|v| {
            let c: Arc<dyn VenueClient> = Arc::new(PaperVenueClient::new(*v, &bus.subscribe_orderbook(), bus.subscribe_trades()));
            (*v, c)
        })
        .collect()
}

async fn open_orders(clients: &Clients) -> Vec<OpenOrder> {
    let mut out = Vec::new();
    for c in clients.values() {
        out.extend(c.get_open_orders().await.expect("open orders"));
    }
    out
}

async fn open_on(clients: &Clients, venue: Venue) -> Vec<OpenOrder> {
    clients[&venue].get_open_orders().await.expect("open orders")
}

/// Publishes a fresh book for `venue` every 40 ms while `alive` is set.
fn spawn_feed(bus: &Bus, venue: Venue, mid: Decimal, alive: &Arc<AtomicBool>) {
    let bus = bus.clone();
    let alive = Arc::clone(alive);
    tokio::spawn(async move {
        while alive.load(Ordering::Acquire) {
            let _ = bus.orderbook_tx.send(book(venue, mid));
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    });
}

/// Starts the feeds once the router and engine tasks are subscribed: a book
/// the router has not seen yet makes it reject the engine's first Place as
/// stale (R-09: the engine does not learn about that reject).
async fn start_feeds_after_boot(bus: &Bus) -> HashMap<Venue, Arc<AtomicBool>> {
    tokio::time::sleep(Duration::from_millis(200)).await;
    start_feeds(bus)
}

fn start_feeds(bus: &Bus) -> HashMap<Venue, Arc<AtomicBool>> {
    ALL.iter()
        .map(|v| {
            let alive = Arc::new(AtomicBool::new(true));
            spawn_feed(bus, *v, dec!(2000), &alive);
            (*v, alive)
        })
        .collect()
}

/// Builds the real engine + router (+ their own `RiskManager` replayed from
/// the restored state) like `AppTradingFactory`, and records abort handles so
/// a test can crash the "process".
struct RigFactory {
    bus: Bus,
    rx: OrderCmdReceiver,
    clients: Clients,
    sink: Arc<RecSink>,
    spawned: AtomicUsize,
    aborts: Mutex<Vec<AbortHandle>>,
}

impl TradingFactory for RigFactory {
    fn spawn(&self, state: &RestoredState) -> TradingTasks {
        self.spawned.fetch_add(1, Ordering::SeqCst);
        let mut risk = RiskManager::new(limits(), KillSwitch::new(Arc::clone(&self.bus.kill_switch)));
        restore::replay_state(&mut risk, state);
        let sink: Arc<dyn OrderEventSink> = self.sink.clone();
        let router = Router::new(self.bus.clone(), self.rx.clone(), risk, self.clients.clone(), STALE_MS).with_event_sink(sink);
        let engine = tokio::spawn(QuotingEngine::new(self.bus.clone(), engine_cfg()).run());
        let router = tokio::spawn(router.run());
        self.aborts.lock().expect("aborts").extend([engine.abort_handle(), router.abort_handle()]);
        TradingTasks::new(vec![engine, router])
    }
}

struct EmptyLoader;

#[async_trait]
impl StateLoader for EmptyLoader {
    async fn load(&self) -> Result<RestoredState, String> {
        Ok(RestoredState::default())
    }
}

struct Rig {
    bus: Bus,
    clients: Clients,
    halt: HaltState,
    store: Arc<MemoryKillStore>,
    sink: Arc<RecSink>,
    factory: Arc<RigFactory>,
}

impl Rig {
    fn new() -> Self {
        let (bus, rx, _persist) = Bus::new();
        let clients = paper_clients(&bus);
        let store = Arc::new(MemoryKillStore::new());
        let dyn_store: Arc<dyn KillStore> = store.clone();
        let sink = Arc::new(RecSink::default());
        let factory = Arc::new(RigFactory {
            bus: bus.clone(),
            rx,
            clients: clients.clone(),
            sink: Arc::clone(&sink),
            spawned: AtomicUsize::new(0),
            aborts: Mutex::new(Vec::new()),
        });
        // Fills reach the risk managers through the forwarder, as in main.
        drop(spawn_fill_forwarder(&bus, &clients));
        Self { bus, clients, halt: HaltState::with_store(Some(dyn_store), SYMBOL), store, sink, factory }
    }

    /// Startup gate + supervisor, exactly as `main` wires them.
    async fn boot(&self) -> bool {
        let tasks = start_trading(&self.bus, &self.halt, None, &self.clients, self.factory.as_ref(), &RestoredState::default()).await;
        let started = tasks.is_some();
        let factory: Arc<dyn TradingFactory> = self.factory.clone();
        let supervisor = Supervisor::new(
            self.bus.clone(),
            self.halt.clone(),
            self.clients.clone(),
            self.factory.rx.clone(),
            factory,
            Arc::new(EmptyLoader),
        );
        tokio::spawn(supervisor.run(tasks));
        started
    }

    fn spawned(&self) -> usize {
        self.factory.spawned.load(Ordering::SeqCst)
    }

    async fn row(&self) -> Option<dashboard_api::halt::HaltInfo> {
        self.store.load(SYMBOL).await.expect("load")
    }

    async fn wait_quoting(&self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while open_orders(&self.clients).await.len() != 6 {
            assert!(
                Instant::now() < deadline,
                "bid + ask not resting on every venue within 10 s: open={:?} events={:?}",
                open_orders(&self.clients).await.iter().map(|o| (o.venue, o.side, o.price)).collect::<Vec<_>>(),
                self.sink.all().iter().map(|e| (e.venue, e.kind.as_str(), e.reason.clone())).collect::<Vec<_>>()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn assert_halted_flat(&self, reason_part: &str) {
        eventually(10_000, "every venue flat after the kill", || async { open_orders(&self.clients).await.is_empty() }).await;
        eventually(5_000, "kill row persisted", || async { self.row().await.is_some() }).await;
        let row = self.row().await.expect("row");
        assert!(row.reason.contains(reason_part), "reason `{}` should mention `{reason_part}`", row.reason);
        assert!(self.bus.is_killed());
        assert_eq!(self.bus.run_mode().await, RunMode::Killed);
    }

    /// Nothing may reach a venue once halted: queue a Place and a quote cycle's
    /// worth of time, then check the venues and the event log.
    async fn assert_no_orders_reach_venues_while_halted(&self) {
        let created = self.sink.count(OrderEventKind::Created);
        self.bus.order_cmd_tx.send(place(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1))).await.expect("queue");
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(open_orders(&self.clients).await.is_empty(), "an order rested while halted");
        assert_eq!(self.sink.count(OrderEventKind::Created), created, "a Place was processed while halted");
    }
}

// ------------------------------------------------------- stale feed / disconnect

/// G7/G8 + trap "stale data": a feed that goes silent (connection still up)
/// cancels every resting order, no new order is sent while it is silent, and
/// when it returns exactly one bid + one ask rest per venue.
#[tokio::test]
async fn should_cancel_everything_and_stay_silent_when_the_feed_goes_stale_then_recover() {
    let rig = Rig::new();
    assert!(rig.boot().await);
    let feeds = start_feeds_after_boot(&rig.bus).await;
    rig.wait_quoting().await;

    for alive in feeds.values() {
        alive.store(false, Ordering::Release);
    }
    eventually(10_000, "stale feed cancels every resting order", || async { open_orders(&rig.clients).await.is_empty() }).await;

    let created_while_stale = rig.sink.count(OrderEventKind::Created);
    tokio::time::sleep(Duration::from_millis(STALE_MS * 3)).await;
    assert_eq!(rig.sink.count(OrderEventKind::Created), created_while_stale, "quotes were sent on stale data");
    assert!(open_orders(&rig.clients).await.is_empty());
    assert!(!rig.bus.is_killed(), "a stale feed pauses quoting, it is not a kill");

    let _feeds = start_feeds(&rig.bus);
    rig.wait_quoting().await;
    for v in ALL {
        let orders = open_on(&rig.clients, v).await;
        let bids = orders.iter().filter(|o| o.side == Side::Buy).count();
        let asks = orders.iter().filter(|o| o.side == Side::Sell).count();
        assert_eq!((bids, asks), (1, 1), "{v:?}: stale -> fresh must not double-post");
    }
}

/// One venue disconnects: only its orders are pulled and not re-posted; the
/// others keep their quotes.
#[tokio::test]
async fn should_pull_only_the_disconnected_venue_and_keep_quoting_the_others() {
    let rig = Rig::new();
    assert!(rig.boot().await);
    let feeds = start_feeds_after_boot(&rig.bus).await;
    rig.wait_quoting().await;

    feeds[&Venue::Kraken].store(false, Ordering::Release);
    eventually(10_000, "kraken orders cancelled", || async { open_on(&rig.clients, Venue::Kraken).await.is_empty() }).await;
    let kraken_created = rig.sink.count_for(OrderEventKind::Created, Venue::Kraken);
    tokio::time::sleep(Duration::from_millis(STALE_MS * 2)).await;

    assert_eq!(rig.sink.count_for(OrderEventKind::Created, Venue::Kraken), kraken_created, "kraken re-quoted while down");
    assert!(open_on(&rig.clients, Venue::Kraken).await.is_empty());
    assert_eq!(open_on(&rig.clients, Venue::Binance).await.len(), 2);
    assert_eq!(open_on(&rig.clients, Venue::Coinbase).await.len(), 2);
    assert!(!rig.bus.is_killed());
}

// ------------------------------------------------------------- automatic kills

/// R-13: every venue down for longer than the threshold kills, flattens every
/// venue, persists the reason and stops the router. The partial outage (2 of
/// 3 down) must not kill.
#[tokio::test]
async fn should_kill_flatten_and_persist_when_all_venues_are_down_but_not_when_only_some_are() {
    let rig = Rig::new();
    assert!(rig.boot().await);
    let feeds = start_feeds_after_boot(&rig.bus).await;
    rig.wait_quoting().await;

    // The health sampler of main.rs feeds `AllVenuesDown` with `down_count == 3`.
    let mut tracker = AllVenuesDown::new(Duration::from_millis(150));
    feeds[&Venue::Kraken].store(false, Ordering::Release);
    feeds[&Venue::Coinbase].store(false, Ordering::Release);
    let down_count = 2; // Binance still publishes
    let outage = Instant::now();
    while outage.elapsed() < Duration::from_millis(400) {
        let reason = tracker.observe(Instant::now(), down_count == 3);
        assert!(reason.is_none(), "2 of 3 venues down is not an all-down kill");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!rig.bus.is_killed());

    for alive in feeds.values() {
        alive.store(false, Ordering::Release);
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    let reason = loop {
        if let Some(reason) = tracker.observe(Instant::now(), true) {
            break reason;
        }
        assert!(Instant::now() < deadline, "all venues down for 5 s but the tracker never fired");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(trip_on_trigger(&rig.bus, &rig.halt, Some(reason), "All venues down - KILL").await);

    rig.assert_halted_flat("all_venues_down").await;
    rig.assert_no_orders_reach_venues_while_halted().await;
    assert_eq!(rig.spawned(), 1, "nothing respawns by itself");
}

/// G8: a local clock far from the exchanges halts (persisted, flat). The known
/// Docker offset (-9 s) is below the 30 s limit and must NOT halt. After the
/// operator clears the kill the bot reconciles and quotes again.
#[tokio::test]
async fn should_halt_on_clock_drift_but_not_on_the_known_docker_offset_and_resume_after_clear_kill() {
    let rig = Rig::new();
    assert!(rig.boot().await);
    let feeds = start_feeds_after_boot(&rig.bus).await;
    rig.wait_quoting().await;

    let max_drift_ms = 30_000;
    let mut estimator = ClockOffsetEstimator::new();
    let now = Utc::now();
    for v in ALL {
        for _ in 0..30 {
            estimator.observe(v, now + chrono::Duration::milliseconds(9_000), now); // local 9 s behind
        }
    }
    assert!(!trip_on_trigger(&rig.bus, &rig.halt, estimator.drift_breach(max_drift_ms), "Clock drift above limit - KILL").await);
    assert!(!rig.bus.is_killed());

    let mut skewed = ClockOffsetEstimator::new();
    for v in ALL {
        for _ in 0..30 {
            skewed.observe(v, now - chrono::Duration::milliseconds(45_000), now); // local 45 s ahead
        }
    }
    let breach = skewed.drift_breach(max_drift_ms);
    assert!(trip_on_trigger(&rig.bus, &rig.halt, breach, "Clock drift above limit - KILL").await);
    rig.assert_halted_flat("clock drift").await;
    rig.assert_no_orders_reach_venues_while_halted().await;

    for alive in feeds.values() {
        alive.store(false, Ordering::Release); // the respawned router must be subscribed before books flow again
    }
    rig.halt.clear_kill(&rig.bus.kill_switch).await.expect("clear-kill");
    eventually(10_000, "trading respawned", || async { rig.spawned() == 2 }).await;
    let _feeds = start_feeds_after_boot(&rig.bus).await;
    rig.wait_quoting().await;
    assert_eq!(rig.bus.run_mode().await, RunMode::Running);
    assert!(rig.row().await.is_none(), "kill row removed by clear-kill");
}

// --------------------------------------------------------- restart mid-order

/// G3/G5: the process dies with orders resting at the venues. The restarted
/// process must not quote before it has reconciled: it halts on the unknown
/// orders, the supervisor flattens them, and only a clear-kill resumes.
#[tokio::test]
async fn should_halt_on_orphan_orders_after_a_crash_then_flatten_and_resume_only_after_clear_kill() {
    let rig = Rig::new();
    assert!(rig.boot().await);
    let _feeds = start_feeds_after_boot(&rig.bus).await;
    rig.wait_quoting().await;

    // Crash: every task dies, orders stay at the venue.
    for handle in rig.factory.aborts.lock().expect("aborts").drain(..) {
        handle.abort();
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let orphans = open_orders(&rig.clients).await.len();
    assert!(orphans > 0, "crash left orders at the venues");
    let created_before_restart = rig.sink.count(OrderEventKind::Created);

    // Restart: fresh halt state and supervisor on the same venues (the exchange).
    let (bus2, rx2, _p) = Bus::new();
    let halt2 = HaltState::with_store(Some(rig.store.clone() as Arc<dyn KillStore>), SYMBOL);
    let sink2 = Arc::new(RecSink::default());
    let factory2 = Arc::new(RigFactory {
        bus: bus2.clone(),
        rx: rx2.clone(),
        clients: rig.clients.clone(),
        sink: Arc::clone(&sink2),
        spawned: AtomicUsize::new(0),
        aborts: Mutex::new(Vec::new()),
    });
    let tasks = start_trading(&bus2, &halt2, None, &rig.clients, factory2.as_ref(), &RestoredState::default()).await;
    assert!(tasks.is_none(), "must not trade before reconciliation is clean");
    assert_eq!(factory2.spawned.load(Ordering::SeqCst), 0, "no quoting task before reconciliation");
    assert!(bus2.is_killed());
    let reason = halt2.get().expect("halt reason").reason;
    assert!(reason.contains("reconciliation"), "{reason}");

    let factory: Arc<dyn TradingFactory> = factory2.clone();
    tokio::spawn(Supervisor::new(bus2.clone(), halt2.clone(), rig.clients.clone(), rx2, factory, Arc::new(EmptyLoader)).run(None));
    eventually(10_000, "orphans cancelled by the supervisor", || async { open_orders(&rig.clients).await.is_empty() }).await;
    assert_eq!(sink2.count(OrderEventKind::Created), 0, "restarted bot sent nothing while halted");
    assert_eq!(rig.sink.count(OrderEventKind::Created), created_before_restart);
    eventually(5_000, "halt persisted", || async { rig.row().await.is_some() }).await;

    halt2.clear_kill(&bus2.kill_switch).await.expect("clear-kill");
    eventually(10_000, "respawn after clear-kill", || async { factory2.spawned.load(Ordering::SeqCst) == 1 }).await;
    assert!(!bus2.is_killed());
}

/// G3: a crash between send and ack, restart, the same `client_order_id` is sent
/// again: exactly one order exists at the venue and the second send is a REJECT.
#[tokio::test(start_paused = true)]
async fn should_leave_exactly_one_order_at_the_venue_when_a_client_order_id_is_resent_after_a_restart() {
    let (bus, rx, _p) = Bus::new();
    let clients = paper_clients(&bus);
    let sink = Arc::new(RecSink::default());
    let _fwd = spawn_fill_forwarder(&bus, &clients);
    let mk_router = |sink: &Arc<RecSink>| {
        let risk = RiskManager::new(limits(), KillSwitch::new(Arc::clone(&bus.kill_switch)));
        let dyn_sink: Arc<dyn OrderEventSink> = sink.clone();
        Router::new(bus.clone(), rx.clone(), risk, clients.clone(), STALE_MS).with_event_sink(dyn_sink)
    };
    let cid = Uuid::new_v4();
    let cmd = || OrderCmd::Place(PlaceOrderCmd {
        client_order_id: cid,
        venue: Venue::Binance,
        side: Side::Buy,
        price: dec!(1999),
        size: dec!(0.1),
        post_only: true,
        mid_at_quote: None,
    });

    let first = tokio::spawn(mk_router(&sink).run());
    tokio::time::sleep(Duration::from_millis(10)).await; // let the router task subscribe
    bus.orderbook_tx.send(book(Venue::Binance, dec!(2000))).expect("book");
    tokio::time::sleep(Duration::from_millis(50)).await;
    bus.order_cmd_tx.send(cmd()).await.expect("send");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(open_on(&clients, Venue::Binance).await.len(), 1);
    first.abort(); // crash; the router's in-memory dedupe set dies with it

    let second = tokio::spawn(mk_router(&sink).run());
    tokio::time::sleep(Duration::from_millis(10)).await; // let the router task subscribe
    bus.orderbook_tx.send(book(Venue::Binance, dec!(2000))).expect("book");
    tokio::time::sleep(Duration::from_millis(50)).await;
    bus.order_cmd_tx.send(cmd()).await.expect("resend");
    tokio::time::sleep(Duration::from_millis(200)).await;
    second.abort();

    assert_eq!(open_on(&clients, Venue::Binance).await.len(), 1, "a resent client_order_id created a second order");
    let rejects: Vec<String> = sink.all().iter().filter(|e| e.kind == OrderEventKind::Reject).filter_map(|e| e.reason.clone()).collect();
    assert!(rejects.iter().any(|r| r.contains("duplicate client_order_id")), "{rejects:?}");
}

// ------------------------------------------------------ restore across midnight

/// R-10 / G5: inventory carried over UTC midnight counts against the position
/// limit after a restart. At the limit, adding is refused and reducing rests.
#[tokio::test(start_paused = true)]
async fn should_refuse_to_add_and_allow_reducing_when_restored_inventory_spans_midnight() {
    let midnight = restore::utc_midnight(Utc::now());
    // Long 1.5 before midnight + 1.0 after = 2.5 ETH = exactly the limit.
    let fills = vec![
        fill(Venue::Binance, Side::Buy, dec!(1.5), dec!(2000), midnight - chrono::Duration::hours(1)),
        fill(Venue::Kraken, Side::Buy, dec!(1.0), dec!(2000), midnight + chrono::Duration::milliseconds(1)),
    ];
    let state = RestoredState::from_fills(fills, midnight);
    assert_eq!((state.carryover.len(), state.today.len()), (1, 1));

    let (bus, rx, _p) = Bus::new();
    let clients = paper_clients(&bus);
    let sink = Arc::new(RecSink::default());
    let mut risk = RiskManager::new(limits(), KillSwitch::new(Arc::clone(&bus.kill_switch)));
    restore::replay_state(&mut risk, &state);
    assert_eq!(risk.position_snapshot().net_eth, dec!(2.5), "full position across midnight");
    let dyn_sink: Arc<dyn OrderEventSink> = sink.clone();
    tokio::spawn(Router::new(bus.clone(), rx, risk, clients.clone(), STALE_MS).with_event_sink(dyn_sink).run());
    tokio::time::sleep(Duration::from_millis(10)).await; // let the router task subscribe
    bus.orderbook_tx.send(book(Venue::Binance, dec!(2000))).expect("book");
    tokio::time::sleep(Duration::from_millis(50)).await;

    bus.order_cmd_tx.send(place(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1))).await.expect("buy");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(open_orders(&clients).await.is_empty(), "a buy over the restored limit was sent");
    let reasons: Vec<String> = sink.all().iter().filter(|e| e.kind == OrderEventKind::Reject).filter_map(|e| e.reason.clone()).collect();
    assert!(reasons.iter().any(|r| r.contains("max_position_pct")), "{reasons:?}");

    bus.order_cmd_tx.send(place(Venue::Binance, Side::Sell, dec!(2001), dec!(0.1))).await.expect("sell");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let open = open_orders(&clients).await;
    assert_eq!(open.len(), 1, "the reducing sell must rest");
    assert_eq!(open[0].side, Side::Sell);
}

// ----------------------------------------------------------- property tests

/// Small deterministic generator (no external crate).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Property: whatever the order flow (random venue/side/size/price, random
/// prints that fill resting orders through the paper matcher, random
/// cancel-alls), the filled position never exceeds the limit, every order at a
/// venue is one the router logged as ACK with the same side/price/size, and
/// no client id is acknowledged twice.
#[tokio::test(start_paused = true)]
async fn property_filled_position_never_exceeds_the_limit_and_venue_orders_equal_intended_orders() {
    let limit = dec!(2.5);
    let mut max_seen = Decimal::ZERO;
    let mut position_rejects = 0_usize;
    let mut fills_total = 0_usize;

    for seed in 1..=10_u64 {
        let (bus, rx, _p) = Bus::new();
        let clients = paper_clients(&bus);
        let sink = Arc::new(RecSink::default());
        let _fwd = spawn_fill_forwarder(&bus, &clients);
        let mut fills_rx = bus.subscribe_fills();
        let risk = RiskManager::new(limits(), KillSwitch::new(Arc::clone(&bus.kill_switch)));
        let dyn_sink: Arc<dyn OrderEventSink> = sink.clone();
        let router = tokio::spawn(Router::new(bus.clone(), rx, risk, clients.clone(), STALE_MS).with_event_sink(dyn_sink).run());

        let mut rng = Lcg(seed * 7919);
        // Seeds 1-3 buy-heavy, 4-6 sell-heavy, the rest balanced.
        let buy_pct = match seed {
            1..=3 => 85,
            4..=6 => 15,
            _ => 50,
        };
        let mut net = Decimal::ZERO;
        for step in 0..250_u32 {
            for v in ALL {
                bus.orderbook_tx.send(book(v, dec!(2000))).expect("book");
            }
            let venue = ALL[usize::try_from(rng.below(3)).expect("idx")];
            let size = Decimal::from(rng.below(10) + 1) * dec!(0.05);
            match rng.below(100) {
                0..=59 => {
                    let side = if rng.below(100) < buy_pct { Side::Buy } else { Side::Sell };
                    let ticks = Decimal::from(rng.below(22)) * dec!(0.5);
                    let price = match side {
                        Side::Buy => dec!(1999.5) - ticks,
                        Side::Sell => dec!(2000.5) + ticks,
                    };
                    bus.order_cmd_tx.send(place(venue, side, price, size)).await.expect("place");
                }
                60..=89 => {
                    let side = if rng.below(100) < buy_pct { Side::Sell } else { Side::Buy }; // aggressor hits the other side
                    let ticks = Decimal::from(rng.below(22)) * dec!(0.5);
                    let price = match side {
                        Side::Sell => dec!(2000.5) - ticks,
                        Side::Buy => dec!(1999.5) + ticks,
                    };
                    bus.trade_tx.send(trade(venue, side, price, size)).expect("trade");
                }
                _ => bus.order_cmd_tx.send(OrderCmd::CancelAllVenue(venue)).await.expect("cancel all"),
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
            while let Ok(f) = fills_rx.try_recv() {
                net += f.size * Decimal::from(f.side.sign());
                fills_total += 1;
            }
            max_seen = max_seen.max(net.abs());
            assert!(net.abs() <= limit, "seed {seed} step {step}: |net| {net} exceeds the limit {limit}");
        }

        // Orders at the venues == orders the router acknowledged.
        let events = sink.all();
        let acks: Vec<&OrderEvent> = events.iter().filter(|e| e.kind == OrderEventKind::Ack).collect();
        let acked_cids: HashSet<Uuid> = acks.iter().filter_map(|e| e.client_order_id).collect();
        assert_eq!(acked_cids.len(), acks.len(), "seed {seed}: a client id was acknowledged twice");
        let created: HashSet<Uuid> = events.iter().filter(|e| e.kind == OrderEventKind::Created).filter_map(|e| e.client_order_id).collect();
        assert!(acked_cids.is_subset(&created), "seed {seed}: ACK without CREATED");
        for o in open_orders(&clients).await {
            let matched = acks.iter().any(|e| {
                e.order_id.as_deref() == Some(o.order_id.as_str()) && e.side == Some(o.side) && e.price == Some(o.price) && e.size == Some(o.size)
            });
            assert!(matched, "seed {seed}: venue holds order {} that the router never acknowledged", o.order_id);
        }
        position_rejects += events
            .iter()
            .filter(|e| e.kind == OrderEventKind::Reject && e.reason.as_deref().is_some_and(|r| r.contains("max_position_pct")))
            .count();
        router.abort();
    }

    // The property must have been exercised at the boundary, not vacuously.
    assert!(fills_total > 200, "only {fills_total} fills: the generator does not trade");
    assert!(max_seen >= dec!(2.0), "max |net| {max_seen}: the limit was never approached");
    assert!(position_rejects > 0, "the position check never rejected anything");
}
