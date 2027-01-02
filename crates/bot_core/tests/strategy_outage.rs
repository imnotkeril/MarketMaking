//! The strategy host without its database (F3-38), against a real one: it lives
//! on, opens nothing, still cancels and kills, writes nothing until it holds the
//! host lock again, and ends without a write if another host ran meanwhile.
//!
//! The host reaches the database through a [`Proxy`] that can cut it off; the
//! tests look at the database directly.
//!
//! A scratch `TimescaleDB` of its own with every migration, never the main one:
//! `ST_TEST_DATABASE_URL=... cargo test -p bot_core --test strategy_outage --
//! --include-ignored --test-threads=1`. With `ST_TEST_DATABASE_RESTARTS=1` the
//! first test also stops the server, which something must start again.

use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bot_core::persistence::db::pool_options;
use bot_core::platform::runtime::core::{build_account, InputKind};
use bot_core::platform::runtime::fence::{hold, Db, Fence, HostLock, Refused};
use bot_core::platform::runtime::health::Health;
use bot_core::platform::runtime::host::{launch, Handle, HostClock, Msg, Planned, Spec, Wants};
use bot_core::platform::runtime::journal::{self, JournalCfg};
use bot_core::platform::runtime::kill::{run_ledger, run_switch, Desk, Halts, Notifier, PgLedger};
use bot_core::platform::runtime::portfolio::{HostLimits, Portfolio};
use bot_core::platform::runtime::records::{PgRecords, Records};
use bot_core::platform::runtime::restore::{self, Start, Way};
use bot_core::platform::runtime::store::{self, DesiredState};
use bot_core::platform::runtime::testkit::{self, schedules, t};
use bot_core::platform::runtime::{Ctx, Event, InstanceCfg, NewOrder, Strategy, StrategyMeta};
use bot_core::platform::strategies::probe;
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use shared_core::market::{
    BookSnapshot, ExecKind, Instrument, InstrumentId, MarketData, MdEvent, MdPayload, OrderKind, Stream, Subscription, Tif,
    TradePrint, VenueId,
};
use shared_core::types::{BotError, Level, Side};
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, PgConnection};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};

/// Every wait ends long before this, or the test fails.
const PATIENCE: Duration = Duration::from_secs(20);
const MID: Decimal = dec!(100.05);
/// One database, one host lock: one test at a time.
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn url() -> String {
    std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL")
}

async fn until(what: &str, mut ok: impl AsyncFnMut() -> bool) {
    let end = Instant::now() + PATIENCE;
    while !ok().await {
        assert!(Instant::now() < end, "not in time: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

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

// ---------------------------------------------------------------- the way to the database

const OPEN: u8 = 0;
/// New connections are closed at once, the others live.
const NO_NEW: u8 = 1;
/// Every connection is cut, the server is told.
const CUT: u8 = 2;
/// As [`CUT`], but the server is not told: its sessions live on.
const LOST: u8 = 3;

struct Proxy {
    options: PgConnectOptions,
    mode: watch::Sender<u8>,
    server: Arc<Mutex<Vec<TcpStream>>>,
}

impl Proxy {
    async fn new() -> Self {
        let options = PgConnectOptions::from_str(&url()).unwrap();
        let target = format!("{}:{}", options.get_host(), options.get_port());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (mode, seen) = watch::channel(OPEN);
        let server = Arc::<Mutex<Vec<TcpStream>>>::default();
        let kept = Arc::clone(&server);
        tokio::spawn(async move {
            loop {
                let (mut client, _) = listener.accept().await.unwrap();
                if *seen.borrow() != OPEN {
                    continue;
                }
                let Ok(mut db) = TcpStream::connect(&target).await else { continue };
                let (mut seen, kept) = (seen.clone(), Arc::clone(&kept));
                tokio::spawn(async move {
                    tokio::select! {
                        _ = tokio::io::copy_bidirectional(&mut client, &mut db) => {}
                        _ = seen.wait_for(|m| *m >= CUT) => {}
                    }
                    if *seen.borrow() == LOST {
                        kept.lock().unwrap().push(db);
                    }
                });
            }
        });
        Self { options: options.host("127.0.0.1").port(port), mode, server }
    }

    fn set(&self, mode: u8) {
        self.mode.send_replace(mode);
    }
}

// ---------------------------------------------------------------- venue and strategy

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

/// What the strategy does at the next book.
enum Do {
    Submit(NewOrder),
    CancelAll,
}

#[derive(Default)]
struct Hub {
    todo: VecDeque<Do>,
    /// `(code, reason)` of every refusal.
    refused: Vec<(String, String)>,
    fills: usize,
}

struct Puppet {
    hub: Arc<Mutex<Hub>>,
    id: InstrumentId,
}

impl Strategy for Puppet {
    fn meta(&self) -> StrategyMeta {
        probe::meta()
    }
    fn subscriptions(&self) -> Vec<Subscription> {
        vec![Subscription { instruments: vec![self.id.clone()], streams: vec![Stream::Book, Stream::Trades] }]
    }
    fn on_start(&mut self, _ctx: &mut Ctx<'_>) {}
    fn on_event(&mut self, ev: &Event, ctx: &mut Ctx<'_>) {
        let mut hub = self.hub.lock().unwrap();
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
            Event::Exec(e) if matches!(e.kind, ExecKind::Fill(_)) => hub.fills += 1,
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

// ---------------------------------------------------------------- one host with one instance

struct Lab {
    _alone: tokio::sync::MutexGuard<'static, ()>,
    proxy: Proxy,
    cfg: InstanceCfg,
    dir: PathBuf,
    db: Db,
    fence: Fence,
    desk: Desk,
    handle: Handle,
    clock: HostClock,
    hub: Arc<Mutex<Hub>>,
    runner: JoinHandle<()>,
    /// [`hold`]: ends when this host must end.
    guard: JoinHandle<()>,
    /// Kill file and ledger.
    others: JoinSet<()>,
}

impl Lab {
    /// The start of `bin/strategy_host.rs`, then a position of 2 (bought) and an
    /// open bid for 3 at 99.5, all of it stored.
    async fn new(name: &str) -> Self {
        let alone = ONE.lock().await;
        START.with(|s| s.set(Some(Instant::now())));
        SHIFT.with(|s| s.set((Utc::now().date_naive() - t(0).date_naive()).num_days() * 86_400_000 - 3 * 86_400_000));
        let proxy = Proxy::new().await;
        let unique = Utc::now().timestamp_micros();
        let mut instrument = testkit::instrument();
        instrument.id.symbol = format!("O{unique}");
        let mut cfg = testkit::cfg(50);
        cfg.id = format!("{name}-{unique}");
        cfg.instruments = vec![instrument.id.clone()];
        cfg.stale_ms = 30_000;
        cfg.validate().unwrap();
        let dir = std::env::temp_dir().join(format!("f338-{}", cfg.id));
        std::fs::create_dir_all(&dir).unwrap();

        let pool = pool_options().connect_with(proxy.options.clone()).await.unwrap();
        let fence = Fence::default();
        let mut lock = HostLock::new(proxy.options.clone(), fence.clone());
        // The test before may still be on its way out.
        until("the host lock", async || lock.take().await.is_ok()).await;
        lock.start().await.unwrap();
        // Left by a test that failed.
        store::set_host_kill(&mut Self::direct().await, None, wall()).await.unwrap();
        let db = Db::fenced(pool, fence.clone());
        let desk = Desk::new([cfg.id.clone()].into(), Halts::load(db.pool(), wall()).await.unwrap(), Notifier::default(), wall);
        assert!(matches!(restore::way(&db, &cfg, &desk, wall()).await.unwrap(), Way::Trade));
        let hub = Arc::<Mutex<Hub>>::default();
        let strategy = Box::new(Puppet { hub: Arc::clone(&hub), id: instrument.id.clone() });
        let account = build_account(&cfg, std::slice::from_ref(&instrument), schedules(), wall()).unwrap();
        let file = journal::path(&dir, &cfg.id);
        let begun = restore::begin_journaled(&db, &cfg, account, strategy, &desk, wall(), false, Some(file.as_path())).await;
        let Start { core, generation, state, closing } = begun.unwrap().expect("starts");

        let venue: Arc<dyn MarketData> = Arc::new(Venue(instrument.clone()));
        let clock = HostClock::new(wall);
        let journal_cfg = JournalCfg { dir: dir.clone(), max_mb: 1, fsync: false };
        let (runner, handle) = launch(Spec {
            planned: Planned {
                cfg: cfg.clone(),
                wants: Wants::from([(instrument.id.clone(), [Stream::Book, Stream::Trades].into())]),
            },
            core,
            generation,
            stats: state.stats,
            closing,
            storage: journal::storage(&db, Some(&journal_cfg), &cfg.id, generation),
            capture: None,
            clock,
            queue: 1_024,
            portfolio: Portfolio::new(HostLimits { max_gross_usd: dec!(1_000_000), daily_loss_pct: Decimal::ONE }),
            desk: desk.clone(),
            health: Health::new(
                BTreeMap::from([(instrument.id.venue.clone(), venue)]),
                std::slice::from_ref(&instrument),
                30_000,
            ),
        });
        let mut others = JoinSet::new();
        others.spawn(run_switch(desk.clone(), dir.join("KILL")));
        others.spawn(run_ledger(desk.clone(), Box::new(PgLedger::new(&db))));
        let guard = tokio::spawn(hold(lock, fence.clone()));
        let runner = tokio::spawn(runner.run());
        let lab = Self { _alone: alone, proxy, cfg, dir, db, fence, desk, handle, clock, hub, runner, guard, others };

        lab.act(Do::Submit(lab.market(dec!(2)))).await;
        lab.act(Do::Submit(lab.bid(dec!(3)))).await;
        until("a position and an open order", async || {
            lab.book().await;
            let status = lab.handle.status.borrow();
            (status.fills, status.open_orders) == (1, 1)
        })
        .await;
        until("both stored", async || lab.stored().await == [("filled".to_owned(), dec!(2)), ("open".to_owned(), dec!(0))]).await;
        lab
    }

    fn hub(&self) -> MutexGuard<'_, Hub> {
        self.hub.lock().unwrap()
    }

    fn bid(&self, qty: Decimal) -> NewOrder {
        NewOrder { instrument: self.cfg.instruments[0].clone(), ..testkit::limit(Side::Buy, qty, dec!(99.5)) }
    }

    fn market(&self, qty: Decimal) -> NewOrder {
        NewOrder { kind: OrderKind::Market, tif: Tif::Ioc, ..self.bid(qty) }
    }

    async fn send(&self, payload: MdPayload) {
        pass(100);
        let now = wall();
        let event = MdEvent { instrument: self.cfg.instruments[0].clone(), ts_exchange: now, ts_local: now, payload };
        self.handle.route.send(&Msg { at: now, mono: self.clock.mono(), event: Some(Arc::new(event)) });
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    async fn book(&self) {
        let side = |price| vec![Level::new(price, dec!(50))];
        self.send(MdPayload::Book(BookSnapshot {
            bids: side(MID - dec!(0.05)),
            asks: side(MID + dec!(0.05)),
            sequence: None,
        }))
        .await;
    }

    /// Somebody sells `qty` at 99.4, through the bid.
    async fn sold(&self, qty: Decimal) {
        self.send(MdPayload::Trade(TradePrint { price: dec!(99.4), qty, aggressor: Side::Sell, trade_id: "1".into() })).await;
    }

    async fn act(&self, what: Do) {
        self.hub().todo.push_back(what);
        self.book().await;
        self.book().await;
    }

    async fn direct() -> PgConnection {
        PgConnection::connect(&url()).await.unwrap()
    }

    /// `(status, filled)` of every order, oldest first.
    async fn stored(&self) -> Vec<(String, Decimal)> {
        sqlx::query_as("SELECT status, filled_qty FROM tm_orders WHERE account = $1 ORDER BY created_at, client_id")
            .bind(store::account_id(&self.cfg.id))
            .fetch_all(&mut Self::direct().await)
            .await
            .unwrap()
    }

    /// The kill closes the position once orders can be stored again. Then the rows
    /// are complete, each once: the three orders, a fill of each, position = sum
    /// of the fills.
    async fn complete(&self) {
        let want = [("filled", dec!(2)), ("cancelled", dec!(1)), ("filled", dec!(3))].map(|(s, q)| (s.to_owned(), q));
        until("all results are stored and the position is closed", async || {
            self.book().await;
            self.stored().await == want && self.handle.status.borrow().unsaved_writes == 0
        })
        .await;
        let (fills, position, sum): (i64, Decimal, Decimal) = sqlx::query_as(
            "SELECT COUNT(*), (SELECT SUM(qty) FROM tm_positions WHERE account = $1), \
                    SUM(CASE side WHEN 'BUY' THEN qty ELSE -qty END) FROM tm_fills WHERE account = $1",
        )
        .bind(store::account_id(&self.cfg.id))
        .fetch_one(&mut Self::direct().await)
        .await
        .unwrap();
        assert_eq!((fills, position, sum), (3, dec!(0), dec!(0)));
    }

    /// Everything the host may write, as one value.
    async fn digest() -> Vec<(String, i64, Option<i64>)> {
        let mut conn = Self::direct().await;
        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT tablename::text FROM pg_tables WHERE schemaname = 'public' AND tablename ~ '^(st_|tm_|alerts$)' ORDER BY 1",
        )
        .fetch_all(&mut conn)
        .await
        .unwrap();
        assert!(tables.len() >= 10, "{tables:?}");
        let mut all = Vec::new();
        for table in tables {
            let (n, sum) = sqlx::query_as(&format!("SELECT COUNT(*), SUM(hashtext(x::text)::bigint)::bigint FROM {table} x"))
                .fetch_one(&mut conn)
                .await
                .unwrap();
            all.push((table, n, sum));
        }
        all
    }

    /// What the runner and the owner do that each wants a write: a fill of the
    /// open order, a cancel, a snapshot and a point of equity, a kill.
    async fn trade_on(&self) {
        let before = self.hub().fills;
        until("a fill", async || {
            self.sold(dec!(1)).await;
            self.hub().fills > before
        })
        .await;
        pass(61_000);
        self.act(Do::CancelAll).await;
        until("a cancel", async || {
            self.book().await;
            self.handle.status.borrow().open_orders == 0
        })
        .await;
        assert_eq!(self.desk.kill(&self.cfg.id, "test"), Ok(true));
    }

    async fn end(mut self) {
        self.runner.abort();
        self.guard.abort();
        self.others.shutdown().await;
        let _ = (&mut self.runner).await;
        let _ = (&mut self.guard).await;
        self.db.pool().close().await;
        std::fs::remove_dir_all(&self.dir).unwrap();
    }
}

/// Stops the server the hard way. Whatever runs it starts it again.
async fn stop_server() {
    let kill = "COPY (SELECT 1) TO PROGRAM 'kill -INT $(head -n 1 $PGDATA/postmaster.pid)'";
    let _ = sqlx::query(kill).execute(&mut Lab::direct().await).await;
    let end = Instant::now() + PATIENCE;
    while PgConnection::connect(&url()).await.is_ok() {
        assert!(Instant::now() < end, "the server does not stop");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_live_through_an_outage_with_a_position_and_an_open_order() {
    let lab = Lab::new("outage").await;
    let restarts = std::env::var("ST_TEST_DATABASE_RESTARTS").is_ok_and(|v| v == "1");
    let began = Instant::now();
    lab.proxy.set(CUT);
    if restarts {
        stop_server().await;
    }
    until("the loss is noticed", async || !lab.fence.is_held()).await;
    let records = PgRecords::new(&lab.db);
    assert!(!records.is_up(), "the API says so");

    // Nothing is opened.
    lab.act(Do::Submit(lab.market(dec!(1)))).await;
    until("a refusal", async || {
        lab.book().await;
        !lab.hub().refused.is_empty()
    })
    .await;
    assert!(lab.hub().refused[0].1.contains("host lock"), "{:?}", lab.hub().refused);
    // The open order is filled in part, then cancelled.
    until("a fill", async || {
        lab.sold(dec!(1)).await;
        lab.hub().fills > 1
    })
    .await;
    lab.act(Do::CancelAll).await;
    until("a cancel", async || {
        lab.book().await;
        lab.handle.status.borrow().open_orders == 0
    })
    .await;
    // The watchdog.
    assert_eq!(lab.handle.status.borrow().stale_events, 0);
    let tick = Msg { at: wall(), mono: lab.clock.mono() + chrono::Duration::seconds(40), event: None };
    lab.handle.route.send(&tick);
    until("a stale book", async || {
        lab.book().await;
        lab.handle.status.borrow().stale_events == 1
    })
    .await;
    // The API does not wait for the database either.
    let asked = Instant::now();
    assert!(records.set_desired(&lab.cfg.id, DesiredState::Stopped, wall()).await.is_err());
    // The kill file.
    std::fs::write(lab.dir.join("KILL"), "enough\n").unwrap();
    until("killed", async || lab.desk.is_killed(&lab.cfg.id)).await;
    assert!(asked.elapsed() < Duration::from_secs(3), "at once: {:?}", asked.elapsed());
    std::fs::remove_file(lab.dir.join("KILL")).unwrap();
    let left = Duration::from_secs(5).saturating_sub(began.elapsed());
    tokio::time::sleep(left).await;
    assert!(!lab.fence.is_held() && !lab.guard.is_finished() && !lab.runner.is_finished());

    lab.proxy.set(OPEN);
    until("the lock is back", async || lab.fence.is_held()).await;
    println!("outage of {:?}, server restarted: {restarts}", began.elapsed());
    assert!(records.is_up());
    until("the kill is stored", async || {
        sqlx::query_scalar::<_, Option<String>>("SELECT reason FROM st_host WHERE killed").fetch_optional(&mut Lab::direct().await).await.unwrap()
            == Some(Some("kill file: enough".into()))
    })
    .await;
    lab.complete().await;
    let generation: i64 = sqlx::query_scalar("SELECT generation FROM st_instances WHERE id = $1")
        .bind(&lab.cfg.id)
        .fetch_one(&mut Lab::direct().await)
        .await
        .unwrap();
    assert_eq!((generation, lab.handle.status.borrow().lags), (1, 0));
    assert!(!lab.guard.is_finished() && !lab.runner.is_finished(), "the same process all along");

    // Not for the next test.
    assert_eq!(lab.desk.clear_all(), Ok(true));
    until("cleared", async || lab.desk.flush(&mut PgLedger::new(&lab.db)).await).await;
    lab.end().await;
}

/// The pool lives, only the session with the lock is ended by the server.
#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_write_nothing_through_the_living_pool_before_the_lock_is_back() {
    let lab = Lab::new("lock").await;
    lab.proxy.set(NO_NEW);
    let before = Lab::digest().await;
    let ended: Vec<bool> = sqlx::query_scalar(
        "SELECT pg_terminate_backend(pid) FROM pg_locks WHERE locktype = 'advisory' AND objsubid = 1 \
         AND (classid::bigint << 32 | objid::bigint) = $1",
    )
    .bind(0x6d6d_2d73_7472_6174_i64)
    .fetch_all(&mut Lab::direct().await)
    .await
    .unwrap();
    assert_eq!(ended, [true]);
    // The process does not know yet: the server refuses.
    let first = lab.db.begin().await.map(drop).map_err(|e| e.to_string());
    lab.trade_on().await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(Lab::digest().await, before, "written without the lock");
    assert!(first.unwrap_err().contains("host lock"));
    sqlx::query("SELECT 1").execute(lab.db.pool()).await.expect("the pool lives");
    assert!(!lab.fence.is_held() && !lab.guard.is_finished());

    lab.proxy.set(OPEN);
    until("the lock is back", async || lab.fence.is_held()).await;
    lab.complete().await;
    lab.end().await;
}

/// The server has not noticed that the connections are gone: the lock is still
/// held, by a session of this very host.
#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_take_the_lock_from_its_own_lost_session() {
    let lab = Lab::new("ghost").await;
    lab.proxy.set(LOST);
    until("the loss is noticed", async || !lab.fence.is_held()).await;
    lab.trade_on().await;
    lab.proxy.set(OPEN);
    until("the lock is back", async || lab.fence.is_held()).await;
    assert!(!lab.proxy.server.lock().unwrap().is_empty() && !lab.guard.is_finished());
    lab.complete().await;
    lab.end().await;
}

enum Other {
    /// Runs when the first one comes back.
    Runs,
    /// Has run and ended.
    Ran,
    /// An instance was started by something that leaves no other trace.
    Bumped,
}

async fn another_host(other: Other) {
    let lab = Lab::new("second").await;
    lab.proxy.set(CUT);
    let mut second = HostLock::new(PgConnectOptions::from_str(&url()).unwrap(), Fence::default());
    match other {
        Other::Runs | Other::Ran => {
            until("the second host has the lock", async || second.take().await.is_ok()).await;
            second.start().await.unwrap();
        }
        Other::Bumped => {
            store::bump_generation(&mut Lab::direct().await, &lab.cfg.id, wall()).await.unwrap();
        }
    }
    if matches!(other, Other::Ran) {
        drop(second);
    }
    let before = Lab::digest().await;
    until("the loss is noticed", async || !lab.fence.is_held()).await;
    lab.trade_on().await;
    lab.proxy.set(OPEN);
    until("the first host ends", async || lab.guard.is_finished()).await;
    // As `run` of the host does on its way out.
    lab.handle.control.send(InputKind::Stop).await.unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!lab.fence.is_held() && !lab.desk.flush(&mut PgLedger::new(&lab.db)).await);
    assert_eq!(Lab::digest().await, before, "written after another host ran");
    lab.end().await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_end_without_a_write_when_a_second_host_has_the_lock() {
    another_host(Other::Runs).await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_end_without_a_write_when_a_second_host_came_and_went() {
    another_host(Other::Ran).await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_end_without_a_write_when_a_generation_moved() {
    another_host(Other::Bumped).await;
}

/// A second host that starts while the first one holds the lock.
#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_not_start_next_to_a_running_host() {
    let lab = Lab::new("next").await;
    let mut second = HostLock::new(PgConnectOptions::from_str(&url()).unwrap(), Fence::default());
    assert!(matches!(second.take().await, Err(Refused::Never(_))));
    assert!(lab.fence.is_held());
    lab.end().await;
}
