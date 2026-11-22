//! `mm_bot` binary: wires every task per ТЗ §2.2 / §16.2 and runs until
//! SIGINT/SIGTERM or kill switch (§16.3).
//!
//! Startup order (§16.2): config → classifier → DB → paper venue clients →
//! market-data feeds → signal/regime → quoting → risk/router → reconciler →
//! persistence → dashboard API → kill-switch self-test → main wait loop.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bot_core::bus::{Bus, FillPersistReceiver, OrderCmdReceiver};
use bot_core::config::AppConfig;
use bot_core::market_data::{self, ClockOffsetEstimator, FreshMids};
use bot_core::persistence::db;
use bot_core::persistence::repositories::risk_state;
use bot_core::risk::manager::RiskBaselines;
use bot_core::persistence::order_events::{OrderEventSink, PgOrderEventSink};
use bot_core::persistence::PersistenceWriter;
use bot_core::restore::{self, RestoredState};
use bot_core::quoting::{QuotingEngine, QuotingEngineConfig};
use bot_core::regime::features::SignalFeatures;
use bot_core::regime::{build_classifier, Classifier};
use bot_core::risk::{
    breach_reason, cancel_until_flat, AllVenuesDown, CancelPolicy, DailyLossLimit, FlatOutcome, KillSwitch,
    RiskLimitsConfig, RiskManager,
};
use bot_core::routing::reconciler::startup_reconcile;
use bot_core::routing::router::spawn_fill_forwarder;
use bot_core::routing::{Reconciler, Router};
use bot_core::signals::SignalEngine;
use chrono::Utc;
use dashboard_api::halt::{self, HaltState, KillStore, PgKillStore, GENERIC_REASON};
use rust_decimal::Decimal;
use shared_core::math::decimal::to_f64;
use shared_core::types::{
    Alert, AlertKind, AlertSeverity, Fill, HealthSnapshot, RunMode, Venue, VenueStatus,
};
use shared_core::venues::{FeeConfig, LatencyConfig, PaperVenueClient, VenueClient};
use tracing::{error, info, warn};

/// Normalization divisor applied to raw cumulative delta before it enters
/// the regime feature vector (keeps the feature roughly in [-1, 1] for
/// typical ETH/USDC flow).
const CUM_DELTA_NORMALIZATION: f64 = 10_000.0;
/// Reconciler treats open orders older than this as orphaned (§5.5).
const RECONCILER_MAX_ORDER_AGE_SECS: i64 = 60;
/// Cadence for the regime classification task (§2.2: 1s interval).
const REGIME_INTERVAL_MS: u64 = 1000;
/// Clock drift (|local - exchange| median, ms) above which trading halts (G8).
/// Override with `MM_MAX_CLOCK_DRIFT_MS`.
const DEFAULT_MAX_CLOCK_DRIFT_MS: i64 = 30_000;
/// How often the clock monitor evaluates the offset.
const CLOCK_CHECK_INTERVAL_SECS: u64 = 5;
/// How often the measured offset is logged after the first measurement.
const CLOCK_LOG_INTERVAL_SECS: u64 = 60;
/// How often the kill watcher polls the kill flag.
const KILL_POLL_INTERVAL_MS: u64 = 20;
/// How long the supervisor waits for quoting/router/reconciler to exit on their
/// own after a kill before aborting them (all three in parallel).
const STOP_GRACE_MS: u64 = 500;
/// Upper bound on one kill-store write (R-21): the kill never waits on it.
const PERSIST_TIMEOUT: Duration = Duration::from_secs(2);
/// Failed kill persists before the CRITICAL "not persisted" alert.
const PERSIST_ALERT_AFTER: u32 = 3;
/// Pause between kill persist retries (first attempts / after the alert).
const PERSIST_RETRY_FAST: Duration = Duration::from_secs(1);
const PERSIST_RETRY_SLOW: Duration = Duration::from_secs(5);

#[tokio::main]
#[allow(clippy::too_many_lines)] // linear startup sequence
async fn main() -> anyhow::Result<()> {
    load_dotenv();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    info!("mm_bot starting (paper trading mode)");

    // 1. Config (§16.2a)
    let cfg = AppConfig::load().map_err(|e| anyhow::anyhow!("config: {e}"))?;
    let secrets = cfg.secrets().map_err(|e| anyhow::anyhow!("secrets: {e}"))?.clone();

    // 2. Bus + classifier (§16.2b). With the `ml` feature and a configured
    //    `regime.model_path`, this loads the PyO3 GMM classifier; otherwise it
    //    returns the rule-based fallback (§5.3).
    let (bus, order_cmd_rx, fill_persist_rx) = Bus::new();
    let classifier = build_classifier(
        &cfg.regime,
        cfg.regime.model_path.as_deref().map(std::path::Path::new),
    );

    // 3. Persistence (§16.1): degrade gracefully if DB is unreachable so
    //    paper trading works without docker-compose up (deviation from
    //    §16.2 noted in SPEC review — a CRITICAL alert is raised).
    let pool = connect_database(&secrets.database_url, &bus).await;
    let db_connected = Arc::new(AtomicBool::new(pool.is_some()));

    // 3b. Restore this symbol's fills (start from zero if the DB is down):
    //     earlier days seed position/lots (R-10), today's also drive P&L / fees.
    let restored = match &pool {
        Some(pool) => match restore::load_restored_state(pool, &cfg.trading.symbol).await {
            Ok(state) => state,
            Err(err) => {
                warn!(error = %err, "could not load persisted fills; starting from zero");
                RestoredState::default()
            }
        },
        None => RestoredState::default(),
    };
    info!(
        symbol = %cfg.trading.symbol,
        carryover_fills = restored.carryover.len(),
        todays_fills = restored.today.len(),
        "restored persisted fills (position carried over, today's PnL / fees replayed)"
    );

    // 3c. Durable kill switch (H-B16): read BEFORE quoting/router spawn and fail
    //     closed (start halted) if the store is missing or unreadable.
    let kill_store: Option<Arc<dyn KillStore>> =
        pool.clone().map(|p| Arc::new(PgKillStore::new(p)) as Arc<dyn KillStore>);
    // Order event log (G3/G10): CREATED/ACK/REJECT/CANCEL, only with a database.
    let events: Option<Arc<dyn OrderEventSink>> = pool.clone().map(|p| {
        Arc::new(PgOrderEventSink::new(p, cfg.trading.symbol.clone())) as Arc<dyn OrderEventSink>
    });
    let halt = HaltState::with_store(kill_store.clone(), cfg.trading.symbol.clone());
    let startup_kill = halt::load_initial(kill_store.as_ref(), &cfg.trading.symbol).await;
    let started_halted = startup_kill.is_some();
    if let Some(info) = startup_kill {
        error!(reason = %info.reason, at = %info.at, "starting HALTED: persisted kill is active (clear-kill to resume)");
        halt.restore(info);
        bus.trigger_kill_switch();
        bus.set_run_mode(RunMode::Killed).await;
    }

    spawn_persistence(&cfg, pool.clone(), bus.clone(), fill_persist_rx);

    // 4. Venue clients — paper (SPEC §2) or live (§7), per execution.mode.
    let clients = build_venue_clients(&cfg, &bus);
    // 4b. Venue fills -> bus + persistence for the whole process, also while
    //     a kill has stopped the router (R-20).
    let _fill_forwarders = spawn_fill_forwarder(&bus, &clients);

    // 5. Market data feeds (§5.1)
    spawn_feeds(&cfg, &bus);

    // 6. Signal engine + regime classifier (§5.2/§5.3)
    spawn_signal_and_regime(&cfg, &bus, classifier);

    // 7-9. Quoting engine (§5.4), risk + router (§8.1/§5.5), reconciler (§5.5):
    //      NOT spawned while a persisted kill is active; the supervisor (14)
    //      spawns them on clear-kill.
    //      Startup reconciliation (G5, H-B17) runs first: a venue holding an
    //      order the bot does not know about halts instead of quoting.
    let mismatch = if started_halted {
        None
    } else {
        startup_reconcile(&clients, &HashSet::new()).await.err()
    };
    let trading = (!started_halted && mismatch.is_none())
        .then(|| TradingTasks::spawn(&cfg, &bus, order_cmd_rx.clone(), &clients, &restored, events.clone()));
    if let Some(reason) = mismatch {
        error!(%reason, "startup reconciliation failed: halting before the first quote");
        trip_kill(&bus, &halt, reason, "Startup reconciliation mismatch - KILL").await;
    }

    // 10. Position / P&L publisher + risk kill triggers (§5.6/§8.3)
    spawn_risk_publisher(&cfg, &bus, &restored, halt.clone(), pool.clone());

    // 10b. Clock offset monitor (G8, R-14): measure, log, halt on drift.
    spawn_clock_monitor(&bus, halt.clone());

    // 11. Venue health sampler (Page 6) + all-venues-down kill (R-13)
    spawn_health_sampler(&cfg, &bus, &clients, halt.clone());

    // 12. Dashboard API (§10, ADR-002)
    spawn_dashboard_api(&cfg, &secrets, &bus, Arc::clone(&db_connected), pool.clone(), &restored.today, halt.clone());

    // 13. Kill-switch self-test (§16.2e)
    kill_switch_self_test();

    let _ = bus.alert_tx.send(Alert {
        severity: AlertSeverity::Info,
        kind: AlertKind::System,
        venue: None,
        message: "mm_bot started (paper mode)".to_string(),
        timestamp: Utc::now(),
    });

    // 14. Kill supervisor (§8.3, H-B16). A kill HALTS trading — every open
    //     order is cancelled at once (repeated until each venue reports 0)
    //     while quoting/router stop and the kill is persisted in the
    //     background (R-20, R-21) — but the process stays up so
    //     market data, P&L, persistence and the dashboard keep working and the
    //     operator can see the halted state. The PIN-gated clear-kill action
    //     wakes the supervisor, which respawns the trading tasks.
    tokio::spawn(
        Supervisor {
            cfg: cfg.clone(),
            bus: bus.clone(),
            halt: halt.clone(),
            pool: pool.clone(),
            clients: clients.clone(),
            order_cmd_rx,
            events,
        }
        .run(trading),
    );

    // 15. Process shutdown on SIGINT / SIGTERM (§16.3). `shutdown` is raised
    //     BEFORE the kill flag so the supervisor never mistakes a graceful stop
    //     for a kill (which would be persisted and survive the restart).
    wait_for_shutdown_signal().await;
    info!("shutdown signal received, stopping");
    bus.trigger_shutdown();
    bus.set_run_mode(RunMode::Killed).await;
    bus.trigger_kill_switch();

    // Give the kill watcher / cancel-all + persistence flush a moment.
    shutdown_cancel_all(&clients).await;
    let _ = bus.alert_tx.send(Alert {
        severity: AlertSeverity::Critical,
        kind: AlertKind::System,
        venue: None,
        message: "Bot stopped gracefully".to_string(),
        timestamp: Utc::now(),
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    info!("mm_bot stopped gracefully");
    Ok(())
}

/// Resolves on SIGINT (Ctrl-C) or, on Unix, SIGTERM (`docker stop`).
async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(err) => {
                warn!(error = %err, "SIGTERM handler unavailable; waiting for Ctrl-C only");
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Minimal `.env` loader (no extra dependency): sets vars from `./.env`
/// only when they are not already present in the environment.
fn load_dotenv() {
    let Ok(contents) = std::fs::read_to_string(".env") else {
        return;
    };
    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            // Values may be quoted (docker compose reads the same `.env` and
            // would otherwise interpolate the `$` in the Argon2 hash).
            let value = value.trim();
            let value = value
                .strip_prefix('\'')
                .and_then(|v| v.strip_suffix('\''))
                .or_else(|| value.strip_prefix('"').and_then(|v| v.strip_suffix('"')))
                .unwrap_or(value);
            if std::env::var_os(key).is_none() {
                std::env::set_var(key, value);
            }
        }
    }
}

/// Selects the order-execution backend per `execution.mode` (§7). Defaults to
/// paper. `Live` requires the `live` build feature; if the binary was built
/// without it, a CRITICAL alert is raised and the bot stays on paper rather
/// than silently failing to trade.
fn build_venue_clients(cfg: &AppConfig, bus: &Bus) -> HashMap<Venue, Arc<dyn VenueClient>> {
    use bot_core::config::ExecutionMode;

    match cfg.execution.mode {
        ExecutionMode::Paper => {
            info!("execution mode: PAPER (simulated fills)");
            build_paper_clients(cfg, bus)
        }
        ExecutionMode::Live => {
            #[cfg(feature = "live")]
            {
                warn!("execution mode: LIVE — placing REAL orders with REAL funds");
                build_live_clients(cfg, bus)
            }
            #[cfg(not(feature = "live"))]
            {
                error!(
                    "execution.mode = live but binary was built without the `live` feature; \
                     refusing to trade live — falling back to PAPER. Rebuild with \
                     `--features live` to enable live trading."
                );
                let _ = bus.alert_tx.send(Alert {
                    severity: AlertSeverity::Critical,
                    kind: AlertKind::System,
                    message: "live execution requested but `live` feature not compiled; staying on paper"
                        .to_string(),
                    venue: None,
                    timestamp: Utc::now(),
                });
                build_paper_clients(cfg, bus)
            }
        }
    }
}

/// Builds live exchange clients (§7) for every venue that has API credentials
/// configured. A venue with missing credentials is skipped with a warning (the
/// Order Router simply routes around an absent venue).
#[cfg(feature = "live")]
fn build_live_clients(cfg: &AppConfig, bus: &Bus) -> HashMap<Venue, Arc<dyn VenueClient>> {
    use shared_core::venues::{
        BinanceLiveClient, CoinbaseLiveClient, KrakenLiveClient, LiveCredentials,
    };

    let orderbook_rx = bus.subscribe_orderbook();
    let keys = match cfg.secrets() {
        Ok(s) => &s.live_keys,
        Err(_) => {
            error!("live mode but secrets unavailable; no live clients built");
            return HashMap::new();
        }
    };
    let mut clients: HashMap<Venue, Arc<dyn VenueClient>> = HashMap::new();

    if let Some((key, secret)) = &keys.binance {
        let c = BinanceLiveClient::new(
            cfg.trading.symbols.binance.clone(),
            LiveCredentials::new(key.clone(), secret.clone()),
            &orderbook_rx,
            &bus.subscribe_trades(),
        );
        clients.insert(Venue::Binance, Arc::new(c));
        info!(venue = %Venue::Binance, "live client enabled");
    } else {
        warn!(venue = %Venue::Binance, "no API credentials; venue disabled");
    }

    if let Some((key, secret, passphrase)) = &keys.coinbase {
        let mut creds = LiveCredentials::new(key.clone(), secret.clone());
        if let Some(p) = passphrase {
            creds = creds.with_passphrase(p.clone());
        }
        let c = CoinbaseLiveClient::new(
            cfg.trading.symbols.coinbase.clone(),
            creds,
            &orderbook_rx,
            &bus.subscribe_trades(),
        );
        clients.insert(Venue::Coinbase, Arc::new(c));
        info!(venue = %Venue::Coinbase, "live client enabled");
    } else {
        warn!(venue = %Venue::Coinbase, "no API credentials; venue disabled");
    }

    if let Some((key, secret)) = &keys.kraken {
        let c = KrakenLiveClient::new(
            cfg.trading.symbols.kraken.clone(),
            LiveCredentials::new(key.clone(), secret.clone()),
            &orderbook_rx,
            &bus.subscribe_trades(),
        );
        clients.insert(Venue::Kraken, Arc::new(c));
        info!(venue = %Venue::Kraken, "live client enabled");
    } else {
        warn!(venue = %Venue::Kraken, "no API credentials; venue disabled");
    }

    clients
}

fn build_paper_clients(cfg: &AppConfig, bus: &Bus) -> HashMap<Venue, Arc<dyn VenueClient>> {
    let orderbook_rx = bus.subscribe_orderbook();
    let mut clients: HashMap<Venue, Arc<dyn VenueClient>> = HashMap::new();
    for venue in [Venue::Binance, Venue::Coinbase, Venue::Kraken] {
        let (placement_ms, cancel_ms, maker_fee_bps) = match venue {
            Venue::Binance => (
                cfg.paper.latency.binance_placement_ms,
                cfg.paper.latency.binance_cancel_ms,
                cfg.paper.fees.binance_maker_bps,
            ),
            Venue::Coinbase => (
                cfg.paper.latency.coinbase_placement_ms,
                cfg.paper.latency.coinbase_cancel_ms,
                cfg.paper.fees.coinbase_maker_bps,
            ),
            Venue::Kraken => (
                cfg.paper.latency.kraken_placement_ms,
                cfg.paper.latency.kraken_cancel_ms,
                cfg.paper.fees.kraken_maker_bps,
            ),
        };
        let client = PaperVenueClient::with_config(
            venue,
            &orderbook_rx,
            bus.subscribe_trades(),
            LatencyConfig {
                placement_ms,
                cancel_ms,
            },
            FeeConfig { maker_fee_bps },
        );
        clients.insert(venue, Arc::new(client));
    }
    clients
}

fn spawn_feeds(cfg: &AppConfig, bus: &Bus) {
    let depth = cfg.market_data.orderbook_depth;
    let reconnect = cfg.market_data.reconnect.clone();
    tokio::spawn(market_data::binance::run(
        bus.clone(),
        cfg.trading.symbols.binance.clone(),
        depth,
        reconnect.clone(),
    ));
    tokio::spawn(market_data::coinbase::run(
        bus.clone(),
        cfg.trading.symbols.coinbase.clone(),
        depth,
        reconnect.clone(),
    ));
    tokio::spawn(market_data::kraken::run(
        bus.clone(),
        cfg.trading.symbols.kraken.clone(),
        depth,
        reconnect,
    ));
}

fn spawn_signal_and_regime(cfg: &AppConfig, bus: &Bus, classifier: Box<dyn Classifier>) {
    let mut engine = SignalEngine::new(
        cfg.signals.cum_delta_window_secs,
        cfg.signals.ofi_levels,
        cfg.signals.momentum_window_trades,
        cfg.signals.vol_window_size,
        cfg.signals.vol_sample_interval_secs,
        cfg.signals.large_print_threshold_eth,
        cfg.signals.large_print_tail_window_secs,
        cfg.signals.large_print_tail_threshold,
    );
    let bus = bus.clone();
    tokio::spawn(async move {
        let mut trade_rx = bus.subscribe_trades();
        let mut orderbook_rx = bus.subscribe_orderbook();
        let mut regime_timer = tokio::time::interval(Duration::from_millis(REGIME_INTERVAL_MS));
        let mut latest_signal: Option<shared_core::types::SignalState> = None;
        let mut last_regime: Option<shared_core::types::Regime> = None;

        loop {
            if bus.is_shutdown() {
                break;
            }
            tokio::select! {
                Ok(trade) = trade_rx.recv() => {
                    engine.on_trade(&trade);
                }
                Ok(orderbook) = orderbook_rx.recv() => {
                    engine.on_orderbook(&orderbook);
                    let state = engine.compute(&orderbook, Utc::now());
                    latest_signal = Some(state.clone());
                    let _ = bus.signal_tx.send(state);
                }
                _ = regime_timer.tick() => {
                    if let Some(signal) = &latest_signal {
                        let features = SignalFeatures::from_signal_state(
                            signal,
                            engine.realized_vol(),
                            CUM_DELTA_NORMALIZATION,
                        );
                        let state = classifier.classify(&features);
                        let changed = last_regime != Some(state.regime);
                        last_regime = Some(state.regime);
                        // Publish every second; aggregator/dashboard treat
                        // it as a refresh, regime *changes* get an alert.
                        if changed {
                            let _ = bus.alert_tx.send(Alert {
                                severity: AlertSeverity::Info,
                                kind: AlertKind::System,
                                venue: None,
                                message: format!("Regime -> {:?}", state.regime),
                                timestamp: Utc::now(),
                            });
                        }
                        let _ = bus.regime_tx.send(state);
                    }
                }
            }
        }
        info!("signal/regime task stopped");
    });
}

/// Builds a [`RiskManager`] and replays the restored fills through it, so the
/// router's and the publisher's instances start from the same state.
fn build_risk_manager(cfg: &AppConfig, bus: &Bus, restored: &RestoredState) -> RiskManager {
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
    .with_price_collar_bps(cfg.risk.price_collar_bps);
    restore::replay_state(&mut risk, restored);
    risk
}

/// The tasks that place and manage orders: quoting engine (§5.4), router with
/// its own risk manager (§8.1/§5.5) and reconciler (§5.5). All three exit on a
/// kill; the supervisor stops them for good and respawns them after a
/// clear-kill.
struct TradingTasks {
    handles: Vec<tokio::task::JoinHandle<()>>,
}

impl TradingTasks {
    fn spawn(
        cfg: &AppConfig,
        bus: &Bus,
        order_cmd_rx: OrderCmdReceiver,
        clients: &HashMap<Venue, Arc<dyn VenueClient>>,
        restored: &RestoredState,
        events: Option<Arc<dyn OrderEventSink>>,
    ) -> Self {
        let quoting = tokio::spawn(
            QuotingEngine::new(
                bus.clone(),
                QuotingEngineConfig {
                    quoting: (&cfg.quoting).into(),
                    capital_usd: cfg.risk.capital_usd,
                    max_position_pct: cfg.risk.max_position_pct,
                    stale_threshold_ms: cfg.market_data.stale_threshold_ms,
                },
            )
            .run(),
        );
        let risk = build_risk_manager(cfg, bus, restored);
        let mut router = Router::new(
            bus.clone(),
            order_cmd_rx,
            risk,
            clients.clone(),
            cfg.market_data.stale_threshold_ms,
        );
        if let Some(sink) = events {
            router = router.with_event_sink(sink);
        }
        let router = tokio::spawn(router.run());
        let reconciler = tokio::spawn(
            Reconciler::new(
                bus.clone(),
                clients.clone(),
                cfg.reconciler.interval_secs,
                RECONCILER_MAX_ORDER_AGE_SECS,
            )
            .run(),
        );
        Self {
            handles: vec![quoting, router, reconciler],
        }
    }

    /// Waits briefly (in parallel) for the tasks to notice the kill flag and
    /// exit, then aborts any that have not, so no stale task survives to a
    /// respawn.
    async fn stop(self) {
        futures_util::future::join_all(self.handles.into_iter().map(|mut handle| async move {
            if tokio::time::timeout(Duration::from_millis(STOP_GRACE_MS), &mut handle).await.is_err() {
                handle.abort();
            }
        }))
        .await;
    }
}

/// Owns the kill lifecycle: persist → stop trading → cancel until flat →
/// wait for clear-kill → reload state → respawn trading.
struct Supervisor {
    cfg: AppConfig,
    bus: Bus,
    halt: HaltState,
    pool: Option<sqlx::PgPool>,
    clients: HashMap<Venue, Arc<dyn VenueClient>>,
    order_cmd_rx: OrderCmdReceiver,
    events: Option<Arc<dyn OrderEventSink>>,
}

impl Supervisor {
    async fn run(self, mut trading: Option<TradingTasks>) {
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
                tokio::time::sleep(Duration::from_millis(KILL_POLL_INTERVAL_MS)).await;
            }

            // 1. Persist in the background (R-06, R-21): the flag is already
            //    up, and cancelling never waits on the database. A specific
            //    reason may already be set.
            let killed_at = std::time::Instant::now();
            self.halt.record(GENERIC_REASON);
            persist_kill_in_background(&self.bus, &self.halt);
            self.bus.set_run_mode(RunMode::Killed).await;
            // 2. Cancel until flat (R-12) right away, while quoting/router/
            //    reconciler stop in parallel; then sweep once more, since a
            //    Place already in flight at the kill can land after the
            //    first pass. Venue fills keep flowing (fill forwarder, R-20).
            let targets: Vec<Arc<dyn VenueClient>> = self.clients.values().cloned().collect();
            let tasks = trading.take();
            let (first, ()) = tokio::join!(cancel_until_flat(&targets, CancelPolicy::default()), async {
                if let Some(tasks) = tasks {
                    tasks.stop().await;
                }
            });
            info!(elapsed_ms = killed_at.elapsed().as_millis(), outcome = ?first, "kill: first cancel-until-flat done");
            let outcome = cancel_until_flat(&targets, CancelPolicy::default()).await;
            info!(elapsed_ms = killed_at.elapsed().as_millis(), outcome = ?outcome, "kill: post-stop cancel sweep done");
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

            // 3. Halted: wait for clear-kill (or shutdown).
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

            // 4. Resume: rebuild the router's risk state from persisted fills
            //    (fail closed if they cannot be read), respawn trading.
            let state = match &self.pool {
                Some(pool) => restore::load_restored_state(pool, &self.cfg.trading.symbol).await.map_err(|e| e.to_string()),
                None => Err("database not reachable".to_string()),
            };
            // Venue state must match before quoting again (G5, H-B17).
            let state = match state {
                Ok(state) => startup_reconcile(&self.clients, &HashSet::new()).await.map(|()| state),
                Err(err) => Err(err),
            };
            match state {
                Ok(state) => {
                    trading = Some(TradingTasks::spawn(
                        &self.cfg,
                        &self.bus,
                        self.order_cmd_rx.clone(),
                        &self.clients,
                        &state,
                        self.events.clone(),
                    ));
                    self.bus.set_run_mode(RunMode::Running).await;
                    info!(carryover = state.carryover.len(), today = state.today.len(), "kill cleared: trading resumed");
                }
                Err(err) => {
                    error!(error = %err, "could not reload today's fills on resume; re-halting");
                    trip_kill(&self.bus, &self.halt, format!("resume failed: {err}"), "KILL: resume failed").await;
                }
            }
        }
    }
}

/// Raises the kill: records `reason` (first-wins) and sets the flag at once;
/// the durable row is written in the background (R-21) so a slow or hung
/// database never delays the halt; a write that keeps failing raises a
/// CRITICAL alert.
async fn trip_kill(bus: &Bus, halt: &HaltState, reason: String, alert_message: &str) {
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

/// Writes the current halt to the kill store on a background task: each
/// attempt bounded by [`PERSIST_TIMEOUT`], retried while the kill is active,
/// CRITICAL alert after [`PERSIST_ALERT_AFTER`] failures.
fn persist_kill_in_background(bus: &Bus, halt: &HaltState) {
    let bus = bus.clone();
    let halt = halt.clone();
    tokio::spawn(async move {
        persist_kill_with_retry(&bus, &halt).await;
    });
}

/// `true` once the halt is stored; `false` if there is no store or the kill
/// ended (clear-kill / shutdown) before a write succeeded.
async fn persist_kill_with_retry(bus: &Bus, halt: &HaltState) -> bool {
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

/// Maintains a second [`RiskManager`] fed from the broadcast fill stream to
/// publish `position_tx` / `pnl_tx` snapshots every second and enforce the
/// daily-loss / max-drawdown kill triggers (§8.3). State matches the
/// router's instance because both consume the same fills.
fn spawn_risk_publisher(
    cfg: &AppConfig,
    bus: &Bus,
    restored: &RestoredState,
    halt: dashboard_api::halt::HaltState,
    pool: Option<sqlx::PgPool>,
) {
    let mut risk = build_risk_manager(cfg, bus, restored);
    let daily_loss_limit = DailyLossLimit {
        limit_usd: to_f64(cfg.risk.daily_loss_limit_usd()),
        pct: to_f64(cfg.risk.daily_loss_pct),
        capital_usd: to_f64(cfg.risk.capital_usd),
    };
    let max_drawdown = cfg.risk.max_drawdown_pct;
    let stale_ms = cfg.market_data.stale_threshold_ms;
    let symbol = cfg.trading.symbol.clone();
    let bus = bus.clone();

    tokio::spawn(async move {
        // Day start / peak are persisted so a restart keeps them (R-22).
        let mut throttle = risk_state::WriteThrottle::default();
        let baseline_failed = Arc::new(AtomicBool::new(false));
        let mut fill_rx = bus.subscribe_fills();
        let mut orderbook_rx = bus.subscribe_orderbook();
        let mut timer = tokio::time::interval(Duration::from_secs(1));
        // Mids carry their local receive time: a venue whose feed died stops
        // counting after `stale_threshold_ms` instead of skewing the mark (R-08).
        let mut mids = FreshMids::new();

        loop {
            // Keep publishing position/P&L after a kill so the dashboard shows
            // the halted book; only a process shutdown stops this task.
            if bus.is_shutdown() {
                break;
            }
            tokio::select! {
                Ok(orderbook) = orderbook_rx.recv() => {
                    if let Some(mid) = orderbook.mid_price() {
                        mids.update(orderbook.venue, mid, Utc::now());
                    }
                }
                Ok(fill) = fill_rx.recv() => {
                    let now = Utc::now();
                    let mid = mids.fresh_mid(fill.venue, now, stale_ms).unwrap_or(fill.price);
                    risk.on_fill(&fill, mid);
                    let _ = risk.update_drawdown(mids.aggregate(now, stale_ms).max(mid));
                    let _ = bus.position_tx.send(risk.position_snapshot());
                }
                _ = timer.tick() => {
                    let mid = mids.aggregate(Utc::now(), stale_ms);
                    if mid <= Decimal::ZERO {
                        continue;
                    }
                    let drawdown = risk.update_drawdown(mid);
                    if let (Some(pool), Some(b)) = (&pool, risk.baselines()) {
                        if baseline_failed.swap(false, Ordering::AcqRel) {
                            throttle.reset();
                        }
                        if throttle.due(&b, std::time::Instant::now()) {
                            spawn_baseline_write(pool.clone(), symbol.clone(), b, Arc::clone(&baseline_failed));
                        }
                    }
                    let pnl = risk.pnl_snapshot(mid);
                    // Equity-based and re-based at UTC midnight (R-07).
                    let daily_loss = -to_f64(risk.daily_pnl(mid));

                    let _ = bus.position_tx.send(risk.position_snapshot());
                    let _ = bus.pnl_tx.send(pnl);

                    let reason = breach_reason(daily_loss, daily_loss_limit, drawdown, max_drawdown);
                    // Record the halt reason for the dashboard (first-wins: a
                    // manual kill keeps "manual"; a generic reason is refined
                    // by a specific one). A kill raised elsewhere (pre-trade
                    // check) with no breach seen here gets a generic reason so
                    // the UI still shows HALTED. Every change is persisted
                    // (H-B16) in the background: the flag never waits on
                    // the database (R-21).
                    if bus.is_shutdown() {
                        break;
                    }
                    if let Some(r) = &reason {
                        if !bus.is_killed() {
                            error!(daily_loss, drawdown, "risk limit breached, triggering kill switch");
                            trip_kill(&bus, &halt, r.clone(), "Daily loss / drawdown limit breached — KILL").await;
                        } else if halt.record(r.clone()) {
                            persist_kill_in_background(&bus, &halt);
                        }
                    } else if bus.is_killed() && halt.record(GENERIC_REASON) {
                        persist_kill_in_background(&bus, &halt);
                    }
                }
            }
        }
        info!("risk publisher stopped");
    });
}

/// Upserts the risk baselines on a background task (bounded by
/// [`PERSIST_TIMEOUT`]); a failure sets `failed` so the next tick retries.
fn spawn_baseline_write(pool: sqlx::PgPool, symbol: String, b: RiskBaselines, failed: Arc<AtomicBool>) {
    tokio::spawn(async move {
        let result = tokio::time::timeout(PERSIST_TIMEOUT, risk_state::save(&pool, &symbol, &b)).await;
        let err = match result {
            Ok(Ok(())) => return,
            Ok(Err(e)) => e.to_string(),
            Err(_) => "timed out".to_string(),
        };
        warn!(error = %err, "risk baselines not persisted; retrying next tick");
        failed.store(true, Ordering::Release);
    });
}

/// Estimates the local-vs-exchange clock offset from trade timestamps (G8,
/// R-14): logs it once measured and then every minute, announces it as an
/// Info alert, and halts (persisted) when it exceeds the drift limit.
fn spawn_clock_monitor(bus: &Bus, halt: HaltState) {
    let max_drift_ms = std::env::var("MM_MAX_CLOCK_DRIFT_MS")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(DEFAULT_MAX_CLOCK_DRIFT_MS);
    let bus = bus.clone();

    tokio::spawn(async move {
        info!(max_drift_ms, "clock monitor started");
        let mut trade_rx = bus.subscribe_trades();
        let mut timer = tokio::time::interval(Duration::from_secs(CLOCK_CHECK_INTERVAL_SECS));
        let mut estimator = ClockOffsetEstimator::new();
        let mut announced = false;
        let mut last_log = std::time::Instant::now();

        loop {
            if bus.is_shutdown() {
                break;
            }
            tokio::select! {
                Ok(trade) = trade_rx.recv() => {
                    estimator.observe(trade.venue, trade.timestamp, Utc::now());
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
                            message: format!("clock offset vs exchange: {offset} ms (halt above {max_drift_ms} ms)"),
                            timestamp: Utc::now(),
                        });
                    } else if last_log.elapsed() >= Duration::from_secs(CLOCK_LOG_INTERVAL_SECS) {
                        last_log = std::time::Instant::now();
                        info!(offset_ms = offset, venues = ?estimator.venue_offsets(), "clock offset (local minus exchange)");
                    }
                    if let Some(reason) = estimator.drift_breach(max_drift_ms) {
                        if !bus.is_killed() && !bus.is_shutdown() {
                            error!(%reason, "clock drift above limit, triggering kill switch");
                            trip_kill(&bus, &halt, reason, "Clock drift above limit - KILL").await;
                        }
                    }
                }
            }
        }
        info!("clock monitor stopped");
    });
}

fn spawn_health_sampler(
    cfg: &AppConfig,
    bus: &Bus,
    clients: &HashMap<Venue, Arc<dyn VenueClient>>,
    halt: HaltState,
) {
    let all_down_kill = Duration::from_secs(cfg.risk.all_venues_down_kill_secs);
    let interval_secs = cfg.health.snapshot_interval_secs.max(1);
    let stale_ms = cfg.market_data.stale_threshold_ms;
    let clients = clients.clone();
    let bus = bus.clone();

    tokio::spawn(async move {
        let mut orderbook_rx = bus.subscribe_orderbook();
        let mut timer = tokio::time::interval(Duration::from_secs(interval_secs));
        let mut last_update: HashMap<Venue, chrono::DateTime<Utc>> = HashMap::new();
        let mut update_counts: HashMap<Venue, u64> = HashMap::new();
        let mut all_down = AllVenuesDown::new(all_down_kill);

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
                    let now = Utc::now();
                    let mut down_count = 0_usize;
                    for venue in [Venue::Binance, Venue::Coinbase, Venue::Kraken] {
                        #[allow(clippy::cast_sign_loss)]
                        let age_ms = last_update
                            .get(&venue)
                            .map_or(u64::MAX, |ts| (now - *ts).num_milliseconds().max(0) as u64);
                        let status = if age_ms <= stale_ms {
                            VenueStatus::Connected
                        } else if age_ms <= stale_ms * 10 {
                            VenueStatus::Degraded
                        } else {
                            VenueStatus::Down
                        };
                        down_count += usize::from(status == VenueStatus::Down);
                        let latency_ms = clients.get(&venue).map(|client| client.latency_p50_ms());
                        #[allow(clippy::cast_precision_loss)]
                        let update_rate = update_counts
                            .remove(&venue)
                            .map(|count| count as f64 / interval_secs as f64);
                        let _ = bus.health_tx.send(HealthSnapshot {
                            venue,
                            status,
                            latency_ms,
                            update_rate,
                            timestamp: now,
                        });
                    }
                    // R-13: every venue Down for > N s halts trading (persisted).
                    if let Some(reason) = all_down.observe(std::time::Instant::now(), down_count == 3) {
                        if !bus.is_killed() && !bus.is_shutdown() {
                            error!(%reason, "all venues down, triggering kill switch");
                            trip_kill(&bus, &halt, reason, "All venues down - KILL").await;
                        }
                    }
                }
            }
        }
        info!("health sampler stopped");
    });
}

/// Connects to `TimescaleDB` and runs migrations. `None` (with a CRITICAL
/// alert) if the database is unreachable or migrations fail: the bot then runs
/// without persistence / history.
async fn connect_database(database_url: &str, bus: &Bus) -> Option<sqlx::PgPool> {
    let connect = tokio::time::timeout(Duration::from_secs(10), db::connect(database_url)).await;
    match connect {
        Ok(Ok(pool)) => {
            if let Err(err) = db::migrate(&pool).await {
                error!(error = %err, "migrations failed; persistence disabled");
                return None;
            }
            info!("database connected, migrations applied");
            Some(pool)
        }
        Ok(Err(err)) => {
            warn!(error = %err, "TimescaleDB unreachable — running WITHOUT persistence (start docker-compose for storage)");
            let _ = bus.alert_tx.send(Alert {
                severity: AlertSeverity::Critical,
                kind: AlertKind::System,
                venue: None,
                message: "TimescaleDB unreachable: persistence disabled".to_string(),
                timestamp: Utc::now(),
            });
            None
        }
        Err(_) => {
            warn!("TimescaleDB connect timed out — running WITHOUT persistence");
            None
        }
    }
}

fn spawn_persistence(
    cfg: &AppConfig,
    pool: Option<sqlx::PgPool>,
    bus: Bus,
    fill_persist_rx: FillPersistReceiver,
) {
    let Some(pool) = pool else {
        return;
    };
    let persistence_cfg = cfg.persistence.clone();
    let symbol = cfg.trading.symbol.clone();
    tokio::spawn(async move {
        info!(%symbol, "persistence writer started");
        PersistenceWriter::new(pool, bus, fill_persist_rx, persistence_cfg, symbol)
            .run()
            .await;
    });
}

fn spawn_dashboard_api(
    cfg: &AppConfig,
    secrets: &bot_core::config::SecretsConfig,
    bus: &Bus,
    db_connected: Arc<AtomicBool>,
    db: Option<sqlx::PgPool>,
    restored_fills: &[Fill],
    halt: dashboard_api::halt::HaltState,
) {
    // Owned clones so the construction can move into the async task, where a
    // read-only history pool is connected (graceful: None if DB is down).
    let orderbook_tx = bus.orderbook_tx.clone();
    let trade_tx = bus.trade_tx.clone();
    let signal_tx = bus.signal_tx.clone();
    let regime_tx = bus.regime_tx.clone();
    let quote_tx = bus.quote_tx.clone();
    let fill_tx = bus.fill_tx.clone();
    let position_tx = bus.position_tx.clone();
    let pnl_tx = bus.pnl_tx.clone();
    let alert_tx = bus.alert_tx.clone();
    let health_tx = bus.health_tx.clone();
    let kill_switch = Arc::clone(&bus.kill_switch);
    let mode = Arc::clone(&bus.mode_state);
    let out_tx = dashboard_api::ApiDeps::out_channel();
    let api_cfg = dashboard_api::ApiConfig {
        host: cfg.dashboard.host.clone(),
        port: cfg.dashboard.port,
        jwt_secret: secrets.jwt_secret.clone(),
        auth_password_hash: secrets.auth_password_hash.clone(),
        control_pin: secrets.control_pin.clone(),
        jwt_expiry_secs: cfg.dashboard.jwt_expiry_secs,
        quote_interval_ms: cfg.quoting.cycle_interval_ms,
        stale_threshold_ms: cfg.market_data.stale_threshold_ms,
        symbol: cfg.trading.symbol.clone(),
        limits: dashboard_api::LimitsInfo {
            capital_usd: to_f64(cfg.risk.capital_usd),
            quote_notional_pct: to_f64(cfg.quoting.quote_notional_pct),
            max_position_pct: to_f64(cfg.risk.max_position_pct),
            daily_loss_pct: to_f64(cfg.risk.daily_loss_pct),
            max_drawdown_pct: cfg.risk.max_drawdown_pct,
        },
    };
    let totals = restore::summarize_fills(restored_fills);
    let seed = dashboard_api::AggSeed {
        fills_today: totals.fills_today,
        fills_per_venue: totals.fills_per_venue,
        fees_per_venue: totals.fees_per_venue.into_iter().map(|(v, d)| (v, to_f64(d))).collect(),
    };

    tokio::spawn(async move {
        let deps = Arc::new(dashboard_api::ApiDeps {
            orderbook_tx,
            trade_tx,
            signal_tx,
            regime_tx,
            quote_tx,
            fill_tx,
            position_tx,
            pnl_tx,
            alert_tx,
            health_tx,
            kill_switch,
            halt,
            mode,
            db_connected,
            db,
            out_tx,
            cfg: api_cfg,
            seed,
        });
        if let Err(err) = dashboard_api::serve(deps).await {
            error!(error = %err, "dashboard api server failed");
        }
    });
}

/// §16.2e: verify the kill-switch propagation path before entering the
/// main loop (a fresh flag must observe `trigger()` immediately).
fn kill_switch_self_test() {
    let flag = Arc::new(AtomicBool::new(false));
    let switch = KillSwitch::new(Arc::clone(&flag));
    switch.trigger();
    assert!(
        flag.load(Ordering::Acquire),
        "kill switch self-test failed: flag not set"
    );
    info!("kill switch self-test passed");
}

/// Cancels all open paper orders on every venue in parallel (§16.3 step 2).
async fn shutdown_cancel_all(clients: &HashMap<Venue, Arc<dyn VenueClient>>) {
    let futures: Vec<_> = clients
        .values()
        .map(|client| {
            let client = Arc::clone(client);
            async move {
                match client.cancel_all().await {
                    Ok(count) => info!(venue = %client.name(), count, "cancelled open orders"),
                    Err(err) => error!(venue = %client.name(), error = %err, "cancel_all failed"),
                }
            }
        })
        .collect();
    futures_util::future::join_all(futures).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::Side;
    use uuid::Uuid;

    /// A kill store whose `save` hangs like a database that does not answer.
    #[derive(Debug, Default)]
    struct HangingStore;

    #[async_trait::async_trait]
    impl KillStore for HangingStore {
        async fn load(&self, _symbol: &str) -> Result<Option<halt::HaltInfo>, String> {
            Ok(None)
        }
        async fn save(&self, _symbol: &str, _info: &halt::HaltInfo) -> Result<(), String> {
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok(())
        }
        async fn clear(&self, _symbol: &str) -> Result<(), String> {
            Ok(())
        }
    }

    /// The shipped `config/config.yaml`, without secrets (none are needed here).
    fn test_cfg() -> AppConfig {
        ::config::Config::builder()
            .add_source(::config::File::with_name(concat!(env!("CARGO_MANIFEST_DIR"), "/../../config/config.yaml")))
            .build()
            .expect("config file")
            .try_deserialize()
            .expect("config parse")
    }

    /// R-21: a kill must raise the flag and flatten the venues without
    /// waiting for the kill store (database) to answer.
    #[tokio::test]
    async fn should_raise_flag_and_cancel_within_200ms_when_kill_store_hangs() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let store: Arc<dyn KillStore> = Arc::new(HangingStore);
        let halt = HaltState::with_store(Some(store), "ETH/USDT");
        let client: Arc<dyn VenueClient> =
            Arc::new(PaperVenueClient::new(Venue::Binance, &bus.subscribe_orderbook(), bus.subscribe_trades()));
        client.place_limit_order(Uuid::new_v4(), Side::Buy, dec!(0.1), dec!(1999), true).await.expect("rest");
        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, Arc::clone(&client));
        tokio::spawn(
            Supervisor {
                cfg: test_cfg(),
                bus: bus.clone(),
                halt: halt.clone(),
                pool: None,
                clients,
                order_cmd_rx,
                events: None,
            }
            .run(None),
        );

        let started = std::time::Instant::now();
        let tripped = tokio::time::timeout(
            Duration::from_millis(200),
            trip_kill(&bus, &halt, "test breach".to_string(), "test KILL"),
        )
        .await;
        assert!(tripped.is_ok(), "trip_kill must not wait on the kill store");
        assert_eq!(halt.get().map(|h| h.reason), Some("test breach".to_string()));
        assert!(bus.is_killed(), "flag raised");
        loop {
            if client.get_open_orders().await.expect("open").is_empty() {
                break;
            }
            assert!(started.elapsed() < Duration::from_millis(200), "first cancel pass within 200 ms");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// R-21: a kill write that keeps failing is retried and reported as
    /// CRITICAL; once the store is back the row is written.
    #[tokio::test(start_paused = true)]
    async fn should_alert_critical_and_keep_retrying_when_kill_cannot_be_persisted() {
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut alerts = bus.subscribe_alerts();
        let store = Arc::new(halt::MemoryKillStore::new());
        store.set_failing(true);
        let dyn_store: Arc<dyn KillStore> = store.clone();
        let halt = HaltState::with_store(Some(dyn_store), "ETH/USDT");
        trip_kill(&bus, &halt, "test breach".to_string(), "test KILL").await;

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

        store.set_failing(false);
        tokio::time::sleep(PERSIST_RETRY_SLOW * 2).await;
        let row = store.load("ETH/USDT").await.expect("load").expect("row written after recovery");
        assert_eq!(row.reason, "test breach");
    }
}
