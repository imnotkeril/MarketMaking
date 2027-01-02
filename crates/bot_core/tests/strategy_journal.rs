//! The write-ahead journal of the strategy host (F3-30) against a real
//! database: the host dies after the append and before the order executes, or
//! after it executed and before its row reached the database; the next start
//! must store, close and never send again what the journal holds, with exactly
//! one order per client id. An unwritable journal refuses new orders while
//! cancels still land; a journal that disagrees with the database stops the
//! start.
//!
//! A scratch `TimescaleDB` with every migration, never the main one:
//! `ST_TEST_DATABASE_URL=... cargo test -p bot_core --test strategy_journal --
//! --include-ignored --test-threads=1`

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bot_core::platform::account::Account;
use bot_core::platform::runtime::core::{build_account, InputKind};
use bot_core::platform::runtime::health::Health;
use bot_core::platform::runtime::host::{launch, Handle, HostClock, Msg, PgStorage, Planned, Spec, Storage, Wants, Write};
use bot_core::platform::runtime::journal::{self, IntentSink, Journal, JournalStorage, PgSink};
use bot_core::platform::runtime::kill::{Desk, Halts, Notifier, PgLedger};
use bot_core::platform::runtime::portfolio::{HostLimits, Portfolio};
use bot_core::platform::runtime::restore::{self, Start, Way};
use bot_core::platform::runtime::store::{self, EventRow, IntentError};
use bot_core::platform::runtime::testkit::{self, schedules, t};
use bot_core::platform::runtime::{Ctx, Event, InstanceCfg, NewOrder, Strategy, StrategyMeta};
use bot_core::platform::strategies::probe;
use bot_core::platform::terminal::store as tm;
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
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
/// Every wait ends long before this, or the test fails.
const PATIENCE: Duration = Duration::from_secs(10);
const MID: Decimal = dec!(100.05);

// ---------------------------------------------------------------- wall clock

thread_local! {
    static START: Cell<Option<Instant>> = const { Cell::new(None) };
    static SHIFT: Cell<i64> = const { Cell::new(0) };
}

/// 08:00Z three days ago plus the time since [`Lab::new`] plus every [`pass`].
fn wall() -> DateTime<Utc> {
    let start = START.with(Cell::get).expect("a Lab first");
    t(SHIFT.with(Cell::get) + i64::try_from(start.elapsed().as_millis()).unwrap())
}

fn pass(ms: i64) {
    SHIFT.with(|s| s.set(s.get() + ms));
}

// ---------------------------------------------------------------- venue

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

/// What the strategy does at the next book.
#[derive(Debug, Clone)]
enum Do {
    Submit(NewOrder),
    /// Cancels every order it has open.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))] // only the Linux-only /dev/full test builds it
    CancelAll,
}

#[derive(Default)]
struct Hub {
    todo: VecDeque<Do>,
    syncs: VecDeque<oneshot::Sender<()>>,
    /// `(code, reason)` of every refusal.
    refused: Vec<(String, String)>,
    fills: usize,
    /// Open orders at each `on_start`.
    starts: Vec<usize>,
}

type Shared = Arc<Mutex<Hub>>;

fn hub(shared: &Shared) -> MutexGuard<'_, Hub> {
    shared.lock().unwrap()
}

struct Puppet {
    hub: Shared,
    filled: Arc<Notify>,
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
        hub(&self.hub).starts.push(ctx.open_orders().count());
    }

    fn on_event(&mut self, ev: &Event, ctx: &mut Ctx<'_>) {
        let mut hub = hub(&self.hub);
        match ev {
            Event::Market(MdEvent { payload: MdPayload::Book(_), .. }) => match hub.todo.pop_front() {
                Some(Do::Submit(order)) => {
                    ctx.submit(order);
                }
                Some(Do::CancelAll) => {
                    let open: Vec<String> = ctx.open_orders().map(|o| o.req.client_id.clone()).collect();
                    for id in open {
                        ctx.cancel(id);
                    }
                }
                None => {}
            },
            Event::Market(MdEvent { payload: MdPayload::Trade(p), .. }) if p.qty.is_zero() => {
                if let Some(done) = hub.syncs.pop_front() {
                    done.send(()).unwrap();
                }
            }
            Event::Exec(e) if matches!(e.kind, ExecKind::Fill(_)) => {
                hub.fills += 1;
                self.filled.notify_one();
            }
            Event::Refused { code, reason, .. } => hub.refused.push((code.clone(), reason.clone())),
            _ => {}
        }
    }

    fn on_stop(&mut self, _ctx: &mut Ctx<'_>) {}

    fn snapshot(&self) -> Value {
        json!({})
    }

    fn restore(&mut self, _snapshot: &Value) -> Result<(), String> {
        Ok(())
    }
}

// ---------------------------------------------------------------- traps

/// The background write of the intents; with `hold` it never ends.
struct Gate {
    pg: PgSink,
    hold: Arc<AtomicBool>,
}

#[async_trait]
impl IntentSink for Gate {
    async fn store(&self, orders: &[OrderRequest], at: DateTime<Utc>, retry: bool) -> Result<(), IntentError> {
        if self.hold.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        self.pg.store(orders, at, retry).await
    }
}

/// The journal storage; with `after_append` the runner hangs right after the
/// append, before the orders execute.
struct Dying {
    inner: JournalStorage,
    after_append: Arc<AtomicBool>,
    reached: Arc<Notify>,
}

#[async_trait]
impl Storage for Dying {
    async fn write_ahead(&mut self, orders: &[OrderRequest], now: DateTime<Utc>) -> Result<(), IntentError> {
        self.inner.write_ahead(orders, now).await?;
        if self.after_append.load(Ordering::SeqCst) {
            self.reached.notify_one();
            std::future::pending::<()>().await;
        }
        Ok(())
    }

    async fn save(&mut self, write: &Write, retry: bool) -> Result<(), String> {
        self.inner.save(write, retry).await
    }
    async fn settle(&mut self) -> Result<(), String> {
        self.inner.settle().await
    }

    fn sync(&mut self) {
        self.inner.sync();
    }
}

/// The database of the results; every `Exec` commit takes `slow_ms` (LAT-09d).
struct Sluggish {
    pg: PgStorage,
    slow_ms: Arc<AtomicU64>,
}

#[async_trait]
impl Storage for Sluggish {
    async fn write_ahead(&mut self, orders: &[OrderRequest], now: DateTime<Utc>) -> Result<(), IntentError> {
        self.pg.write_ahead(orders, now).await
    }

    async fn save(&mut self, write: &Write, retry: bool) -> Result<(), String> {
        let slow = self.slow_ms.load(Ordering::SeqCst);
        if slow > 0 && matches!(write, Write::Exec { .. }) {
            tokio::time::sleep(Duration::from_millis(slow)).await;
        }
        self.pg.save(write, retry).await
    }
}

// ---------------------------------------------------------------- one run

struct Run {
    id: InstrumentId,
    handle: Handle,
    task: tokio::task::JoinHandle<()>,
    clock: HostClock,
    hub: Shared,
    filled: Arc<Notify>,
    after_append: Arc<AtomicBool>,
    reached: Arc<Notify>,
    hold: Arc<AtomicBool>,
    slow_ms: Arc<AtomicU64>,
    generation: u64,
}

impl Run {
    fn send(&self, payload: MdPayload) {
        pass(100);
        let now = wall();
        let event = MdEvent { instrument: self.id.clone(), ts_exchange: now, ts_local: now, payload };
        self.handle.route.send(&Msg { at: now, mono: self.clock.mono(), event: Some(Arc::new(event)) });
    }

    fn book(&self, mid: Decimal) {
        let side = |price| vec![Level::new(price, dec!(50))];
        self.send(MdPayload::Book(BookSnapshot { bids: side(mid - dec!(0.05)), asks: side(mid + dec!(0.05)), sequence: None }));
    }

    fn print(&self, price: Decimal, qty: Decimal) {
        self.send(MdPayload::Trade(TradePrint { price, qty, aggressor: Side::Sell, trade_id: "1".into() }));
    }

    /// Returns when everything sent so far is handled.
    async fn sync(&self) {
        let (tx, rx) = oneshot::channel();
        hub(&self.hub).syncs.push_back(tx);
        self.print(dec!(100), Decimal::ZERO);
        timeout(PATIENCE, rx).await.expect("the runner hangs").unwrap();
    }

    async fn quote(&self, mid: Decimal) {
        self.book(mid);
        self.sync().await;
    }

    /// The strategy does `what` at the next book; one more book lets it arrive.
    async fn act(&self, what: Do, mid: Decimal) {
        hub(&self.hub).todo.push_back(what);
        self.book(mid);
        self.quote(mid).await;
    }

    async fn crash(self) {
        self.task.abort();
        assert!(self.task.await.unwrap_err().is_cancelled());
    }

    async fn stop(self) {
        self.handle.control.send(InputKind::Stop).await.unwrap();
        for _ in 0..3 {
            self.print(dec!(100), Decimal::ZERO);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        timeout(PATIENCE, self.task).await.expect("does not stop").unwrap();
        assert_eq!(self.handle.status.borrow().lags, 0, "the runner dropped its queue, so the test did not run as written");
    }
}

// ---------------------------------------------------------------- instance over many runs

struct Lab {
    pool: PgPool,
    cfg: InstanceCfg,
    instrument: Instrument,
    dir: PathBuf,
}

impl Lab {
    async fn new(name: &str) -> Self {
        START.with(|s| s.set(Some(Instant::now())));
        SHIFT.with(|s| s.set((Utc::now().date_naive() - t(0).date_naive()).num_days() * 24 * HOUR - 3 * 24 * HOUR));
        let url = std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL");
        let pool = PgPool::connect(&url).await.unwrap();
        let unique = Utc::now().timestamp_micros();
        let mut instrument = testkit::instrument();
        instrument.id.symbol = format!("J{unique}");
        let mut cfg = testkit::cfg(50);
        cfg.id = format!("{name}-{unique}");
        cfg.instruments = vec![instrument.id.clone()];
        // A slow disk is not a stale book (F3-40).
        cfg.stale_ms = 30_000;
        cfg.validate().unwrap();
        let dir = std::env::temp_dir().join(format!("f330-{}", cfg.id));
        std::fs::create_dir_all(&dir).unwrap();
        Self { pool, cfg, instrument, dir }
    }

    fn account(&self) -> Account {
        build_account(&self.cfg, std::slice::from_ref(&self.instrument), schedules(), wall()).unwrap()
    }

    fn journal(&self) -> PathBuf {
        journal::path(&self.dir, &self.cfg.id)
    }

    /// The start of `bin/strategy_host.rs` with a journal; `file` is where the
    /// new run appends (the journal itself if `None`).
    async fn boot_at(&self, file: Option<&Path>) -> Result<Run, String> {
        self.start(file, true).await
    }

    /// Without `journaled` the host runs with no `journal:` configured.
    async fn start(&self, file: Option<&Path>, journaled: bool) -> Result<Run, String> {
        let halts = Halts::load(&self.pool, wall()).await.unwrap();
        let desk = Desk::new([self.cfg.id.clone()].into(), halts, Notifier::default(), wall);
        let only_close = match restore::way(&self.pool, &self.cfg, &desk, wall()).await.unwrap() {
            Way::Trade => false,
            Way::Close { .. } => true,
            Way::Blocked(reason) => return Err(format!("not admitted: {reason}")),
        };
        let hub = Shared::default();
        let filled = Arc::new(Notify::new());
        let strategy = Box::new(Puppet { hub: Arc::clone(&hub), filled: Arc::clone(&filled), id: self.instrument.id.clone() });
        let path = self.journal();
        let configured = journaled.then_some(path.as_path());
        let begun =
            restore::begin_journaled(&self.pool, &self.cfg, self.account(), strategy, &desk, wall(), only_close, configured).await.unwrap();
        assert!(desk.flush(&mut PgLedger::new(&self.pool)).await);
        let Start { core, generation, state, closing } = begun?;

        let venue: Arc<dyn MarketData> = Arc::new(Venue(self.instrument.clone()));
        let sources = BTreeMap::from([(self.instrument.id.venue.clone(), venue)]);
        let clock = HostClock::new(wall);
        let (after_append, reached, hold) = (Arc::<AtomicBool>::default(), Arc::<Notify>::default(), Arc::<AtomicBool>::default());
        let gate = Gate { pg: PgSink::new(self.pool.clone(), &self.cfg.id), hold: Arc::clone(&hold) };
        let slow_ms = Arc::<AtomicU64>::default();
        let pg = Sluggish { pg: PgStorage::new(self.pool.clone(), &self.cfg.id, generation), slow_ms: Arc::clone(&slow_ms) };
        let storage: Box<dyn Storage> = if journaled {
            let file = Journal::create(file.unwrap_or(&path), 1 << 20, false);
            let inner = JournalStorage::new(file, Box::new(pg), Arc::new(gate), &self.cfg.id, generation);
            Box::new(Dying { inner, after_append: Arc::clone(&after_append), reached: Arc::clone(&reached) })
        } else {
            Box::new(pg)
        };
        let wants = Wants::from([(self.instrument.id.clone(), [Stream::Book, Stream::Trades].into())]);
        let (runner, handle) = launch(Spec {
            planned: Planned { cfg: self.cfg.clone(), wants },
            core,
            generation,
            stats: state.stats,
            closing,
            storage,
            capture: None,
            clock,
            queue: 1_024,
            portfolio: Portfolio::new(HostLimits { max_gross_usd: dec!(1_000_000), daily_loss_pct: Decimal::ONE }),
            desk,
            health: Health::new(sources, std::slice::from_ref(&self.instrument), 30_000),
        });
        let id = self.instrument.id.clone();
        let task = tokio::spawn(runner.run());
        Ok(Run { id, handle, task, clock, hub, filled, after_append, reached, hold, slow_ms, generation })
    }

    async fn boot(&self) -> Run {
        self.boot_with(true).await
    }

    async fn boot_with(&self, journaled: bool) -> Run {
        let run = self.start(None, journaled).await.expect("starts");
        // The first book is the one the strategy starts on.
        run.sync().await;
        run
    }

    fn limit(&self, side: Side, qty: Decimal, price: Decimal) -> NewOrder {
        NewOrder { instrument: self.instrument.id.clone(), ..testkit::limit(side, qty, price) }
    }

    fn market(&self, side: Side, qty: Decimal) -> NewOrder {
        NewOrder { kind: OrderKind::Market, tif: Tif::Ioc, ..self.limit(side, qty, dec!(1)) }
    }

    /// `(client id, status, reason)` of every order, oldest first.
    async fn orders(&self) -> Vec<(String, String, String)> {
        sqlx::query_as(
            "SELECT client_id, status, COALESCE(reason, '') FROM tm_orders WHERE account = $1 ORDER BY created_at, client_id",
        )
        .bind(store::account_id(&self.cfg.id))
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    async fn statuses(&self) -> Vec<String> {
        self.orders().await.into_iter().map(|(_, s, _)| s).collect()
    }

    /// Waits until the statuses are `want`: results are stored in the background.
    async fn statuses_become(&self, want: &[&str]) {
        let until = Instant::now() + PATIENCE;
        loop {
            let now = self.statuses().await;
            if now == want {
                return;
            }
            assert!(Instant::now() < until, "statuses {now:?}, not {want:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn fills(&self) -> usize {
        tm::fills(&self.pool, &store::account_id(&self.cfg.id), DateTime::UNIX_EPOCH, 1_000).await.unwrap().len()
    }

    async fn qty(&self) -> Decimal {
        let stored = tm::load(&self.pool, &store::account_id(&self.cfg.id), wall().date_naive()).await.unwrap();
        stored.positions.first().map_or(Decimal::ZERO, |p| p.qty)
    }

    async fn events(&self, kind: &str) -> Vec<EventRow> {
        let all = store::events(&self.pool, Some(&self.cfg.id), 1_000).await.unwrap();
        all.into_iter().filter(|e| e.kind == kind).collect()
    }

    /// Waits until the database has `n` order rows.
    async fn rows(&self, n: usize) {
        let until = Instant::now() + PATIENCE;
        while self.orders().await.len() < n {
            assert!(Instant::now() < until, "{} order rows, not {n}", self.orders().await.len());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Client ids the journal holds.
    fn journaled(&self) -> Vec<String> {
        let contents = journal::read(&self.journal()).unwrap();
        contents.entries.iter().flat_map(|e| e.orders.iter().map(|o| o.client_id.clone())).collect()
    }

    /// Exactly one row per client id, every journaled order has its row, the
    /// position is the sum of the fills, no order got more than it asked for.
    async fn audit(&self) {
        let account = store::account_id(&self.cfg.id);
        let twice: Vec<(String,)> =
            sqlx::query_as("SELECT client_id FROM tm_orders WHERE account = $1 GROUP BY client_id HAVING COUNT(*) > 1")
                .bind(&account)
                .fetch_all(&self.pool)
                .await
                .unwrap();
        assert!(twice.is_empty(), "client ids used twice: {twice:?}");
        let ids: Vec<String> = self.orders().await.into_iter().map(|(id, _, _)| id).collect();
        let missing: Vec<String> = self.journaled().into_iter().filter(|id| !ids.contains(id)).collect();
        assert!(missing.is_empty(), "journaled without a row: {missing:?}");
        let off: Vec<(String,)> = sqlx::query_as(
            "SELECT COALESCE(p.instrument, f.instrument) FROM (SELECT * FROM tm_positions WHERE account = $1) p FULL JOIN \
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
        let twice: Vec<(String,)> = sqlx::query_as(
            "SELECT kind FROM st_events WHERE instance = $1 GROUP BY generation, ts, kind, detail::text HAVING COUNT(*) > 1",
        )
        .bind(&self.cfg.id)
        .fetch_all(&self.pool)
        .await
        .unwrap();
        assert!(twice.is_empty(), "events stored twice: {twice:?}");
    }

    /// The next run trades under new ids and every id has one order.
    async fn go_on(&self, before: &[&str]) {
        let run = self.boot().await;
        assert_eq!(run.generation, 2);
        run.act(Do::Submit(self.market(Side::Buy, dec!(1))), MID).await;
        run.stop().await;
        let mut want: Vec<&str> = before.to_vec();
        want.push("filled");
        assert_eq!(self.statuses().await, want);
        assert_eq!((self.qty().await, self.fills().await), (dec!(1), 1));
        let ids: Vec<String> = self.orders().await.into_iter().map(|(id, _, _)| id).collect();
        assert!(ids.last().unwrap().contains("-2-"), "a new generation, a new id: {ids:?}");
        self.audit().await;
    }
}

// ---------------------------------------------------------------- the two deaths of the plan

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_store_and_close_an_order_killed_between_its_append_and_its_execution() {
    let lab = Lab::new("append").await;
    let run = lab.boot().await;
    // Neither executed nor in the database: only the journal knows it.
    run.hold.store(true, Ordering::SeqCst);
    run.after_append.store(true, Ordering::SeqCst);
    hub(&run.hub).todo.push_back(Do::Submit(lab.market(Side::Buy, dec!(5))));
    run.book(MID);
    timeout(PATIENCE, run.reached.notified()).await.expect("never appended");
    run.crash().await;
    assert_eq!(lab.journaled().len(), 1);
    assert!(lab.orders().await.is_empty(), "the database write was held");

    lab.go_on(&["rejected"]).await;
    let orders = lab.orders().await;
    assert!(orders[0].2.contains("never acknowledged"), "{orders:?}");
    let recovered = lab.events("journal_recovered").await;
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].detail, json!({ "client_ids": [orders[0].0] }));
    assert_eq!(lab.fills().await, 1, "the journaled order never ran");
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_not_store_twice_an_order_whose_row_was_written_before_the_kill() {
    let lab = Lab::new("stored").await;
    let run = lab.boot().await;
    run.after_append.store(true, Ordering::SeqCst);
    hub(&run.hub).todo.push_back(Do::Submit(lab.market(Side::Buy, dec!(5))));
    run.book(MID);
    timeout(PATIENCE, run.reached.notified()).await.expect("never appended");
    // The background write lands, the order still does not execute.
    lab.rows(1).await;
    run.crash().await;
    assert_eq!(lab.statuses().await, ["pending"]);

    lab.go_on(&["rejected"]).await;
    assert!(lab.events("journal_recovered").await.is_empty(), "nothing was missing");
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_store_and_close_an_order_that_executed_before_its_database_write() {
    let lab = Lab::new("exec").await;
    let run = lab.boot().await;
    run.hold.store(true, Ordering::SeqCst);
    hub(&run.hub).todo.push_back(Do::Submit(lab.market(Side::Buy, dec!(5))));
    run.book(MID);
    run.book(MID);
    // Sent and filled at once: the journal was enough to execute.
    timeout(PATIENCE, run.filled.notified()).await.expect("never filled");
    run.crash().await;
    assert!(lab.orders().await.is_empty(), "the database write was held");
    assert_eq!(lab.journaled().len(), 1);

    // Its result was journaled before the crash (LAT-09e, G5): the next start
    // stores the fill after the row, and the order is never sent again.
    let run = lab.boot().await;
    assert_eq!(lab.statuses().await, ["filled"]);
    assert_eq!((lab.qty().await, lab.fills().await), (dec!(5), 1));
    run.act(Do::Submit(lab.market(Side::Buy, dec!(1))), MID).await;
    run.stop().await;
    assert_eq!(lab.statuses().await, ["filled", "filled"]);
    assert_eq!((lab.qty().await, lab.fills().await), (dec!(6), 2));
    lab.audit().await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_store_in_the_background_what_it_executed_at_once() {
    let lab = Lab::new("normal").await;
    let run = lab.boot().await;
    for _ in 0..5 {
        run.act(Do::Submit(lab.market(Side::Buy, dec!(1))), MID).await;
    }
    run.act(Do::Submit(lab.limit(Side::Buy, dec!(1), dec!(99.9))), MID).await;
    lab.statuses_become(&["filled", "filled", "filled", "filled", "filled", "open"]).await;
    // Only what the database may lack stays in the file: it starts over at the
    // first append after the database caught up (LAT-09d: the runner no longer
    // waits for that between two steps). The results after the last status
    // (its snapshot) are journaled too: give the writer time to store them.
    tokio::time::sleep(Duration::from_millis(300)).await;
    run.act(Do::Submit(lab.limit(Side::Buy, dec!(1), dec!(99.8))), MID).await;
    assert!(lab.journaled().len() <= 1, "{:?}", lab.journaled());
    lab.statuses_become(&["filled", "filled", "filled", "filled", "filled", "open", "open"]).await;
    run.stop().await;
    assert_eq!((lab.qty().await, lab.fills().await), (dec!(5), 5));
    lab.audit().await;
}

// ---------------------------------------------------------------- results off the loop (LAT-09d)

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_keep_taking_events_while_a_result_commit_is_slow() {
    let lab = Lab::new("slowres").await;
    let run = lab.boot().await;
    // Each commit of a result takes 0.5 s; under the 2 s that would refuse
    // orders, and 5 of them drain within the 5 s a stop waits.
    run.slow_ms.store(500, Ordering::SeqCst);
    let started = Instant::now();
    for _ in 0..5 {
        run.act(Do::Submit(lab.market(Side::Buy, dec!(1))), MID).await;
    }
    let took = started.elapsed();
    assert_eq!(hub(&run.hub).fills, 5, "every order executed: {:?}", hub(&run.hub).refused);
    assert!(took < Duration::from_millis(500), "the runner waited for a result commit: {took:?}");
    assert!(lab.fills().await < 5, "the results are still being stored");
    // Stored in order once the writer catches up, all before the stop ends.
    run.stop().await;
    assert_eq!(lab.statuses().await, ["filled"; 5]);
    assert_eq!((lab.qty().await, lab.fills().await), (dec!(5), 5));
    lab.audit().await;
}

// ---------------------------------------------------------------- crash-safe results (LAT-09e, G5)

/// A crash while the results writer lags: the executed order's results are
/// in the journal only.
async fn crash_with_results_in_the_journal_only(lab: &Lab) {
    let run = lab.boot().await;
    run.act(Do::Submit(lab.market(Side::Buy, dec!(1))), MID).await;
    lab.statuses_become(&["filled"]).await;
    run.slow_ms.store(1_500, Ordering::SeqCst);
    run.act(Do::Submit(lab.limit(Side::Buy, dec!(1), dec!(99.9))), MID).await;
    run.act(Do::Submit(lab.market(Side::Buy, dec!(2))), MID).await;
    assert_eq!(hub(&run.hub).fills, 2);
    lab.rows(3).await;
    run.crash().await;
    assert_eq!(lab.statuses().await, ["filled", "pending", "pending"]);
    assert_eq!(lab.fills().await, 1, "the later results were not stored before the crash");
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_store_after_a_crash_every_result_it_took_in_order_and_once() {
    let lab = Lab::new("lostres").await;
    crash_with_results_in_the_journal_only(&lab).await;

    // The next start stores the results the journal holds, after their rows,
    // the stored ones not again: the fill of the dead run is not lost.
    let run = lab.boot().await;
    assert_eq!((lab.qty().await, lab.fills().await), (dec!(3), 2));
    let statuses = lab.statuses().await;
    assert_eq!(statuses[2], "filled", "{statuses:?}");
    assert_ne!(statuses[1], "pending", "{statuses:?}");
    lab.audit().await;
    run.act(Do::Submit(lab.market(Side::Buy, dec!(1))), MID).await;
    run.stop().await;
    assert_eq!((lab.qty().await, lab.fills().await), (dec!(4), 3));
    lab.audit().await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_not_store_twice_the_results_stored_before_the_crash() {
    let lab = Lab::new("twice").await;
    let run = lab.boot().await;
    for _ in 0..3 {
        run.act(Do::Submit(lab.market(Side::Buy, dec!(1))), MID).await;
    }
    lab.statuses_become(&["filled", "filled", "filled"]).await;
    // Everything stored; the lines are still in the file.
    run.crash().await;
    assert!(!journal::read(&lab.journal()).unwrap().results.is_empty(), "the results are journaled");
    let events = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM st_events WHERE instance = $1")
        .bind(&lab.cfg.id)
        .fetch_one(&lab.pool)
        .await
        .unwrap();

    let run = lab.boot().await;
    assert_eq!((lab.qty().await, lab.fills().await), (dec!(3), 3));
    lab.audit().await;
    run.stop().await;
    let after = sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM st_events WHERE instance = $1 AND generation = 1")
        .bind(&lab.cfg.id)
        .fetch_one(&lab.pool)
        .await
        .unwrap();
    assert!(after <= events, "events of the dead run stored again: {after} > {events}");
    lab.audit().await;
}

// ---------------------------------------------------------------- journal switched off after an unclean stop (J-01)

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_recover_the_journal_of_an_unclean_stop_after_it_was_switched_off() {
    let lab = Lab::new("off").await;
    crash_with_results_in_the_journal_only(&lab).await;

    let run = lab.boot_with(false).await;
    assert_eq!((lab.qty().await, lab.fills().await), (dec!(3), 2));
    lab.audit().await;
    assert!(journal::read(&lab.journal()).unwrap().entries.is_empty(), "stored, so the file is emptied");
    run.act(Do::Submit(lab.market(Side::Buy, dec!(1))), MID).await;
    run.stop().await;
    assert_eq!((lab.qty().await, lab.fills().await), (dec!(4), 3));
    lab.audit().await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_refuse_to_start_when_the_journal_of_an_unclean_stop_is_gone() {
    let lab = Lab::new("gone").await;
    crash_with_results_in_the_journal_only(&lab).await;
    let away = lab.dir.with_extension("away");
    std::fs::rename(&lab.dir, &away).unwrap();

    let why = lab.start(None, false).await.err().expect("must not start");
    assert!(why.contains("journal") && why.contains("unclean stop"), "{why}");
    assert_eq!(lab.fills().await, 1, "nothing changed");
    let kept = journal::read(&journal::path(&away, &lab.cfg.id)).unwrap();
    assert!(!kept.results.is_empty(), "the journal is kept for the next start");
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_start_without_the_journal_after_a_clean_stop() {
    let lab = Lab::new("clean").await;
    let run = lab.boot().await;
    run.act(Do::Submit(lab.market(Side::Buy, dec!(1))), MID).await;
    run.stop().await;
    assert!(journal::read(&lab.journal()).unwrap().entries.is_empty(), "a clean stop empties the file");
    std::fs::rename(&lab.dir, lab.dir.with_extension("away")).unwrap();

    let run = lab.boot_with(false).await;
    run.act(Do::Submit(lab.market(Side::Buy, dec!(1))), MID).await;
    run.stop().await;
    assert_eq!((lab.qty().await, lab.fills().await), (dec!(2), 2));
    lab.audit().await;
}

// ---------------------------------------------------------------- a journal that cannot take more

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_refuse_new_orders_and_still_cancel_when_the_journal_is_full() {
    let lab = Lab::new("full").await;
    let run = lab.boot().await;
    run.act(Do::Submit(lab.limit(Side::Buy, dec!(1), dec!(99.9))), MID).await;
    lab.statuses_become(&["open"]).await;
    run.crash().await;

    // Every write to `/dev/full` fails as on a full disk.
    let run = lab.boot_at(Some(Path::new("/dev/full"))).await.unwrap();
    run.sync().await;
    assert_eq!(hub(&run.hub).starts, [1], "the resting order survived");
    run.act(Do::Submit(lab.market(Side::Buy, dec!(1))), MID).await;
    let refused = hub(&run.hub).refused.clone();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].0, "storage");
    assert!(refused[0].1.contains("journal: not written"), "{refused:?}");
    run.act(Do::CancelAll, MID).await;
    run.quote(MID).await;
    // The cancel landed, the refused order has no row.
    lab.statuses_become(&["cancelled"]).await;
    run.stop().await;
    lab.audit().await;
}

// ---------------------------------------------------------------- start

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_refuse_to_start_when_journal_and_database_disagree() {
    let lab = Lab::new("disagree").await;
    let run = lab.boot().await;
    run.act(Do::Submit(lab.limit(Side::Buy, dec!(1), dec!(99.9))), MID).await;
    lab.statuses_become(&["open"]).await;
    run.crash().await;
    let mut contents = journal::read(&lab.journal()).unwrap();
    assert_eq!(contents.entries.len(), 1);
    contents.entries[0].orders[0].qty = dec!(2);
    let mut file = Journal::create(&lab.journal(), 1 << 20, false);
    file.append(&contents.entries[0], true).unwrap();

    let why = lab.boot_at(None).await.err().expect("must not start");
    assert!(why.contains("journal and database disagree"), "{why}");
    assert_eq!(lab.statuses().await, ["open"], "nothing repaired");
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_start_over_a_cut_off_last_line() {
    let lab = Lab::new("torn").await;
    let run = lab.boot().await;
    run.hold.store(true, Ordering::SeqCst);
    run.after_append.store(true, Ordering::SeqCst);
    hub(&run.hub).todo.push_back(Do::Submit(lab.market(Side::Buy, dec!(5))));
    run.book(MID);
    timeout(PATIENCE, run.reached.notified()).await.expect("never appended");
    run.crash().await;
    // The append of a next step that never returned.
    let mut bytes = std::fs::read(lab.journal()).unwrap();
    bytes.extend_from_slice(b"0123456789abcdef {\"instance\":");
    std::fs::write(lab.journal(), bytes).unwrap();

    lab.go_on(&["rejected"]).await;
}
