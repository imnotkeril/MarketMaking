//! The one running host and its right to write (F3-38).
//!
//! A second host would overwrite the positions of the first, so the host holds
//! a Postgres advisory lock for as long as it runs. The lock lives and dies with
//! one connection ([`HostLock`]); a restart of the database frees it. The host
//! outlives that: it trades on in memory, writes nothing, takes the lock again on
//! a new connection and goes on if no other host ran in between.
//!
//! - Every writer of the host gets its transactions from [`Db::begin`]. While the
//!   lock is not held that fails at once, without a word to the database.
//! - The process learns of a loss later than the server, and the pool has other
//!   connections. So the BEGIN itself asks the server whether the session with the
//!   host lock is alive, in the same round trip: each session holds a second lock
//!   under a random key, its token.
//! - A write may pass that check and commit after the lock is gone. Each holds
//!   [`WRITE_LOCK`] shared until it ends, taken before the check, and who takes
//!   the host lock waits for all of them before it reads anything. So a write
//!   that commits late is still one from before the new owner.
//! - Nobody ran in between if no host has begun since ([`HOST_START`]) and every
//!   instance has the generation this process gave it. A bump whose commit was
//!   never answered counts as somebody else's: the host ends, which is safe.
//!
//! Reads are not fenced.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, Executor, PgConnection, PgPool, Postgres, Transaction};
use tokio::sync::Notify;
use tracing::{error, info, warn};

/// Advisory lock of the one running host ("mm-strat" in ASCII).
const HOST_LOCK: i64 = 0x6d6d_2d73_7472_6174;
/// Held shared by every write of a host until it ends ("mm-write" in ASCII).
const WRITE_LOCK: i64 = 0x6d6d_2d77_7269_7465;
/// `st_events.kind` of the line each host writes once it has the lock.
pub const HOST_START: &str = "host_start";
/// How often the connection with the host lock is checked.
const CHECK_EVERY: Duration = Duration::from_secs(1);
/// Longest wait for its answer, and for one attempt to take the lock again.
const TIMEOUT: Duration = Duration::from_secs(10);
/// Pause between two of these attempts.
const RETRY_EVERY: Duration = Duration::from_secs(1);
/// Every n-th failed attempt is logged (about once a minute).
const LOG_EVERY: u32 = 60;
/// SQLSTATE of the check in [`begin_statement`] when the token is free.
const NOT_HELD: &str = "22012";

// ---------------------------------------------------------------- state

#[derive(Debug, Default)]
struct State {
    /// Key of the session that holds the host lock; `None`: not held.
    token: Option<i64>,
    /// `st_events.id` of the [`HOST_START`] of this process.
    started: i64,
    /// Generation of each instance as this process found or made it.
    generations: BTreeMap<String, u64>,
}

/// Whether this process may write. Cheap to clone.
#[derive(Debug, Clone, Default)]
pub struct Fence(Arc<(Mutex<State>, Notify)>);

impl Fence {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0 .0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[must_use]
    pub fn is_held(&self) -> bool {
        self.state().token.is_some()
    }

    fn close(&self) {
        self.state().token = None;
    }

    /// The server said that the session of `token` is gone.
    fn lost(&self, token: i64) {
        let mut state = self.state();
        if state.token == Some(token) {
            state.token = None;
            self.0 .1.notify_one();
        }
    }
}

/// In one round trip: BEGIN, stay among the writes a new owner waits for, and
/// fail (division by zero) unless the session of `token` still holds it. Trying
/// a lock somebody holds takes nothing; the key of a dead session is nobody's.
/// A session that is cut off inside a transaction must not hold up the new owner.
fn begin_statement(token: i64) -> String {
    format!(
        "BEGIN; SET LOCAL idle_in_transaction_session_timeout = '10s'; SELECT pg_advisory_xact_lock_shared({WRITE_LOCK}); \
         SELECT 1 / (NOT pg_try_advisory_xact_lock_shared({token}))::int"
    )
}

fn not_held() -> sqlx::Error {
    sqlx::Error::Io(std::io::Error::other("the host lock is not held, nothing is written"))
}

// ---------------------------------------------------------------- database

/// The database as the writers of a host see it. A plain pool turns into one
/// without a fence, for tools and tests.
#[derive(Debug, Clone)]
pub struct Db {
    pool: PgPool,
    fence: Option<Fence>,
}

impl From<PgPool> for Db {
    fn from(pool: PgPool) -> Self {
        Self { pool, fence: None }
    }
}

impl From<&PgPool> for Db {
    fn from(pool: &PgPool) -> Self {
        pool.clone().into()
    }
}

impl From<&Self> for Db {
    fn from(db: &Self) -> Self {
        db.clone()
    }
}

impl Db {
    /// `pool` must close connections that come back inside a transaction, as
    /// [`crate::persistence::db::pool_options`] does: a refused BEGIN leaves one.
    #[must_use]
    pub const fn fenced(pool: PgPool, fence: Fence) -> Self {
        Self { pool, fence: Some(fence) }
    }

    /// For reads only.
    #[must_use]
    pub const fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Whether a write has a chance right now.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.fence.as_ref().is_none_or(Fence::is_held)
    }

    /// The only way to write: a transaction that began while this process held
    /// the host lock.
    ///
    /// # Errors
    /// The host lock is not held, or any database error.
    pub async fn begin(&self) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        let Some(fence) = &self.fence else { return self.pool.begin().await };
        let Some(token) = fence.state().token else { return Err(not_held()) };
        self.pool.begin_with(begin_statement(token)).await.map_err(|e| {
            if e.as_database_error().and_then(sqlx::error::DatabaseError::code).as_deref() != Some(NOT_HELD) {
                return e;
            }
            fence.lost(token);
            not_held()
        })
    }

    /// This process gave `instance` this generation.
    pub(super) fn ran(&self, instance: &str, generation: u64) {
        if let Some(fence) = &self.fence {
            fence.state().generations.insert(instance.to_owned(), generation);
        }
    }
}

// ---------------------------------------------------------------- lock

/// Why the host lock was not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The database is away, or not done with the session before.
    NotYet(String),
    /// Another host runs or ran: this one must not write any more.
    Never(String),
}

fn later(e: impl std::fmt::Display) -> Refused {
    Refused::NotYet(format!("database: {e}"))
}

/// The connection that holds the host lock.
#[async_trait]
pub trait Lock: Send {
    /// Whether the connection, and the lock with it, is still there.
    async fn alive(&mut self) -> Result<(), String>;

    /// Takes the lock on a new connection and lets the writers go on, if no
    /// other host ran since it was lost.
    async fn again(&mut self) -> Result<(), Refused>;
}

/// [`Lock`] in Postgres.
#[derive(Debug)]
pub struct HostLock {
    options: PgConnectOptions,
    fence: Fence,
    conn: Option<(PgConnection, i64)>,
    /// Tokens of sessions given up on. The server may not know yet that they are
    /// gone, and one of them may have the host lock.
    old: Vec<i64>,
}

/// Condition on a row of `pg_locks`: the advisory lock with the one key `$n`.
fn has_key(row: &str, key: &str) -> String {
    format!(
        "{row}.locktype = 'advisory' AND {row}.granted AND {row}.objsubid = 1 \
         AND {row}.database = (SELECT oid FROM pg_database WHERE datname = current_database()) \
         AND ({row}.classid::bigint << 32 | {row}.objid::bigint) = {key}"
    )
}

impl HostLock {
    #[must_use]
    pub const fn new(options: PgConnectOptions, fence: Fence) -> Self {
        Self { options, fence, conn: None, old: Vec::new() }
    }

    /// Takes the lock and waits for the writes of the owner before. The writers
    /// still have to wait, for [`Self::start`] or the proof in [`Lock::again`].
    ///
    /// # Errors
    /// [`Refused`]; [`Refused::Never`]: another host has it right now.
    pub async fn take(&mut self) -> Result<(), Refused> {
        self.drop_session();
        let mut conn = PgConnection::connect_with(&self.options).await.map_err(later)?;
        // Known before the host lock is asked for, so that a session given up on
        // while it gets that lock can be told from another host.
        let token: i64 =
            sqlx::query_scalar("SELECT hashtextextended(gen_random_uuid()::text, 0)").fetch_one(&mut conn).await.map_err(later)?;
        let conn = &mut self.conn.insert((conn, token)).0;
        sqlx::query("SELECT pg_advisory_lock($1)").bind(token).execute(&mut *conn).await.map_err(later)?;
        let free: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_lock($1)").bind(HOST_LOCK).fetch_one(&mut *conn).await.map_err(later)?;
        if !free {
            return Err(Self::owner(conn, &self.old).await.map_err(later)?);
        }
        let drain = format!("SET lock_timeout = '3s'; SELECT pg_advisory_lock({WRITE_LOCK}); SELECT pg_advisory_unlock({WRITE_LOCK})");
        conn.execute(drain.as_str())
            .await
            .map_err(|e| Refused::NotYet(format!("a write from before has not ended: {e}")))?;
        self.old.clear();
        Ok(())
    }

    /// Who has the host lock: a session of this process that the server still
    /// keeps is ended, anybody else is another host.
    async fn owner(conn: &mut PgConnection, old: &[i64]) -> Result<Refused, sqlx::Error> {
        let (host, mine) = (has_key("h", "$1"), has_key("t", "ANY($2)"));
        let owner: Option<(i32, bool)> = sqlx::query_as(&format!(
            "SELECT h.pid, EXISTS (SELECT FROM pg_locks t WHERE t.pid = h.pid AND {mine}) FROM pg_locks h WHERE {host}"
        ))
        .bind(HOST_LOCK)
        .bind(old)
        .fetch_optional(&mut *conn)
        .await?;
        Ok(match owner {
            None => Refused::NotYet("the host lock was let go just now".into()),
            Some((_, false)) => Refused::Never("another strategy_host is running on this database".into()),
            Some((pid, true)) => {
                sqlx::query("SELECT pg_terminate_backend($1)").bind(pid).execute(conn).await?;
                Refused::NotYet("the server had not noticed the end of the connection before".into())
            }
        })
    }

    /// A new host begins, with the lock taken and the schema there: from now on
    /// it may write.
    ///
    /// # Errors
    /// On any database error, or without the lock.
    pub async fn start(&mut self) -> Result<(), sqlx::Error> {
        let (conn, token) = self.conn.as_mut().ok_or_else(not_held)?;
        let generations = generations(conn).await?;
        let started = sqlx::query_scalar("INSERT INTO st_events (ts, kind, detail) VALUES (now(), $1, '{}') RETURNING id")
            .bind(HOST_START)
            .fetch_one(conn)
            .await?;
        *self.fence.state() = State { token: Some(*token), started, generations };
        Ok(())
    }

    /// Why this process is not the last host that ran, if so.
    async fn overtaken(&mut self) -> Result<Option<String>, sqlx::Error> {
        let (conn, _) = self.conn.as_mut().ok_or_else(not_held)?;
        let (started, own) = {
            let state = self.fence.state();
            (state.started, state.generations.clone())
        };
        let other: bool = sqlx::query_scalar("SELECT EXISTS (SELECT FROM st_events WHERE instance IS NULL AND kind = $1 AND id > $2)")
            .bind(HOST_START)
            .bind(started)
            .fetch_one(&mut *conn)
            .await?;
        if other {
            return Ok(Some("another strategy_host started meanwhile".into()));
        }
        // An instance registered since has never run.
        let moved = |(id, now): (String, u64)| {
            let mine = own.get(&id).copied().unwrap_or(0);
            (now != mine).then(|| format!("{id} is at generation {now}, not {mine}: another strategy_host ran meanwhile"))
        };
        Ok(generations(conn).await?.into_iter().find_map(moved))
    }

    fn drop_session(&mut self) {
        self.old.extend(self.conn.take().map(|(_, token)| token));
    }
}

async fn generations(conn: &mut PgConnection) -> Result<BTreeMap<String, u64>, sqlx::Error> {
    let rows: Vec<(String, i64)> = sqlx::query_as("SELECT id, generation FROM st_instances").fetch_all(conn).await?;
    rows.into_iter().map(|(id, n)| Ok((id, u64::try_from(n).map_err(|e| sqlx::Error::Decode(Box::new(e)))?))).collect()
}

#[async_trait]
impl Lock for HostLock {
    async fn alive(&mut self) -> Result<(), String> {
        let (conn, _) = self.conn.as_mut().ok_or("no connection")?;
        conn.ping().await.map_err(|e| e.to_string())
    }

    async fn again(&mut self) -> Result<(), Refused> {
        self.take().await?;
        if let Some(why) = self.overtaken().await.map_err(later)? {
            return Err(Refused::Never(why));
        }
        self.fence.state().token = self.conn.as_ref().map(|(_, token)| *token);
        Ok(())
    }
}

/// Watches the connection with the host lock and takes the lock again when it is
/// lost. Ends only when another host runs or ran: this process must end then, and
/// writes nothing any more.
pub async fn hold(mut lock: impl Lock, fence: Fence) {
    loop {
        // A writer may hear of the loss first.
        let _ = tokio::time::timeout(CHECK_EVERY, fence.0 .1.notified()).await;
        let why = match tokio::time::timeout(TIMEOUT, lock.alive()).await {
            Ok(Ok(())) if fence.is_held() => continue,
            Ok(Ok(())) => "the server does not know its session".to_owned(),
            Ok(Err(e)) => e,
            Err(_) => "no answer".to_owned(),
        };
        fence.close();
        error!(error = %why, "the host lock is lost: nothing is written and new orders are refused until it is held again");
        let mut failed = 0_u32;
        loop {
            match tokio::time::timeout(TIMEOUT, lock.again()).await.unwrap_or_else(|_| Err(Refused::NotYet("no answer".into()))) {
                Ok(()) => break,
                Err(Refused::Never(why)) => {
                    error!(why, "the host lock cannot be taken again: this host ends and writes nothing");
                    return;
                }
                Err(Refused::NotYet(why)) => {
                    if failed.is_multiple_of(LOG_EVERY) {
                        warn!(why, failed, "the host lock is not held yet");
                    }
                    failed += 1;
                }
            }
            tokio::time::sleep(RETRY_EVERY).await;
        }
        info!("the host lock is held again and no other host ran in between: results are stored again");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A lock connection that answers `answers` times, then fails or hangs; what
    /// comes of the attempts to take the lock again, in order.
    struct Fake {
        answers: u32,
        hangs: bool,
        again: Vec<Result<(), Refused>>,
        fence: Fence,
    }

    impl Fake {
        fn new(hangs: bool, again: Vec<Result<(), Refused>>) -> (Self, Fence) {
            let fence = Fence::default();
            fence.state().token = Some(1);
            (Self { answers: 3, hangs, again, fence: fence.clone() }, fence)
        }
    }

    #[async_trait]
    impl Lock for Fake {
        async fn alive(&mut self) -> Result<(), String> {
            if self.answers > 0 {
                self.answers -= 1;
                return Ok(());
            }
            if self.hangs {
                std::future::pending::<()>().await;
            }
            Err("connection closed".into())
        }

        async fn again(&mut self) -> Result<(), Refused> {
            let result = self.again.remove(0);
            if result.is_ok() {
                self.fence.state().token = Some(2);
                self.answers = u32::MAX;
            }
            result
        }
    }

    async fn after(secs: u64) {
        tokio::time::sleep(Duration::from_secs(secs)).await;
    }

    /// Until F3-38 the host ended here (R-09, F3-25).
    #[tokio::test(start_paused = true)]
    async fn should_live_on_without_the_lock_and_let_nobody_write_until_it_is_back() {
        for hangs in [false, true] {
            let away = || Err(Refused::NotYet("database: refused".into()));
            let (lock, fence) = Fake::new(hangs, vec![away(), away(), away(), Ok(())]);
            let guard = tokio::spawn(hold(lock, fence.clone()));
            tokio::time::sleep(Duration::from_millis(3_500)).await;
            assert!(fence.is_held(), "kept while it answers (hangs: {hangs})");
            after(if hangs { 11 } else { 1 }).await;
            assert!(!fence.is_held(), "closed (hangs: {hangs})");
            after(5).await;
            assert!(fence.is_held(), "taken again (hangs: {hangs})");
            after(3_600).await;
            assert!(!guard.is_finished() && fence.is_held(), "and kept (hangs: {hangs})");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn should_end_when_another_host_has_the_lock() {
        let (lock, fence) = Fake::new(false, vec![Err(Refused::NotYet("away".into())), Err(Refused::Never("another".into()))]);
        let guard = tokio::spawn(hold(lock, fence.clone()));
        after(10).await;
        assert!(guard.is_finished() && !fence.is_held(), "no write after it either");
    }

    #[tokio::test(start_paused = true)]
    async fn should_look_at_once_when_a_writer_hears_of_the_loss_first() {
        let (lock, fence) = Fake::new(false, vec![Ok(())]);
        let guard = tokio::spawn(hold(lock, fence.clone()));
        tokio::time::sleep(Duration::from_millis(100)).await;
        fence.lost(7);
        assert!(fence.is_held(), "of an earlier session");
        fence.lost(1);
        assert!(!fence.is_held());
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert!(fence.is_held() && !guard.is_finished());
    }
}
