//! LAT-09: the `send` segment of the strategy host (screening, write-ahead and
//! storage of a step until the paper venue has its orders) against a real
//! database, with the storage the host runs live (`PgStorage`: one commit per
//! step) and with the write-ahead journal of F3-30 (`JournalStorage`).
//!
//! The host itself measures, as in production (`runtime/latency.rs`): every
//! book makes the strategy cancel its two quotes and place two new ones, the
//! report of the run is the `latency` event the host stores at the stop.
//!
//! A scratch `TimescaleDB`, never the main one (`research/latency/lat09/run.sh`):
//! `ST_TEST_DATABASE_URL=... LAT09_MODE=pg|journal|journal-fsync LAT09_STEPS=1500 LAT09_GAP_MS=20
//! cargo test --release -p bot_core --test lat09_send -- --include-ignored --nocapture`

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bot_core::platform::runtime::core::{build_account, InputKind};
use bot_core::platform::runtime::health::Health;
use bot_core::platform::runtime::host::{launch, HostClock, Msg, PgStorage, Planned, Spec, Storage, Wants, Write};
use bot_core::platform::runtime::journal::{self, Journal, JournalStorage, PgSink};
use bot_core::platform::runtime::kill::{Desk, Halts, Notifier, PgLedger};
use bot_core::platform::runtime::portfolio::{HostLimits, Portfolio};
use bot_core::platform::runtime::restore::{self, Start, Way};
use bot_core::platform::runtime::store::IntentError;
use bot_core::platform::runtime::testkit::{self, schedules};
use bot_core::platform::runtime::{Ctx, Event, Strategy, StrategyMeta};
use bot_core::platform::strategies::probe;
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use shared_core::market::{
    BookSnapshot, Instrument, InstrumentId, MarketData, MdEvent, MdPayload, OrderRequest, Stream, Subscription,
};
use shared_core::types::{BotError, Level, Side};
use sqlx::PgPool;
use tokio::sync::mpsc;

fn wall() -> DateTime<Utc> {
    Utc::now()
}

fn env(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_owned())
}

struct Venue(Instrument);

#[async_trait]
impl MarketData for Venue {
    fn venue(&self) -> &shared_core::market::VenueId {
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

/// A requote at every book: cancel both quotes, a bid and an ask 10 ticks away.
struct Quoter {
    id: InstrumentId,
}

impl Strategy for Quoter {
    fn meta(&self) -> StrategyMeta {
        probe::meta()
    }

    fn subscriptions(&self) -> Vec<Subscription> {
        vec![Subscription { instruments: vec![self.id.clone()], streams: vec![Stream::Book] }]
    }

    fn on_start(&mut self, _ctx: &mut Ctx<'_>) {}

    fn on_event(&mut self, ev: &Event, ctx: &mut Ctx<'_>) {
        let Event::Market(MdEvent { payload: MdPayload::Book(book), .. }) = ev else { return };
        let (Some(bid), Some(ask)) = (book.bids.first(), book.asks.first()) else { return };
        let open: Vec<String> = ctx.open_orders().map(|o| o.req.client_id.clone()).collect();
        for id in open {
            ctx.cancel(id);
        }
        let quote = |side, price| bot_core::platform::runtime::NewOrder { instrument: self.id.clone(), ..testkit::limit(side, dec!(0.1), price) };
        ctx.submit(quote(Side::Buy, bid.price - dec!(1)));
        ctx.submit(quote(Side::Sell, ask.price + dec!(1)));
    }

    fn on_stop(&mut self, _ctx: &mut Ctx<'_>) {}

    fn snapshot(&self) -> Value {
        json!({})
    }

    fn restore(&mut self, _snapshot: &Value) -> Result<(), String> {
        Ok(())
    }
}

/// The storage of the run; keeps every `latency` report the host stores.
struct Tap {
    inner: Box<dyn Storage>,
    reports: Arc<Mutex<Vec<Value>>>,
}

#[async_trait]
impl Storage for Tap {
    async fn write_ahead(&mut self, orders: &[OrderRequest], now: DateTime<Utc>) -> Result<(), IntentError> {
        self.inner.write_ahead(orders, now).await
    }

    async fn save(&mut self, write: &Write, retry: bool) -> Result<(), String> {
        if let Write::Event { kind, detail, .. } = write {
            if kind == "latency" {
                self.reports.lock().unwrap().push(detail.clone());
            }
        }
        self.inner.save(write, retry).await
    }
    async fn settle(&mut self) -> Result<(), String> {
        self.inner.settle().await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL); LAT-09 measurement"]
async fn send_segment() {
    let mode = env("LAT09_MODE", "pg");
    let steps: usize = env("LAT09_STEPS", "1500").parse().unwrap();
    let gap = Duration::from_millis(env("LAT09_GAP_MS", "20").parse().unwrap());
    let pool = PgPool::connect(&std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL")).await.unwrap();
    sqlx::migrate!("../../migrations").run(&pool).await.unwrap();

    let unique = Utc::now().timestamp_micros();
    let mut instrument = testkit::instrument();
    instrument.id.symbol = format!("L{unique}");
    let mut cfg = testkit::cfg(50);
    // Ids take at most 32 characters.
    cfg.id = format!("l9{}-{unique}", mode.len());
    cfg.instruments = vec![instrument.id.clone()];
    cfg.validate().unwrap();
    let dir = std::env::temp_dir().join(format!("lat09-{}", cfg.id));
    std::fs::create_dir_all(&dir).unwrap();
    let path = journal::path(&dir, &cfg.id);
    let journaled = mode != "pg";

    let halts = Halts::load(&pool, wall()).await.unwrap();
    let desk = Desk::new([cfg.id.clone()].into(), halts, Notifier::default(), wall);
    assert!(matches!(restore::way(&pool, &cfg, &desk, wall()).await.unwrap(), Way::Trade), "admitted to trade");
    let account = build_account(&cfg, std::slice::from_ref(&instrument), schedules(), wall()).unwrap();
    let strategy = Box::new(Quoter { id: instrument.id.clone() });
    let begun = restore::begin_journaled(&pool, &cfg, account, strategy, &desk, wall(), false, journaled.then_some(path.as_path()))
        .await
        .unwrap();
    assert!(desk.flush(&mut PgLedger(pool.clone())).await);
    let Start { core, generation, state, closing } = begun.expect("starts");

    let pg = PgStorage::new(pool.clone(), &cfg.id, generation);
    let inner: Box<dyn Storage> = if journaled {
        let file = Journal::create(&path, 64 << 20, mode == "journal-fsync");
        Box::new(JournalStorage::new(file, Box::new(pg), Arc::new(PgSink::new(pool.clone(), &cfg.id)), &cfg.id, generation))
    } else {
        Box::new(pg)
    };
    let reports = Arc::new(Mutex::new(Vec::new()));
    let storage = Tap { inner, reports: Arc::clone(&reports) };

    let venue: Arc<dyn MarketData> = Arc::new(Venue(instrument.clone()));
    let sources = BTreeMap::from([(instrument.id.venue.clone(), venue)]);
    let clock = HostClock::new(wall);
    let wants = Wants::from([(instrument.id.clone(), [Stream::Book].into())]);
    let (runner, handle) = launch(Spec {
        planned: Planned { cfg: cfg.clone(), wants },
        core,
        generation,
        stats: state.stats,
        closing,
        storage: Box::new(storage),
        capture: None,
        clock,
        queue: 8_192,
        portfolio: Portfolio::new(HostLimits { max_gross_usd: dec!(1_000_000), daily_loss_pct: Decimal::ONE }),
        desk,
        health: Health::new(sources, std::slice::from_ref(&instrument), 30_000),
    });
    let task = tokio::spawn(runner.run());

    for i in 0..steps {
        let mid = dec!(100.05) + Decimal::from(i % 7) * dec!(0.1);
        let side = |price| vec![Level::new(price, dec!(50))];
        let book = BookSnapshot { bids: side(mid - dec!(0.05)), asks: side(mid + dec!(0.05)), sequence: None };
        let now = wall();
        let event = MdEvent { instrument: instrument.id.clone(), ts_exchange: now, ts_local: now, payload: MdPayload::Book(book) };
        handle.route.send(&Msg { at: now, mono: clock.mono(), event: Some(Arc::new(event)) });
        tokio::time::sleep(gap).await;
    }
    handle.control.send(InputKind::Stop).await.unwrap();
    tokio::time::timeout(Duration::from_secs(30), task).await.expect("does not stop").unwrap();

    let reports = reports.lock().unwrap();
    assert!(!reports.is_empty(), "the host reported no latency");
    for r in reports.iter() {
        println!("LAT09 {}", json!({ "mode": mode, "gap_ms": gap.as_millis(), "steps_sent": steps, "report": r }));
    }
}
