//! F3-37: a connection never goes back to the pool inside a transaction.
//!
//! sqlx counts a transaction only once the BEGIN is answered. A call given up
//! on before that gives back a connection on which the server has a
//! transaction open and sqlx knows of none: the next plain write returns Ok
//! and is not committed.
//!
//! Scratch database only:
//! `ST_TEST_DATABASE_URL=... cargo test -p bot_core --test db_open_transaction -- --ignored`

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use bot_core::persistence::db::pool_options;
use chrono::Utc;
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use sqlx::{Executor, PgPool};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

/// Between the pool and the server; can keep the answer to a BEGIN.
struct Proxy {
    port: u16,
    /// Hold the answers from the next BEGIN on.
    armed: Arc<watch::Sender<bool>>,
    held: Arc<watch::Sender<bool>>,
}

impl Proxy {
    async fn start(host: String, port: u16) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = Self {
            port: listener.local_addr().unwrap().port(),
            armed: Arc::new(watch::channel(false).0),
            held: Arc::new(watch::channel(false).0),
        };
        let (armed, held) = (Arc::clone(&proxy.armed), Arc::clone(&proxy.held));
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let server = TcpStream::connect((host.as_str(), port)).await.unwrap();
                let ((from_client, to_client), (from_server, to_server)) = (client.into_split(), server.into_split());
                tokio::spawn(questions(from_client, to_server, Arc::clone(&armed), Arc::clone(&held)));
                tokio::spawn(answers(from_server, to_client, held.subscribe()));
            }
        });
        proxy
    }

    /// Begins on `pool` and drops the call while the answer is on its way.
    async fn drop_a_begin_in_flight(&self, pool: &PgPool) {
        self.armed.send_replace(true);
        let mut held = self.held.subscribe();
        tokio::select! {
            _ = pool.begin() => panic!("the BEGIN was answered"),
            seen = held.wait_for(|h| *h) => drop(seen.unwrap()),
        }
        self.held.send_replace(false);
    }
}

async fn questions(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, armed: Arc<watch::Sender<bool>>, held: Arc<watch::Sender<bool>>) {
    let mut buf = vec![0; 1 << 16];
    while let Ok(n @ 1..) = from.read(&mut buf).await {
        // Before the server has it, so its answer cannot slip through.
        if *armed.borrow() && buf[..n].windows(5).any(|w| w == b"BEGIN") {
            armed.send_replace(false);
            held.send_replace(true);
        }
        if to.write_all(&buf[..n]).await.is_err() {
            break;
        }
    }
}

async fn answers(mut from: OwnedReadHalf, mut to: OwnedWriteHalf, mut held: watch::Receiver<bool>) {
    let mut buf = vec![0; 1 << 16];
    while let Ok(n @ 1..) = from.read(&mut buf).await {
        if held.wait_for(|h| !*h).await.is_err() || to.write_all(&buf[..n]).await.is_err() {
            break;
        }
    }
}

struct Stage {
    /// The settings of every service, one connection, through the proxy.
    pool: PgPool,
    proxy: Proxy,
    /// Another connection, as every other reader and writer.
    other: PgPool,
    table: String,
}

impl Stage {
    async fn new(name: &str) -> Self {
        let table = format!("open_tx_{name}_{}", Utc::now().timestamp_micros());
        let url = std::env::var("ST_TEST_DATABASE_URL").expect("ST_TEST_DATABASE_URL");
        let direct = PgConnectOptions::from_str(&url).unwrap().ssl_mode(PgSslMode::Disable);
        let other = PgPool::connect_with(direct.clone()).await.unwrap();
        sqlx::raw_sql(&format!("CREATE TABLE {table} (n INT)")).execute(&other).await.unwrap();
        let proxy = Proxy::start(direct.get_host().to_owned(), direct.get_port()).await;
        let through = direct.host("127.0.0.1").port(proxy.port).application_name(&table);
        let pool = pool_options().max_connections(1).connect_with(through).await.unwrap();
        Self { pool, proxy, other, table }
    }

    /// A plain write through the pool that returned Ok is there for everybody.
    async fn a_plain_write_is_committed(self) {
        sqlx::query(&format!("INSERT INTO {} VALUES (1)", self.table)).execute(&self.pool).await.expect("the write itself works");
        let seen: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {}", self.table)).fetch_one(&self.other).await.unwrap();
        let state: String = sqlx::query_scalar("SELECT COALESCE(STRING_AGG(state, ', '), 'none') FROM pg_stat_activity WHERE application_name = $1")
            .bind(&self.table)
            .fetch_one(&self.other)
            .await
            .unwrap();
        self.pool.close().await;
        sqlx::raw_sql(&format!("DROP TABLE {}", self.table)).execute(&self.other).await.unwrap();
        assert_eq!(seen, 1, "the write returned Ok, rows another connection sees; its connection is now: {state}");
    }

    async fn pid(&self) -> i32 {
        sqlx::query_scalar("SELECT pg_backend_pid()").fetch_one(&self.pool).await.unwrap()
    }
}

#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn a_write_after_a_begin_dropped_in_flight_is_committed() {
    let s = Stage::new("dropped").await;
    s.proxy.drop_a_begin_in_flight(&s.pool).await;
    s.a_plain_write_is_committed().await;
}

/// The same end state without the race: a transaction sqlx knows nothing of.
#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn a_write_after_an_unknown_open_transaction_is_committed() {
    let s = Stage::new("unknown").await;
    s.pool.execute("BEGIN").await.unwrap();
    s.a_plain_write_is_committed().await;
}

/// The check closes only what it must: every ordinary use keeps its connection.
#[tokio::test]
#[ignore = "needs a scratch Postgres (ST_TEST_DATABASE_URL)"]
async fn ordinary_use_keeps_the_connection() {
    let s = Stage::new("kept").await;
    let insert = format!("INSERT INTO {} VALUES ($1)", s.table);
    let pid = s.pid().await;
    for n in 0..20 {
        sqlx::query(&insert).bind(n).execute(&s.pool).await.unwrap();
        let mut tx = s.pool.begin().await.unwrap();
        sqlx::query(&insert).bind(n).execute(&mut *tx).await.unwrap();
        if n % 2 == 0 {
            tx.commit().await.unwrap();
        } else {
            drop(tx); // sqlx rolls it back in the release
        }
        let mut failed = s.pool.begin().await.unwrap();
        failed.execute("SELECT 1 / 0").await.unwrap_err();
        drop(failed);
        assert_eq!(s.pid().await, pid, "round {n}");
    }
    let rows: i64 = sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {}", s.table)).fetch_one(&s.other).await.unwrap();
    assert_eq!(rows, 20 + 10, "plain writes and committed ones");
    s.a_connection_that_died_is_replaced(pid).await;
}

impl Stage {
    /// The check fails on it: no worse than before, the next call has a new one.
    async fn a_connection_that_died_is_replaced(self, pid: i32) {
        let held = self.pool.acquire().await.unwrap();
        sqlx::query("SELECT pg_terminate_backend($1)").bind(pid).execute(&self.other).await.unwrap();
        drop(held);
        let next = tokio::time::timeout(Duration::from_secs(1), self.pid()).await.expect("the pool goes on at once");
        assert_ne!(next, pid);
        self.pool.close().await;
        sqlx::raw_sql(&format!("DROP TABLE {}", self.table)).execute(&self.other).await.unwrap();
    }
}
