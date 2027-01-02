//! `terminal`: manual PAPER trading terminal backend (docs/plan.md Phase F2,
//! BLUEPRINT ADR-P7 addendum). Public market data of one venue (Binance USD-M
//! perps in v1) through the F1 connector, an in-process paper engine behind a
//! risk gate, persistence in `tm_*` (migration 022, applied here), API + msgpack
//! WS on :8086. There is no key, no account login and no venue order call in
//! this process: orders only ever reach `PaperExecution`.
//!
//! Config: `$TM_CONFIG_PATH` (default `config/terminal.yaml`). Secrets from the
//! environment like `platform`: `DATABASE_URL` (the service waits for it;
//! `MM_NO_DATABASE=1` runs memory-only, restarts lose state), `JWT_SECRET`,
//! `CONTROL_PIN`, and `AUTH_PASSWORD_HASH` for `POST /api/login` (without it the
//! terminal runs and its login answers 503).

use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot_core::config::{check_secrets, ExecutionMode};
use bot_core::persistence::db::{self, Opened};
use bot_core::platform::connectors::{BinanceUsdm, ConnectorConfig};
use bot_core::platform::exec::{FeeBook, PaperConfig, PaperExecution};
use bot_core::platform::fees;
use bot_core::platform::terminal::density_scan::{self, DensityScan, ScanCfg};
use bot_core::platform::terminal::engine::{Engine, EngineCfg, EngineIo};
use bot_core::platform::terminal::flow::{self, FlowSource, PrintRing};
use bot_core::platform::terminal::rest_budget::{self, RestBudget};
use bot_core::platform::terminal::{backfill, klines, store, Account, RiskCfg, StopCfg};
use chrono::Utc;
use config::{Config, File};
use dashboard_api::serializers::{TmAccountDto, TmInstrumentDto};
use dashboard_api::storage::Storage;
use dashboard_api::terminal::{serve, TmApiDeps, TmCommand};
use rust_decimal::Decimal;
use serde::Deserialize;
use shared_core::market::{Instrument, InstrumentStatus, Kind, MarketData, VenueId};
use shared_core::math::decimal::to_f64;
use shared_core::types::BotError;
use tokio::sync::{broadcast, mpsc, watch};
use tracing::{error, info, warn};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApiSection {
    host: String,
    port: u16,
    allowed_origins: Vec<String>,
    allowed_hosts: Vec<String>,
    #[serde(default = "default_token_hours")]
    trade_token_hours: u64,
}

const fn default_token_hours() -> u64 {
    4
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountSection {
    id: String,
    deposit_usdt: Decimal,
    fee_tier: String,
}

/// Limits of the symbols streamed for the UI (S-04); each one costs REST weight
/// of the host IP. Symbols with an open order or a position are never refused.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct WatchSection {
    /// Symbols watched at the same time.
    max_symbols: usize,
    /// New symbols a minute.
    new_per_min: usize,
}

impl Default for WatchSection {
    fn default() -> Self {
        let d = EngineCfg::default();
        Self { max_symbols: d.max_watched, new_per_min: d.max_new_per_min }
    }
}

/// REST weight of the history requests (S-04b): trades of unrecorded symbols and candles.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RestSection {
    /// Weight a minute out of the 2400 of the host IP.
    history_weight_per_min: u32,
}

impl Default for RestSection {
    fn default() -> Self {
        Self { history_weight_per_min: rest_budget::DEFAULT_PER_MIN }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TmConfig {
    api: ApiSection,
    venue: String,
    account: AccountSection,
    #[serde(default = "default_latency")]
    latency_ms: i64,
    #[serde(default)]
    watch: WatchSection,
    #[serde(default)]
    rest: RestSection,
    /// Density screener (TERM-05), off by default.
    #[serde(default)]
    scan: ScanCfg,
    #[serde(default)]
    risk: RiskCfg,
    /// Mandatory stop of every manual position (TERM-01).
    #[serde(default)]
    stop: StopCfg,
    #[serde(default = "default_fees_dir")]
    fees_dir: String,
}

const fn default_latency() -> i64 {
    50
}

fn default_fees_dir() -> String {
    "config/fees".to_string()
}

fn env(key: &str) -> Result<String, String> {
    std::env::var(key).map_err(|_| format!("{key} is required"))
}

fn load() -> Result<TmConfig, String> {
    let path = std::env::var("TM_CONFIG_PATH").unwrap_or_else(|_| "config/terminal.yaml".to_string());
    parse(File::from(Path::new(&path)).required(true), &path)
}

fn parse<S: config::Source + Send + Sync + 'static>(source: S, path: &str) -> Result<TmConfig, String> {
    let cfg: TmConfig = Config::builder()
        .add_source(source)
        .build()
        .and_then(Config::try_deserialize)
        .map_err(|e| format!("{path}: {e}"))?;
    if cfg.venue != "binance_usdm" {
        return Err(format!("venue {:?} not supported by the terminal yet (binance_usdm only)", cfg.venue));
    }
    if cfg.account.deposit_usdt <= Decimal::ZERO {
        return Err("account.deposit_usdt must be > 0".into());
    }
    if cfg.watch.max_symbols == 0 || cfg.watch.new_per_min == 0 {
        return Err("watch.max_symbols and watch.new_per_min must be > 0".into());
    }
    let range = rest_budget::MIN_PER_MIN..=rest_budget::MAX_PER_MIN;
    if !range.contains(&cfg.rest.history_weight_per_min) {
        return Err(format!("rest.history_weight_per_min must be {} .. {}", range.start(), range.end()));
    }
    cfg.stop.check()?;
    cfg.scan.check()?;
    Ok(cfg)
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    if let Err(e) = run().await {
        error!(error = %e, "terminal failed");
        std::process::exit(1);
    }
}

/// Waits for the database for as long as it takes (OPS-01, OPS-02): paper orders
/// and fills must never live in memory only.
async fn open_db(url: Option<&str>, api: (&str, u16)) -> Result<Opened, BotError> {
    db::open("terminal", url, api, |p| async move { store::ensure_schema(&p).await }).await
}

fn instrument_dto(i: &Instrument, risk: &RiskCfg, stop: &StopCfg) -> TmInstrumentDto {
    TmInstrumentDto {
        symbol: i.id.symbol.clone(),
        venue: i.id.venue.to_string(),
        base: i.base.clone(),
        quote: i.quote.clone(),
        tick: i.tick_size.normalize().to_string(),
        lot: i.lot_size.normalize().to_string(),
        min_notional: i.min_notional.map(to_f64),
        contract_size: to_f64(i.contract_size),
        max_leverage: to_f64(risk.leverage_cap(&i.id.symbol)),
        default_stop_pct: stop.required.then(|| to_f64(stop.default_pct(&i.id.symbol, &risk.majors))),
    }
}

/// Tradable USDT perps, sorted; retries the venue 5 times.
async fn load_instruments(source: &BinanceUsdm) -> Result<Vec<Instrument>, String> {
    let mut instruments = Vec::new();
    for attempt in 1..=5u32 {
        match source.instruments().await {
            Ok(list) => {
                instruments = list
                    .into_iter()
                    .filter(|i| i.id.kind == Kind::Perp && i.status == InstrumentStatus::Trading && i.quote == "USDT")
                    .collect();
                break;
            }
            Err(e) => {
                warn!(attempt, error = %e, "instrument list failed; retrying");
                tokio::time::sleep(Duration::from_secs(5 * u64::from(attempt))).await;
            }
        }
    }
    if instruments.is_empty() {
        return Err("no tradable instruments from the venue".into());
    }
    instruments.sort_by(|a, b| a.id.symbol.cmp(&b.id.symbol));
    Ok(instruments)
}

async fn run() -> Result<(), String> {
    let cfg = load()?;
    let jwt_secret = env("JWT_SECRET")?;
    let control_pin = env("CONTROL_PIN")?;
    let dev_insecure = std::env::var("MM_DEV_INSECURE").is_ok_and(|v| v == "1");
    for w in check_secrets(&jwt_secret, &control_pin, ExecutionMode::Paper, dev_insecure).map_err(|e| e.to_string())? {
        warn!("MM_DEV_INSECURE=1: {w}. NEVER use this outside local paper development");
    }
    let auth_password_hash = std::env::var("AUTH_PASSWORD_HASH").unwrap_or_default();
    if auth_password_hash.trim().is_empty() {
        warn!("AUTH_PASSWORD_HASH is not set: the login of the terminal is off");
    }
    info!(venue = %cfg.venue, account = %cfg.account.id, "terminal starting (PAPER ONLY)");

    let schedules = fees::load_dir(Path::new(&cfg.fees_dir)).map_err(|e| e.to_string())?;
    let venue = VenueId::new(&cfg.venue).map_err(|e| e.to_string())?;
    schedules
        .get(venue.as_str())
        .ok_or_else(|| format!("no fee schedule for {venue}"))?
        .rates("BTCUSDT", &cfg.account.fee_tier)
        .map_err(|e| e.to_string())?;

    // Before anything is asked from the venue: the wait may be long.
    let Opened { pool, storage, .. } =
        open_db(std::env::var("DATABASE_URL").ok().as_deref(), (&cfg.api.host, cfg.api.port)).await.map_err(|e| e.to_string())?;

    let source = Arc::new(BinanceUsdm::new(ConnectorConfig::default()).map_err(|e| e.to_string())?);
    let instruments = load_instruments(&source).await?;
    info!(n = instruments.len(), "instruments loaded");
    let inst_dtos: Vec<TmInstrumentDto> = instruments.iter().map(|i| instrument_dto(i, &cfg.risk, &cfg.stop)).collect();

    let pool_ro = pool.clone();
    if let Some(p) = &pool {
        store::upsert_account(p, &cfg.account.id, cfg.account.deposit_usdt, &cfg.account.fee_tier).await.map_err(|e| e.to_string())?;
    }

    let latency = chrono::Duration::milliseconds(cfg.latency_ms.max(0));
    let exec = PaperExecution::new(
        PaperConfig { order_latency: latency, cancel_latency: latency, ..PaperConfig::default() },
        FeeBook::new(schedules, cfg.account.fee_tier.clone()),
    );
    let now = Utc::now();
    let account = Account::new(cfg.account.id.clone(), cfg.account.deposit_usdt, exec, cfg.risk.clone(), now).with_stops(cfg.stop.clone());

    let out_tx = broadcast::channel(4096).0;
    let (account_tx, account_rx) = watch::channel(Arc::new(TmAccountDto::default()));
    let (md_tx, md_rx) = mpsc::channel(65_536);
    let (cmd_tx, cmd_rx) = mpsc::channel(256);
    let src: Arc<dyn MarketData> = source;
    let mut engine = Engine::new(
        EngineCfg { max_watched: cfg.watch.max_symbols, max_new_per_min: cfg.watch.new_per_min, ..EngineCfg::default() },
        account,
        pool,
        venue.clone(),
        instruments,
        Some(src),
        EngineIo { out_tx: out_tx.clone(), account_tx, md_tx },
    );
    let scan = (cfg.scan.max_symbols > 0).then(|| DensityScan::new(cfg.scan.clone()));
    if let Some(s) = &scan {
        engine.set_scan(s.clone());
        let http = reqwest::Client::builder().user_agent("mm-terminal/0.1").timeout(Duration::from_secs(10)).build().map_err(|e| e.to_string())?;
        tokio::spawn(density_scan::run(s.clone(), inst_dtos.iter().map(|i| i.symbol.clone()).collect(), http));
    }
    engine.restore(now).await.map_err(|e| format!("restore: {e}"))?;

    let ring = PrintRing::new();
    engine.set_prints(ring.clone());
    let budget = Arc::new(RestBudget::new(cfg.rest.history_weight_per_min));
    let backfill = Some(Arc::new(backfill::Backfill::new(budget.clone())?));
    let flow = FlowSource { ring, pool: pool_ro, venue: venue.as_str().to_string(), backfill };
    let deps = api_deps(&cfg, jwt_secret, control_pin, auth_password_hash, venue, inst_dtos, account_rx, cmd_tx, out_tx, flow, budget, storage, scan)?;
    tokio::spawn(async move {
        if let Err(e) = serve(deps).await {
            error!(error = %e, "terminal api stopped");
        }
    });

    tokio::select! {
        () = engine.run(cmd_rx, md_rx) => {}
        () = wait_for_shutdown_signal() => info!("terminal stopping"),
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

#[allow(clippy::too_many_arguments)]
fn api_deps(
    cfg: &TmConfig,
    jwt_secret: String,
    control_pin: String,
    auth_password_hash: String,
    venue: VenueId,
    inst_dtos: Vec<TmInstrumentDto>,
    account_rx: watch::Receiver<Arc<TmAccountDto>>,
    cmd_tx: mpsc::Sender<TmCommand>,
    out_tx: broadcast::Sender<Arc<Vec<u8>>>,
    flow: FlowSource,
    budget: Arc<RestBudget>,
    storage: Storage,
    scan: Option<Arc<DensityScan>>,
) -> Result<Arc<TmApiDeps>, String> {
    let api = dashboard_api::ApiConfig {
        host: cfg.api.host.clone(),
        port: cfg.api.port,
        jwt_secret,
        auth_password_hash,
        control_pin,
        jwt_expiry_secs: 3600,
        quote_interval_ms: 1000,
        stale_threshold_ms: 0,
        symbol: "TERMINAL".to_string(),
        limits: dashboard_api::LimitsInfo::default(),
        allowed_origins: cfg.api.allowed_origins.clone(),
        allowed_hosts: cfg.api.allowed_hosts.clone(),
    };
    let settings = flow.pool.clone().map(|p| store::settings_handler(p, cfg.account.id.clone()));
    let cs: std::collections::HashMap<String, rust_decimal::Decimal> =
        inst_dtos.iter().map(|i| (i.symbol.clone(), rust_decimal::Decimal::try_from(i.contract_size).unwrap_or(rust_decimal::Decimal::ONE))).collect();
    let journal = flow.pool.clone().map(|p| bot_core::platform::terminal::journal::journal_handler(p, cfg.account.id.clone(), flow.venue.clone(), cs));
    let clusters = flow::clusters_handler(flow.clone());
    let (footprint, profile) = flow::handlers(flow);
    Ok(Arc::new(TmApiDeps {
        cfg: api,
        storage,
        venue,
        instruments: Arc::new(inst_dtos),
        account: account_rx,
        cmd_tx,
        out_tx,
        trade_token_secs: cfg.api.trade_token_hours.saturating_mul(3600),
        pin_failures: Mutex::new(VecDeque::new()),
        login_failures: Mutex::new(VecDeque::new()),
        trade_floor: std::sync::atomic::AtomicI64::new(0),
        klines: Some(klines::fetcher(budget)?),
        footprint: Some(footprint),
        profile: Some(profile),
        clusters: Some(clusters),
        settings,
        journal,
        scan: scan.map(|s| -> dashboard_api::terminal::ScanFn { Arc::new(move || s.table(Utc::now().timestamp_millis())) }),
    }))
}

#[cfg(test)]
mod tests {
    use config::FileFormat;

    use super::*;

    const YAML: &str = "
api: { host: 127.0.0.1, port: 8086, allowed_origins: [], allowed_hosts: [] }
venue: binance_usdm
account: { id: t, deposit_usdt: '1000', fee_tier: retail }
";

    fn with(extra: &str) -> Result<TmConfig, String> {
        parse(File::from_str(&format!("{YAML}{extra}\n"), FileFormat::Yaml), "test")
    }

    #[test]
    fn should_read_the_shipped_config() {
        let yaml = include_str!("../../../../config/terminal.yaml");
        assert!(parse(File::from_str(yaml, FileFormat::Yaml), "shipped").is_ok());
    }

    #[test]
    fn should_limit_watches_by_default_when_the_key_is_absent() {
        let w = with("").unwrap().watch;
        assert_eq!((w.max_symbols, w.new_per_min), (20, 10));
    }

    #[test]
    fn should_read_the_watch_limits() {
        let w = with("watch: { max_symbols: 5 }").unwrap().watch;
        assert_eq!((w.max_symbols, w.new_per_min), (5, 10));
        let w = with("watch: { max_symbols: 30, new_per_min: 3 }").unwrap().watch;
        assert_eq!((w.max_symbols, w.new_per_min), (30, 3));
    }

    #[test]
    fn should_refuse_zero_limits_and_unknown_keys() {
        assert!(with("watch: { max_symbols: 0 }").unwrap_err().contains("must be > 0"));
        assert!(with("watch: { new_per_min: 0 }").unwrap_err().contains("must be > 0"));
        assert!(with("watch: { max_symbol: 5 }").is_err());
    }

    #[test]
    fn should_read_the_history_budget_and_refuse_one_that_starves_the_other_services() {
        assert_eq!(with("").unwrap().rest.history_weight_per_min, 600);
        assert_eq!(with("rest: { history_weight_per_min: 900 }").unwrap().rest.history_weight_per_min, 900);
        for bad in ["59", "1201", "0"] {
            assert!(with(&format!("rest: {{ history_weight_per_min: {bad} }}")).unwrap_err().contains("60 .. 1200"), "{bad}");
        }
        assert!(with("rest: { weight: 5 }").is_err());
    }

    #[test]
    fn should_make_a_stop_mandatory_by_default() {
        let d = with("").unwrap().stop;
        assert!(d.required);
        assert_eq!((d.default_major_pct.to_string(), d.default_alt_pct.to_string()), ("0.001".into(), "0.003".into()));
        let s = with("stop: { default_alt_pct: '0.01' }").unwrap().stop;
        assert!(s.required && s.default_alt_pct.to_string() == "0.01");
        assert!(!with("stop: { required: false }").unwrap().stop.required);
        assert!(with("stop: { default_major_pct: '0' }").unwrap_err().contains("between 0 and 1"));
        assert!(with("stop: { default: '0.01' }").is_err());
    }

    #[test]
    fn should_keep_the_screener_off_unless_the_config_asks_for_it() {
        assert_eq!(with("").unwrap().scan.max_symbols, 0);
        assert_eq!(with("scan: { max_symbols: 50, min_usd: '50000' }").unwrap().scan.max_symbols, 50);
        assert!(with("scan: { max_symbols: 101 }").unwrap_err().contains("0 .. 100"));
        assert!(with("scan: { symbols: 5 }").is_err());
    }

    /// OPS-02: the old code gave up after a few attempts and ran without persistence.
    #[tokio::test]
    async fn should_wait_for_the_database_and_answer_503_meanwhile() {
        let free = || std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (db, api) = (free(), free());
        let url = format!("postgres://u:p@127.0.0.1:{db}/x");
        let health = async {
            let client = reqwest::Client::new();
            // longer than the old code needed to give up
            tokio::time::sleep(Duration::from_secs(16)).await;
            let r = client.get(format!("http://127.0.0.1:{api}/api/health")).send().await.unwrap();
            (r.status().as_u16(), r.text().await.unwrap())
        };
        tokio::select! {
            r = open_db(Some(&url), ("127.0.0.1", api)) => panic!("went on without a database: {r:?}"),
            (code, body) = health => assert!(code == 503 && body.contains("terminal"), "{code} {body}"),
        }
    }

    #[tokio::test]
    async fn should_refuse_to_start_without_a_database_url() {
        assert!(open_db(None, ("127.0.0.1", 0)).await.is_err());
    }
}
