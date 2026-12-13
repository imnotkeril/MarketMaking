//! Kill / resume lifecycle (§8.3; H-B16, H-B20, H-B22).
//!
//! - [`start_trading`]: the startup gate. A persisted kill starts the bot
//!   halted; otherwise the venues must pass the startup reconciliation (G5)
//!   before the first trading task is spawned.
//! - [`Supervisor`]: waits for the kill flag, cancels every venue until flat
//!   at once (while the trading tasks stop and the kill is persisted in the
//!   background), waits for clear-kill, drops commands the dead engine left
//!   queued (R-24), reloads state, reconciles and respawns trading.
//! - [`trip_kill`] / [`trip_on_trigger`]: raise a kill with a reason; the
//!   durable row is written in the background (R-21).
//!
//! Trading tasks are built by a [`TradingFactory`] and state is reloaded by a
//! [`StateLoader`], so the lifecycle is testable without a database.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use dashboard_api::halt::{HaltInfo, HaltState, GENERIC_REASON};
use rust_decimal::Decimal;
use shared_core::types::{Alert, AlertKind, AlertSeverity, RunMode, Venue};
use shared_core::venues::VenueClient;
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

use crate::bus::{Bus, OrderCmdReceiver};
use crate::config::{AppConfig, QuotingConfig, RiskConfig, SignalsConfig};
use crate::persistence::order_events::OrderEventSink;
use crate::quoting::{EventRequoteSettings, QuotingCore, QuotingEngine, QuotingEngineConfig, ToxicitySettings};
use crate::restore::{self, RestoredState};
use crate::risk::{cancel_until_flat, CancelPolicy, FlatOutcome, KillSwitch, RiskLimitsConfig, RiskManager};
use crate::routing::reconciler::startup_reconcile;
use crate::routing::{Reconciler, Router, TrackedOrders};

/// How often the supervisor polls the kill flag.
pub const KILL_POLL_INTERVAL: Duration = Duration::from_millis(20);
/// How long the supervisor waits for the trading tasks to exit on their own
/// after a kill before aborting them (all in parallel).
pub const STOP_GRACE: Duration = Duration::from_millis(500);
/// Upper bound on one kill-store write (R-21): the kill never waits on it.
pub const PERSIST_TIMEOUT: Duration = Duration::from_secs(2);
/// Failed kill persists before the CRITICAL "not persisted" alert.
pub const PERSIST_ALERT_AFTER: u32 = 3;
/// Pause between kill persist retries (first attempts / after the alert).
pub const PERSIST_RETRY_FAST: Duration = Duration::from_secs(1);
pub const PERSIST_RETRY_SLOW: Duration = Duration::from_secs(5);
/// Reconciler treats open orders older than this as orphaned (§5.5).
const RECONCILER_MAX_ORDER_AGE_SECS: i64 = 60;

/// Running trading tasks (quoting engine, router, reconciler).
pub struct TradingTasks {
    handles: Vec<JoinHandle<()>>,
}

impl TradingTasks {
    #[must_use]
    pub fn new(handles: Vec<JoinHandle<()>>) -> Self {
        Self { handles }
    }

    /// Waits briefly (in parallel) for the tasks to notice the kill flag and
    /// exit, then aborts any that have not, so no stale task survives to a
    /// respawn.
    pub async fn stop(self) {
        futures_util::future::join_all(self.handles.into_iter().map(|mut handle| async move {
            if tokio::time::timeout(STOP_GRACE, &mut handle).await.is_err() {
                handle.abort();
            }
        }))
        .await;
    }
}

/// Builds the trading tasks from restored state.
pub trait TradingFactory: Send + Sync {
    fn spawn(&self, state: &RestoredState) -> TradingTasks;
}

/// Reloads persisted state (fills, baselines) before a resume.
#[async_trait]
pub trait StateLoader: Send + Sync {
    /// # Errors
    /// Why the state could not be read (the resume then re-halts).
    async fn load(&self) -> Result<RestoredState, String>;
}

/// [`StateLoader`] over the bot's database (`None` = not reachable).
pub struct PgStateLoader {
    pub pool: Option<sqlx::PgPool>,
    pub symbol: String,
}

#[async_trait]
impl StateLoader for PgStateLoader {
    async fn load(&self) -> Result<RestoredState, String> {
        match &self.pool {
            Some(pool) => restore::load_restored_state(pool, &self.symbol).await.map_err(|e| e.to_string()),
            None => Err("database not reachable".to_string()),
        }
    }
}

/// Builds a [`RiskManager`] from config and replays the restored state, so
/// the router's and the publisher's instances start from the same state.
#[must_use]
pub fn build_risk_manager(cfg: &AppConfig, bus: &Bus, restored: &RestoredState) -> RiskManager {
    let mut risk = RiskManager::new(
        RiskLimitsConfig {
            capital_usd: cfg.risk.capital_usd,
            max_position_pct: cfg.risk.max_position_pct,
            daily_loss_pct: cfg.risk.daily_loss_pct,
            max_drawdown_pct: cfg.risk.max_drawdown_pct,
            stale_threshold_ms: cfg.market_data.stale_threshold_ms,
        },
        KillSwitch::new(Arc::clone(&bus.kill_switch)),
    )
    .with_price_collar_bps(cfg.risk.price_collar_bps)
    .with_order_caps(cfg.risk.order_caps());
    restore::replay_state(&mut risk, restored);
    risk
}

/// Production [`TradingFactory`]: quoting engine (§5.4), router with its own
/// risk manager (§8.1/§5.5) and reconciler (§5.5).
pub struct AppTradingFactory {
    pub cfg: AppConfig,
    pub bus: Bus,
    pub order_cmd_rx: OrderCmdReceiver,
    pub clients: HashMap<Venue, Arc<dyn VenueClient>>,
    pub events: Option<Arc<dyn OrderEventSink>>,
    /// Where the reconciler records a mismatch halt (R-29).
    pub halt: HaltState,
}

/// The parts of a config the quoting settings come from: the `bot`'s
/// `config.yaml`, or the parameters of an `mm` strategy instance (F3-15).
#[derive(Debug, Clone, Copy)]
pub struct QuotingInputs<'a> {
    pub quoting: &'a QuotingConfig,
    pub signals: &'a SignalsConfig,
    pub risk: &'a RiskConfig,
    /// `market_data.stale_threshold_ms`.
    pub stale_threshold_ms: u64,
    /// `market_data.max_venue_divergence_bps`.
    pub max_venue_divergence_bps: Decimal,
}

impl<'a> From<&'a AppConfig> for QuotingInputs<'a> {
    fn from(cfg: &'a AppConfig) -> Self {
        Self {
            quoting: &cfg.quoting,
            signals: &cfg.signals,
            risk: &cfg.risk,
            stale_threshold_ms: cfg.market_data.stale_threshold_ms,
            max_venue_divergence_bps: cfg.market_data.max_venue_divergence_bps,
        }
    }
}

impl QuotingInputs<'_> {
    fn engine_config(&self) -> QuotingEngineConfig {
        QuotingEngineConfig {
            quoting: self.quoting.into(),
            capital_usd: self.risk.capital_usd,
            max_position_pct: self.risk.max_position_pct,
            stale_threshold_ms: self.stale_threshold_ms,
        }
    }
}

/// Applies every setting of a [`QuotingInputs`] to a [`QuotingEngine`] or a
/// [`QuotingCore`] (same builder methods). One list for both, so the `bot` and
/// the strategy plugin cannot drift apart.
macro_rules! with_quoting_settings {
    ($target:expr, $inputs:expr) => {{
        let QuotingInputs { quoting: q, signals, risk, max_venue_divergence_bps, .. } = $inputs;
        $target
            .with_touch_margin_ticks(q.touch_margin_ticks)
            .with_inventory_age(q.inventory_age_secs, q.inventory_age_min_frac)
            .with_venue_spread_offsets(q.venue_spread_offset_bps.clone())
            .with_event_requote(EventRequoteSettings {
                enabled: q.event_driven,
                min_requote_ms: q.min_requote_ms,
                max_orders_per_window: risk.max_orders_per_window,
                window_ms: i64::try_from(risk.order_rate_window_secs.saturating_mul(1_000)).unwrap_or(i64::MAX),
            })
            .with_price_collar_bps(risk.price_collar_bps)
            .with_max_venue_divergence_bps(max_venue_divergence_bps)
            .with_lead(lead_settings(q))
            .with_avellaneda(q.as_settings())
            .with_fair_value(q.into())
            .with_toxicity(ToxicitySettings::from_config(&q.toxicity, signals))
    }};
}

/// The quoting engine (§5.4) as configured by `cfg`; the live path and the
/// backtest (S3-B01) build it here so they cannot drift apart.
#[must_use]
pub fn build_quoting_engine(cfg: &AppConfig, bus: &Bus) -> QuotingEngine {
    let inputs = QuotingInputs::from(cfg);
    with_quoting_settings!(QuotingEngine::new(bus.clone(), inputs.engine_config()), inputs)
}

/// The synchronous core of [`build_quoting_engine`], for hosts without a bus
/// (F3-15). `now` and `next_id` as in [`QuotingCore::new`].
#[must_use]
pub fn build_quoting_core(
    inputs: &QuotingInputs<'_>,
    now: DateTime<Utc>,
    next_id: impl FnMut() -> uuid::Uuid + Send + 'static,
) -> QuotingCore {
    with_quoting_settings!(QuotingCore::new(inputs.engine_config(), now, next_id), *inputs)
}

/// `quoting.lead_*` as engine settings (S3-E02 / S3-E03).
fn lead_settings(q: &QuotingConfig) -> crate::quoting::LeadSettings {
    let p = &q.lead_pull;
    crate::quoting::LeadSettings {
        fair_value: q.lead_fair_value,
        basis_halflife_s: q.basis_halflife_s,
        pull: crate::quoting::LeadPullSettings {
            enabled: p.enabled,
            move_bps: p.pull_move_bps,
            window_ms: i64::try_from(p.pull_window_ms).unwrap_or(i64::MAX),
            catchup_bps: p.pull_catchup_bps,
            max_ms: i64::try_from(p.pull_max_ms).unwrap_or(i64::MAX),
        },
    }
}

impl TradingFactory for AppTradingFactory {
    fn spawn(&self, state: &RestoredState) -> TradingTasks {
        let cfg = &self.cfg;
        let quoting = tokio::spawn(build_quoting_engine(cfg, &self.bus).run());
        let risk = build_risk_manager(cfg, &self.bus, state);
        let tracked = TrackedOrders::default();
        let mut router = Router::new(
            self.bus.clone(),
            self.order_cmd_rx.clone(),
            risk,
            self.clients.clone(),
            cfg.market_data.stale_threshold_ms,
        )
        .with_tracked(tracked.clone());
        if let Some(sink) = &self.events {
            router = router.with_event_sink(Arc::clone(sink));
        }
        let router = tokio::spawn(router.run());
        let reconciler = tokio::spawn(
            Reconciler::new(
                self.bus.clone(),
                self.clients.clone(),
                cfg.reconciler.interval_secs,
                RECONCILER_MAX_ORDER_AGE_SECS,
            )
            .with_mismatch_halt(tracked, self.halt.clone(), cfg.reconciler.mismatch_strikes)
            .run(),
        );
        TradingTasks::new(vec![quoting, router, reconciler])
    }
}

/// Startup gate (H-B16, H-B17): with a persisted kill (`startup_kill`) the
/// bot starts HALTED and spawns nothing; otherwise the venues must hold no
/// unknown order (G5), or the bot halts before the first quote.
#[allow(clippy::implicit_hasher)] // concrete std maps are the only callers
pub async fn start_trading(
    bus: &Bus,
    halt: &HaltState,
    startup_kill: Option<HaltInfo>,
    clients: &HashMap<Venue, Arc<dyn VenueClient>>,
    factory: &dyn TradingFactory,
    restored: &RestoredState,
) -> Option<TradingTasks> {
    if let Some(info) = startup_kill {
        error!(reason = %info.reason, at = %info.at, "starting HALTED: persisted kill is active (clear-kill to resume)");
        halt.restore(info);
        bus.trigger_kill_switch();
        bus.set_run_mode(RunMode::Killed).await;
        return None;
    }
    if let Err(reason) = startup_reconcile(clients, &HashSet::new()).await {
        error!(%reason, "startup reconciliation failed: halting before the first quote");
        trip_kill(bus, halt, reason, "Startup reconciliation mismatch - KILL").await;
        return None;
    }
    Some(factory.spawn(restored))
}

/// Owns the kill lifecycle: cancel until flat (persist in the background,
/// stop trading in parallel) -> wait for clear-kill -> drop stale commands ->
/// reload state -> reconcile -> respawn trading.
pub struct Supervisor {
    bus: Bus,
    halt: HaltState,
    clients: HashMap<Venue, Arc<dyn VenueClient>>,
    order_cmd_rx: OrderCmdReceiver,
    factory: Arc<dyn TradingFactory>,
    loader: Arc<dyn StateLoader>,
}

impl Supervisor {
    #[must_use]
    pub fn new(
        bus: Bus,
        halt: HaltState,
        clients: HashMap<Venue, Arc<dyn VenueClient>>,
        order_cmd_rx: OrderCmdReceiver,
        factory: Arc<dyn TradingFactory>,
        loader: Arc<dyn StateLoader>,
    ) -> Self {
        Self { bus, halt, clients, order_cmd_rx, factory, loader }
    }

    /// Runs until process shutdown; `trading` is what [`start_trading`]
    /// spawned (if anything).
    pub async fn run(mut self, mut trading: Option<TradingTasks>) {
        loop {
            // Running phase: wait for the kill flag. Shutdown wins (checked
            // after loading the flag; main raises shutdown before the flag).
            loop {
                let killed = self.bus.is_killed();
                if self.bus.is_shutdown() {
                    return;
                }
                if killed {
                    break;
                }
                tokio::time::sleep(KILL_POLL_INTERVAL).await;
            }

            self.halt_trading(trading.take()).await;

            // Halted: wait for clear-kill (or shutdown).
            loop {
                tokio::select! {
                    () = self.halt.wait_resume() => {}
                    () = tokio::time::sleep(Duration::from_millis(250)) => {}
                }
                if self.bus.is_shutdown() {
                    return;
                }
                // A stale resume permit while still killed: keep waiting.
                if !self.bus.is_killed() {
                    break;
                }
            }

            trading = self.resume().await;
        }
    }

    /// Kill reaction: persist in the background (R-06, R-21; the flag is
    /// already up), cancel until flat (R-12) at once while the trading tasks
    /// stop in parallel, then sweep once more (a Place in flight at the kill
    /// can land after the first pass) and drop queued commands (R-24). Venue
    /// fills keep flowing through the fill forwarder (R-20).
    async fn halt_trading(&mut self, tasks: Option<TradingTasks>) {
        let killed_at = Instant::now();
        // A specific reason may already be recorded.
        self.halt.record(GENERIC_REASON);
        persist_kill_in_background(&self.bus, &self.halt);
        self.bus.set_run_mode(RunMode::Killed).await;

        let targets: Vec<Arc<dyn VenueClient>> = self.clients.values().cloned().collect();
        let (first, ()) = tokio::join!(cancel_until_flat(&targets, CancelPolicy::default()), async {
            if let Some(tasks) = tasks {
                tasks.stop().await;
            }
        });
        info!(elapsed_ms = killed_at.elapsed().as_millis(), outcome = ?first, "kill: first cancel-until-flat done");
        let outcome = cancel_until_flat(&targets, CancelPolicy::default()).await;
        info!(elapsed_ms = killed_at.elapsed().as_millis(), outcome = ?outcome, "kill: post-stop cancel sweep done");
        self.drop_queued_commands("kill");
        match outcome {
            FlatOutcome::Flat { passes } => {
                warn!(passes, "kill switch active: trading halted, all orders cancelled (clear-kill to resume)");
            }
            FlatOutcome::NotFlat { passes, remaining } => {
                let _ = self.bus.alert_tx.send(Alert {
                    severity: AlertSeverity::Critical,
                    kind: AlertKind::System,
                    venue: None,
                    message: format!("KILL: open orders remain after {passes} cancel passes: {remaining:?}"),
                    timestamp: Utc::now(),
                });
            }
        }
    }

    /// Resume after clear-kill: reload state (fail closed), reconcile the
    /// venues (G5), drop commands queued before the kill, respawn trading.
    async fn resume(&mut self) -> Option<TradingTasks> {
        let state = match self.loader.load().await {
            Ok(state) => startup_reconcile(&self.clients, &HashSet::new()).await.map(|()| state),
            Err(err) => Err(err),
        };
        match state {
            Ok(state) => {
                self.drop_queued_commands("resume");
                let tasks = self.factory.spawn(&state);
                self.bus.set_run_mode(RunMode::Running).await;
                info!(carryover = state.carryover.len(), today = state.today.len(), "kill cleared: trading resumed");
                Some(tasks)
            }
            Err(err) => {
                error!(error = %err, "resume failed; re-halting");
                trip_kill(&self.bus, &self.halt, format!("resume failed: {err}"), "KILL: resume failed").await;
                None
            }
        }
    }

    /// Discards order commands decided before the kill (R-24): a respawned
    /// router must never send them.
    fn drop_queued_commands(&mut self, when: &str) {
        let dropped = self.order_cmd_rx.drain();
        if dropped > 0 {
            warn!(dropped, when, "dropped order commands queued before the kill");
        }
    }
}

/// Raises the kill: records `reason` (first-wins) and sets the flag at once;
/// the durable row is written in the background (R-21) so a slow or hung
/// database never delays the halt; a write that keeps failing raises a
/// CRITICAL alert.
pub async fn trip_kill(bus: &Bus, halt: &HaltState, reason: String, alert_message: &str) {
    halt.record(reason);
    persist_kill_in_background(bus, halt);
    if !bus.is_killed() {
        bus.trigger_kill_switch();
        bus.set_run_mode(RunMode::Killed).await;
        let _ = bus.alert_tx.send(Alert {
            severity: AlertSeverity::Critical,
            kind: AlertKind::RiskWarning,
            venue: None,
            message: alert_message.to_string(),
            timestamp: Utc::now(),
        });
    }
}

/// Automatic trigger (clock drift, all venues down): trips the kill with
/// `reason` unless already killed or shutting down. `true` if it tripped.
pub async fn trip_on_trigger(bus: &Bus, halt: &HaltState, reason: Option<String>, alert_message: &str) -> bool {
    let Some(reason) = reason else {
        return false;
    };
    if bus.is_killed() || bus.is_shutdown() {
        return false;
    }
    error!(%reason, "{alert_message}");
    trip_kill(bus, halt, reason, alert_message).await;
    true
}

/// Writes the current halt to the kill store on a background task: each
/// attempt bounded by [`PERSIST_TIMEOUT`], retried while the kill is active,
/// CRITICAL alert after [`PERSIST_ALERT_AFTER`] failures.
pub fn persist_kill_in_background(bus: &Bus, halt: &HaltState) {
    let bus = bus.clone();
    let halt = halt.clone();
    tokio::spawn(async move {
        persist_kill_with_retry(&bus, &halt).await;
    });
}

/// `true` once the halt is stored; `false` if there is no store or the kill
/// ended (clear-kill / shutdown) before a write succeeded.
pub async fn persist_kill_with_retry(bus: &Bus, halt: &HaltState) -> bool {
    let mut attempt = 0_u32;
    loop {
        attempt += 1;
        let result = match tokio::time::timeout(PERSIST_TIMEOUT, halt.persist()).await {
            Ok(result) => result,
            Err(_) => Err(format!("kill store write timed out after {} ms", PERSIST_TIMEOUT.as_millis())),
        };
        let err = match result {
            Ok(()) => {
                if attempt > 1 {
                    info!(attempt, "kill persisted after retry");
                }
                return true;
            }
            Err(err) => err,
        };
        error!(attempt, error = %err, "kill NOT persisted yet: it would not survive a restart");
        if attempt == PERSIST_ALERT_AFTER || !halt.is_durable() {
            let _ = bus.alert_tx.send(Alert {
                severity: AlertSeverity::Critical,
                kind: AlertKind::System,
                venue: None,
                message: format!("KILL NOT PERSISTED ({err}): trading is halted, but a restart would not stay halted"),
                timestamp: Utc::now(),
            });
        }
        if !halt.is_durable() || halt.get().is_none() || !bus.is_killed() || bus.is_shutdown() {
            return false;
        }
        let pause = if attempt < PERSIST_ALERT_AFTER { PERSIST_RETRY_FAST } else { PERSIST_RETRY_SLOW };
        tokio::time::sleep(pause).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use dashboard_api::halt::{KillStore, MemoryKillStore};
    use rust_decimal_macros::dec;
    use shared_core::types::{OrderCmd, PlaceOrderCmd, Side};
    use shared_core::venues::PaperVenueClient;
    use uuid::Uuid;

    use super::*;

    const SYMBOL: &str = "ETH/USDT";

    /// Counts spawns; each spawn records whether an order command was still
    /// queued for the new router, and runs one dummy task until the kill.
    struct CountingFactory {
        bus: Bus,
        rx: OrderCmdReceiver,
        spawned: AtomicUsize,
        queued_at_spawn: Mutex<Vec<bool>>,
    }

    impl TradingFactory for CountingFactory {
        fn spawn(&self, _state: &RestoredState) -> TradingTasks {
            self.spawned.fetch_add(1, Ordering::SeqCst);
            let mut rx = self.rx.clone();
            self.queued_at_spawn.lock().unwrap().push(rx.try_recv().is_ok());
            let bus = self.bus.clone();
            TradingTasks::new(vec![tokio::spawn(async move {
                while !bus.is_killed() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })])
        }
    }

    /// F3-15: the strategy plugin builds the core straight from config sections.
    #[test]
    fn should_build_a_core_that_quotes_with_the_configured_size_and_limits() {
        use crate::quoting::QuoteAction;
        use shared_core::types::{Level, Orderbook};

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/config.yaml");
        let file = config::Config::builder().add_source(config::File::from(path)).build().unwrap();
        let (quoting, signals, risk): (QuotingConfig, SignalsConfig, RiskConfig) =
            (file.get("quoting").unwrap(), file.get("signals").unwrap(), file.get("risk").unwrap());
        let now = DateTime::UNIX_EPOCH + chrono::Duration::days(20_000);
        let orders = |risk: &RiskConfig, net: Decimal| {
            let mut id = 0_u128;
            let inputs = QuotingInputs { quoting: &quoting, signals: &signals, risk, stale_threshold_ms: 500, max_venue_divergence_bps: dec!(25) };
            let mut core = build_quoting_core(&inputs, now, move || {
                id += 1;
                Uuid::from_u128(id)
            });
            core.on_orderbook(Orderbook {
                venue: Venue::Binance,
                bids: vec![Level::new(dec!(1999.99), dec!(1.0001))],
                asks: vec![Level::new(dec!(2000.01), dec!(1))],
                timestamp: now,
                sequence: 1,
            });
            core.on_position(net);
            let mut out = Vec::new();
            core.on_cycle(RunMode::Running, now, &mut out);
            out.into_iter()
                .filter_map(|a| match a {
                    QuoteAction::Order(OrderCmd::Place(p)) => Some((p.client_order_id, p.side, p.price, p.size)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        // 10 bps spread around 2000, 5 % of 10k = 0.25 base per side.
        let flat = [(1, Side::Buy, dec!(1999), dec!(0.25)), (2, Side::Sell, dec!(2001), dec!(0.25))];
        assert_eq!(orders(&risk, dec!(0)), flat.map(|(id, side, px, size)| (Uuid::from_u128(id), side, px, size)));
        // The capital of the inputs counts, not the one of the file.
        let big = RiskConfig { capital_usd: dec!(100000), ..risk.clone() };
        assert_eq!(orders(&big, dec!(0))[0].3, dec!(2.5));
        // Long at half of the max position: both quotes move down.
        assert!(orders(&risk, dec!(1.25))[0].2 < dec!(1999));
    }

    struct MemLoader;

    #[async_trait]
    impl StateLoader for MemLoader {
        async fn load(&self) -> Result<RestoredState, String> {
            Ok(RestoredState::default())
        }
    }

    struct Harness {
        bus: Bus,
        rx: OrderCmdReceiver,
        store: Arc<MemoryKillStore>,
        halt: HaltState,
        client: Arc<dyn VenueClient>,
        clients: HashMap<Venue, Arc<dyn VenueClient>>,
        factory: Arc<CountingFactory>,
    }

    fn harness() -> Harness {
        let (bus, rx, _fill_persist_rx) = Bus::new();
        let store = Arc::new(MemoryKillStore::new());
        let dyn_store: Arc<dyn KillStore> = store.clone();
        let halt = HaltState::with_store(Some(dyn_store), SYMBOL);
        let client: Arc<dyn VenueClient> =
            Arc::new(PaperVenueClient::new(Venue::Binance, &bus.subscribe_orderbook(), bus.subscribe_trades()));
        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, Arc::clone(&client));
        let factory = Arc::new(CountingFactory {
            bus: bus.clone(),
            rx: rx.clone(),
            spawned: AtomicUsize::new(0),
            queued_at_spawn: Mutex::new(Vec::new()),
        });
        Harness { bus, rx, store, halt, client, clients, factory }
    }

    impl Harness {
        fn spawned(&self) -> usize {
            self.factory.spawned.load(Ordering::SeqCst)
        }

        async fn start(&self, startup_kill: Option<HaltInfo>) -> Option<TradingTasks> {
            start_trading(&self.bus, &self.halt, startup_kill, &self.clients, self.factory.as_ref(), &RestoredState::default())
                .await
        }

        fn supervise(&self, trading: Option<TradingTasks>) {
            let factory: Arc<dyn TradingFactory> = self.factory.clone();
            tokio::spawn(
                Supervisor::new(
                    self.bus.clone(),
                    self.halt.clone(),
                    self.clients.clone(),
                    self.rx.clone(),
                    factory,
                    Arc::new(MemLoader),
                )
                .run(trading),
            );
        }

        async fn rest_order(&self) {
            self.client.place_limit_order(Uuid::new_v4(), Side::Buy, dec!(0.1), dec!(1999), true).await.expect("rest");
        }

        async fn open_orders(&self) -> usize {
            self.client.get_open_orders().await.expect("open").len()
        }

        async fn row(&self) -> Option<HaltInfo> {
            self.store.load(SYMBOL).await.expect("load")
        }
    }

    /// Polls `cond` every 5 ms for up to `ms`.
    async fn eventually<F, Fut>(ms: u64, what: &str, cond: F)
    where
        F: Fn() -> Fut,
        Fut: std::future::Future<Output = bool>,
    {
        let deadline = Instant::now() + Duration::from_millis(ms);
        while !cond().await {
            assert!(Instant::now() < deadline, "not within {ms} ms: {what}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn place() -> OrderCmd {
        OrderCmd::Place(PlaceOrderCmd {
            client_order_id: Uuid::new_v4(),
            venue: Venue::Binance,
            side: Side::Buy,
            price: dec!(1999),
            size: dec!(0.1),
            post_only: true,
            mid_at_quote: None,
        })
    }

    /// M25: a persisted kill must keep every trading task down at startup.
    #[tokio::test]
    async fn should_spawn_nothing_and_stay_halted_when_a_persisted_kill_is_active() {
        let h = harness();
        let kill = HaltInfo { reason: "manual kill (dashboard)".into(), at: Utc::now() };
        assert!(h.start(Some(kill)).await.is_none());
        assert_eq!(h.spawned(), 0);
        assert!(h.bus.is_killed());
        assert_eq!(h.bus.run_mode().await, RunMode::Killed);
        assert_eq!(h.halt.get().map(|i| i.reason), Some("manual kill (dashboard)".to_string()));
    }

    /// M28: a venue holding an unknown order halts before the first quote.
    #[tokio::test]
    async fn should_halt_before_the_first_quote_when_startup_reconcile_finds_an_unknown_order() {
        let h = harness();
        h.rest_order().await;
        assert!(h.start(None).await.is_none());
        assert_eq!(h.spawned(), 0);
        assert!(h.bus.is_killed());
        let reason = h.halt.get().expect("halt recorded").reason;
        assert!(reason.contains("reconciliation"), "{reason}");
        eventually(500, "kill row persisted", || async { h.row().await.is_some() }).await;
    }

    #[tokio::test]
    async fn should_spawn_trading_once_when_startup_is_clean() {
        let h = harness();
        assert!(h.start(None).await.is_some());
        assert_eq!(h.spawned(), 1);
        assert!(!h.bus.is_killed());
    }

    /// M27: a kill raised without a reason (pre-trade check) is still
    /// persisted by the supervisor, and the venues go flat.
    #[tokio::test]
    async fn should_write_kill_row_and_flatten_venues_when_killed() {
        let h = harness();
        let trading = h.start(None).await;
        h.supervise(trading);
        h.rest_order().await;
        h.bus.trigger_kill_switch();
        eventually(300, "venues flat", || async { h.open_orders().await == 0 }).await;
        eventually(300, "kill row written", || async { h.row().await.is_some() }).await;
        assert_eq!(h.row().await.expect("row").reason, GENERIC_REASON);
        assert_eq!(h.bus.run_mode().await, RunMode::Killed);
    }

    /// A kill store whose `save` hangs like a database that does not answer.
    #[derive(Debug, Default)]
    struct HangingStore;

    #[async_trait]
    impl KillStore for HangingStore {
        async fn load(&self, _symbol: &str) -> Result<Option<HaltInfo>, String> {
            Ok(None)
        }
        async fn save(&self, _symbol: &str, _info: &HaltInfo) -> Result<(), String> {
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok(())
        }
        async fn clear(&self, _symbol: &str) -> Result<(), String> {
            Ok(())
        }
    }

    /// R-21: flag and first cancel pass never wait on the kill store.
    #[tokio::test]
    async fn should_raise_flag_and_cancel_within_200ms_when_kill_store_hangs() {
        let mut h = harness();
        let store: Arc<dyn KillStore> = Arc::new(HangingStore);
        h.halt = HaltState::with_store(Some(store), SYMBOL);
        let trading = h.start(None).await;
        h.supervise(trading);
        h.rest_order().await;

        let started = Instant::now();
        let tripped = tokio::time::timeout(
            Duration::from_millis(200),
            trip_kill(&h.bus, &h.halt, "test breach".to_string(), "test KILL"),
        )
        .await;
        assert!(tripped.is_ok(), "trip_kill must not wait on the kill store");
        assert!(h.bus.is_killed(), "flag raised");
        assert_eq!(h.halt.get().map(|i| i.reason), Some("test breach".to_string()));
        let left_ms = u64::try_from(200_u128.saturating_sub(started.elapsed().as_millis())).unwrap_or(0);
        eventually(left_ms, "first cancel pass within 200 ms", || async { h.open_orders().await == 0 }).await;
    }

    /// Clear-kill respawns exactly one set of trading tasks.
    #[tokio::test]
    async fn should_respawn_exactly_once_when_kill_is_cleared() {
        let h = harness();
        let trading = h.start(None).await;
        h.supervise(trading);
        h.bus.trigger_kill_switch();
        eventually(500, "kill row written", || async { h.row().await.is_some() }).await;
        h.halt.clear_kill(&h.bus.kill_switch).await.expect("clear");
        eventually(1000, "respawned", || async { h.spawned() == 2 }).await;
        eventually(500, "running", || async { h.bus.run_mode().await == RunMode::Running }).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(h.spawned(), 2, "exactly one respawn");
        assert!(h.row().await.is_none());
    }

    /// M26: resume must reconcile; an unknown venue order re-halts.
    #[tokio::test]
    async fn should_re_halt_when_resume_reconcile_finds_an_unknown_order() {
        let h = harness();
        let trading = h.start(None).await;
        h.supervise(trading);
        h.bus.trigger_kill_switch();
        eventually(500, "kill row written", || async { h.row().await.is_some() }).await;
        tokio::time::sleep(Duration::from_millis(150)).await; // cancel sweeps done
        h.rest_order().await; // appears while halted, unknown to the bot
        h.halt.clear_kill(&h.bus.kill_switch).await.expect("clear");
        eventually(1000, "halted again", || async {
            h.bus.is_killed() && h.halt.get().is_some_and(|i| i.reason.contains("resume failed"))
        })
        .await;
        assert_eq!(h.spawned(), 1, "no trading respawned");
        eventually(500, "re-halt persisted", || async {
            h.row().await.is_some_and(|i| i.reason.contains("reconciliation"))
        })
        .await;
    }

    /// R-24: a Place the dead engine queued is never handed to the new router.
    #[tokio::test]
    async fn should_not_hand_pre_kill_commands_to_the_respawned_router() {
        let h = harness();
        let trading = h.start(None).await;
        h.supervise(trading);
        h.bus.trigger_kill_switch();
        eventually(500, "kill row written", || async { h.row().await.is_some() }).await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        h.bus.order_cmd_tx.send(place()).await.expect("queue");
        h.halt.clear_kill(&h.bus.kill_switch).await.expect("clear");
        eventually(1000, "respawned", || async { h.spawned() == 2 }).await;
        assert_eq!(*h.factory.queued_at_spawn.lock().unwrap(), vec![false, false], "stale Place left in the queue");
    }

    /// Drift / all-venues-down triggers: a persisted halt with the reason.
    #[tokio::test]
    async fn should_persist_the_halt_when_an_automatic_trigger_fires() {
        let h = harness();
        assert!(!trip_on_trigger(&h.bus, &h.halt, None, "x").await);
        assert!(!h.bus.is_killed());
        let reason = "all_venues_down: no market data from any venue for 61s (limit 60s)".to_string();
        assert!(trip_on_trigger(&h.bus, &h.halt, Some(reason.clone()), "All venues down - KILL").await);
        assert!(h.bus.is_killed());
        eventually(500, "row written", || async { h.row().await.is_some_and(|i| i.reason == reason) }).await;
        assert!(!trip_on_trigger(&h.bus, &h.halt, Some("clock drift".into()), "x").await, "already killed");
        assert_eq!(h.halt.get().map(|i| i.reason), Some(reason));
    }

    /// R-21: a kill write that keeps failing is retried and reported as
    /// CRITICAL; once the store is back the row is written.
    #[tokio::test(start_paused = true)]
    async fn should_alert_critical_and_keep_retrying_when_kill_cannot_be_persisted() {
        let h = harness();
        let mut alerts = h.bus.subscribe_alerts();
        h.store.set_failing(true);
        trip_kill(&h.bus, &h.halt, "test breach".to_string(), "test KILL").await;

        let critical = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let alert = alerts.recv().await.expect("alert");
                if alert.message.starts_with("KILL NOT PERSISTED") {
                    return alert;
                }
            }
        })
        .await
        .expect("critical alert");
        assert_eq!(critical.severity, AlertSeverity::Critical);

        h.store.set_failing(false);
        tokio::time::sleep(PERSIST_RETRY_SLOW * 2).await;
        assert_eq!(h.row().await.expect("row written after recovery").reason, "test breach");
    }
}
