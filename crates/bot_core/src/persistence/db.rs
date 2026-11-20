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

use shared_core::types::{Alert, Fill, HealthSnapshot, Quote, RegimeState, SignalState};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use tracing::{debug, error, info, warn};

use super::repositories::{alerts, fills, quotes, signals, venue_health};
use crate::bus::{Bus, FillPersistReceiver};
use crate::config::PersistenceConfig;

/// Creates a `PgPool` connected to `database_url`.
///
/// # Errors
/// Returns [`shared_core::types::BotError::DatabaseError`] if the pool
/// cannot be established.
pub async fn connect(database_url: &str) -> Result<PgPool, shared_core::types::BotError> {
    PgPoolOptions::new()
        .max_connections(10)
        .connect(database_url)
        .await
        .map_err(|e| shared_core::types::BotError::DatabaseError(e.to_string()))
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
    cfg: PersistenceConfig,

    fill_buf: Vec<Fill>,
    quote_buf: Vec<Quote>,
    signal_buf: Vec<(SignalState, Option<RegimeState>)>,
    alert_buf: Vec<Alert>,
    health_buf: Vec<HealthSnapshot>,
    /// Latest regime, attached to each buffered signal row (the `signals`
    /// table has a `regime` column but `SignalState` itself does not carry
    /// regime — ARCHITECTURE §4).
    latest_regime: Option<RegimeState>,
}

impl PersistenceWriter {
    #[must_use]
    pub fn new(pool: PgPool, bus: Bus, fill_persist_rx: FillPersistReceiver, cfg: PersistenceConfig) -> Self {
        let quote_rx = bus.subscribe_quotes();
        let signal_rx = bus.subscribe_signals();
        let regime_rx = bus.subscribe_regime();
        let alert_rx = bus.subscribe_alerts();
        let health_rx = bus.subscribe_health();

        Self {
            pool,
            bus,
            fill_persist_rx,
            quote_rx,
            signal_rx,
            regime_rx,
            alert_rx,
            health_rx,
            cfg,
            fill_buf: Vec::new(),
            quote_buf: Vec::new(),
            signal_buf: Vec::new(),
            alert_buf: Vec::new(),
            health_buf: Vec::new(),
            latest_regime: None,
        }
    }

    /// Runs the writer loop until `bus.is_shutdown()`, then force-flushes.
    pub async fn run(mut self) {
        let mut ticker = tokio::time::interval(Duration::from_millis(self.cfg.flush_interval_ms));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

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
                    self.signal_buf.push((signal, self.latest_regime.clone()));
                    if self.signal_buf.len() >= self.cfg.flush_max_rows {
                        self.flush_signals().await;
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
    }

    async fn flush_fills(&mut self) {
        if self.fill_buf.is_empty() {
            return;
        }
        let batch = std::mem::take(&mut self.fill_buf);
        let n = batch.len();
        if let Err(e) = fills::insert_batch(&self.pool, &batch).await {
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
        if let Err(e) = quotes::insert_batch(&self.pool, &batch, self.latest_regime.as_ref()).await {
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
        if let Err(e) = signals::insert_batch(&self.pool, &batch).await {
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
        if let Err(e) = alerts::insert_batch(&self.pool, &batch).await {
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
        if let Err(e) = venue_health::insert_batch(&self.pool, &batch).await {
            warn!(error = %e, n, "failed to flush venue_health batch (dropped)");
        } else {
            debug!(n, "flushed venue_health batch");
        }
    }
}
