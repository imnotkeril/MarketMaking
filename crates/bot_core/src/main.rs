//! `mm_bot` binary: wires every task per ТЗ §2.2 / §16.2 and runs until
//! SIGINT/SIGTERM or kill switch (§16.3).
//!
//! Startup order (§16.2): config → classifier → DB → paper venue clients →
//! market-data feeds → signal/regime → quoting → risk/router → reconciler →
//! persistence → dashboard API → kill-switch self-test → main wait loop.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bot_core::bus::{Bus, FillPersistReceiver, OrderCmdReceiver};
use bot_core::config::AppConfig;
use bot_core::market_data;
use bot_core::persistence::db;
use bot_core::persistence::PersistenceWriter;
use bot_core::restore;
use bot_core::quoting::{QuotingEngine, QuotingEngineConfig};
use bot_core::regime::features::SignalFeatures;
use bot_core::regime::{build_classifier, Classifier};
use bot_core::risk::{breach_reason, DailyLossLimit, KillSwitch, RiskLimitsConfig, RiskManager};
use bot_core::routing::{Reconciler, Router};
use bot_core::signals::SignalEngine;
use chrono::Utc;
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
/// How often the kill watcher polls the kill flag.
const KILL_POLL_INTERVAL_MS: u64 = 100;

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

    // 3b. Restore today's fills for this symbol (start from zero if the DB is
    //     down) so position / P&L / fees survive restarts.
    let restored_fills = match &pool {
        Some(pool) => match restore::load_todays_fills(pool, &cfg.trading.symbol).await {
            Ok(fills) => fills,
            Err(err) => {
                warn!(error = %err, "could not load today's fills; starting from zero");
                Vec::new()
            }
        },
        None => Vec::new(),
    };
    info!(
        symbol = %cfg.trading.symbol,
        fills = restored_fills.len(),
        "restored today's fills (position / PnL / fees replayed)"
    );

    spawn_persistence(&cfg, pool.clone(), bus.clone(), fill_persist_rx);

    // 4. Venue clients — paper (SPEC §2) or live (§7), per execution.mode.
    let clients = build_venue_clients(&cfg, &bus);

    // 5. Market data feeds (§5.1)
    spawn_feeds(&cfg, &bus);

    // 6. Signal engine + regime classifier (§5.2/§5.3)
    spawn_signal_and_regime(&cfg, &bus, classifier);

    // 7. Quoting engine (§5.4)
    tokio::spawn(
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

    // 8. Risk + router (§8.1/§5.5)
    spawn_router(&cfg, &bus, order_cmd_rx, &clients, &restored_fills);

    // 9. Reconciler (§5.5)
    tokio::spawn(
        Reconciler::new(
            bus.clone(),
            clients.clone(),
            cfg.reconciler.interval_secs,
            RECONCILER_MAX_ORDER_AGE_SECS,
        )
        .run(),
    );

    let halt = dashboard_api::halt::HaltState::new();

    // 10. Position / P&L publisher + risk kill triggers (§5.6/§8.3)
    spawn_risk_publisher(&cfg, &bus, &restored_fills, halt.clone());

    // 11. Venue health sampler (Page 6)
    spawn_health_sampler(&cfg, &bus, &clients);

    // 12. Dashboard API (§10, ADR-002)
    spawn_dashboard_api(&cfg, &secrets, &bus, Arc::clone(&db_connected), pool, &restored_fills, halt);

    // 13. Kill-switch self-test (§16.2e)
    kill_switch_self_test();

    let _ = bus.alert_tx.send(Alert {
        severity: AlertSeverity::Info,
        kind: AlertKind::System,
        venue: None,
        message: "mm_bot started (paper mode)".to_string(),
        timestamp: Utc::now(),
    });

    // 14. Kill watcher (§8.3). A kill HALTS trading — quoting/router stop and
    //     every open order is cancelled — but the process stays up so market
    //     data, P&L, persistence and the dashboard keep working and the
    //     operator can see the halted state. Clearing it requires a restart.
    let kill_clients = clients.clone();
    let kill_bus = bus.clone();
    tokio::spawn(async move {
        loop {
            if kill_bus.is_shutdown() {
                break;
            }
            if kill_bus.is_killed() {
                kill_bus.set_run_mode(RunMode::Killed).await;
                shutdown_cancel_all(&kill_clients).await;
                warn!("kill switch active: trading halted, all orders cancelled (restart to resume)");
                break;
            }
            tokio::time::sleep(Duration::from_millis(KILL_POLL_INTERVAL_MS)).await;
        }
    });

    // 15. Process shutdown on SIGINT / SIGTERM (§16.3).
    wait_for_shutdown_signal().await;
    info!("shutdown signal received, stopping");
    bus.set_run_mode(RunMode::Killed).await;
    bus.trigger_kill_switch();
    bus.trigger_shutdown();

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
fn build_risk_manager(cfg: &AppConfig, bus: &Bus, restored_fills: &[Fill]) -> RiskManager {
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
    restore::replay_fills(&mut risk, restored_fills);
    risk
}

fn spawn_router(
    cfg: &AppConfig,
    bus: &Bus,
    order_cmd_rx: OrderCmdReceiver,
    clients: &HashMap<Venue, Arc<dyn VenueClient>>,
    restored_fills: &[Fill],
) {
    let risk = build_risk_manager(cfg, bus, restored_fills);
    tokio::spawn(
        Router::new(
            bus.clone(),
            order_cmd_rx,
            risk,
            clients.clone(),
            cfg.market_data.stale_threshold_ms,
        )
        .run(),
    );
}

/// Maintains a second [`RiskManager`] fed from the broadcast fill stream to
/// publish `position_tx` / `pnl_tx` snapshots every second and enforce the
/// daily-loss / max-drawdown kill triggers (§8.3). State matches the
/// router's instance because both consume the same fills.
fn spawn_risk_publisher(
    cfg: &AppConfig,
    bus: &Bus,
    restored_fills: &[Fill],
    halt: dashboard_api::halt::HaltState,
) {
    let mut risk = build_risk_manager(cfg, bus, restored_fills);
    let daily_loss_limit = DailyLossLimit {
        limit_usd: to_f64(cfg.risk.daily_loss_limit_usd()),
        pct: to_f64(cfg.risk.daily_loss_pct),
        capital_usd: to_f64(cfg.risk.capital_usd),
    };
    let max_drawdown = cfg.risk.max_drawdown_pct;
    let bus = bus.clone();

    tokio::spawn(async move {
        let mut fill_rx = bus.subscribe_fills();
        let mut orderbook_rx = bus.subscribe_orderbook();
        let mut timer = tokio::time::interval(Duration::from_secs(1));
        let mut mids: HashMap<Venue, Decimal> = HashMap::new();
        let mut kill_alerted = false;

        let agg_mid = |mids: &HashMap<Venue, Decimal>| -> Decimal {
            if mids.is_empty() {
                return Decimal::ZERO;
            }
            let sum: Decimal = mids.values().copied().sum();
            sum / Decimal::from(mids.len())
        };

        loop {
            // Keep publishing position/P&L after a kill so the dashboard shows
            // the halted book; only a process shutdown stops this task.
            if bus.is_shutdown() {
                break;
            }
            tokio::select! {
                Ok(orderbook) = orderbook_rx.recv() => {
                    if let Some(mid) = orderbook.mid_price() {
                        mids.insert(orderbook.venue, mid);
                    }
                }
                Ok(fill) = fill_rx.recv() => {
                    let mid = mids.get(&fill.venue).copied().unwrap_or(fill.price);
                    risk.on_fill(&fill, mid);
                    let _ = risk.update_drawdown(agg_mid(&mids).max(mid));
                    let _ = bus.position_tx.send(risk.position_snapshot());
                }
                _ = timer.tick() => {
                    let mid = agg_mid(&mids);
                    if mid <= Decimal::ZERO {
                        continue;
                    }
                    let drawdown = risk.update_drawdown(mid);
                    let pnl = risk.pnl_snapshot(mid);
                    let daily_loss = -to_f64(pnl.net);

                    let _ = bus.position_tx.send(risk.position_snapshot());
                    let _ = bus.pnl_tx.send(pnl);

                    let reason = breach_reason(daily_loss, daily_loss_limit, drawdown, max_drawdown);
                    // Record the halt reason for the dashboard (first-wins: a
                    // manual kill keeps "manual"). A kill raised elsewhere
                    // (pre-trade check) with no breach seen here gets a
                    // generic reason so the UI still shows HALTED.
                    if let Some(r) = &reason {
                        halt.record(r.clone());
                    } else if bus.is_killed() {
                        halt.record("kill switch triggered");
                    }
                    if reason.is_some() && !kill_alerted {
                        kill_alerted = true;
                        error!(daily_loss, drawdown, "risk limit breached, triggering kill switch");
                        bus.trigger_kill_switch();
                        bus.set_run_mode(RunMode::Killed).await;
                        let _ = bus.alert_tx.send(Alert {
                            severity: AlertSeverity::Critical,
                            kind: AlertKind::RiskWarning,
                            venue: None,
                            message: "Daily loss / drawdown limit breached — KILL".to_string(),
                            timestamp: Utc::now(),
                        });
                    }
                }
            }
        }
        info!("risk publisher stopped");
    });
}

fn spawn_health_sampler(cfg: &AppConfig, bus: &Bus, clients: &HashMap<Venue, Arc<dyn VenueClient>>) {
    let interval_secs = cfg.health.snapshot_interval_secs.max(1);
    let stale_ms = cfg.market_data.stale_threshold_ms;
    let clients = clients.clone();
    let bus = bus.clone();

    tokio::spawn(async move {
        let mut orderbook_rx = bus.subscribe_orderbook();
        let mut timer = tokio::time::interval(Duration::from_secs(interval_secs));
        let mut last_update: HashMap<Venue, chrono::DateTime<Utc>> = HashMap::new();
        let mut update_counts: HashMap<Venue, u64> = HashMap::new();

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
