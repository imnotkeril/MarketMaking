//! Database connection pool and the buffered batch [`PersistenceWriter`]
//! (ADR-005).
//!
//! The writer owns the never-drop `fill_persist` `mpsc::Receiver<Fill>`
//! (delivered fills must never be lost) plus broadcast receivers for
//! quotes/signals/alerts/health. Every `flush_interval_ms` (or when a
//! buffer reaches `flush_max_rows`), each buffer is written in a single
//! multi-row `INSERT` inside its own transaction via `sqlx::query()`
//! (runtime API — no compile-time DB connection required, per task brief).
//!
//! On shutdown (`bus.is_shutdown()` + all inputs drained), the writer
//! force-flushes all buffers before returning.

use std::fmt::Display;
use std::future::Future;
use std::str::FromStr;
use std::time::Duration;

use chrono::Utc;
use dashboard_api::halt::HaltInfo;
use dashboard_api::storage::{serve_waiting, Storage};
use shared_core::types::{Alert, BotError, Fill, HealthSnapshot, PnLState, PositionState, Quote, RegimeState, SignalState};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Executor, PgConnection, PgPool, Row};
use tracing::{debug, error, info, warn};

use super::repositories::pnl_snapshots::PnlSnapshotRow;
use super::repositories::{alerts, fills, pnl_snapshots, quotes, signals, venue_health};
use crate::bus::{Bus, FillPersistReceiver};
use crate::config::PersistenceConfig;

/// Creates a `PgPool` connected to `database_url`.
///
/// # Errors
/// Returns [`shared_core::types::BotError::DatabaseError`] if the pool
/// cannot be established.
pub async fn connect(database_url: &str) -> Result<PgPool, shared_core::types::BotError> {
    // The short acquire timeout also bounds each connect attempt: retry a few
    // times so a database that is still starting up is not missed.
    let mut last_err = String::new();
    for attempt in 1..=CONNECT_ATTEMPTS {
        match pool_options().connect(database_url).await {
            Ok(pool) => return Ok(pool),
            Err(e) => {
                warn!(attempt, error = %e, "database connect attempt failed");
                last_err = e.to_string();
            }
        }
        if attempt < CONNECT_ATTEMPTS {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
    Err(shared_core::types::BotError::DatabaseError(last_err))
}

/// Upper bound on waiting for a pooled connection (R-21): a hung database
/// fails a kill persist or an order-event insert in 2 s instead of sqlx's
/// default 30 s.
pub const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(2);
/// Connect attempts at startup (each bounded by [`ACQUIRE_TIMEOUT`]).
const CONNECT_ATTEMPTS: u32 = 4;

/// Pool settings shared by every bot connection.
///
/// A connection that comes back inside a transaction is closed, which rolls it
/// back (F3-37). sqlx counts a transaction only once its BEGIN is answered: a
/// call given up on before that leaves one open that sqlx never ends, and the
/// plain writes after it on that connection return Ok without being committed.
/// The check is one round trip in the release, not in the path of the caller;
/// an error in it closes the connection, as a failed ping there does.
#[must_use]
pub fn pool_options() -> PgPoolOptions {
    PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(ACQUIRE_TIMEOUT)
        .after_release(|conn, _| Box::pin(outside_transaction(conn)))
}

/// Whether the server has no transaction open on `conn`. sqlx knows, but does
/// not tell. A single simple query outside of one starts its own transaction,
/// so both times are the same; a prepared one would not do, there they differ.
async fn outside_transaction(conn: &mut PgConnection) -> Result<bool, sqlx::Error> {
    let open: bool = conn.fetch_one("SELECT now() <> statement_timestamp()").await?.try_get(0)?;
    if open {
        warn!("a connection came back to the pool inside a transaction: closed, the transaction is rolled back");
    }
    Ok(!open)
}

/// `MM_NO_DATABASE=1` is the only way to run a recording service without a
/// database (tests, local runs): nothing is stored, the bot starts halted.
pub const NO_DATABASE_ENV: &str = "MM_NO_DATABASE";
/// Pause between two attempts while waiting for the database at startup.
const RETRY_PAUSE: Duration = Duration::from_secs(2);
/// A database that needs longer than this counts as unreachable at start: the
/// bot comes up halted (see [`Opened::startup_kill`]).
const LATE_AFTER: Duration = Duration::from_secs(10);
/// Every n-th failed attempt is logged (about once a minute).
const LOG_EVERY: u32 = 15;
/// Cadence and bound of the database probe behind `/api/health`.
const PROBE_INTERVAL: Duration = Duration::from_secs(10);
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Result of [`open`]; `T` is what its `prepare` returns.
#[derive(Debug)]
pub struct Opened<T = ()> {
    /// `None` only in a deliberate [`NO_DATABASE_ENV`] run.
    pub pool: Option<PgPool>,
    /// Kept current by a background probe; goes into the API's health handler.
    pub storage: Storage,
    /// The database was unreachable (or `prepare` failed) at start and came up later.
    pub late: bool,
    /// What `prepare` returned; `None` without a database.
    pub prepared: Option<T>,
}

impl<T> Opened<T> {
    /// The kill to start with, fail closed. `stored` is what the kill store
    /// holds (`halt::load_initial`) and always wins. Without one, a kill store
    /// that was unreachable at start still means halted: the wait for the
    /// database must not turn into an unattended start of trading.
    #[must_use]
    pub fn startup_kill(&self, stored: Option<HaltInfo>) -> Option<HaltInfo> {
        stored.or_else(|| {
            self.late.then(|| HaltInfo {
                reason: "kill store or fills were unreachable at start: starting halted (clear-kill to resume)".to_string(),
                at: Utc::now(),
            })
        })
    }
}

/// Opens the database of a recording service (OPS-01). Waits for as long as it
/// takes: a service without its database must not run. `prepare` (migrations /
/// schema, the state to start from) is part of the wait: a service must not go on
/// with an empty state because one query failed (OPS-02). Meanwhile `api` answers 503, afterwards a probe
/// keeps [`Opened::storage`] current.
///
/// # Errors
/// Configuration only: no or a malformed `url` without [`NO_DATABASE_ENV`].
pub async fn open<F, Fut, T, E>(service: &str, url: Option<&str>, api: (&str, u16), prepare: F) -> Result<Opened<T>, BotError>
where
    F: Fn(PgPool) -> Fut,
    Fut: Future<Output = Result<T, E>>,
    E: Display,
{
    let disabled = std::env::var(NO_DATABASE_ENV).is_ok_and(|v| v == "1");
    let Some(options) = connect_options(disabled, url)? else {
        warn!("{NO_DATABASE_ENV}=1: {service} runs WITHOUT a database, nothing is stored");
        return Ok(Opened { pool: None, storage: Storage::disabled(), late: false, prepared: None });
    };

    let waiting = tokio::spawn(serve_waiting(api.0.to_string(), api.1, service.to_string()));
    let ((pool, prepared), late) = until_ready(service, || async {
        let pool = pool_options().connect_with(options.clone()).await.map_err(|e| e.to_string())?;
        let prepared = prepare(pool.clone()).await.map_err(|e| format!("prepare: {e}"))?;
        Ok((pool, prepared))
    })
    .await;
    // Wait for the abort, so the port is free for the real API.
    waiting.abort();
    let _ = waiting.await;

    info!(service, "database connected, schema ready");
    let storage = Storage::missing();
    storage.set_up(true);
    tokio::spawn(probe(pool.clone(), storage.clone()));
    Ok(Opened { pool: Some(pool), storage, late, prepared: Some(prepared) })
}

/// `None` = run without a database, which only the explicit setting allows.
fn connect_options(disabled: bool, url: Option<&str>) -> Result<Option<PgConnectOptions>, BotError> {
    if disabled {
        return Ok(None);
    }
    let url = url.map(str::trim).filter(|u| !u.is_empty()).ok_or_else(|| {
        BotError::ConfigError(format!("DATABASE_URL is required (a run without storage needs {NO_DATABASE_ENV}=1)"))
    })?;
    // The parse error does not echo the URL (it holds the password).
    PgConnectOptions::from_str(url).map(Some).map_err(|e| BotError::ConfigError(format!("DATABASE_URL: {e}")))
}

/// Repeats `attempt` until it succeeds. The flag says whether that took
/// failures for longer than [`LATE_AFTER`].
async fn until_ready<T, Fut>(service: &str, attempt: impl Fn() -> Fut) -> (T, bool)
where
    Fut: Future<Output = Result<T, String>>,
{
    let start = tokio::time::Instant::now();
    let mut failed = 0u32;
    loop {
        match attempt().await {
            Ok(value) => return (value, failed > 0 && start.elapsed() > LATE_AFTER),
            Err(err) => {
                if failed.is_multiple_of(LOG_EVERY) {
                    error!(service, error = %err, waited_s = start.elapsed().as_secs(), "database not ready; waiting, nothing runs without it");
                }
                failed += 1;
                tokio::time::sleep(RETRY_PAUSE).await;
            }
        }
    }
}

/// Keeps `storage` current. The pool reconnects by itself, so a database that
/// comes back needs nothing else.
async fn probe(pool: PgPool, storage: Storage) {
    let mut tick = tokio::time::interval(PROBE_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let up = matches!(tokio::time::timeout(PROBE_TIMEOUT, sqlx::query("SELECT 1").execute(&pool)).await, Ok(Ok(_)));
        if storage.set_up(up) {
            if up {
                info!("database is back");
            } else {
                error!("database does not answer: rows are not stored, /api/health is 503");
            }
        }
    }
}

/// Runs pending migrations from the workspace `migrations/` directory.
///
/// # Errors
/// Returns [`shared_core::types::BotError::DatabaseError`] if migration
/// fails.
pub async fn migrate(pool: &PgPool) -> Result<(), shared_core::types::BotError> {
    sqlx::migrate!("../../migrations")
        .run(pool)
        .await
        .map_err(|e| shared_core::types::BotError::DatabaseError(e.to_string()))
}

/// Cadence at which the latest signal is persisted (1 Hz; the engine and
/// the dashboard still receive every signal).
const SIGNAL_PERSIST_INTERVAL: Duration = Duration::from_secs(1);
/// Cadence of `pnl_snapshots` sampling.
const PNL_PERSIST_INTERVAL: Duration = Duration::from_secs(5);

/// Buffered batch writer (ADR-005). One task per process, started from
/// `main`.
pub struct PersistenceWriter {
    pool: PgPool,
    bus: Bus,
    fill_persist_rx: FillPersistReceiver,
    quote_rx: tokio::sync::broadcast::Receiver<Quote>,
    signal_rx: tokio::sync::broadcast::Receiver<SignalState>,
    regime_rx: tokio::sync::broadcast::Receiver<RegimeState>,
    alert_rx: tokio::sync::broadcast::Receiver<Alert>,
    health_rx: tokio::sync::broadcast::Receiver<HealthSnapshot>,
    pnl_rx: tokio::sync::broadcast::Receiver<PnLState>,
    position_rx: tokio::sync::broadcast::Receiver<PositionState>,
    cfg: PersistenceConfig,
    /// Trading pair stamped on every row (instances share one database).
    symbol: String,

    fill_buf: Vec<Fill>,
    quote_buf: Vec<Quote>,
    signal_buf: Vec<(SignalState, Option<RegimeState>)>,
    alert_buf: Vec<Alert>,
    health_buf: Vec<HealthSnapshot>,
    pnl_buf: Vec<PnlSnapshotRow>,
    /// Latest signal, written on the 1 s tick (then cleared).
    latest_signal: Option<SignalState>,
    latest_pnl: Option<PnLState>,
    latest_position: Option<PositionState>,
    /// Latest regime, attached to each buffered signal row (the `signals`
    /// table has a `regime` column but `SignalState` itself does not carry
    /// regime — ARCHITECTURE §4).
    latest_regime: Option<RegimeState>,
}

impl PersistenceWriter {
    #[must_use]
    pub fn new(
        pool: PgPool,
        bus: Bus,
        fill_persist_rx: FillPersistReceiver,
        cfg: PersistenceConfig,
        symbol: String,
    ) -> Self {
        let quote_rx = bus.subscribe_quotes();
        let signal_rx = bus.subscribe_signals();
        let regime_rx = bus.subscribe_regime();
        let alert_rx = bus.subscribe_alerts();
        let health_rx = bus.subscribe_health();
        let pnl_rx = bus.subscribe_pnl();
        let position_rx = bus.subscribe_positions();

        Self {
            pool,
            bus,
            fill_persist_rx,
            quote_rx,
            signal_rx,
            regime_rx,
            alert_rx,
            health_rx,
            pnl_rx,
            position_rx,
            cfg,
            symbol,
            fill_buf: Vec::new(),
            quote_buf: Vec::new(),
            signal_buf: Vec::new(),
            alert_buf: Vec::new(),
            health_buf: Vec::new(),
            pnl_buf: Vec::new(),
            latest_signal: None,
            latest_pnl: None,
            latest_position: None,
            latest_regime: None,
        }
    }

    /// Runs the writer loop until `bus.is_shutdown()`, then force-flushes.
    pub async fn run(mut self) {
        let mut ticker = tokio::time::interval(Duration::from_millis(self.cfg.flush_interval_ms));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut signal_ticker = tokio::time::interval(SIGNAL_PERSIST_INTERVAL);
        signal_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut pnl_ticker = tokio::time::interval(PNL_PERSIST_INTERVAL);
        pnl_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        info!("persistence writer started");

        loop {
            if self.bus.is_shutdown() {
                break;
            }

            tokio::select! {
                _ = ticker.tick() => {
                    self.flush_all().await;
                }
                Some(fill) = self.fill_persist_rx.0.recv() => {
                    self.fill_buf.push(fill);
                    if self.fill_buf.len() >= self.cfg.flush_max_rows {
                        self.flush_fills().await;
                    }
                }
                Ok(quote) = self.quote_rx.recv() => {
                    self.quote_buf.push(quote);
                    if self.quote_buf.len() >= self.cfg.flush_max_rows {
                        self.flush_quotes().await;
                    }
                }
                Ok(signal) = self.signal_rx.recv() => {
                    // Keep only the newest; persisted at 1 Hz below.
                    self.latest_signal = Some(signal);
                }
                _ = signal_ticker.tick() => {
                    if let Some(signal) = self.latest_signal.take() {
                        self.signal_buf.push((signal, self.latest_regime.clone()));
                        if self.signal_buf.len() >= self.cfg.flush_max_rows {
                            self.flush_signals().await;
                        }
                    }
                }
                Ok(pnl) = self.pnl_rx.recv() => {
                    self.latest_pnl = Some(pnl);
                }
                Ok(position) = self.position_rx.recv() => {
                    self.latest_position = Some(position);
                }
                _ = pnl_ticker.tick() => {
                    if let Some(pnl) = &self.latest_pnl {
                        self.pnl_buf.push(PnlSnapshotRow {
                            ts: Utc::now(),
                            realized: pnl.realized,
                            unrealized: pnl.unrealized_mid,
                            fees: pnl.fees_paid,
                            net: pnl.net,
                            position: self.latest_position.as_ref().map_or_else(Default::default, |p| p.net_eth),
                        });
                        self.flush_pnl().await;
                    }
                }
                Ok(regime) = self.regime_rx.recv() => {
                    self.latest_regime = Some(regime);
                }
                Ok(alert) = self.alert_rx.recv() => {
                    self.alert_buf.push(alert);
                    if self.alert_buf.len() >= self.cfg.flush_max_rows {
                        self.flush_alerts().await;
                    }
                }
                Ok(health) = self.health_rx.recv() => {
                    self.health_buf.push(health);
                    if self.health_buf.len() >= self.cfg.flush_max_rows {
                        self.flush_health().await;
                    }
                }
            }
        }

        // Drain any remaining never-drop fills before final flush.
        while let Ok(fill) = self.fill_persist_rx.0.try_recv() {
            self.fill_buf.push(fill);
        }

        self.flush_all().await;
        info!("persistence writer stopped (force-flushed)");
    }

    async fn flush_all(&mut self) {
        self.flush_fills().await;
        self.flush_quotes().await;
        self.flush_signals().await;
        self.flush_alerts().await;
        self.flush_health().await;
        self.flush_pnl().await;
    }

    async fn flush_fills(&mut self) {
        if self.fill_buf.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.fill_buf);
        let n = batch.len();
        if let Err(e) = fills::insert_batch(&self.pool, &self.symbol, &batch).await {
            error!(error = %e, n, "failed to flush fills batch");
            // Per ADR-005, fills must never be dropped: put them back for
            // the next flush attempt.
            self.fill_buf = batch;
        } else {
            debug!(n, "flushed fills batch");
        }
    }

    async fn flush_quotes(&mut self) {
        if self.quote_buf.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.quote_buf);
        let n = batch.len();
        if let Err(e) = quotes::insert_batch(&self.pool, &self.symbol, &batch, self.latest_regime.as_ref()).await {
            warn!(error = %e, n, "failed to flush quotes batch (dropped)");
        } else {
            debug!(n, "flushed quotes batch");
        }
    }

    async fn flush_signals(&mut self) {
        if self.signal_buf.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.signal_buf);
        let n = batch.len();
        if let Err(e) = signals::insert_batch(&self.pool, &self.symbol, &batch).await {
            warn!(error = %e, n, "failed to flush signals batch (dropped)");
        } else {
            debug!(n, "flushed signals batch");
        }
    }

    async fn flush_alerts(&mut self) {
        if self.alert_buf.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.alert_buf);
        let n = batch.len();
        if let Err(e) = alerts::insert_batch(&self.pool, &self.symbol, &batch).await {
            warn!(error = %e, n, "failed to flush alerts batch (dropped)");
        } else {
            debug!(n, "flushed alerts batch");
        }
    }

    async fn flush_health(&mut self) {
        if self.health_buf.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.health_buf);
        let n = batch.len();
        if let Err(e) = venue_health::insert_batch(&self.pool, &self.symbol, &batch).await {
            warn!(error = %e, n, "failed to flush venue_health batch (dropped)");
        } else {
            debug!(n, "flushed venue_health batch");
        }
    }

    async fn flush_pnl(&mut self) {
        if self.pnl_buf.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.pnl_buf);
        let n = batch.len();
        if let Err(e) = pnl_snapshots::insert_batch(&self.pool, &self.symbol, &batch).await {
            warn!(error = %e, n, "failed to flush pnl_snapshots batch (dropped)");
        } else {
            debug!(n, "flushed pnl_snapshots batch");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// R-21: a hung database must not hold a kill or an order command for
    /// sqlx's default 30 s acquire timeout.
    #[test]
    fn should_give_up_acquiring_a_connection_within_2s() {
        assert!(pool_options().get_acquire_timeout() <= Duration::from_secs(2));
    }

    /// OPS-01: a missing setting is an error, not a silent run without storage.
    #[test]
    fn only_the_explicit_setting_allows_a_run_without_a_database() {
        for url in [None, Some(""), Some("  "), Some("not a url")] {
            assert!(connect_options(false, url).is_err(), "{url:?}");
        }
        assert!(connect_options(false, Some("postgres://u:p@db:5432/x")).unwrap().is_some());
        assert!(connect_options(true, None).unwrap().is_none());
        assert!(connect_options(true, Some("postgres://u:p@db:5432/x")).unwrap().is_none());
    }

    #[test]
    fn a_bad_url_error_does_not_print_the_password() {
        let err = connect_options(false, Some("postgres://u:hunter2@db:notaport/x")).unwrap_err().to_string();
        assert!(!err.contains("hunter2"), "{err}");
    }

    async fn ready_after(failures: u32) -> (u32, bool) {
        let calls = AtomicU32::new(0);
        until_ready("test", || async {
            let n = calls.fetch_add(1, Ordering::Relaxed);
            if n < failures { Err("down".to_string()) } else { Ok(n) }
        })
        .await
    }

    /// OPS-01: the old code gave up after 4 attempts and ran on for hours.
    #[tokio::test(start_paused = true)]
    async fn waits_for_the_database_for_as_long_as_it_takes() {
        assert_eq!(ready_after(0).await, (0, false));
        assert_eq!(ready_after(2).await, (2, false), "a short delay is a normal start");
        assert_eq!(ready_after(20_000).await, (20_000, true), "about 11 hours");
    }

    fn opened(late: bool) -> Opened {
        Opened { pool: None, storage: Storage::missing(), late, prepared: None }
    }

    #[test]
    fn a_kill_store_unreachable_at_start_means_halted() {
        assert!(opened(true).startup_kill(None).expect("halted").reason.contains("unreachable at start"));
        assert!(opened(false).startup_kill(None).is_none());
    }

    #[test]
    fn a_stored_kill_survives_the_wait_unchanged() {
        let stored = HaltInfo { reason: "daily loss".into(), at: Utc::now() };
        for late in [true, false] {
            assert_eq!(opened(late).startup_kill(Some(stored.clone())), Some(stored.clone()));
        }
    }

    /// While the database is down the API port answers 503 and `open` does not return.
    #[tokio::test]
    async fn health_answers_503_while_waiting() {
        let free = || std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (db, api) = (free(), free());
        let url = format!("postgres://u:p@127.0.0.1:{db}/x");
        let open = open("test", Some(&url), ("127.0.0.1", api), |_| async { Ok::<(), String>(()) });
        let check = async {
            let client = reqwest::Client::new();
            loop {
                if let Ok(r) = client.get(format!("http://127.0.0.1:{api}/api/health")).send().await {
                    break (r.status().as_u16(), r.text().await.unwrap());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        tokio::select! {
            r = open => panic!("returned without a database: {r:?}"),
            (code, body) = check => assert!(code == 503 && body.contains("\"storage\":\"missing\""), "{code} {body}"),
        }
    }
}
