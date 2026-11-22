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

use std::time::Duration;

use chrono::Utc;
use shared_core::types::{Alert, Fill, HealthSnapshot, PnLState, PositionState, Quote, RegimeState, SignalState};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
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
#[must_use]
pub fn pool_options() -> PgPoolOptions {
    PgPoolOptions::new().max_connections(10).acquire_timeout(ACQUIRE_TIMEOUT)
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
    use super::*;

    /// R-21: a hung database must not hold a kill or an order command for
    /// sqlx's default 30 s acquire timeout.
    #[test]
    fn should_give_up_acquiring_a_connection_within_2s() {
        assert!(pool_options().get_acquire_timeout() <= Duration::from_secs(2));
    }
}
