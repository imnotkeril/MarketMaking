//! `arb_bot`: live arbitrage monitor (S6-ARB). PAPER / PUBLIC DATA ONLY -
//! public book WS (the bot's Binance / Coinbase / Kraken connectors) and public
//! funding REST (Binance / Bybit / OKX) in, edges, statistics and hypothetical
//! "would-trades" out. There is no key, account, signing or order-entry code
//! in this binary.
//!
//! Config: `$ARB_CONFIG_PATH` (default `config/arbitrage.yaml`). Secrets from
//! the environment like `mm_bot`: `JWT_SECRET` (shared with `mm_bot` so one
//! dashboard login works), `CONTROL_PIN` (strength check only),
//! `DATABASE_URL` (optional: without it the monitor runs memory-only).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use bot_core::arb::engine::{funding_loop, spawn_feeds, BookBoard, Engine, EngineConfig, Outputs};
use bot_core::arb::funding::FundingClient;
use bot_core::arb::store;
use bot_core::config::{check_secrets, ExecutionMode, ReconnectConfig};
use bot_core::persistence::connect;
use chrono::Utc;
use config::{Config, File};
use dashboard_api::arbitrage::{serve, ArbApiDeps, ArbHistory};
use dashboard_api::serializers::ArbStateDto;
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
struct ArbConfig {
    api: ApiSection,
    reconnect: ReconnectConfig,
    engine: EngineConfig,
}

fn env(key: &str) -> Result<String, String> {
    std::env::var(key).map_err(|_| format!("{key} is required"))
}

fn load() -> Result<ArbConfig, String> {
    let path = std::env::var("ARB_CONFIG_PATH").unwrap_or_else(|_| "config/arbitrage.yaml".to_string());
    let cfg: ArbConfig = Config::builder()
        .add_source(File::from(std::path::Path::new(&path)).required(true))
        .build()
        .and_then(Config::try_deserialize)
        .map_err(|e| format!("{path}: {e}"))?;
    cfg.engine.validate()?;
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
        error!(error = %e, "arb_bot failed");
        std::process::exit(1);
    }
}

async fn open_db() -> Option<sqlx::PgPool> {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        warn!("DATABASE_URL not set; running memory-only");
        return None;
    };
    match tokio::time::timeout(Duration::from_secs(15), connect(&url)).await {
        Ok(Ok(pool)) => match store::ensure_schema(&pool).await {
            Ok(()) => Some(pool),
            Err(e) => {
                error!(error = %e, "arb schema failed; running without storage");
                None
            }
        },
        Ok(Err(e)) => {
            warn!(error = %e, "database unreachable; running without storage");
            None
        }
        Err(_) => {
            warn!("database connect timed out; running without storage");
            None
        }
    }
}

async fn run() -> Result<(), String> {
    let cfg = load()?;
    let jwt_secret = env("JWT_SECRET")?;
    let control_pin = env("CONTROL_PIN")?;
    let dev_insecure = std::env::var("MM_DEV_INSECURE").is_ok_and(|v| v == "1");
    for w in check_secrets(&jwt_secret, &control_pin, ExecutionMode::Paper, dev_insecure).map_err(|e| e.to_string())? {
        warn!("MM_DEV_INSECURE=1: {w}. NEVER use this outside local paper development");
    }
    let run_id = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
    info!(%run_id, "arb_bot starting (PAPER ONLY: public data, hypothetical trades)");

    let pool = open_db().await;
    let (store_tx, writer) = match pool {
        Some(p) => {
            let (tx, rx) = mpsc::channel(100_000);
            (Some(tx), Some(tokio::spawn(store::run_writer(p, run_id.clone(), rx))))
        }
        None => (None, None),
    };

    let board: BookBoard = Arc::new(Mutex::new(HashMap::new()));
    let _buses = spawn_feeds(&cfg.engine, &board, &cfg.reconnect);
    let (fund_tx, mut fund_rx) = mpsc::channel(256);
    tokio::spawn(funding_loop(FundingClient::new()?, cfg.engine.funding.clone(), fund_tx));

    let out_tx = broadcast::channel(1024).0;
    let (state_tx, state_rx) = watch::channel(Arc::new(ArbStateDto::default()));
    let history = Arc::new(RwLock::new(ArbHistory::default()));
    let outputs = Outputs { store: store_tx, state: state_tx, ws: out_tx.clone(), history: Arc::clone(&history) };
    let mut engine = Engine::new(cfg.engine.clone(), run_id.clone(), Arc::clone(&board), outputs);

    let api_cfg = dashboard_api::ApiConfig {
        host: cfg.api.host.clone(),
        port: cfg.api.port,
        jwt_secret,
        auth_password_hash: String::new(),
        control_pin,
        jwt_expiry_secs: 3600,
        quote_interval_ms: 1000,
        stale_threshold_ms: 0,
        symbol: "ARBITRAGE".to_string(),
        limits: dashboard_api::LimitsInfo::default(),
        allowed_origins: cfg.api.allowed_origins.clone(),
        allowed_hosts: cfg.api.allowed_hosts.clone(),
    };
    let deps = Arc::new(ArbApiDeps { cfg: api_cfg, run_id, state: state_rx, history, out_tx });
    tokio::spawn(async move {
        if let Err(e) = serve(deps).await {
            error!(error = %e, "arb api stopped");
        }
    });

    let mut tick = tokio::time::interval(Duration::from_millis(cfg.engine.tick_ms));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let shutdown = wait_for_shutdown_signal();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            Some(msg) = fund_rx.recv() => engine.on_funding(msg),
            _ = tick.tick() => engine.on_tick(Utc::now().timestamp_millis()),
            () = &mut shutdown => break,
        }
    }
    info!("arb_bot stopping; flushing storage");
    engine.flush_minutes();
    drop(engine);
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
