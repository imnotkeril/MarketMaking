//! `pm_bot`: Polymarket paper rewards maker (S5). PAPER ONLY - public market
//! data in, simulated quotes and fills out; there is no wallet, key, signing
//! or order-entry code in this binary.
//!
//! Config: `$PM_CONFIG_PATH` (default `config/polymarket.yaml`). Secrets from
//! the environment like `mm_bot`: `DATABASE_URL`, `JWT_SECRET` (shared with
//! `mm_bot` so one dashboard login works), `CONTROL_PIN` (strength check
//! only), `AUTH_PASSWORD_HASH` (unused, the API has no login).

use std::sync::Arc;
use std::time::Duration;

use bot_core::config::{check_secrets, ExecutionMode};
use bot_core::persistence::db;
use bot_core::polymarket::connector::{run_ws, RestClient};
use bot_core::polymarket::engine::{
    check_resolutions, next_settle_wait, selection_loop, Engine, EngineConfig, SETTLE_POLL,
};
use bot_core::polymarket::store;
use bot_core::polymarket::strategy::trend_horizon;
use chrono::{TimeZone, Utc};
use config::{Config, File};
use dashboard_api::polymarket::{serve, PmApiDeps};
use dashboard_api::serializers::PmStateDto;
use serde::Deserialize;
use tokio::sync::{broadcast, mpsc, watch};
use tracing::{error, info, warn};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApiSection {
    host: String,
    port: u16,
    allowed_origins: Vec<String>,
    allowed_hosts: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PmConfig {
    api: ApiSection,
    engine: EngineConfig,
}

fn env(key: &str) -> Result<String, String> {
    std::env::var(key).map_err(|_| format!("{key} is required"))
}

fn load() -> Result<PmConfig, String> {
    let path = std::env::var("PM_CONFIG_PATH").unwrap_or_else(|_| "config/polymarket.yaml".to_string());
    let cfg: PmConfig = Config::builder()
        .add_source(File::from(std::path::Path::new(&path)).required(true))
        .build()
        .and_then(Config::try_deserialize)
        .map_err(|e| format!("{path}: {e}"))?;
    cfg.engine.strategy.validate()?;
    Ok(cfg)
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    if let Err(e) = run().await {
        error!(error = %e, "pm_bot failed");
        std::process::exit(1);
    }
}

// The wiring of one process: config, storage, restore, tasks and the event loop.
#[allow(clippy::too_many_lines)]
async fn run() -> Result<(), String> {
    let cfg = load()?;
    let jwt_secret = env("JWT_SECRET")?;
    let control_pin = env("CONTROL_PIN")?;
    let dev_insecure = std::env::var("MM_DEV_INSECURE").is_ok_and(|v| v == "1");
    for w in check_secrets(&jwt_secret, &control_pin, ExecutionMode::Paper, dev_insecure).map_err(|e| e.to_string())? {
        warn!("MM_DEV_INSECURE=1: {w}. NEVER use this outside local paper development");
    }
    let run_id = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    info!(%run_id, "pm_bot starting (PAPER ONLY: public data, simulated quotes)");

    let url = std::env::var("DATABASE_URL").ok();
    let db = db::open("pm_bot", url.as_deref(), (&cfg.api.host, cfg.api.port), |p| async move { store::prepare(&p).await })
        .await
        .map_err(|e| e.to_string())?;

    let (store_tx, writer) = match db.pool.clone() {
        Some(p) => {
            let (tx, rx) = mpsc::channel(100_000);
            (Some(tx), Some(tokio::spawn(store::run_writer(p, run_id.clone(), rx))))
        }
        None => (None, None),
    };
    let (assets_tx, assets_rx) = watch::channel(Vec::new());
    let (ws_tx, mut ws_rx) = mpsc::channel(50_000);
    let (sel_tx, mut sel_rx) = mpsc::channel(4);
    let out_tx = broadcast::channel(1024).0;
    let (state_tx, state_rx) = watch::channel(Arc::new(PmStateDto::default()));
    let mut engine = Engine::new(cfg.engine.clone(), run_id.clone(), store_tx, state_tx, out_tx.clone(), assets_tx);
    // PM-04: markets that held a paper position at the last stop come back with it (before the first selection).
    // The trend guard looks `trend_h` back: take those mids from the recorded books (before any market exists).
    let strategy = &cfg.engine.strategy;
    if let (Some(pool), true) = (&db.pool, strategy.trend_c > 0.0) {
        let since = Utc.timestamp_millis_opt(trend_horizon(Utc::now().timestamp_millis(), strategy)).single();
        match store::load_trend(pool, since.unwrap_or_else(Utc::now)).await {
            Ok(seeds) => {
                info!(markets = seeds.len(), "trend guard history read from pm_book");
                engine.seed_trend(seeds);
            }
            Err(e) => warn!(error = %e, "pm_book history could not be read; the trend guard starts empty"),
        }
    }
    // Read by `store::prepare`: the start waits until they could be read.
    if let Some(carried) = db.prepared {
        info!(markets = carried.held.len(), waiting = carried.unlisted.len(), "pm positions restored from pm_positions");
        engine.seed_rewards(carried.rewards);
        engine.restore(carried.held);
        engine.await_listing(carried.unlisted);
    }

    let api_cfg = dashboard_api::ApiConfig {
        host: cfg.api.host.clone(),
        port: cfg.api.port,
        jwt_secret,
        auth_password_hash: String::new(),
        control_pin,
        jwt_expiry_secs: 3600,
        quote_interval_ms: 1000,
        stale_threshold_ms: 0,
        symbol: "POLYMARKET".to_string(),
        limits: dashboard_api::LimitsInfo::default(),
        allowed_origins: cfg.api.allowed_origins.clone(),
        allowed_hosts: cfg.api.allowed_hosts.clone(),
    };
    let deps = Arc::new(PmApiDeps { cfg: api_cfg, storage: db.storage, db: db.pool, run_id, state: state_rx, out_tx });
    tokio::spawn(async move {
        if let Err(e) = serve(deps).await {
            error!(error = %e, "pm api stopped");
        }
    });
    tokio::spawn(run_ws(assets_rx, ws_tx));
    let rest = RestClient::new()?;
    tokio::spawn(selection_loop(rest.clone(), cfg.engine.clone(), sel_tx));
    // PM-07: ask for the result of every market with an open position, now and then about once an hour.
    let (res_tx, mut res_rx) = mpsc::channel(4);
    let mut settle_wait = SETTLE_POLL;
    let settle = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(settle);

    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let shutdown = wait_for_shutdown_signal();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            Some(msg) = ws_rx.recv() => engine.on_ws(msg),
            Some(c) = sel_rx.recv() => engine.apply_selection(c),
            _ = tick.tick() => engine.on_tick(Utc::now().timestamp_millis()),
            () = &mut settle => {
                settle.as_mut().reset(tokio::time::Instant::now() + settle_wait);
                let due = engine.due_for_settlement();
                if !due.is_empty() {
                    let (rest, tx) = (rest.clone(), res_tx.clone());
                    tokio::spawn(async move { tx.send(check_resolutions(&rest, due).await).await });
                }
            }
            Some(found) = res_rx.recv() => {
                settle_wait = next_settle_wait(settle_wait, found.back_off);
                settle.as_mut().reset(tokio::time::Instant::now() + settle_wait);
                engine.apply_resolutions(&found.answers, Utc::now().timestamp_millis());
            }
            () = &mut shutdown => break,
        }
    }
    info!("pm_bot stopping; flushing storage");
    engine.close().await;
    if let Some(w) = writer {
        let _ = tokio::time::timeout(Duration::from_secs(10), w).await;
    }
    Ok(())
}

/// Resolves on SIGINT or, on Unix, SIGTERM (`docker stop`).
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
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
