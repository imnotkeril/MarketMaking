//! Halt state (H-B12, H-B16): why and when trading was halted by the kill
//! switch, shared between the bot (risk publisher / supervisor record the
//! reason), the control endpoints (manual kill, clear-kill) and the stream
//! aggregator (publishes it to the dashboard). The kill itself stays in the
//! lock-free `AtomicBool`; this carries the human-readable reason AND the
//! durable copy: every kill is written to a [`KillStore`] (one row per
//! symbol) so it survives a restart (R-06). The store is read at startup by
//! [`load_initial`], which fails closed.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};
use tokio::sync::Notify;

/// Reason recorded when the kill flag was raised by a path that did not name
/// a cause (pre-trade check, shutdown). A more specific reason replaces it.
pub const GENERIC_REASON: &str = "kill switch triggered";

/// Why and when trading was halted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HaltInfo {
    pub reason: String,
    pub at: DateTime<Utc>,
}

/// Durable kill storage, keyed by trading symbol.
#[async_trait]
pub trait KillStore: Send + Sync + std::fmt::Debug {
    /// The persisted kill for `symbol`, if any.
    async fn load(&self, symbol: &str) -> Result<Option<HaltInfo>, String>;
    /// Upserts the kill row for `symbol`.
    async fn save(&self, symbol: &str, info: &HaltInfo) -> Result<(), String>;
    /// Deletes the kill row for `symbol` (no-op if absent).
    async fn clear(&self, symbol: &str) -> Result<(), String>;
}

/// `kill_state` table in `TimescaleDB` (migration 009).
#[derive(Debug, Clone)]
pub struct PgKillStore {
    pool: PgPool,
}

impl PgKillStore {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl KillStore for PgKillStore {
    async fn load(&self, symbol: &str) -> Result<Option<HaltInfo>, String> {
        let row = sqlx::query("SELECT reason, killed_at FROM kill_state WHERE symbol = $1")
            .bind(symbol)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| e.to_string())?;
        row.map(|r| {
            Ok(HaltInfo {
                reason: r.try_get("reason").map_err(|e: sqlx::Error| e.to_string())?,
                at: r.try_get("killed_at").map_err(|e: sqlx::Error| e.to_string())?,
            })
        })
        .transpose()
    }

    async fn save(&self, symbol: &str, info: &HaltInfo) -> Result<(), String> {
        sqlx::query(
            "INSERT INTO kill_state (symbol, reason, killed_at) VALUES ($1, $2, $3) \
             ON CONFLICT (symbol) DO UPDATE SET reason = EXCLUDED.reason, killed_at = EXCLUDED.killed_at",
        )
        .bind(symbol)
        .bind(&info.reason)
        .bind(info.at)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    async fn clear(&self, symbol: &str) -> Result<(), String> {
        sqlx::query("DELETE FROM kill_state WHERE symbol = $1")
            .bind(symbol)
            .execute(&self.pool)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// In-memory [`KillStore`] (tests, and the stand-in for a durable store).
/// `set_failing(true)` makes every call error, to exercise fail-closed paths.
#[derive(Debug, Default)]
pub struct MemoryKillStore {
    rows: Mutex<HashMap<String, HaltInfo>>,
    failing: AtomicBool,
}

impl MemoryKillStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_failing(&self, failing: bool) {
        self.failing.store(failing, Ordering::Release);
    }

    fn check(&self) -> Result<(), String> {
        if self.failing.load(Ordering::Acquire) {
            Err("store unavailable".to_string())
        } else {
            Ok(())
        }
    }

    fn rows(&self) -> std::sync::MutexGuard<'_, HashMap<String, HaltInfo>> {
        self.rows.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[async_trait]
impl KillStore for MemoryKillStore {
    async fn load(&self, symbol: &str) -> Result<Option<HaltInfo>, String> {
        self.check()?;
        Ok(self.rows().get(symbol).cloned())
    }

    async fn save(&self, symbol: &str, info: &HaltInfo) -> Result<(), String> {
        self.check()?;
        self.rows().insert(symbol.to_string(), info.clone());
        Ok(())
    }

    async fn clear(&self, symbol: &str) -> Result<(), String> {
        self.check()?;
        self.rows().remove(symbol);
        Ok(())
    }
}

/// The kill to start with (fail closed): the persisted kill if there is one;
/// a synthetic "store unavailable / unreadable" kill if the store is missing
/// or cannot be read; `None` only when the store was read and holds no kill
/// for `symbol`.
pub async fn load_initial(store: Option<&Arc<dyn KillStore>>, symbol: &str) -> Option<HaltInfo> {
    let fail_closed = |why: String| {
        Some(HaltInfo {
            reason: format!("{why}: starting halted (clear-kill after the store is back)"),
            at: Utc::now(),
        })
    };
    let Some(store) = store else {
        return fail_closed("kill store unavailable (database not reachable)".to_string());
    };
    match store.load(symbol).await {
        Ok(found) => found,
        Err(err) => fail_closed(format!("kill store unreadable ({err})")),
    }
}

struct Shared {
    info: Mutex<Option<HaltInfo>>,
    /// Serializes store writes so the last in-memory state is the last write.
    persist_lock: tokio::sync::Mutex<()>,
    resume: Notify,
}

/// Cheap `Clone` handle; the first recorded reason wins (a later trigger of
/// the already-active kill must not overwrite the root cause), except that
/// the generic reason is replaced by a specific one.
#[derive(Clone)]
pub struct HaltState {
    shared: Arc<Shared>,
    store: Option<(Arc<dyn KillStore>, String)>,
}

impl std::fmt::Debug for HaltState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HaltState")
            .field("info", &self.get())
            .field("durable", &self.store.is_some())
            .finish_non_exhaustive()
    }
}

impl Default for HaltState {
    fn default() -> Self {
        Self {
            shared: Arc::new(Shared {
                info: Mutex::new(None),
                persist_lock: tokio::sync::Mutex::new(()),
                resume: Notify::new(),
            }),
            store: None,
        }
    }
}

impl HaltState {
    /// Halt state with no durable store (tests, DB-less runs).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Halt state that persists to `store` under `symbol`.
    #[must_use]
    pub fn with_store(store: Option<Arc<dyn KillStore>>, symbol: impl Into<String>) -> Self {
        Self {
            store: store.map(|s| (s, symbol.into())),
            ..Self::default()
        }
    }

    fn info(&self) -> std::sync::MutexGuard<'_, Option<HaltInfo>> {
        self.shared.info.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Restores a kill loaded from the store at startup (does not write).
    pub fn restore(&self, info: HaltInfo) {
        *self.info() = Some(info);
    }

    /// Records the halt reason unless one is already recorded; a specific
    /// reason replaces [`GENERIC_REASON`] (keeping the original time).
    /// Returns `true` if the recorded state changed (caller should persist).
    pub fn record(&self, reason: impl Into<String>) -> bool {
        let reason = reason.into();
        let mut guard = self.info();
        match guard.as_mut() {
            None => {
                *guard = Some(HaltInfo { reason, at: Utc::now() });
                true
            }
            Some(existing) if existing.reason == GENERIC_REASON && reason != GENERIC_REASON => {
                existing.reason = reason;
                true
            }
            Some(_) => false,
        }
    }

    #[must_use]
    pub fn get(&self) -> Option<HaltInfo> {
        self.info().clone()
    }

    /// `true` when a durable store is attached.
    #[must_use]
    pub fn is_durable(&self) -> bool {
        self.store.is_some()
    }

    /// Writes the current halt (if any) to the durable store. Idempotent.
    /// The bot calls it in the background with a timeout (R-21): raising the
    /// flag and cancelling never wait on it. Writes are serialized; a write
    /// that starts after a clear-kill writes nothing.
    ///
    /// # Errors
    /// The store error text, or "kill store unavailable" when there is none.
    pub async fn persist(&self) -> Result<(), String> {
        let Some((store, symbol)) = &self.store else {
            return Err("kill store unavailable".to_string());
        };
        let _guard = self.shared.persist_lock.lock().await;
        match self.get() {
            Some(info) => store.save(symbol, &info).await,
            None => Ok(()),
        }
    }

    /// Clear-kill: deletes the durable row first (so a failure leaves the bot
    /// halted), then forgets the in-memory halt, lowers `kill_flag` and wakes
    /// the supervisor to resume trading.
    ///
    /// # Errors
    /// The store error text, or "kill store unavailable" when there is none;
    /// the kill stays active in that case.
    pub async fn clear_kill(&self, kill_flag: &AtomicBool) -> Result<(), String> {
        let Some((store, symbol)) = &self.store else {
            return Err("kill store unavailable (database not reachable): restart the bot once it is back".to_string());
        };
        let _guard = self.shared.persist_lock.lock().await;
        store.clear(symbol).await?;
        *self.info() = None;
        kill_flag.store(false, Ordering::Release);
        self.shared.resume.notify_one();
        Ok(())
    }

    /// Resolves after a [`Self::clear_kill`] (a permit is kept if the clear
    /// happened before the call).
    pub async fn wait_resume(&self) {
        self.shared.resume.notified().await;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn durable(store: &Arc<MemoryKillStore>, symbol: &str) -> HaltState {
        let dynamic: Arc<dyn KillStore> = store.clone();
        HaltState::with_store(Some(dynamic), symbol)
    }

    fn as_dyn(store: &Arc<MemoryKillStore>) -> Arc<dyn KillStore> {
        store.clone()
    }

    #[test]
    fn starts_empty() {
        assert!(HaltState::new().get().is_none());
    }

    #[test]
    fn first_reason_wins_and_is_shared_by_clones() {
        let halt = HaltState::new();
        let clone = halt.clone();
        assert!(halt.record("daily loss"));
        assert!(!clone.record("manual"));
        assert_eq!(clone.get().expect("recorded").reason, "daily loss");
    }

    #[test]
    fn specific_reason_replaces_generic_but_keeps_time() {
        let halt = HaltState::new();
        assert!(halt.record(GENERIC_REASON));
        let at = halt.get().expect("recorded").at;
        assert!(halt.record("daily_loss_pct: loss 312.00 > limit 300.00 (3% of 10000)"));
        let got = halt.get().expect("recorded");
        assert_eq!(got.at, at);
        assert!(got.reason.starts_with("daily_loss_pct"));
        assert!(!halt.record(GENERIC_REASON), "generic never replaces a specific reason");
    }

    #[tokio::test]
    async fn should_stay_halted_with_same_reason_and_time_when_restarted() {
        let store = Arc::new(MemoryKillStore::new());
        let before = durable(&store, "ETH/USDT");
        before.record("manual kill (dashboard)");
        before.persist().await.expect("persist");
        let saved = before.get().expect("recorded");

        // "Restart": a brand new HaltState reads the store at startup.
        let loaded = load_initial(Some(&as_dyn(&store)), "ETH/USDT").await.expect("kill survives restart");
        assert_eq!(loaded, saved);
        let after = durable(&store, "ETH/USDT");
        after.restore(loaded);
        assert_eq!(after.get(), Some(saved));
    }

    #[tokio::test]
    async fn should_not_halt_other_symbol_when_one_symbol_is_killed() {
        let store = Arc::new(MemoryKillStore::new());
        let eth = durable(&store, "ETH/USDT");
        eth.record("manual kill (dashboard)");
        eth.persist().await.expect("persist");
        assert!(load_initial(Some(&as_dyn(&store)), "BTC/USDT").await.is_none());
        assert!(load_initial(Some(&as_dyn(&store)), "ETH/USDT").await.is_some());
    }

    #[tokio::test]
    async fn should_fail_closed_when_store_missing() {
        let got = load_initial(None, "ETH/USDT").await.expect("halted");
        assert!(got.reason.contains("kill store unavailable"), "{}", got.reason);
        assert!(got.reason.contains("starting halted"), "{}", got.reason);
    }

    #[tokio::test]
    async fn should_fail_closed_when_store_unreadable() {
        let store = Arc::new(MemoryKillStore::new());
        store.set_failing(true);
        let got = load_initial(Some(&as_dyn(&store)), "ETH/USDT").await.expect("halted");
        assert!(got.reason.contains("kill store unreadable"), "{}", got.reason);
    }

    #[tokio::test]
    async fn should_start_running_when_store_is_readable_and_empty() {
        let store = Arc::new(MemoryKillStore::new());
        assert!(load_initial(Some(&as_dyn(&store)), "ETH/USDT").await.is_none());
    }

    #[tokio::test]
    async fn persist_overwrites_generic_with_refined_reason() {
        let store = Arc::new(MemoryKillStore::new());
        let halt = durable(&store, "ETH/USDT");
        halt.record(GENERIC_REASON);
        halt.persist().await.expect("persist");
        assert!(halt.record("max_drawdown_pct: drawdown 12.00% > limit 10.00%"));
        halt.persist().await.expect("persist");
        let stored = store.load("ETH/USDT").await.expect("load").expect("row");
        assert!(stored.reason.starts_with("max_drawdown_pct"), "{}", stored.reason);
    }

    #[tokio::test]
    async fn persist_without_store_errors() {
        let halt = HaltState::new();
        assert!(!halt.is_durable());
        halt.record("x");
        assert!(halt.persist().await.is_err());
    }

    #[tokio::test]
    async fn should_write_nothing_when_persist_runs_after_clear_kill() {
        let store = Arc::new(MemoryKillStore::new());
        let halt = durable(&store, "ETH/USDT");
        assert!(halt.is_durable());
        let flag = AtomicBool::new(true);
        halt.record("manual kill (dashboard)");
        halt.clear_kill(&flag).await.expect("clear");
        halt.persist().await.expect("persist");
        assert!(store.load("ETH/USDT").await.expect("load").is_none(), "late retry must not resurrect the kill");
    }

    #[tokio::test]
    async fn clear_kill_removes_row_lowers_flag_and_wakes_waiter() {
        let store = Arc::new(MemoryKillStore::new());
        let halt = durable(&store, "ETH/USDT");
        let flag = AtomicBool::new(true);
        halt.record("manual kill (dashboard)");
        halt.persist().await.expect("persist");

        halt.clear_kill(&flag).await.expect("clear");

        assert!(!flag.load(Ordering::Acquire));
        assert!(halt.get().is_none());
        assert!(store.load("ETH/USDT").await.expect("load").is_none());
        // permit kept: a waiter that starts after the clear still resumes.
        tokio::time::timeout(Duration::from_millis(200), halt.wait_resume())
            .await
            .expect("resume signalled");
    }

    #[tokio::test]
    async fn clear_kill_keeps_halt_when_store_fails() {
        let store = Arc::new(MemoryKillStore::new());
        let halt = durable(&store, "ETH/USDT");
        let flag = AtomicBool::new(true);
        halt.record("manual kill (dashboard)");
        halt.persist().await.expect("persist");
        store.set_failing(true);

        let err = halt.clear_kill(&flag).await.expect_err("must fail");

        assert!(err.contains("store unavailable"), "{err}");
        assert!(flag.load(Ordering::Acquire), "kill stays active");
        assert!(halt.get().is_some());
    }

    #[tokio::test]
    async fn clear_kill_without_store_is_refused() {
        let halt = HaltState::new();
        let flag = AtomicBool::new(true);
        assert!(halt.clear_kill(&flag).await.is_err());
        assert!(flag.load(Ordering::Acquire));
    }
}
