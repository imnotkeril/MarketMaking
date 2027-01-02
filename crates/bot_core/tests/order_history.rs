//! OPS-03: the code works on both layouts of the order history, before and
//! after somebody ran `scripts/ops/history/{events,orders}_up.sql`, and the way
//! back loses nothing.
//!
//! Every test makes a database of its own on the scratch server and drops it:
//! `ST_TEST_DATABASE_URL=... cargo test -p bot_core --test order_history -- --ignored`

use std::path::PathBuf;
use std::str::FromStr;

use bot_core::platform::runtime::host::{PgStorage, Storage, Write};
use bot_core::platform::runtime::journal::{self, Entry, Journal};
use bot_core::platform::runtime::records::{PgRecords, Records};
use bot_core::platform::runtime::store::{self, IntentError};
use bot_core::platform::runtime::testkit::{btc, cfg};
use bot_core::platform::terminal::store as tm;
use chrono::{DateTime, Duration, DurationRound, Utc};
use dashboard_api::strategies::StPage;
use rust_decimal_macros::dec;
use shared_core::market::{ExecEvent, ExecKind, OrderKind, OrderRequest, OrderStatus, OrderView, Tif};
use shared_core::types::Side;
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, PgConnection, PgPool};

const EVENTS_UP: &str = include_str!("../../../scripts/ops/history/events_up.sql");
const EVENTS_DROP_OLD: &str = include_str!("../../../scripts/ops/history/events_drop_old.sql");
const EVENTS_DOWN: &str = include_str!("../../../scripts/ops/history/events_down.sql");
const ORDERS_UP: &str = include_str!("../../../scripts/ops/history/orders_up.sql");
const ORDERS_DOWN: &str = include_str!("../../../scripts/ops/history/orders_down.sql");

fn order(client_id: &str) -> OrderRequest {
    OrderRequest {
        client_id: client_id.into(),
        instrument: btc(),
        side: Side::Buy,
        qty: dec!(0.5),
        kind: OrderKind::Limit { price: dec!(99.5) },
        tif: Tif::Gtc,
        reduce_only: false,
    }
}

/// `client_id` cancelled at `at`.
fn cancelled(client_id: &str, created_at: DateTime<Utc>, at: DateTime<Utc>) -> Write {
    let kind = ExecKind::Cancelled { reason: "test".into() };
    Write::Exec {
        events: vec![ExecEvent { ts: at, client_id: client_id.into(), instrument: btc(), side: Side::Buy, kind }],
        orders: vec![OrderView {
            req: order(client_id),
            status: OrderStatus::Cancelled,
            filled_qty: dec!(0),
            avg_price: None,
            queue_ahead: None,
            triggered: false,
            created_at,
            updated_at: at,
        }],
        positions: vec![],
    }
}

/// A database of its own with one instance.
struct Db {
    pool: PgPool,
    admin: PgConnection,
    name: String,
    id: String,
    account: String,
    now: DateTime<Utc>,
}

impl Db {
    async fn new() -> Self {
        let url = std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL");
        let mut admin = PgConnection::connect(&url).await.unwrap();
        let name = format!("ops03_{}", uuid::Uuid::new_v4().simple());
        sqlx::raw_sql(&format!("CREATE DATABASE {name}")).execute(&mut admin).await.unwrap();
        let pool = PgPool::connect_with(PgConnectOptions::from_str(&url).unwrap().database(&name)).await.unwrap();
        sqlx::raw_sql("CREATE EXTENSION IF NOT EXISTS timescaledb").execute(&pool).await.unwrap();
        store::ensure_schema(&pool).await.unwrap();
        let now = Utc::now().duration_trunc(Duration::microseconds(1)).unwrap();
        let c = cfg(0);
        store::register_instance(&pool, &c, now).await.unwrap();
        Self { pool, admin, name, account: store::account_id(&c.id), id: c.id, now }
    }

    async fn drop(mut self) {
        self.pool.close().await;
        sqlx::raw_sql(&format!("DROP DATABASE {} WITH (FORCE)", self.name)).execute(&mut self.admin).await.unwrap();
    }

    /// Runs a script of the runbook, without the lines that are for `psql`.
    async fn script(&self, text: &str) {
        let sql = text.lines().filter(|l| !l.starts_with('\\')).collect::<Vec<_>>().join("\n");
        sqlx::raw_sql(&sql).execute(&self.pool).await.unwrap();
    }

    /// The mover, now: its job may run at the same time.
    async fn move_orders(&self) {
        sqlx::raw_sql("CALL tm_move_orders(0, '{\"batch\": 2}')").execute(&self.pool).await.unwrap();
    }

    fn pg(&self) -> PgStorage {
        PgStorage::new(self.pool.clone(), &self.id, 1)
    }

    fn ago(&self, days: i64) -> DateTime<Utc> {
        self.now - Duration::days(days)
    }

    /// Stores an order of `days` ago, cancelled `ended` days ago.
    async fn order(&self, client_id: &str, days: i64, ended: Option<i64>) {
        let at = self.ago(days);
        store::write_intents(&self.pool, &self.account, &[order(client_id)], at).await.unwrap();
        if let Some(ended) = ended {
            let done = self.ago(ended) + Duration::seconds(1);
            self.pg().save(&cancelled(client_id, at, done), false).await.unwrap();
        }
    }

    /// The history as the page shows it, two at a time.
    async fn history(&self) -> Vec<String> {
        let records = PgRecords::new(self.pool.clone());
        let (mut all, mut cursor) = (Vec::new(), None);
        loop {
            let page = records.orders(&self.id, StPage { limit: 2, cursor }).await.unwrap();
            all.extend(page.items.iter().map(|o| format!("{o:?}")));
            cursor = page.next;
            if cursor.is_none() {
                return all;
            }
        }
    }

    async fn ids(&self, table: &str) -> Vec<String> {
        let q = format!("SELECT client_id FROM {table} ORDER BY client_id");
        sqlx::query_scalar(&q).fetch_all(&self.pool).await.unwrap()
    }

    async fn events(&self) -> Vec<String> {
        sqlx::query_scalar("SELECT t::text FROM tm_events t ORDER BY id").fetch_all(&self.pool).await.unwrap()
    }

    /// Every chunk, now. The policy starts in the background at the same time:
    /// a chunk it has just compressed is an error (42710) here, so look again.
    async fn compress(&self, table: &str) {
        let q = format!("SELECT compress_chunk(c, if_not_compressed => true) FROM show_chunks('{table}') c");
        for _ in 0..50 {
            match sqlx::raw_sql(&q).execute(&self.pool).await {
                Ok(_) => return,
                Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("42710") => {}
                Err(e) => panic!("{table}: {e}"),
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("{table}: chunks still change");
    }
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_show_the_same_history_before_and_after_the_switch_and_after_the_way_back() {
    let db = Db::new().await;
    for (id, days, ended) in
        [("a", 9, Some(9)), ("b", 9, Some(1)), ("c", 6, None), ("d", 5, Some(5)), ("e", 5, Some(5)), ("f", 3, Some(3)), ("g", 0, Some(0))]
    {
        db.order(id, days, ended).await;
    }
    // The owner's terminal: finished long ago, and stays.
    tm::upsert_account(&db.pool, "owner", dec!(500), "vip").await.unwrap();
    assert!(tm::insert_order(&db.pool, "owner", &order("web"), db.ago(9)).await.unwrap());
    tm::record_reject(&db.pool, "owner", "web", "no", db.ago(9)).await.unwrap();
    let (history, events) = (db.history().await, db.events().await);
    assert_eq!((history.len(), events.len()), (7, 7));

    db.script(EVENTS_UP).await;
    db.script(ORDERS_UP).await;
    assert_eq!((db.history().await, db.events().await), (history.clone(), events.clone()));
    db.move_orders().await;
    assert_eq!(db.ids("tm_orders_old").await, ["a", "d", "e", "f"]);
    // Finished yesterday, still open, of today, of the owner.
    assert_eq!(db.ids("tm_orders").await, ["b", "c", "g", "web"]);
    assert_eq!(db.history().await, history);
    for table in ["tm_orders_old", "tm_events"] {
        db.compress(table).await;
    }
    // What every start runs, and the mover once more.
    store::ensure_schema(&db.pool).await.unwrap();
    db.move_orders().await;
    assert_eq!((db.history().await, db.events().await), (history.clone(), events.clone()));
    let open = tm::load(&db.pool, &db.account, db.now.date_naive()).await.unwrap().open_orders;
    assert_eq!(open.iter().map(|o| o.req.client_id.as_str()).collect::<Vec<_>>(), ["c"]);

    // An order ends long after its day was compressed.
    db.pg().save(&cancelled("c", db.ago(6), db.ago(3)), false).await.unwrap();
    let (history, events) = (db.history().await, db.events().await);
    db.move_orders().await;
    assert_eq!(db.ids("tm_orders_old").await, ["a", "c", "d", "e", "f"]);
    assert_eq!((db.history().await, db.events().await), (history.clone(), events.clone()));

    db.script(ORDERS_DOWN).await;
    db.script(EVENTS_DROP_OLD).await;
    db.script(EVENTS_DOWN).await;
    store::ensure_schema(&db.pool).await.unwrap();
    assert_eq!((db.history().await, db.events().await), (history, events));
    assert_eq!(db.ids("tm_orders").await.len(), 8);
    // The numbers of new events go on after the old ones.
    db.order("h", 0, Some(0)).await;
    let last: bool = sqlx::query_scalar("SELECT client_id = 'h' FROM tm_events ORDER BY id DESC LIMIT 1").fetch_one(&db.pool).await.unwrap();
    assert!(last);
    db.drop().await;
}

/// An instance that stood still: its journal still holds orders that are in the
/// archive by now.
#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn should_not_store_an_archived_order_again_from_the_journal() {
    let db = Db::new().await;
    let at = db.ago(4) + Duration::nanoseconds(469);
    store::write_intents(&db.pool, &db.account, &[order("a"), order("b")], at).await.unwrap();
    let done: Vec<Write> = ["a", "b"].iter().map(|id| cancelled(id, at, at + Duration::seconds(1))).collect();
    for w in &done {
        db.pg().save(w, false).await.unwrap();
    }
    db.script(EVENTS_UP).await;
    db.script(ORDERS_UP).await;
    db.move_orders().await;
    for table in ["tm_orders_old", "tm_events"] {
        db.compress(table).await;
    }
    assert_eq!((db.ids("tm_orders").await.len(), db.ids("tm_orders_old").await.len()), (0, 2));

    let dir: PathBuf = std::env::temp_dir().join(&db.name);
    std::fs::create_dir_all(&dir).unwrap();
    let path = journal::path(&dir, &db.id);
    let line = |seq, at, orders| Entry { instance: db.id.clone(), generation: 1, seq, at, orders };
    // The third order never reached the database.
    let (first, second) = (line(1, at, vec![order("a"), order("b")]), line(2, at + Duration::seconds(5), vec![order("n")]));
    {
        let mut file = Journal::create(&path, 1 << 20, false);
        file.append(&first, false).unwrap();
        file.append(&second, false).unwrap();
    }
    let events = db.events().await;
    let added = journal::recover(&db.pool, Some(&path), &db.id).await.unwrap();
    assert_eq!(added, Ok(vec!["n".to_owned()]));
    assert_eq!((db.ids("tm_orders").await, db.ids("tm_orders_old").await), (vec!["n".to_owned()], vec!["a".to_owned(), "b".to_owned()]));
    // The same results once more: found in a compressed day.
    for w in &done {
        db.pg().save(w, true).await.unwrap();
    }
    assert_eq!(db.events().await, events);

    // An archived order with another request is still a disagreement (G5).
    let other = OrderRequest { qty: dec!(9), ..order("a") };
    let err = store::write_intents_again(&db.pool, &db.account, &[other], at).await.unwrap_err();
    assert!(matches!(&err, IntentError::ReusedClientId(ids) if ids == &["a"]), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
    db.drop().await;
}
