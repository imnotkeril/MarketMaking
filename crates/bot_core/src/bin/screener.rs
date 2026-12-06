//! `screener`: S6 market-making coin screener (ADR-S6). PUBLIC MARKET DATA
//! ONLY - GET requests on Gate.io / MEXC / Binance public REST endpoints;
//! there is no key, account or order code in this binary.
//!
//! Config: `$SCR_CONFIG_PATH` (default `config/screener.yaml`). Secrets from
//! the environment like `pm_bot`: `DATABASE_URL`, `JWT_SECRET` (shared with
//! `mm_bot` so one dashboard login works), `CONTROL_PIN` (strength check only).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot_core::config::{check_secrets, ExecutionMode};
use bot_core::persistence::connect;
use bot_core::screener::collector::{run_venue, CollectorCfg};
use bot_core::screener::store;
use bot_core::screener::venues::Venue;
use chrono::Utc;
use config::{Config, File};
use dashboard_api::screener::{serve, ScrApiDeps};
use dashboard_api::serializers::{ScrStatusDto, ScrVenueStatusDto};
use serde::Deserialize;
use tokio::sync::watch;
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
struct ScrConfig {
    api: ApiSection,
    collector: CollectorCfg,
}

fn env(key: &str) -> Result<String, String> {
    std::env::var(key).map_err(|_| format!("{key} is required"))
}

fn load() -> Result<ScrConfig, String> {
    let path = std::env::var("SCR_CONFIG_PATH").unwrap_or_else(|_| "config/screener.yaml".to_string());
    let cfg: ScrConfig = Config::builder()
        .add_source(File::from(std::path::Path::new(&path)).required(true))
        .build()
        .and_then(Config::try_deserialize)
        .map_err(|e| format!("{path}: {e}"))?;
    cfg.collector.validate()?;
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
        error!(error = %e, "screener failed");
        std::process::exit(1);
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
    let started = Utc::now();
    let run_id = started.format("%Y%m%dT%H%M%SZ").to_string();
    info!(%run_id, "screener starting (public market data only)");

    let pool = match tokio::time::timeout(Duration::from_secs(15), connect(&env("DATABASE_URL")?)).await {
        Ok(Ok(pool)) => match store::ensure_schema(&pool).await {
            Ok(()) => Some(pool),
            Err(e) => {
                error!(error = %e, "screener schema failed; running without storage");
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
    };

    let collector = Arc::new(cfg.collector);
    let (state_tx, state_rx) = watch::channel(Arc::new(ScrStatusDto::default()));
    let api_cfg = dashboard_api::ApiConfig {
        host: cfg.api.host.clone(),
        port: cfg.api.port,
        jwt_secret,
        auth_password_hash: String::new(),
        control_pin,
        jwt_expiry_secs: 3600,
        quote_interval_ms: 1000,
        stale_threshold_ms: 0,
        symbol: "SCREENER".to_string(),
        limits: dashboard_api::LimitsInfo::default(),
        allowed_origins: cfg.api.allowed_origins.clone(),
        allowed_hosts: cfg.api.allowed_hosts.clone(),
    };
    let deps = Arc::new(ScrApiDeps { cfg: api_cfg, db: pool.clone(), run_id: run_id.clone(), state: state_rx });
    tokio::spawn(async move {
        if let Err(e) = serve(deps).await {
            error!(error = %e, "screener api stopped");
        }
    });

    let mut venues = Vec::new();
    for v in Venue::ALL {
        if !collector.venue(v).enabled {
            continue;
        }
        let st = Arc::new(Mutex::new(ScrVenueStatusDto { venue: v.as_str().to_string(), ..ScrVenueStatusDto::default() }));
        venues.push(Arc::clone(&st));
        tokio::spawn(run_venue(v, Arc::clone(&collector), pool.clone(), run_id.clone(), st));
    }

    let mut status_tick = tokio::time::interval(Duration::from_secs(1));
    let mut rollup_tick = tokio::time::interval(Duration::from_secs(collector.rollup_every_s.max(30)));
    status_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    rollup_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let shutdown = wait_for_shutdown_signal();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = status_tick.tick() => {
                let snapshot = ScrStatusDto {
                    run_id: run_id.clone(),
                    started_at: started.to_rfc3339(),
                    timestamp: Utc::now().to_rfc3339(),
                    window_s: collector.window_s,
                    quote_usd: collector.quote_usd,
                    venues: venues.iter().map(|v| v.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()).collect(),
                };
                let _ = state_tx.send(Arc::new(snapshot));
            }
            _ = rollup_tick.tick() => {
                if let Some(p) = &pool {
                    match store::rollup(p).await {
                        Ok(n) => info!(rows = n, "scr_daily rollup"),
                        Err(e) => warn!(error = %e, "scr_daily rollup failed"),
                    }
                }
            }
            () = &mut shutdown => break,
        }
    }
    info!("screener stopping");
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
