//! Restarts of the strategy host against a real database (F3-11): the host
//! dies after the write-ahead, after a fill, in the warmup or is stopped
//! cleanly, and the next start has to go on from what `tm_*` and `st_*` say.
//!
//! A scratch `TimescaleDB` with every migration, never the main one:
//! `ST_TEST_DATABASE_URL=... cargo test -p bot_core --test strategy_restore --
//! --include-ignored --test-threads=1`

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bot_core::platform::account::{Account, RiskDay};
use bot_core::platform::runtime::core::{build_account, InputKind};
use bot_core::platform::runtime::health::Health;
use bot_core::platform::runtime::host::{launch, subscriptions, Handle, HostClock, Msg, PgStorage, Planned, Spec, Storage, Wants, Write};
use bot_core::platform::runtime::kill::{Desk, Halts, Notifier, PgLedger};
use bot_core::platform::runtime::portfolio::{HostLimits, Portfolio};
use bot_core::platform::runtime::restore::{self, Saved, Start, Warmup, Way};
use bot_core::platform::runtime::source_pf::{connect_read_only, PfSource};
use bot_core::platform::runtime::stats::Report;
use bot_core::platform::runtime::store::{self, EquityPoint, EventRow, IntentError};
use bot_core::platform::runtime::testkit::{self, schedules, t};
use bot_core::platform::runtime::{Ctx, Event, InstanceCfg, KillPolicy, NewOrder, Strategy, StrategyMeta};
use bot_core::platform::strategies::probe;
use bot_core::platform::terminal::store as tm;
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_core::market::{
    BookSnapshot, ExecKind, Instrument, InstrumentId, MarketData, MdEvent, MdPayload, OrderKind, OrderRequest, Stream,
    Subscription, Tif, TradePrint, VenueId,
};
use shared_core::types::{BotError, Level, Side};
use sqlx::PgPool;
use tokio::sync::{mpsc, oneshot, Notify};
use tokio::time::timeout;

const HOUR: i64 = 3_600_000;
/// Every wait ends long before this, or the test fails (debug builds are several times slower). A wait is for one
/// step or two, never for a long queue: the runner gives up on a database call after 2 s, so however slow the disk
/// is, only a runner that hangs needs longer.
const PATIENCE: Duration = Duration::from_secs(if cfg!(debug_assertions) { 60 } else { 10 });

// ---------------------------------------------------------------- wall clock

thread_local! {
    static START: Cell<Option<Instant>> = const { Cell::new(None) };
    /// Added to the wall clock, milliseconds.
    static SHIFT: Cell<i64> = const { Cell::new(0) };
}

/// 08:00Z three days ago plus the time since [`Lab::new`] plus every [`pass`].
/// In the past: rows of the future would hide those of other tests that read the
/// newest ones.
fn wall() -> DateTime<Utc> {
    let start = START.with(Cell::get).expect("a Lab first");
    t(SHIFT.with(Cell::get) + i64::try_from(start.elapsed().as_millis()).unwrap())
}

fn pass(ms: i64) {
    SHIFT.with(|s| s.set(s.get() + ms));
}

// ---------------------------------------------------------------- venue

/// Knows its clock and one instrument; the test feeds the runner itself.
struct Venue(Instrument);

#[async_trait]
impl MarketData for Venue {
    fn venue(&self) -> &VenueId {
        &self.0.id.venue
    }
    fn supported_streams(&self) -> &[Stream] {
        &Stream::ALL
    }
    async fn instruments(&self) -> Result<Vec<Instrument>, BotError> {
        Ok(vec![self.0.clone()])
    }
    async fn server_time(&self) -> Result<DateTime<Utc>, BotError> {
        Ok(wall())
    }
    fn clock_offset_ms(&self) -> Option<i64> {
        Some(0)
    }
    async fn subscribe(&self, _sub: Subscription) -> Result<mpsc::Receiver<MdEvent>, BotError> {
        Ok(mpsc::channel(1).1)
    }
}

// ---------------------------------------------------------------- strategy

/// What the strategy remembers, and so what its snapshot is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Memory {
    fills: u64,
    books: u64,
}

#[derive(Default)]
struct Hub {
    /// One order per book.
    orders: VecDeque<NewOrder>,
    /// Answered at the next print of nothing, when everything before it is stored.
    syncs: VecDeque<oneshot::Sender<()>>,
    /// Sends this at every book, muted or not.
    greedy: Option<NewOrder>,
    /// Memory, position and number of open orders at each `on_start`.
    starts: Vec<(Memory, Decimal, usize)>,
    /// Client ids of the orders that were muted.
    muted: usize,
}

type Shared = Arc<Mutex<Hub>>;

fn hub(shared: &Shared) -> MutexGuard<'_, Hub> {
    shared.lock().unwrap()
}

/// Passes for `probe`, so that its snapshots are those of a registered strategy.
struct Puppet {
    hub: Shared,
    memory: Memory,
    id: InstrumentId,
}

impl Strategy for Puppet {
    fn meta(&self) -> StrategyMeta {
        probe::meta()
    }

    fn subscriptions(&self) -> Vec<Subscription> {
        vec![Subscription { instruments: vec![self.id.clone()], streams: vec![Stream::Book, Stream::Trades] }]
    }

    fn on_start(&mut self, ctx: &mut Ctx<'_>) {
        hub(&self.hub).starts.push((self.memory.clone(), ctx.position_qty(&self.id), ctx.open_orders().count()));
    }

    fn on_event(&mut self, ev: &Event, ctx: &mut Ctx<'_>) {
        let mut hub = hub(&self.hub);
        match ev {
            Event::Market(MdEvent { payload: MdPayload::Book(_), .. }) => {
                self.memory.books += 1;
                let next = hub.orders.pop_front().or_else(|| hub.greedy.clone());
                if let Some(order) = next {
                    ctx.submit(order);
                }
            }
            Event::Market(MdEvent { payload: MdPayload::Trade(p), .. }) if p.qty.is_zero() => {
                if let Some(done) = hub.syncs.pop_front() {
                    done.send(()).unwrap();
                }
            }
            Event::Exec(e) if matches!(e.kind, ExecKind::Fill(_)) => self.memory.fills += 1,
            Event::Refused { code, .. } if code == "warmup" => hub.muted += 1,
            _ => {}
        }
    }

    fn on_stop(&mut self, _ctx: &mut Ctx<'_>) {}

    fn snapshot(&self) -> Value {
        json!(self.memory)
    }

    fn restore(&mut self, snapshot: &Value) -> Result<(), String> {
        self.memory = serde_json::from_value(snapshot.clone()).map_err(|e| e.to_string())?;
        Ok(())
    }
}

// ---------------------------------------------------------------- storage that dies

#[derive(Debug, Clone, Copy, PartialEq)]
enum Trap {
    /// The order row is committed, the order is not executed.
    AfterWriteAhead,
    /// The fill is committed, nothing after it.
    AfterFill,
}

/// The real storage, until the trap snaps: then it never answers again.
struct Dying {
    pg: PgStorage,
    trap: Arc<Mutex<Option<Trap>>>,
    reached: Arc<Notify>,
}

impl Dying {
    async fn at(&self, here: Trap) {
        if *self.trap.lock().unwrap() == Some(here) {
            self.reached.notify_one();
            std::future::pending::<()>().await;
        }
    }
}

#[async_trait]
impl Storage for Dying {
    async fn write_ahead(&mut self, orders: &[OrderRequest], now: DateTime<Utc>) -> Result<(), IntentError> {
        self.pg.write_ahead(orders, now).await?;
        self.at(Trap::AfterWriteAhead).await;
        Ok(())
    }

    async fn save(&mut self, write: &Write, retry: bool) -> Result<(), String> {
        self.pg.save(write, retry).await?;
        if matches!(write, Write::Exec { events, .. } if events.iter().any(|e| matches!(e.kind, ExecKind::Fill(_)))) {
            self.at(Trap::AfterFill).await;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- one run

struct Run {
    id: InstrumentId,
    handle: Handle,
    task: tokio::task::JoinHandle<()>,
    clock: HostClock,
    hub: Shared,
    trap: Arc<Mutex<Option<Trap>>>,
    reached: Arc<Notify>,
    generation: u64,
}

impl Run {
    /// 100 ms later, which is more than any order needs to arrive.
    fn send(&self, payload: MdPayload) {
        pass(100);
        let now = wall();
        let event = MdEvent { instrument: self.id.clone(), ts_exchange: now, ts_local: now, payload };
        self.handle.route.send(&Msg { at: now, mono: self.clock.mono(), event: Some(Arc::new(event)) });
    }

    fn book(&self, mid: Decimal) {
        self.send(book(mid));
    }

    /// Public print; sells into our bids.
    fn print(&self, price: Decimal, qty: Decimal) {
        self.send(MdPayload::Trade(TradePrint { price, qty, aggressor: Side::Sell, trade_id: "1".into() }));
    }

    /// Returns when everything sent so far is handled and stored.
    async fn sync(&self) {
        let (tx, rx) = oneshot::channel();
        hub(&self.hub).syncs.push_back(tx);
        self.print(dec!(100), Decimal::ZERO);
        let answer = timeout(PATIENCE, rx).await;
        answer.unwrap_or_else(|_| panic!("no answer, the runner hangs or dropped its queue: {:?}", self.handle.status.borrow())).unwrap();
    }

    async fn quote(&self, mid: Decimal) {
        self.book(mid);
        self.sync().await;
    }

    /// The strategy sends `order` at this price and it reaches the venue.
    async fn trade(&self, order: NewOrder, mid: Decimal) {
        hub(&self.hub).orders.push_back(order);
        self.book(mid);
        self.quote(mid).await;
    }

    /// Like [`Self::trade`], but the host dies on the way.
    async fn die(self, trap: Trap, order: NewOrder, mid: Decimal) {
        *self.trap.lock().unwrap() = Some(trap);
        hub(&self.hub).orders.push_back(order);
        self.book(mid);
        self.book(mid);
        timeout(PATIENCE, self.reached.notified()).await.expect("never got there");
        self.crash().await;
    }

    async fn crash(self) {
        self.task.abort();
        assert!(self.task.await.unwrap_err().is_cancelled());
    }

    async fn stop(self) {
        self.handle.control.send(InputKind::Stop).await.unwrap();
        // Its cancels need time to reach the venue.
        for _ in 0..3 {
            self.send(MdPayload::Trade(TradePrint { price: dec!(100), qty: Decimal::ZERO, aggressor: Side::Sell, trade_id: "1".into() }));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        timeout(PATIENCE, self.task).await.expect("does not stop").unwrap();
        assert_eq!(self.handle.status.borrow().lags, 0, "the runner dropped its queue, so the test did not run as written");
    }

    /// What the strategy found when it started.
    async fn start(&self) -> (Memory, Decimal, usize) {
        self.sync().await;
        hub(&self.hub).starts.last().cloned().expect("started")
    }
}

fn book(mid: Decimal) -> MdPayload {
    let side = |price| vec![Level::new(price, dec!(50))];
    MdPayload::Book(BookSnapshot { bids: side(mid - dec!(0.05)), asks: side(mid + dec!(0.05)), sequence: None })
}

// ---------------------------------------------------------------- instance over many runs

struct Lab {
    pool: PgPool,
    url: String,
    cfg: InstanceCfg,
    instrument: Instrument,
}

impl Lab {
    async fn new(name: &str) -> Self {
        START.with(|s| s.set(Some(Instant::now())));
        SHIFT.with(|s| s.set((Utc::now().date_naive() - t(0).date_naive()).num_days() * 24 * HOUR - 3 * 24 * HOUR));
        let url = std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL");
        let pool = PgPool::connect(&url).await.unwrap();
        // An instrument of its own: the recorded history is shared by all tests.
        let unique = Utc::now().timestamp_micros();
        let mut instrument = testkit::instrument();
        instrument.id.symbol = format!("T{unique}");
        let mut cfg = testkit::cfg(50);
        cfg.id = format!("{name}-{unique}");
        cfg.instruments = vec![instrument.id.clone()];
        // The runner drops its whole queue when a message waited longer than this (5 s by default), the print that
        // answers `sync` included. Right on a live feed; here nothing would send it again (F3-40). Longer than any step
        // on a slow disk, shorter than the break of 60 s that resting orders do not survive.
        cfg.stale_ms = 30_000;
        cfg.validate().unwrap();
        Self { pool, url, cfg, instrument }
    }

    fn account(&self) -> Account {
        build_account(&self.cfg, std::slice::from_ref(&self.instrument), schedules(), wall()).unwrap()
    }

    fn puppet(&self, hub: &Shared) -> Puppet {
        Puppet { hub: Arc::clone(hub), memory: Memory::default(), id: self.instrument.id.clone() }
    }

    /// The start of `bin/strategy_host.rs` for one instance.
    async fn boot_with(&self, hub: Shared) -> Result<Run, String> {
        let halts = Halts::load(&self.pool, wall()).await.unwrap();
        let desk = Desk::new([self.cfg.id.clone()].into(), halts, Notifier::default(), wall);
        let only_close = match restore::way(&self.pool, &self.cfg, &desk, wall()).await.unwrap() {
            Way::Trade => false,
            Way::Close { .. } => true,
            Way::Blocked(reason) => return Err(format!("not admitted: {reason}")),
        };
        let mut strategy: Box<dyn Strategy> = Box::new(self.puppet(&hub));
        if self.cfg.warmup_mins > 0 && !only_close {
            let from = wall() - chrono::Duration::minutes(self.cfg.warmup_mins.into());
            let mut warmup = Warmup::new(&self.cfg, self.account(), strategy, from)?;
            warmup.run(self.history(from, wall()).await).await?;
            strategy = warmup.finish(wall())?;
        }
        let begun = restore::begin(&self.pool, &self.cfg, self.account(), strategy, &desk, wall(), only_close).await.unwrap();
        assert!(desk.flush(&mut PgLedger(self.pool.clone())).await);
        let Start { core, generation, state, closing } = begun?;

        let venue: Arc<dyn MarketData> = Arc::new(Venue(self.instrument.clone()));
        let sources = BTreeMap::from([(self.instrument.id.venue.clone(), venue)]);
        let (clock, trap, reached) = (HostClock::new(wall), Arc::default(), Arc::default());
        let wants = Wants::from([(self.instrument.id.clone(), [Stream::Book, Stream::Trades].into())]);
        let storage =
            Dying { pg: PgStorage::new(self.pool.clone(), &self.cfg.id, generation), trap: Arc::clone(&trap), reached: Arc::clone(&reached) };
        let (runner, handle) = launch(Spec {
            planned: Planned { cfg: self.cfg.clone(), wants },
            core,
            generation,
            stats: state.stats,
            closing,
            storage: Box::new(storage),
            capture: None,
            clock,
            queue: 1_024,
            portfolio: Portfolio::new(HostLimits { max_gross_usd: dec!(1_000_000), daily_loss_pct: Decimal::ONE }),
            desk,
            health: Health::new(sources, std::slice::from_ref(&self.instrument), 30_000),
        });
        let id = self.instrument.id.clone();
        Ok(Run { id, handle, task: tokio::spawn(runner.run()), clock, hub, trap, reached, generation })
    }

    async fn boot(&self) -> Run {
        self.boot_with(Shared::default()).await.expect("starts")
    }

    async fn refusal(&self) -> String {
        match self.boot_with(Shared::default()).await {
            Ok(_) => panic!("must not start"),
            Err(reason) => reason,
        }
    }

    async fn history(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> PfSource {
        let wants = Wants::from([(self.instrument.id.clone(), [Stream::Book, Stream::Trades].into())]);
        let subs: Vec<Subscription> = subscriptions([&wants]).into_values().collect();
        let conn = connect_read_only(&self.url).await.unwrap();
        PfSource::new(conn, &subs, (from, to), chrono::Duration::minutes(1)).await.unwrap()
    }

    /// One book per second over the last `secs`.
    async fn record_history(&self, secs: i64) {
        for s in 1..=secs {
            sqlx::query(
                "INSERT INTO pf_book (ts, ts_local, venue, symbol, seq, bid_px, bid_sz, ask_px, ask_sz) \
                 VALUES ($1, $1, $2, $3, NULL, '{100.0}', '{50}', '{100.1}', '{50}')",
            )
            .bind(wall() - chrono::Duration::seconds(s))
            .bind(self.instrument.id.venue.as_str())
            .bind(&self.instrument.id.symbol)
            .execute(&self.pool)
            .await
            .unwrap();
        }
    }

    fn limit(&self, side: Side, qty: Decimal, price: Decimal) -> NewOrder {
        NewOrder { instrument: self.instrument.id.clone(), ..testkit::limit(side, qty, price) }
    }

    fn market(&self, side: Side, qty: Decimal) -> NewOrder {
        NewOrder { kind: OrderKind::Market, tif: Tif::Ioc, ..self.limit(side, qty, dec!(1)) }
    }

    /// `(stored status, reason)` of every order, oldest first.
    async fn orders(&self) -> Vec<(String, String)> {
        sqlx::query_as("SELECT status, COALESCE(reason, '') FROM tm_orders WHERE account = $1 ORDER BY created_at, client_id")
            .bind(store::account_id(&self.cfg.id))
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    async fn statuses(&self) -> Vec<String> {
        self.orders().await.into_iter().map(|(s, _)| s).collect()
    }

    async fn fills(&self) -> usize {
        tm::fills(&self.pool, &store::account_id(&self.cfg.id), DateTime::UNIX_EPOCH, 1_000).await.unwrap().len()
    }

    async fn stored(&self) -> tm::Restored {
        tm::load(&self.pool, &store::account_id(&self.cfg.id), wall().date_naive()).await.unwrap()
    }

    async fn qty(&self) -> Decimal {
        self.stored().await.positions.first().map_or(Decimal::ZERO, |p| p.qty)
    }

    async fn day(&self) -> RiskDay {
        self.stored().await.day.expect("a risk day")
    }

    async fn saved(&self) -> Saved {
        serde_json::from_value(store::load_snapshot(&self.pool, &self.cfg.id).await.unwrap().expect("a snapshot").data).unwrap()
    }

    async fn generation(&self) -> u64 {
        store::instance(&self.pool, &self.cfg.id).await.unwrap().map_or(0, |i| i.generation)
    }

    async fn events(&self, kind: &str) -> Vec<EventRow> {
        let all = store::events(&self.pool, Some(&self.cfg.id), 1_000).await.unwrap();
        all.into_iter().filter(|e| e.kind == kind).collect()
    }

    async fn alerts(&self) -> Vec<String> {
        let sql = "SELECT message FROM alerts WHERE symbol = $1 ORDER BY ts";
        sqlx::query_scalar(sql).bind(&self.cfg.id).fetch_all(&self.pool).await.unwrap()
    }

    async fn clear_kill(&self) {
        store::set_kill(&self.pool, &self.cfg.id, None, wall()).await.unwrap();
    }

    async fn sql(&self, sql: &str) {
        let done = sqlx::query(sql).bind(store::account_id(&self.cfg.id)).execute(&self.pool).await.unwrap();
        assert!(done.rows_affected() > 0, "{sql}");
    }

    /// What must hold after every test: the position is the sum of the fills,
    /// and no order got more than it asked for.
    async fn audit(&self) {
        let account = store::account_id(&self.cfg.id);
        let off: Vec<(String,)> = sqlx::query_as(
            "SELECT COALESCE(p.instrument, f.instrument) || ': ' || COALESCE(p.qty, 0) || ' <> ' || COALESCE(f.qty, 0) \
             FROM (SELECT * FROM tm_positions WHERE account = $1) p FULL JOIN \
             (SELECT instrument, SUM(CASE side WHEN 'BUY' THEN qty ELSE -qty END) AS qty FROM tm_fills WHERE account = $1 GROUP BY 1) f \
             USING (instrument) WHERE COALESCE(p.qty, 0) <> COALESCE(f.qty, 0)",
        )
        .bind(&account)
        .fetch_all(&self.pool)
        .await
        .unwrap();
        assert!(off.is_empty(), "position and fills differ: {off:?}");
        let off: Vec<(String,)> = sqlx::query_as(
            "SELECT f.client_id FROM (SELECT client_id, SUM(qty) AS qty FROM tm_fills WHERE account = $1 GROUP BY 1) f \
             LEFT JOIN tm_orders o ON o.account = $1 AND o.client_id = f.client_id \
             WHERE o.client_id IS NULL OR o.filled_qty <> f.qty OR f.qty > (o.request->>'qty')::numeric",
        )
        .bind(&account)
        .fetch_all(&self.pool)
        .await
        .unwrap();
        assert!(off.is_empty(), "fills without their order: {off:?}");
    }
}

/// 5 bought at 100.1 with the retail taker fee, valued at `mid`.
fn equity_long_5(mid: Decimal) -> Decimal {
    dec!(10000) - dec!(0.25025) + dec!(5) * (mid - dec!(100.1))
}

const MID: Decimal = dec!(100.05);

// ---------------------------------------------------------------- the three stops of the plan

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_not_send_an_order_again_that_was_only_written_ahead() {
    let lab = Lab::new("ahead").await;
    let run = lab.boot().await;
    run.die(Trap::AfterWriteAhead, lab.market(Side::Buy, dec!(5)), MID).await;
    assert_eq!(lab.statuses().await, ["pending"]);

    let run = lab.boot().await;
    assert_eq!(run.generation, 2);
    assert_eq!(run.start().await, (Memory::default(), Decimal::ZERO, 0));
    run.quote(MID).await;
    let orders = lab.orders().await;
    assert_eq!((orders[0].0.as_str(), lab.fills().await), ("rejected", 0));
    assert!(orders[0].1.contains("never acknowledged"), "{orders:?}");

    // The new generation trades under new ids.
    run.trade(lab.market(Side::Buy, dec!(1)), MID).await;
    run.stop().await;
    assert_eq!(lab.statuses().await, ["rejected", "filled"]);
    assert_eq!((lab.qty().await, lab.fills().await), (dec!(1), 1));
    lab.audit().await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_go_on_with_the_position_of_a_fill_it_died_behind() {
    let lab = Lab::new("fill").await;
    let run = lab.boot().await;
    run.quote(MID).await;
    run.die(Trap::AfterFill, lab.market(Side::Buy, dec!(5)), MID).await;
    assert_eq!((lab.qty().await, lab.fills().await), (dec!(5), 1));
    assert_eq!(lab.saved().await.equity, dec!(10000), "the snapshot is older than the fill");

    let run = lab.boot().await;
    assert_eq!(run.start().await.1, dec!(5), "the strategy sees its position at once");
    run.quote(MID).await;
    assert_eq!((lab.statuses().await, lab.fills().await), (vec!["filled".to_owned()], 1), "nothing sent or filled twice");
    run.trade(NewOrder { reduce_only: true, ..lab.market(Side::Sell, dec!(5)) }, MID).await;
    run.stop().await;
    assert_eq!((lab.qty().await, lab.fills().await), (dec!(0), 2));
    // Bought at 100.1, sold at 100.0, two fees: the money adds up over both runs.
    assert_eq!(lab.saved().await.equity, dec!(10000) - dec!(0.5) - dec!(0.25025) - dec!(0.25));
    lab.boot().await.stop().await;
    lab.audit().await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_send_nothing_in_the_warmup_and_survive_a_stop_in_it() {
    let mut lab = Lab::new("warm").await;
    let run = lab.boot().await;
    run.trade(lab.market(Side::Buy, dec!(5)), MID).await;
    run.stop().await;
    let before = (lab.statuses().await, lab.generation().await, lab.saved().await);
    pass(10 * 60_000);
    lab.record_history(120).await;
    lab.cfg.warmup_mins = 2;

    // Wants an order at every book, and is stopped half way.
    let shared = Shared::default();
    hub(&shared).greedy = Some(lab.limit(Side::Buy, dec!(1), dec!(99.9)));
    let from = wall() - chrono::Duration::minutes(2);
    let mut warmup = Warmup::new(&lab.cfg, lab.account(), Box::new(lab.puppet(&shared)), from).unwrap();
    warmup.run(lab.history(from, from + chrono::Duration::minutes(1)).await).await.unwrap();
    drop(warmup);
    assert!(hub(&shared).muted > 30, "{} orders muted", hub(&shared).muted);
    assert_eq!((lab.statuses().await, lab.generation().await, lab.saved().await), before, "no trace of it");

    let shared = Shared::default();
    hub(&shared).greedy = Some(lab.limit(Side::Buy, dec!(1), dec!(99.9)));
    let run = lab.boot_with(Arc::clone(&shared)).await.unwrap();
    run.sync().await;
    assert!(hub(&shared).muted > 100, "{} orders muted", hub(&shared).muted);
    let starts = hub(&shared).starts.clone();
    assert_eq!(starts[0], (Memory::default(), Decimal::ZERO, 0), "the warmup starts flat");
    assert_eq!((starts[1].0.fills, starts[1].1), (1, dec!(5)), "the snapshot wins, then it trades");
    assert_eq!(lab.statuses().await, before.0, "no order of the warmup");
    // The first live book does what the warmup must not.
    run.quote(MID).await;
    assert_eq!(lab.orders().await.len(), before.0.len() + 1);
    run.crash().await;
    lab.audit().await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_start_a_new_instance_with_what_the_warmup_taught_it() {
    let mut lab = Lab::new("warm-new").await;
    lab.record_history(60).await;
    lab.cfg.warmup_mins = 2;
    let run = lab.boot().await;
    assert!(run.start().await.0.books >= 59, "{:?}", run.start().await);
    run.stop().await;
}

// ---------------------------------------------------------------- orders

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_keep_a_resting_order_over_a_short_break_and_fill_it_once() {
    let lab = Lab::new("rest").await;
    let run = lab.boot().await;
    run.trade(lab.limit(Side::Buy, dec!(2), dec!(99.9)), MID).await;
    run.trade(lab.market(Side::Buy, dec!(1)), MID).await;
    // Through our price: fills a part.
    run.print(dec!(99.8), dec!(0.5));
    run.sync().await;
    assert_eq!((lab.statuses().await, lab.qty().await), (vec!["partially_filled".to_owned(), "filled".into()], dec!(1.5)));
    run.crash().await;

    pass(2_000);
    let run = lab.boot().await;
    let (_, qty, open) = run.start().await;
    assert_eq!((qty, open), (dec!(1.5), 1));
    run.quote(MID).await;
    run.print(dec!(99.8), dec!(100));
    run.sync().await;
    assert_eq!((lab.statuses().await, lab.qty().await), (vec!["filled".to_owned(), "filled".into()], dec!(3)), "the rest, under the same id");
    run.print(dec!(99.8), dec!(100));
    run.sync().await;
    assert_eq!(lab.fills().await, 3);
    run.stop().await;
    lab.audit().await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_cancel_a_resting_order_after_a_long_break() {
    let lab = Lab::new("long").await;
    let run = lab.boot().await;
    run.trade(lab.limit(Side::Buy, dec!(2), dec!(99.9)), MID).await;
    run.crash().await;
    pass(60_000);
    let run = lab.boot().await;
    assert_eq!(run.start().await.2, 0);
    run.quote(MID).await;
    run.print(dec!(99.8), dec!(100));
    run.stop().await;
    let orders = lab.orders().await;
    assert_eq!((orders.len(), orders[0].0.as_str(), lab.fills().await), (1, "cancelled", 0));
    assert!(orders[0].1.contains("the host was down for 6"), "{orders:?}");
    lab.audit().await;
}

// ---------------------------------------------------------------- money and limits

/// F3-V01: the second start of a day began with the deposit and left the first
/// start equity in `tm_risk_days`.
#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_measure_the_day_and_the_drawdown_as_if_it_had_never_stopped() {
    let mut lab = Lab::new("day").await;
    lab.cfg.limits.daily_loss_pct = dec!(0.002);
    lab.cfg.limits.max_drawdown_pct = dec!(0.02);
    lab.cfg.on_kill = KillPolicy::Hold;
    let run = lab.boot().await;
    run.trade(lab.market(Side::Buy, dec!(5)), MID).await;
    run.quote(dec!(140.05)).await;
    run.quote(dec!(100.15)).await;
    run.stop().await;
    let (day, saved) = (lab.day().await, lab.saved().await);
    assert_eq!((day.start_equity, day.lock), (dec!(10000), None));
    assert_eq!((saved.equity, saved.peak_equity), (equity_long_5(dec!(100.15)), equity_long_5(dec!(140.05))));

    pass(HOUR);
    let run = lab.boot().await;
    run.sync().await;
    let now = lab.saved().await;
    assert_eq!((now.equity, now.peak_equity), (saved.equity, saved.peak_equity), "before the first quote");
    assert_eq!(lab.day().await.start_equity, dec!(10000));
    // 19.75 below the start of the day, whose limit is 20. And 219.25 below the peak,
    // whose 2 % are 203.99.
    run.quote(dec!(96.2)).await;
    run.stop().await;
    assert!(lab.saved().await.drawdown_kill, "measured from the peak of the first run");
    assert_eq!(lab.day().await.lock, None);
    lab.audit().await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_lock_the_day_at_the_limit_of_its_first_start() {
    let mut lab = Lab::new("lock").await;
    lab.cfg.limits.daily_loss_pct = dec!(0.002);
    let run = lab.boot().await;
    run.trade(lab.market(Side::Buy, dec!(5)), MID).await;
    run.quote(dec!(97.05)).await;
    run.stop().await;
    assert_eq!(lab.day().await.lock, None, "-15.50025");

    pass(HOUR);
    let run = lab.boot().await;
    // -20.50025 since the first start, -5 since this one.
    run.quote(dec!(96.05)).await;
    run.stop().await;
    let day = lab.day().await;
    assert!(day.lock.as_ref().is_some_and(|l| l.reason.contains("daily loss -20.50")), "{day:?}");
    assert_eq!(day.start_equity, dec!(10000));
    assert!(lab.refusal().await.contains("locked until"), "and the next start waits for midnight");
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_begin_a_new_day_with_the_last_known_equity() {
    let lab = Lab::new("midnight").await;
    let run = lab.boot().await;
    run.trade(lab.market(Side::Buy, dec!(5)), MID).await;
    run.quote(dec!(120.05)).await;
    run.stop().await;
    pass(24 * HOUR);
    let run = lab.boot().await;
    run.sync().await;
    assert_eq!(lab.day().await.start_equity, equity_long_5(dec!(120.05)), "not the entry price, not the deposit");
    run.stop().await;
    // It held a position over a settlement nobody told it the rate of.
    let missed = lab.events("funding_unknown").await;
    assert_eq!(missed.len(), 1, "{missed:?}");
    assert_eq!((&missed[0].detail["qty"], missed[0].generation), (&json!("5"), Some(2)));
    lab.audit().await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_start_over_from_the_equity_after_a_cleared_drawdown() {
    let mut lab = Lab::new("cleared").await;
    (lab.cfg.limits.max_drawdown_pct, lab.cfg.limits.daily_loss_pct) = (dec!(0.01), dec!(0.5));
    lab.cfg.on_kill = KillPolicy::Hold;
    let run = lab.boot().await;
    run.trade(lab.market(Side::Buy, dec!(5)), MID).await;
    run.quote(dec!(79.05)).await;
    run.stop().await;
    let saved = lab.saved().await;
    assert!(saved.drawdown_kill && saved.peak_equity == dec!(10000));

    // The owner cleared it, or `admit` would refuse.
    let run = lab.boot().await;
    run.quote(dec!(79.05)).await;
    run.stop().await;
    let saved = lab.saved().await;
    assert_eq!((saved.drawdown_kill, saved.peak_equity), (false, equity_long_5(dec!(79.05))), "or clearing it would be impossible");
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_take_a_new_deposit_for_neither_profit_nor_loss() {
    let mut lab = Lab::new("deposit").await;
    let run = lab.boot().await;
    run.trade(lab.market(Side::Buy, dec!(5)), MID).await;
    run.quote(dec!(110.05)).await;
    run.quote(MID).await;
    run.stop().await;
    let before = lab.saved().await;

    lab.cfg.deposit = dec!(4000);
    for _ in 0..2 {
        let run = lab.boot().await;
        run.quote(MID).await;
        run.stop().await;
        let after = lab.saved().await;
        assert_eq!(after.equity, before.equity - dec!(6000));
        assert_eq!(after.peak_equity, before.peak_equity - dec!(6000));
        assert_eq!(lab.day().await.start_equity, dec!(4000), "also in the table");
    }
}

/// A crash loses at most the snapshot interval.
#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_store_a_snapshot_every_ten_seconds() {
    let lab = Lab::new("every").await;
    let run = lab.boot().await;
    // As `trade`; the fill, and with it the last snapshot, comes after `from`.
    hub(&run.hub).orders.push_back(lab.market(Side::Buy, dec!(5)));
    run.quote(MID).await;
    let from = tokio::time::Instant::now();
    run.quote(MID).await;
    run.quote(dec!(130.05)).await;
    let peak = equity_long_5(dec!(130.05));
    assert_ne!(lab.saved().await.peak_equity, peak, "a price alone does not store one");
    // What a slow disk took so far counts: at most 9 s since the snapshot, then more than 10.
    let took = from.elapsed();
    let left = Duration::from_secs(9).checked_sub(took).expect("one fill took more than 9 s");
    for (secs, wait, stored) in [(9, left, false), (11, Duration::from_secs(2) + took, true)] {
        tokio::time::pause();
        tokio::time::advance(wait).await;
        tokio::time::resume();
        run.sync().await;
        // The snapshot is stored after the print that answers.
        run.sync().await;
        assert_eq!(lab.saved().await.peak_equity == peak, stored, "after {secs} s");
    }
    run.crash().await;
    let run = lab.boot().await;
    run.stop().await;
    assert_eq!(lab.saved().await.peak_equity, peak);
}

// ---------------------------------------------------------------- what is not repaired

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_stay_stopped_with_one_alert_when_the_position_is_not_its_fills() {
    let alter = "UPDATE tm_fills SET qty = qty + 0.001 WHERE account = $1";
    let damages = [
        (alter, "position of"),
        ("UPDATE tm_fills SET fee = fee + 0.01 WHERE account = $1", "fees of"),
        ("UPDATE tm_fills SET price = price + 0.1 WHERE account = $1", "realized of"),
        ("DELETE FROM tm_fills WHERE account = $1", "position of"),
        ("DELETE FROM tm_positions WHERE account = $1", "position of"),
    ];
    for (n, (damage, why)) in damages.into_iter().enumerate() {
        let lab = Lab::new(&format!("bad{n}")).await;
        let run = lab.boot().await;
        run.trade(lab.market(Side::Buy, dec!(5)), MID).await;
        run.stop().await;
        lab.sql(damage).await;
        let before = (lab.stored().await, lab.saved().await, lab.statuses().await);

        let refusal = lab.refusal().await;
        assert!(refusal.contains("not restored") && refusal.contains(why), "{n}: {refusal}");
        assert_eq!(lab.alerts().await.len(), 1, "{n}");
        assert_eq!(lab.generation().await, 1, "{n}: no new generation");
        let after = (lab.stored().await, lab.saved().await, lab.statuses().await);
        assert_eq!(format!("{after:?}"), format!("{before:?}"), "{n}: nothing repaired");

        // Killed until somebody looks at it; looking away does not help, and it
        // does not close what nobody can be sure of.
        let again = lab.refusal().await;
        assert!(again.contains("not admitted") || again.contains(why), "{n}: {again}");
        assert_eq!(lab.generation().await, 1, "{n}");
        assert_eq!(lab.alerts().await.len(), 1, "{n}: one alert, not one per start");
        lab.clear_kill().await;
        assert!(lab.refusal().await.contains(why), "{n}");
    }
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_not_use_a_snapshot_of_another_version() {
    let lab = Lab::new("version").await;
    let run = lab.boot().await;
    run.trade(lab.market(Side::Buy, dec!(5)), MID).await;
    run.stop().await;
    let other = "UPDATE st_snapshots SET data = jsonb_set(data, '{version}', '99') WHERE 'st:' || instance = $1";
    lab.sql(other).await;
    let refusal = lab.refusal().await;
    assert!(refusal.contains("version 99") && refusal.contains("st_snapshots"), "{refusal}");
    assert_eq!(lab.generation().await, 1);

    // The way out that the message names. The account itself is not lost.
    lab.clear_kill().await;
    lab.sql("DELETE FROM st_snapshots WHERE 'st:' || instance = $1").await;
    let run = lab.boot().await;
    assert_eq!(run.start().await, (Memory::default(), dec!(5), 0));
    run.trade(NewOrder { reduce_only: true, ..lab.market(Side::Sell, dec!(5)) }, MID).await;
    run.stop().await;

    // Flat: a new version just starts without it.
    lab.sql(other).await;
    let run = lab.boot().await;
    assert_eq!(run.start().await, (Memory::default(), Decimal::ZERO, 0));
    run.stop().await;
    lab.audit().await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_stay_stopped_when_the_strategy_refuses_its_snapshot() {
    let lab = Lab::new("refuse").await;
    lab.boot().await.stop().await;
    lab.sql("UPDATE st_snapshots SET data = jsonb_set(data, '{state}', '\"nonsense\"') WHERE 'st:' || instance = $1").await;
    let refusal = lab.refusal().await;
    assert!(refusal.contains("does not take its snapshot"), "{refusal}");
    assert_eq!((lab.alerts().await.len(), lab.generation().await), (1, 1));
}

/// Until F3-11 a start emptied the positions and kept the fills.
#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_count_fills_only_since_the_last_reset_of_the_old_host() {
    let lab = Lab::new("reset").await;
    let run = lab.boot().await;
    run.trade(lab.market(Side::Buy, dec!(5)), MID).await;
    run.stop().await;
    lab.sql("UPDATE tm_positions SET qty = 0, avg_entry = 0, realized = 0, fees = 0, funding = 0 WHERE account = $1").await;
    assert!(lab.refusal().await.contains("position of"), "without the event it is a mismatch");
    lab.clear_kill().await;

    let generation = store::bump_generation(&lab.pool, &lab.cfg.id, wall()).await.unwrap();
    let (instance, kind) = (Some(lab.cfg.id.clone()), "reset".into());
    let row = EventRow { instance, generation: Some(generation), ts: wall(), kind, detail: json!({}) };
    store::log_event(&lab.pool, &row).await.unwrap();
    let run = lab.boot().await;
    run.trade(lab.market(Side::Buy, dec!(2)), MID).await;
    run.stop().await;
    let run = lab.boot().await;
    assert_eq!(run.start().await.1, dec!(2));
    run.stop().await;
}

/// The strategy state belongs to the run that wrote it last.
#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_give_the_strategy_its_last_state_back() {
    let lab = Lab::new("state").await;
    let run = lab.boot().await;
    assert_eq!(run.start().await.0, Memory::default());
    run.trade(lab.market(Side::Buy, dec!(1)), MID).await;
    run.quote(MID).await;
    run.stop().await;
    let run = lab.boot().await;
    assert_eq!(run.start().await.0, Memory { fills: 1, books: 3 }, "as of the stop, not of the last execution");
    run.trade(lab.market(Side::Buy, dec!(1)), MID).await;
    run.crash().await;
    let run = lab.boot().await;
    assert_eq!(run.start().await.0, Memory { fills: 2, books: 5 });
    assert_eq!(run.generation, 3);
    let log = lab.events("restore").await;
    assert_eq!(log.len(), 3);
    assert_eq!(log[0].detail["start"]["positions"].as_array().map(Vec::len), Some(1), "enough to replay the run from");
    run.stop().await;
    let statuses = lab.statuses().await;
    assert!(statuses.iter().all(|s| s == "filled"), "{statuses:?}");
    lab.audit().await;
}

// ---------------------------------------------------------------- killed with a position

impl Lab {
    /// Bought 5 in the first run, then killed while the host was down.
    async fn killed(name: &str, policy: KillPolicy) -> Self {
        let mut lab = Self::new(name).await;
        lab.cfg.on_kill = policy;
        let run = lab.boot().await;
        run.trade(lab.market(Side::Buy, dec!(5)), MID).await;
        run.stop().await;
        lab.kill().await;
        pass(60_000);
        lab
    }

    async fn kill(&self) {
        store::set_kill(&self.pool, &self.cfg.id, Some("test"), wall()).await.unwrap();
    }

    async fn is_killed(&self) -> bool {
        store::instance(&self.pool, &self.cfg.id).await.unwrap().unwrap().kill.is_some()
    }
}

impl Run {
    /// Returns when `n` books are handled and stored. The strategy is silent, so there is nobody to answer
    /// [`Run::sync`]; the clock of the status tells. It is published once a second, by further books.
    async fn books(&self, n: usize, mid: Decimal) {
        for _ in 0..n {
            self.book(mid);
        }
        let last = wall();
        let handled = async {
            while self.handle.status.borrow().clock.is_none_or(|at| at < last) {
                tokio::time::sleep(Duration::from_millis(60)).await;
                self.book(mid);
            }
        };
        let done = timeout(PATIENCE, handled).await;
        done.unwrap_or_else(|_| panic!("the runner hangs: {:?}", self.handle.status.borrow()));
    }
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_only_close_a_killed_position_and_trade_again_once_cleared() {
    let lab = Lab::killed("close", KillPolicy::Flatten).await;
    let before = lab.saved().await;
    let shared = Shared::default();
    hub(&shared).greedy = Some(lab.market(Side::Buy, dec!(1)));
    let run = lab.boot_with(Arc::clone(&shared)).await.unwrap();
    assert_eq!(run.generation, 2);
    run.books(6, MID).await;
    assert_eq!(run.handle.status.borrow().state, "stopped", "{:?}", run.handle.status.borrow());
    run.stop().await;
    assert_eq!((lab.qty().await, lab.fills().await, lab.statuses().await.len()), (Decimal::ZERO, 2, 2));
    assert!(hub(&shared).starts.is_empty(), "the strategy is never called");
    assert!(lab.is_killed().await, "nothing here clears a kill");
    assert_eq!(lab.saved().await.state, before.state);
    assert!(lab.refusal().await.contains("not admitted"), "flat and killed: does not start");

    lab.clear_kill().await;
    let run = lab.boot().await;
    let (memory, qty, orders) = run.start().await;
    assert_eq!((memory.fills, qty, orders), (1, Decimal::ZERO, 0), "with the state of the run before");
    run.stop().await;
    lab.audit().await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_not_close_twice_when_it_dies_while_closing() {
    for trap in [Trap::AfterWriteAhead, Trap::AfterFill] {
        let lab = Lab::killed(if trap == Trap::AfterFill { "twice-f" } else { "twice-w" }, KillPolicy::Flatten).await;
        let run = lab.boot().await;
        *run.trap.lock().unwrap() = Some(trap);
        // It hangs in the trap, so these are never all handled.
        for _ in 0..3 {
            run.book(MID);
        }
        timeout(PATIENCE, run.reached.notified()).await.expect("never got there");
        run.crash().await;
        let closed = trap == Trap::AfterFill;
        assert_eq!(lab.qty().await, if closed { Decimal::ZERO } else { dec!(5) });
        if closed {
            assert!(lab.refusal().await.contains("not admitted"), "nothing is left to close");
        } else {
            let run = lab.boot().await;
            run.books(6, MID).await;
            run.stop().await;
            assert_eq!(lab.statuses().await, ["filled", "rejected", "filled"], "the order in flight ended first");
        }
        assert_eq!((lab.qty().await, lab.fills().await), (Decimal::ZERO, 2), "{trap:?}");
        assert!(lab.is_killed().await);
        lab.audit().await;
    }
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_value_a_held_position_and_close_it_once_the_policy_says_so() {
    let mut lab = Lab::killed("hold", KillPolicy::Hold).await;
    let run = lab.boot().await;
    run.books(4, dec!(110.05)).await;
    let status = Arc::clone(&run.handle.status.borrow());
    run.stop().await;
    assert!(status.reason.as_deref().unwrap().contains("hold"), "{status:?}");
    assert_eq!((lab.qty().await, lab.saved().await.equity), (dec!(5), equity_long_5(dec!(110.05))));
    // The way out the RUNBOOK names.
    lab.cfg.on_kill = KillPolicy::Flatten;
    let run = lab.boot().await;
    run.books(6, MID).await;
    run.stop().await;
    assert_eq!((lab.qty().await, lab.is_killed().await), (Decimal::ZERO, true));
    lab.audit().await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_leave_a_killed_position_alone_that_the_owner_stopped() {
    let lab = Lab::killed("left", KillPolicy::Flatten).await;
    let held = restore::held(&lab.pool, &lab.cfg, wall()).await.unwrap().expect("holds 5");
    assert_eq!((held.positions[0].qty, held.gross, held.equity), (dec!(5), dec!(5) * MID, equity_long_5(MID)));
    store::set_desired(&lab.pool, &lab.cfg.id, store::DesiredState::Stopped, wall()).await.unwrap();
    assert!(lab.refusal().await.contains("not admitted"));
    store::set_desired(&lab.pool, &lab.cfg.id, store::DesiredState::Running, wall()).await.unwrap();
    store::set_lifecycle(&lab.pool, &lab.cfg.id, store::Lifecycle::Retired, wall()).await.unwrap();
    assert!(lab.refusal().await.contains("not admitted"));
    assert_eq!((lab.generation().await, lab.qty().await), (1, dec!(5)));
    // Locked for the day is no kill either.
    let lab = Lab::new("left-day").await;
    let run = lab.boot().await;
    run.trade(lab.market(Side::Buy, dec!(5)), MID).await;
    run.stop().await;
    lab.sql("UPDATE tm_risk_days SET lock_reason = 'test', locked_at = now() WHERE account = $1").await;
    assert!(lab.refusal().await.contains("not admitted: locked until"));
    assert_eq!(lab.qty().await, dec!(5));
}

/// Last point of the equity curve and the stats in it.
async fn last_point(lab: &Lab) -> (EquityPoint, Report) {
    let point = store::equity(&lab.pool, &lab.cfg.id, DateTime::UNIX_EPOCH, 1).await.unwrap().pop().expect("a point");
    let report = serde_json::from_value(point.detail.clone()).unwrap();
    (point, report)
}

/// Every taker fill is 0.05 away from the mid; the host dies once and stops once.
#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_go_on_with_the_stats_after_a_restart() {
    let lab = Lab::new("stats").await;
    let run = lab.boot().await;
    run.trade(lab.market(Side::Buy, dec!(5)), MID).await;
    run.crash().await;
    let run = lab.boot().await;
    run.trade(lab.market(Side::Buy, dec!(1)), dec!(102.05)).await;
    run.stop().await;
    let (_, middle) = last_point(&lab).await;
    assert_eq!((middle.orders, middle.fills, middle.spread), (2, 2, dec!(-0.30)));
    assert_eq!(middle.inventory, dec!(10), "5 held from 100.05 to 102.05, across the crash");

    let run = lab.boot().await;
    run.trade(NewOrder { reduce_only: true, ..lab.market(Side::Sell, dec!(6)) }, dec!(101.05)).await;
    run.stop().await;
    let (point, end) = last_point(&lab).await;
    assert_eq!((end.orders, end.fills, end.spread, end.inventory), (3, 3, dec!(-0.60), dec!(4)));
    assert_eq!((end.unattributed, end.spread + end.inventory - end.fees), (Decimal::ZERO, end.pnl));
    assert_eq!((point.equity, point.equity_retail), (lab.cfg.deposit + end.pnl, Some(point.equity)));
    assert_eq!(lab.saved().await.stats.map(|s| s.fills), Some(3));
    lab.audit().await;
}

/// The first start of the build that brought the stats.
#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_restore_a_snapshot_from_before_the_stats() {
    let lab = Lab::new("old").await;
    let run = lab.boot().await;
    run.trade(lab.market(Side::Buy, dec!(5)), MID).await;
    run.stop().await;
    let (before, _) = last_point(&lab).await;
    lab.sql("UPDATE st_snapshots SET data = data - 'stats' WHERE data ? 'stats' AND 'st:' || instance = $1").await;

    let run = lab.boot().await;
    assert_eq!(run.start().await.1, dec!(5));
    run.trade(NewOrder { reduce_only: true, ..lab.market(Side::Sell, dec!(5)) }, MID).await;
    run.stop().await;
    let (_, end) = last_point(&lab).await;
    assert_eq!((end.fills, end.spread), (1, dec!(-0.25)), "only what this build saw");
    assert_eq!(end.unattributed, before.equity - lab.cfg.deposit + before.fees, "the rest is named, not hidden");
    assert_eq!(end.spread + end.inventory - end.fees + end.unattributed, end.pnl);
    lab.audit().await;
}

/// F3-35: an order rests while more younger orders end than the engine keeps,
/// then its last fill closes it. Its row must follow, and the next run restores.
#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_store_the_last_fill_of_an_order_older_than_the_retained_ones() {
    const YOUNGER: usize = 201;
    let lab = Lab::new("retained").await;
    let run = lab.boot().await;
    run.trade(lab.limit(Side::Buy, dec!(1), dec!(99.9)), MID).await;
    run.print(dec!(99.8), dec!(0.4));
    run.sync().await;
    assert_eq!(lab.statuses().await, ["partially_filled"]);
    // Each one arrives, does not cross and ends at once.
    let gone = NewOrder { tif: Tif::Ioc, ..lab.limit(Side::Buy, dec!(0.1), dec!(99.5)) };
    hub(&run.hub).orders.extend(std::iter::repeat_n(gone, YOUNGER));
    for _ in 0..=YOUNGER {
        run.quote(MID).await;
    }
    run.print(dec!(99.8), dec!(0.6));
    run.sync().await;
    let statuses = lab.statuses().await;
    assert_eq!(statuses.len(), YOUNGER + 1);
    assert_eq!(statuses[0], "filled", "the row of the resting order follows its last fill");
    assert!(statuses[1..].iter().all(|s| s == "cancelled"), "{statuses:?}");
    assert!(lab.events("lost_order_view").await.is_empty());
    run.stop().await;
    lab.audit().await;

    let run = lab.boot().await;
    assert_eq!(run.start().await.1, dec!(1), "restored with the whole fill");
    run.stop().await;
    assert!(lab.alerts().await.is_empty());
    lab.audit().await;
}
