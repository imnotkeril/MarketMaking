//! Automatic kill-trigger monitors (trading-live G8 / R-13, H-B24):
//!
//! * [`spawn_clock_monitor`] measures the local-vs-exchange clock offset from
//!   trade timestamps, logs it, and halts (persisted) when it exceeds the drift
//!   limit.
//! * [`spawn_health_sampler`] publishes per-venue health snapshots and halts
//!   (persisted) when every venue stays Down longer than the kill threshold.
//!
//! They live in the library (not `main.rs`) so the wiring is covered by tests;
//! the local clock and every duration are injected through the config structs.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use dashboard_api::halt::HaltState;
use shared_core::types::{Alert, AlertKind, AlertSeverity, HealthSnapshot, Venue, VenueStatus};
use shared_core::venues::VenueClient;
use tokio::task::JoinHandle;
use tracing::info;

use crate::bus::Bus;
use crate::config::AppConfig;
use crate::market_data::ClockOffsetEstimator;
use crate::risk::AllVenuesDown;
use crate::supervisor::trip_on_trigger;

/// Clock drift (|local - exchange| median, ms) above which trading halts (G8).
/// Override with `MM_MAX_CLOCK_DRIFT_MS`.
pub const DEFAULT_MAX_CLOCK_DRIFT_MS: i64 = 30_000;
/// How often the clock monitor evaluates the offset.
pub const CLOCK_CHECK_INTERVAL_SECS: u64 = 5;
/// How often the measured offset is logged after the first measurement.
pub const CLOCK_LOG_INTERVAL_SECS: u64 = 60;

/// Local receive clock; injected so tests can simulate a skewed host.
pub type NowFn = fn() -> DateTime<Utc>;

/// Settings of the clock-drift monitor.
#[derive(Debug, Clone, Copy)]
pub struct ClockMonitorConfig {
    pub max_drift_ms: i64,
    pub check_interval: Duration,
    pub log_interval: Duration,
    pub now: NowFn,
}

impl ClockMonitorConfig {
    /// Production settings: `MM_MAX_CLOCK_DRIFT_MS` (positive integer) or the default.
    #[must_use]
    pub fn from_env() -> Self {
        let max_drift_ms = std::env::var("MM_MAX_CLOCK_DRIFT_MS")
            .ok()
            .and_then(|v| v.trim().parse::<i64>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(DEFAULT_MAX_CLOCK_DRIFT_MS);
        Self {
            max_drift_ms,
            check_interval: Duration::from_secs(CLOCK_CHECK_INTERVAL_SECS),
            log_interval: Duration::from_secs(CLOCK_LOG_INTERVAL_SECS),
            now: Utc::now,
        }
    }
}

/// Settings of the venue health sampler.
#[derive(Debug, Clone, Copy)]
pub struct HealthSamplerConfig {
    /// Every venue Down for longer than this halts trading (R-13).
    pub all_down_kill: Duration,
    pub interval: Duration,
    pub stale_ms: u64,
    pub now: NowFn,
}

impl HealthSamplerConfig {
    #[must_use]
    pub fn from_app_config(cfg: &AppConfig) -> Self {
        Self {
            all_down_kill: Duration::from_secs(cfg.risk.all_venues_down_kill_secs),
            interval: Duration::from_secs(cfg.health.snapshot_interval_secs.max(1)),
            stale_ms: cfg.market_data.stale_threshold_ms,
            now: Utc::now,
        }
    }
}

/// Estimates the local-vs-exchange clock offset from trade timestamps (G8,
/// R-14): logs it once measured and then periodically, announces it as an
/// Info alert, and halts (persisted) when it exceeds the drift limit.
pub fn spawn_clock_monitor(bus: &Bus, halt: HaltState, cfg: ClockMonitorConfig) -> JoinHandle<()> {
    let bus = bus.clone();
    // Subscribe before spawning so no trade sent right after this call is lost.
    let mut trade_rx = bus.subscribe_trades();

    tokio::spawn(async move {
        info!(max_drift_ms = cfg.max_drift_ms, "clock monitor started");
        let mut timer = tokio::time::interval(cfg.check_interval);
        let mut estimator = ClockOffsetEstimator::new();
        let mut announced = false;
        let mut last_log = std::time::Instant::now();

        loop {
            if bus.is_shutdown() {
                break;
            }
            tokio::select! {
                Ok(trade) = trade_rx.recv() => {
                    estimator.observe(trade.venue, trade.timestamp, (cfg.now)());
                }
                _ = timer.tick() => {
                    let Some(offset) = estimator.offset_ms() else { continue };
                    if !announced {
                        announced = true;
                        info!(offset_ms = offset, venues = ?estimator.venue_offsets(), "clock offset measured (local minus exchange)");
                        let _ = bus.alert_tx.send(Alert {
                            severity: AlertSeverity::Info,
                            kind: AlertKind::System,
                            venue: None,
                            message: format!("clock offset vs exchange: {offset} ms (halt above {} ms)", cfg.max_drift_ms),
                            timestamp: Utc::now(),
                        });
                    } else if last_log.elapsed() >= cfg.log_interval {
                        last_log = std::time::Instant::now();
                        info!(offset_ms = offset, venues = ?estimator.venue_offsets(), "clock offset (local minus exchange)");
                    }
                    trip_on_trigger(&bus, &halt, estimator.drift_breach(cfg.max_drift_ms), "Clock drift above limit - KILL").await;
                }
            }
        }
        info!("clock monitor stopped");
    })
}

/// Samples venue health every `cfg.interval` and halts when all venues have
/// been Down for longer than `cfg.all_down_kill` (R-13).
#[allow(clippy::implicit_hasher)] // the caller owns a plain HashMap
pub fn spawn_health_sampler(
    cfg: HealthSamplerConfig,
    bus: &Bus,
    clients: &HashMap<Venue, Arc<dyn VenueClient>>,
    halt: HaltState,
) -> JoinHandle<()> {
    let clients = clients.clone();
    let bus = bus.clone();
    let mut orderbook_rx = bus.subscribe_orderbook();

    tokio::spawn(async move {
        let mut timer = tokio::time::interval(cfg.interval);
        let mut last_update: HashMap<Venue, DateTime<Utc>> = HashMap::new();
        let mut update_counts: HashMap<Venue, u64> = HashMap::new();
        let mut all_down = AllVenuesDown::new(cfg.all_down_kill);

        loop {
            if bus.is_shutdown() {
                break;
            }
            tokio::select! {
                Ok(orderbook) = orderbook_rx.recv() => {
                    last_update.insert(orderbook.venue, orderbook.timestamp);
                    *update_counts.entry(orderbook.venue).or_insert(0) += 1;
                }
                _ = timer.tick() => {
                    let now = (cfg.now)();
                    let mut down_count = 0_usize;
                    for venue in [Venue::Binance, Venue::Coinbase, Venue::Kraken] {
                        #[allow(clippy::cast_sign_loss)]
                        let age_ms = last_update
                            .get(&venue)
                            .map_or(u64::MAX, |ts| (now - *ts).num_milliseconds().max(0) as u64);
                        let status = if age_ms <= cfg.stale_ms {
                            VenueStatus::Connected
                        } else if age_ms <= cfg.stale_ms.saturating_mul(10) {
                            VenueStatus::Degraded
                        } else {
                            VenueStatus::Down
                        };
                        down_count += usize::from(status == VenueStatus::Down);
                        let latency_ms = clients.get(&venue).map(|client| client.latency_p50_ms());
                        #[allow(clippy::cast_precision_loss)]
                        let update_rate = update_counts
                            .remove(&venue)
                            .map(|count| count as f64 / cfg.interval.as_secs_f64());
                        let _ = bus.health_tx.send(HealthSnapshot {
                            venue,
                            status,
                            latency_ms,
                            update_rate,
                            timestamp: now,
                        });
                    }
                    // R-13: every venue Down for > N s halts trading (persisted).
                    let reason = all_down.observe(std::time::Instant::now(), down_count == 3);
                    trip_on_trigger(&bus, &halt, reason, "All venues down - KILL").await;
                }
            }
        }
        info!("health sampler stopped");
    })
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use dashboard_api::halt::{KillStore, MemoryKillStore};
    use rust_decimal_macros::dec;
    use shared_core::types::{
        AlertSeverity, HealthSnapshot, Level, Orderbook, Side, Trade, VenueStatus,
    };

    use super::*;

    const SYMBOL: &str = "ETH/USDT";
    const ALL: [Venue; 3] = [Venue::Binance, Venue::Coinbase, Venue::Kraken];

    fn plus_45s() -> DateTime<Utc> {
        Utc::now() + chrono::Duration::seconds(45)
    }
    fn minus_9s() -> DateTime<Utc> {
        Utc::now() - chrono::Duration::seconds(9)
    }

    struct Rig {
        bus: Bus,
        store: Arc<MemoryKillStore>,
        halt: HaltState,
    }

    fn rig() -> Rig {
        let (bus, _rx, _fills) = Bus::new();
        let store = Arc::new(MemoryKillStore::new());
        let dyn_store: Arc<dyn KillStore> = store.clone();
        let halt = HaltState::with_store(Some(dyn_store), SYMBOL);
        Rig { bus, store, halt }
    }

    impl Rig {
        async fn persisted_reason(&self) -> Option<String> {
            self.store
                .load(SYMBOL)
                .await
                .expect("store")
                .map(|h| h.reason)
        }

        /// Waits up to `ms` for the kill row; `None` if it never appears.
        async fn wait_halt(&self, ms: u64) -> Option<String> {
            let end = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < end {
                if let Some(r) = self.persisted_reason().await {
                    return Some(r);
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            None
        }

        /// Asserts no halt appears during `ms`.
        async fn assert_no_halt_for(&self, ms: u64) {
            assert!(self.wait_halt(ms).await.is_none(), "unexpected halt");
            assert!(!self.bus.is_killed(), "bus must not be killed");
            assert!(self.halt.get().is_none(), "halt state must be empty");
        }
    }

    fn clock_cfg(now: NowFn) -> ClockMonitorConfig {
        ClockMonitorConfig {
            max_drift_ms: 30_000,
            check_interval: Duration::from_millis(20),
            log_interval: Duration::from_millis(50),
            now,
        }
    }

    fn feed_trades(bus: &Bus) {
        let ts = Utc::now();
        for v in ALL {
            for i in 0..30 {
                let _ = bus.trade_tx.send(Trade {
                    trade_id: format!("{v:?}-{i}"),
                    venue: v,
                    side: Side::Buy,
                    size: dec!(1),
                    price: dec!(100),
                    timestamp: ts,
                    is_our_fill: false,
                });
            }
        }
    }

    #[tokio::test]
    async fn clock_monitor_halts_and_persists_when_drift_exceeds_the_limit() {
        let r = rig();
        let h = spawn_clock_monitor(&r.bus, r.halt.clone(), clock_cfg(plus_45s));
        feed_trades(&r.bus);
        let reason = r.wait_halt(3_000).await.expect("drift of 45 s must halt");
        assert!(reason.contains("clock drift"), "{reason}");
        assert!(r.bus.is_killed());
        h.abort();
    }

    #[tokio::test]
    async fn clock_monitor_does_not_halt_on_the_known_docker_offset() {
        let r = rig();
        let mut alerts = r.bus.alert_tx.subscribe();
        let h = spawn_clock_monitor(&r.bus, r.halt.clone(), clock_cfg(minus_9s));
        feed_trades(&r.bus);
        // The offset is measured and announced (Info alert), but no halt.
        let alert = tokio::time::timeout(Duration::from_secs(3), alerts.recv())
            .await
            .expect("alert in time")
            .expect("alert");
        assert_eq!(alert.severity, AlertSeverity::Info);
        let offset: i64 = alert
            .message
            .split(": ")
            .nth(1)
            .and_then(|t| t.split(" ms").next())
            .and_then(|n| n.parse().ok())
            .expect("offset in message");
        assert!((-9_500..=-8_500).contains(&offset), "{}", alert.message);
        r.assert_no_halt_for(300).await;
        h.abort();
    }

    #[tokio::test]
    async fn clock_monitor_does_not_halt_without_enough_samples() {
        let r = rig();
        let h = spawn_clock_monitor(&r.bus, r.halt.clone(), clock_cfg(plus_45s));
        r.assert_no_halt_for(200).await;
        h.abort();
    }

    // ------------------------------------------------------------ health sampler

    fn health_cfg(all_down_kill_ms: u64) -> HealthSamplerConfig {
        HealthSamplerConfig {
            all_down_kill: Duration::from_millis(all_down_kill_ms),
            interval: Duration::from_millis(20),
            stale_ms: 200,
            now: Utc::now,
        }
    }

    fn book(venue: Venue) -> Orderbook {
        Orderbook {
            venue,
            bids: vec![Level::new(dec!(100), dec!(1))],
            asks: vec![Level::new(dec!(101), dec!(1))],
            timestamp: Utc::now(),
            sequence: 1,
        }
    }

    /// Publishes fresh books for `venues` every 20 ms until the task is aborted.
    fn publish_books(bus: &Bus, venues: &'static [Venue]) -> JoinHandle<()> {
        let bus = bus.clone();
        tokio::spawn(async move {
            loop {
                for v in venues {
                    let _ = bus.orderbook_tx.send(book(*v));
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
    }

    #[tokio::test]
    async fn health_sampler_halts_and_persists_when_all_venues_stay_down() {
        let r = rig();
        let h = spawn_health_sampler(health_cfg(150), &r.bus, &HashMap::new(), r.halt.clone());
        let reason = r.wait_halt(5_000).await.expect("all venues down must halt");
        assert!(reason.to_lowercase().contains("venue"), "{reason}");
        assert!(r.bus.is_killed());
        h.abort();
    }

    #[tokio::test]
    async fn health_sampler_does_not_halt_when_one_venue_is_down() {
        let r = rig();
        let feed = publish_books(&r.bus, &[Venue::Binance, Venue::Coinbase]);
        let h = spawn_health_sampler(health_cfg(150), &r.bus, &HashMap::new(), r.halt.clone());
        r.assert_no_halt_for(800).await;
        feed.abort();
        h.abort();
    }

    #[tokio::test]
    async fn health_sampler_does_not_halt_when_only_one_venue_is_alive() {
        let r = rig();
        let feed = publish_books(&r.bus, &[Venue::Kraken]);
        let h = spawn_health_sampler(health_cfg(150), &r.bus, &HashMap::new(), r.halt.clone());
        r.assert_no_halt_for(800).await;
        feed.abort();
        h.abort();
    }

    #[tokio::test]
    async fn health_sampler_publishes_a_snapshot_per_venue() {
        let r = rig();
        let mut rx = r.bus.subscribe_health();
        let h = spawn_health_sampler(health_cfg(60_000), &r.bus, &HashMap::new(), r.halt.clone());
        let mut seen = std::collections::HashSet::new();
        while seen.len() < 3 {
            let s: HealthSnapshot = tokio::time::timeout(Duration::from_secs(3), rx.recv())
                .await
                .expect("snapshot")
                .expect("recv");
            assert_eq!(s.status, VenueStatus::Down);
            seen.insert(s.venue);
        }
        h.abort();
    }
}
