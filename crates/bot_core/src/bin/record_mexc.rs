//! `record_mexc`: MM-V01 public market-data recorder for MEXC spot (maker fee 0).
//! PUBLIC WEBSOCKET ONLY: no key, no signature, no account or order code; it
//! writes `mdx_book` / `mdx_trades` and nothing else.
//!
//! Env: `DATABASE_URL` (required, never logged); symbols from `MDX_SYMBOLS`
//! (a list) or else the file `MDX_SYMBOLS_FILE` (e.g. `config/mdx_symbols.txt`),
//! default `BTCUSDT,ETHUSDT`; `MDX_DEPTH` (5, 10 or 20; default 20),
//! `MDX_SNAPSHOT_MS` (default 250). See [`mdx::Config::from_env`].

use bot_core::persistence::{db, mdx};
use tracing::{error, info};

async fn run() -> Result<(), String> {
    let cfg = mdx::Config::from_env(|k| std::env::var(k).ok(), |p| std::fs::read_to_string(p))?;
    let url = std::env::var("DATABASE_URL").map_err(|_| "DATABASE_URL is required".to_owned())?;
    let pool = db::connect(&url).await.map_err(|e| e.to_string())?;
    mdx::ensure_schema(&pool).await.map_err(|e| format!("schema: {e}"))?;
    info!(symbols = ?cfg.symbols, depth = cfg.depth, "record_mexc starting (public websocket only)");
    mdx::run(cfg, pool, shutdown()).await;
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")))
        .init();
    if let Err(e) = run().await {
        error!(error = %e, "record_mexc failed");
        std::process::exit(1);
    }
}
