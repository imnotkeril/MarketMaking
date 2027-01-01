//! F3-36: a result that is saved again after a timeout is stored once, also
//! when the attempt given up on commits only after the retry began. F3-37: so
//! is an alarm, and what waits for that attempt never holds up a kill.
//!
//! As on 2026-12-17: the database takes the COMMIT and sits on it for longer
//! than the caller waits. A deferred trigger does that here, on the rows of
//! the test only, until the test opens its gate.
//!
//! Scratch database only:
//! `ST_TEST_DATABASE_URL=... cargo test -p bot_core --test strategy_retry_save -- --ignored`

use std::str::FromStr;
use std::time::Duration;

use bot_core::persistence::db::pool_options;
use bot_core::platform::runtime::host::{PgStorage, Storage, Write};
use bot_core::platform::runtime::kill::{Desk, Halts, Notifier, PgLedger};
use bot_core::platform::runtime::store;
use bot_core::platform::runtime::testkit::{self, btc};
use chrono::Utc;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::json;
use shared_core::fees::Role;
use shared_core::market::{ExecEvent, ExecKind, FillInfo, OrderKind, OrderRequest, OrderStatus, OrderView, Position, Tif};
use shared_core::types::Side;
use sqlx::pool::PoolConnection;
use sqlx::postgres::PgConnectOptions;
use sqlx::{PgPool, Postgres};
use tokio::sync::{Mutex, MutexGuard};

/// What the runner waits for one save, shortened.
const PATIENCE: Duration = Duration::from_millis(300);
/// One test at a time: the trigger of one waits for the tables another holds,
/// and would stop its first attempt before the COMMIT.
static ONE_AT_A_TIME: Mutex<()> = Mutex::const_new(());

fn order(client_id: &str) -> OrderRequest {
    OrderRequest {
        client_id: client_id.into(),
        instrument: btc(),
        side: Side::Buy,
        qty: dec!(0.004),
        kind: OrderKind::Limit { price: dec!(100) },
        tif: Tif::Gtc,
        reduce_only: false,
    }
}

/// `client_id` filled at once, the position after it.
fn fill(client_id: &str) -> Write {
    let ts = Utc::now();
    let event = |kind| ExecEvent { ts, client_id: client_id.into(), instrument: btc(), side: Side::Buy, kind };
    let info = FillInfo { price: dec!(100), qty: dec!(0.004), role: Role::Maker, fee: dec!(0.00008), remaining: dec!(0) };
    Write::Exec {
        events: vec![event(ExecKind::Fill(info))],
        orders: vec![OrderView {
            req: order(client_id),
            status: OrderStatus::Filled,
            filled_qty: dec!(0.004),
            avg_price: Some(dec!(100)),
            queue_ahead: None,
            triggered: false,
            created_at: ts,
            updated_at: ts,
        }],
        positions: vec![Position {
            instrument: btc(),
            qty: dec!(0.004),
            avg_entry: dec!(100),
            realized: dec!(0),
            fees: dec!(0.00008),
            funding: dec!(0),
            contract_size: dec!(1),
        }],
    }
}

struct Stage {
    pool: PgPool,
    id: String,
    account: String,
    pg: PgStorage,
    _alone: MutexGuard<'static, ()>,
}

impl Stage {
    /// Instance of its own; `table` keeps a commit with rows of it waiting
    /// while [`Self::stalled`] holds the gate.
    async fn new(name: &str, table: &str) -> Self {
        let alone = ONE_AT_A_TIME.lock().await;
        let id = format!("retry-{name}-{}", Utc::now().timestamp_micros());
        let url = std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL");
        // The name finds the connections of this test in `pg_locks`.
        let options = PgConnectOptions::from_str(&url).unwrap().application_name(&id);
        let pool = pool_options().connect_with(options).await.unwrap();
        store::ensure_schema(&pool).await.unwrap();
        let account = store::account_id(&id);
        let (column, value) = if table == "st_events" { ("instance", &id) } else { ("account", &account) };
        sqlx::raw_sql(&format!(
            "CREATE FUNCTION \"{id}\"() RETURNS trigger LANGUAGE plpgsql AS \
             $$ BEGIN PERFORM pg_advisory_xact_lock_shared(hashtextextended('{id}', 0)); RETURN NULL; END $$; \
             CREATE CONSTRAINT TRIGGER \"{id}\" AFTER INSERT ON {table} DEFERRABLE INITIALLY DEFERRED \
             FOR EACH ROW WHEN (NEW.{column} = '{value}') EXECUTE FUNCTION \"{id}\"()"
        ))
        .execute(&pool)
        .await
        .unwrap();
        let mut pg = PgStorage::new(pool.clone(), &id, 1);
        pg.write_ahead(&[order("o-1"), order("o-2")], Utc::now()).await.unwrap();
        Self { pool, id, account, pg, _alone: alone }
    }

    /// Waits until `n` connections of this test wait for a lock, one of them
    /// inside its commit, at the gate.
    async fn waiting(&self, n: i64) {
        let all = async {
            loop {
                let (now, at_gate): (i64, bool) = sqlx::query_as(
                    "SELECT COUNT(DISTINCT pid), COALESCE(BOOL_OR(locktype = 'advisory' AND mode = 'ShareLock'), false) \
                     FROM pg_locks JOIN pg_stat_activity USING (pid) WHERE NOT granted AND application_name = $1",
                )
                .bind(&self.id)
                .fetch_one(&self.pool)
                .await
                .unwrap();
                if now >= n && at_gate {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), all).await.unwrap_or_else(|_| panic!("never {n} waiting"));
    }

    /// Commits with rows of this test wait from now on.
    async fn shut(&self) -> PoolConnection<Postgres> {
        let mut gate = self.pool.acquire().await.unwrap();
        sqlx::query("SELECT pg_advisory_lock(hashtextextended($1, 0))").bind(&self.id).execute(&mut *gate).await.unwrap();
        gate
    }

    async fn open(&self, mut gate: PoolConnection<Postgres>) {
        sqlx::query("SELECT pg_advisory_unlock(hashtextextended($1, 0))").bind(&self.id).execute(&mut *gate).await.unwrap();
    }

    /// Saves `write` as the runner does while the database sits on the commit
    /// of the first attempt: that one and a retry are given up, the next retry
    /// is under way when the first commit lands.
    async fn stalled(&mut self, write: &Write) {
        let gate = self.shut().await;
        for (retry, waiting) in [(false, 1), (true, 2)] {
            assert!(tokio::time::timeout(PATIENCE, self.pg.save(write, retry)).await.is_err(), "retry {retry}: must hang");
            self.waiting(waiting).await;
        }
        let (mut pg, again) = (self.pg.clone(), write.clone());
        let last = tokio::spawn(async move { pg.save(&again, true).await });
        self.waiting(3).await;
        self.open(gate).await;
        tokio::time::timeout(Duration::from_secs(10), last).await.expect("the retry ends").unwrap().unwrap();
        self.settled().await;
    }

    /// Waits until the attempts given up have ended too: they may commit after
    /// the retry. None may leave a transaction open.
    async fn settled(&self) {
        let all = async {
            loop {
                let open: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM pg_stat_activity WHERE application_name = $1 AND state <> 'idle' AND pid <> pg_backend_pid()",
                )
                .bind(&self.id)
                .fetch_one(&self.pool)
                .await
                .unwrap();
                if open == 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), all).await.expect("a transaction was left open");
    }

    async fn one<T>(&self, sql: &str, key: &str) -> T
    where
        T: Send + Unpin + for<'r> sqlx::Decode<'r, Postgres> + sqlx::Type<Postgres>,
        (T,): for<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow>,
    {
        sqlx::query_scalar(sql).bind(key).fetch_one(&self.pool).await.unwrap()
    }

    /// The attempts given up hold nothing: the next result is stored at once.
    async fn end(mut self, table: &str) {
        let next = tokio::time::timeout(Duration::from_secs(2), self.pg.save(&fill("o-2"), false)).await;
        next.expect("nothing holds the account").unwrap();
        sqlx::raw_sql(&format!("DROP TRIGGER \"{0}\" ON {table}; DROP FUNCTION \"{0}\"()", self.id)).execute(&self.pool).await.unwrap();
    }
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn a_fill_whose_first_commit_lands_during_the_retry_is_stored_once() {
    let mut s = Stage::new("fill", "tm_events").await;
    s.stalled(&fill("o-1")).await;
    let events: i64 = s.one("SELECT COUNT(*) FROM tm_events WHERE account = $1", &s.account).await;
    let fills: i64 = s.one("SELECT COUNT(*) FROM tm_fills WHERE account = $1", &s.account).await;
    let bought: Decimal = s.one("SELECT SUM(qty) FROM tm_fills WHERE account = $1", &s.account).await;
    let filled: Decimal = s.one("SELECT filled_qty FROM tm_orders WHERE account = $1 AND client_id = 'o-1'", &s.account).await;
    let position: Decimal = s.one("SELECT qty FROM tm_positions WHERE account = $1", &s.account).await;
    let q = dec!(0.004);
    assert_eq!((events, fills, bought, filled, position), (1, 1, q, q, q), "events, fills, their sum, filled_qty, position");
    s.end("tm_events").await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn a_reject_whose_first_commit_lands_during_the_retry_is_stored_once() {
    let mut s = Stage::new("reject", "tm_events").await;
    s.stalled(&Write::Reject { client_id: "o-1".into(), reason: "risk: x".into(), at: Utc::now() }).await;
    let events: i64 = s.one("SELECT COUNT(*) FROM tm_events WHERE account = $1", &s.account).await;
    let status: String = s.one("SELECT status FROM tm_orders WHERE account = $1 AND client_id = 'o-1'", &s.account).await;
    assert_eq!((events, status.as_str()), (1, "rejected"));
    s.end("tm_events").await;
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn an_event_whose_first_commit_lands_during_the_retry_is_stored_once() {
    let mut s = Stage::new("event", "st_events").await;
    s.stalled(&Write::Event { at: Utc::now(), kind: "latency".into(), detail: json!({ "steps": 4 }) }).await;
    let events: i64 = s.one("SELECT COUNT(*) FROM st_events WHERE instance = $1", &s.id).await;
    assert_eq!(events, 1);
    s.end("st_events").await;
}

/// Through the desk, as the host does it: its one task stores kills and alarms.
#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn an_alarm_whose_first_commit_lands_during_the_retry_is_stored_once_and_holds_up_no_kill() {
    let s = Stage::new("alarm", "st_events").await;
    // Migrations 005 and 007 without the hypertable.
    sqlx::raw_sql(
        "CREATE TABLE IF NOT EXISTS alerts (severity TEXT NOT NULL, kind TEXT NOT NULL, venue TEXT, message TEXT NOT NULL, \
         ts TIMESTAMPTZ NOT NULL, symbol TEXT)",
    )
    .execute(&s.pool)
    .await
    .unwrap();
    let mut cfg = testkit::cfg(0);
    cfg.id.clone_from(&s.id);
    store::register_instance(&s.pool, &cfg, Utc::now()).await.unwrap();
    let desk = Desk::new([s.id.clone()].into(), Halts::default(), Notifier::default(), Utc::now);
    let mut ledger = PgLedger::new(&s.pool);
    let killed = "SELECT kill_reason FROM st_instances WHERE id = $1";

    let gate = s.shut().await;
    desk.kill(&s.id, "first").unwrap();
    assert!(!desk.flush(&mut ledger).await, "the database sits on the alarm");
    s.waiting(1).await;
    assert_eq!(s.one::<Option<String>>(killed, &s.id).await.as_deref(), Some("first"));
    // The next kill, while the first alarm may still commit.
    desk.clear(&s.id).unwrap();
    desk.kill(&s.id, "second").unwrap();
    let busy = tokio::time::timeout(PATIENCE, desk.flush(&mut ledger)).await;
    assert_eq!(s.one::<Option<String>>(killed, &s.id).await.as_deref(), Some("second"));
    if busy.is_err() {
        s.waiting(2).await;
    }
    s.open(gate).await;
    s.settled().await;

    assert!(desk.flush(&mut ledger).await, "everything is stored once the database answers");
    let events: Vec<String> = sqlx::query_scalar("SELECT kind || ' ' || (detail->>'reason') FROM st_events WHERE instance = $1 ORDER BY ts, id")
        .bind(&s.id)
        .fetch_all(&s.pool)
        .await
        .unwrap();
    let alerts: i64 = s.one("SELECT COUNT(*) FROM alerts WHERE symbol = $1", &s.id).await;
    assert_eq!((events, alerts), (["kill first", "kill_cleared first", "kill second"].map(String::from).to_vec(), 2), "events, alerts");
    assert_eq!(busy.ok(), Some(false), "the task that stores kills must not wait for the attempt before");
    s.end("st_events").await;
}
