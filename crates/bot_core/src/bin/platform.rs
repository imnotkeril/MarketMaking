//! `platform`: F1 data layer (docs/platform/BLUEPRINT.md ADR-P9). PUBLIC
//! MARKET DATA ONLY - public WS / REST of Binance USD-M, Bybit linear, OKX
//! swap, Gate spot and MEXC spot; there is no key, account or order code here.
//!
//! Startup: catalog refresh -> record-mode selection (config `full` list +
//! capped BBO set) -> one subscription per venue and mode -> one channel ->
//! recorder (`pf_*` tables, migration 021 applied here) + DQ + live panels.
//! The catalog refreshes every `refresh_min`; the recorded set stays fixed
//! until restart. API + msgpack WS `pf_state` (1 Hz) on :8085.
//!
//! Config: `$PF_CONFIG_PATH` (default `config/platform.yaml`). Secrets from the
//! environment like `screener`: `DATABASE_URL` (optional: without it nothing
//! is recorded), `JWT_SECRET`, `CONTROL_PIN` (strength check only).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bot_core::config::{check_secrets, ExecutionMode};
use bot_core::persistence::connect;
use bot_core::platform::catalog::{Catalog, CatalogCfg, CatalogRow, CatalogSource, Class, LiveStats, RecordMode};
use bot_core::platform::connectors::{BinanceUsdm, BybitLinear, ConnectorConfig, GateSpot, MexcSpot, OkxSwap};
use bot_core::platform::dq::Dq;
use bot_core::platform::{fees, recorder};
use chrono::{DateTime, Utc};
use config::{Config, File};
use dashboard_api::platform::{encode, serve, PfApiDeps};
use dashboard_api::serializers::{
    PfCatalogDto, PfFeeDto, PfFundingDto, PfInstrumentDto, PfLiqTotalDto, PfLiquidationDto, PfRecorderDto, PfStateDto,
    PfStreamDto, PfVenueCountDto, PfWsOut,
};
use rust_decimal::prelude::ToPrimitive;
use serde::Deserialize;
use shared_core::fees::{FeeSchedule, Rate, DEFAULT_GROUP};
use shared_core::market::{InstrumentId, MarketData, MdEvent, MdPayload, Stream, Subscription};
use shared_core::types::Side;
use sqlx::PgPool;
use tokio::sync::{broadcast, mpsc, watch};
use tracing::{error, info, warn};

const RECORDER_QUEUE: usize = 100_000;
const MAX_LIQS: usize = 100;
const FIRST_REFRESH_TIMEOUT: Duration = Duration::from_secs(90);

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
struct PfConfig {
    api: ApiSection,
    catalog: CatalogCfg,
    #[serde(default = "default_fees_dir")]
    fees_dir: String,
}

fn default_fees_dir() -> String {
    "config/fees".to_string()
}

fn env(key: &str) -> Result<String, String> {
    std::env::var(key).map_err(|_| format!("{key} is required"))
}

fn load() -> Result<PfConfig, String> {
    let path = std::env::var("PF_CONFIG_PATH").unwrap_or_else(|_| "config/platform.yaml".to_string());
    let cfg: PfConfig = Config::builder()
        .add_source(File::from(Path::new(&path)).required(true))
        .build()
        .and_then(Config::try_deserialize)
        .map_err(|e| format!("{path}: {e}"))?;
    cfg.catalog.full_ids().map_err(|e| e.to_string())?;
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
        error!(error = %e, "platform failed");
        std::process::exit(1);
    }
}

async fn open_db() -> Option<PgPool> {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        warn!("DATABASE_URL not set; nothing will be recorded");
        return None;
    };
    match tokio::time::timeout(Duration::from_secs(15), connect(&url)).await {
        Ok(Ok(pool)) => match recorder::ensure_schema(&pool).await {
            Ok(()) => Some(pool),
            Err(e) => {
                error!(error = %e, "platform schema failed; running without recording");
                None
            }
        },
        Ok(Err(e)) => {
            warn!(error = %e, "database unreachable; running without recording");
            None
        }
        Err(_) => {
            warn!("database connect timed out; running without recording");
            None
        }
    }
}

// ---------------------------------------------------------------- live panels

#[derive(Debug, Default)]
struct PerpLast {
    rate: Option<f64>,
    funding_time: Option<DateTime<Utc>>,
    mark: Option<f64>,
    index: Option<f64>,
    oi_usd: Option<f64>,
}

/// Latest funding / mark / OI per recorded perp + recent liquidations.
#[derive(Debug, Default)]
struct Panels {
    contract: HashMap<InstrumentId, f64>,
    interval_h: HashMap<InstrumentId, u32>,
    perps: BTreeMap<InstrumentId, PerpLast>,
    liqs: VecDeque<PfLiquidationDto>,
    liq_totals: BTreeMap<String, PfLiqTotalDto>,
    events: u64,
}

fn f(d: rust_decimal::Decimal) -> f64 {
    d.to_f64().unwrap_or(f64::NAN)
}

impl Panels {
    /// Contract sizes / funding intervals of the recorded instruments.
    fn for_recorded(rows: &[CatalogRow], modes: &HashMap<InstrumentId, RecordMode>) -> Self {
        let mut p = Self::default();
        for r in rows.iter().filter(|r| modes.contains_key(&r.instrument.id)) {
            p.contract.insert(r.instrument.id.clone(), r.instrument.contract_size.to_f64().unwrap_or(1.0));
            if let Some(h) = r.instrument.funding_interval_h {
                p.interval_h.insert(r.instrument.id.clone(), h);
            }
        }
        p
    }

    fn observe(&mut self, ev: &MdEvent) {
        self.events += 1;
        let id = &ev.instrument;
        let contract = self.contract.get(id).copied().unwrap_or(1.0);
        match &ev.payload {
            MdPayload::Funding(x) => {
                let p = self.perps.entry(id.clone()).or_default();
                p.rate = Some(f(x.rate));
                p.funding_time = x.funding_time;
            }
            MdPayload::Mark(m) => {
                let p = self.perps.entry(id.clone()).or_default();
                p.mark = Some(f(m.mark));
                p.index = m.index.map(f);
            }
            MdPayload::OpenInterest(o) => {
                let p = self.perps.entry(id.clone()).or_default();
                p.oi_usd = o.notional.map(f).or_else(|| p.mark.map(|m| f(o.qty) * contract * m));
            }
            MdPayload::Liquidation(l) => {
                let (price, qty) = (f(l.price), f(l.qty));
                let usd = price * qty * contract;
                let side = if l.side == Side::Buy { "buy" } else { "sell" };
                let venue = id.venue.to_string();
                let t = self.liq_totals.entry(venue.clone()).or_insert_with(|| PfLiqTotalDto { venue: venue.clone(), ..PfLiqTotalDto::default() });
                t.count += 1;
                // A sell order liquidates a long.
                if l.side == Side::Sell {
                    t.long_usd += usd;
                } else {
                    t.short_usd += usd;
                }
                self.liqs.push_front(PfLiquidationDto {
                    time: ev.ts_exchange.to_rfc3339(),
                    venue,
                    symbol: id.symbol.clone(),
                    side: side.into(),
                    price,
                    qty,
                    usd,
                });
                self.liqs.truncate(MAX_LIQS);
            }
            _ => {}
        }
    }

    fn funding(&self) -> Vec<PfFundingDto> {
        self.perps
            .iter()
            .map(|(id, p)| {
                let interval = f64::from(self.interval_h.get(id).copied().unwrap_or(8));
                PfFundingDto {
                    venue: id.venue.to_string(),
                    symbol: id.symbol.clone(),
                    rate_bps: p.rate.map(|r| r * 1e4),
                    apr_pct: p.rate.map(|r| r * (24.0 / interval) * 365.0 * 100.0),
                    next_funding: p.funding_time.map(|t| t.to_rfc3339()),
                    mark: p.mark,
                    index: p.index,
                    basis_bps: p.mark.zip(p.index).filter(|(_, i)| *i > 0.0).map(|(m, i)| (m - i) / i * 1e4),
                    oi_usd: p.oi_usd,
                }
            })
            .collect()
    }
}

// ---------------------------------------------------------------- DTO mapping

fn instrument_dto(r: &CatalogRow) -> PfInstrumentDto {
    let i = &r.instrument;
    PfInstrumentDto {
        venue: i.id.venue.to_string(),
        symbol: i.id.symbol.clone(),
        kind: i.id.kind.to_string(),
        base: i.base.clone(),
        quote: i.quote.clone(),
        status: format!("{:?}", i.status).to_ascii_lowercase(),
        tick_size: i.tick_size.normalize().to_string(),
        contract_size: i.contract_size.normalize().to_string(),
        funding_interval_h: i.funding_interval_h,
        maker_fee_bps: r.maker_fee.and_then(|x| x.to_f64()).map(|x| x * 1e4),
        vol_24h_usd: r.vol_24h_usd,
        median_spread_bps: r.median_spread_bps,
        depth_10bps_usd: r.depth_10bps_usd,
        depth_50bps_usd: r.depth_50bps_usd,
        oi_usd: r.oi_usd,
        class: r.class.map(|c| c.as_str().to_string()),
        record_mode: r.record_mode.as_str().to_string(),
    }
}

fn catalog_dto(cat: &Catalog, refresh_min: u64) -> PfCatalogDto {
    let mut rows = cat.rows();
    rows.sort_by(|a, b| b.vol_24h_usd.unwrap_or(-1.0).total_cmp(&a.vol_24h_usd.unwrap_or(-1.0)));
    let (refreshed, errors) = cat.status();
    let mut venues: BTreeMap<String, PfVenueCountDto> = BTreeMap::new();
    for r in &rows {
        let v = r.instrument.id.venue.to_string();
        let c = venues.entry(v.clone()).or_insert_with(|| PfVenueCountDto { venue: v, ..PfVenueCountDto::default() });
        c.instruments += 1;
        match r.class {
            Some(Class::T1) => c.t1 += 1,
            Some(Class::T2) => c.t2 += 1,
            Some(Class::T3) => c.t3 += 1,
            None => {}
        }
        match r.record_mode {
            RecordMode::Full => c.full += 1,
            RecordMode::Bbo => c.bbo += 1,
            RecordMode::Off => {}
        }
    }
    for (v, e) in errors {
        venues.entry(v.clone()).or_insert_with(|| PfVenueCountDto { venue: v, ..PfVenueCountDto::default() }).error = Some(e);
    }
    let dto_rows: Vec<PfInstrumentDto> = rows.iter().map(instrument_dto).collect();
    PfCatalogDto {
        refreshed_at: refreshed.map(|t| t.to_rfc3339()),
        refresh_min,
        venues: venues.into_values().collect(),
        total: u32::try_from(dto_rows.len()).unwrap_or(u32::MAX),
        rows: dto_rows,
    }
}

/// Fee tiers x symbol groups; a group's rate is resolved through the
/// schedule itself (first symbol of the group, or an unlisted symbol for
/// `default`) so overrides-free lookup matches `FeeSchedule::rates`.
fn fee_dtos(schedules: &BTreeMap<String, FeeSchedule>) -> Vec<PfFeeDto> {
    let mut out = Vec::new();
    for s in schedules.values() {
        for t in &s.tiers {
            let mut groups: Vec<String> = [&t.maker_bps, &t.taker_bps]
                .into_iter()
                .filter_map(|r| match r {
                    Rate::ByGroup(m) => Some(m.keys().cloned().collect::<Vec<_>>()),
                    Rate::Flat(_) => None,
                })
                .flatten()
                .collect();
            groups.sort();
            groups.dedup();
            if groups.is_empty() {
                groups.push(DEFAULT_GROUP.to_string());
            }
            for g in groups {
                let symbols = s.groups.get(&g).cloned().unwrap_or_default();
                let probe = symbols.first().cloned().unwrap_or_else(|| "__UNLISTED__".to_string());
                let Ok(r) = s.rates(&probe, &t.id) else { continue };
                out.push(PfFeeDto {
                    venue: s.venue.to_string(),
                    tier: t.id.clone(),
                    group: g,
                    symbols,
                    maker_bps: r.maker_bps.to_f64().unwrap_or(f64::NAN),
                    taker_bps: r.taker_bps.to_f64().unwrap_or(f64::NAN),
                    requirement: t.requirement.clone(),
                    what_if: t.what_if,
                    checked: s.checked.clone(),
                    source: s.source.clone(),
                });
            }
        }
    }
    out
}

// ---------------------------------------------------------------- main loop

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
    info!(%run_id, "platform starting (public market data only)");

    let fee_rows = match fees::load_dir(Path::new(&cfg.fees_dir)) {
        Ok(s) => fee_dtos(&s),
        Err(e) => {
            warn!(error = %e, "fee schedules not loaded");
            Vec::new()
        }
    };

    let pool = open_db().await;
    let (sources, cat_sources) = build_sources()?;

    let live = Arc::new(LiveStats::new());
    let refresh_min = cfg.catalog.refresh_min;
    let catalog = Arc::new(Catalog::new(cfg.catalog, cat_sources, Arc::clone(&live), pool.clone()).map_err(|e| e.to_string())?);
    if tokio::time::timeout(FIRST_REFRESH_TIMEOUT, catalog.refresh()).await.is_err() {
        warn!("first catalog refresh timed out; recording the configured full list only");
    }
    let modes = catalog.select();
    catalog.pin(modes.clone()).await;
    let rows = catalog.rows();

    let panels = Arc::new(Mutex::new(Panels::for_recorded(&rows, &modes)));
    let (n_full, n_bbo) = (
        modes.values().filter(|m| **m == RecordMode::Full).count(),
        modes.values().filter(|m| **m == RecordMode::Bbo).count(),
    );
    info!(full = n_full, bbo = n_bbo, "recording selection");

    let rx = subscribe_all(&sources, &modes, &live, &panels).await;

    let dq = Arc::new(Dq::new());
    let db = pool.is_some();
    spawn_sink(pool, rx, Arc::clone(&dq), sources.clone());

    // API.
    let (state_tx, state_rx) = watch::channel(Arc::new(PfStateDto::default()));
    let (cat_tx, cat_rx) = watch::channel(Arc::new(catalog_dto(&catalog, refresh_min)));
    let out_tx = broadcast::channel(64).0;
    let api_cfg = api_config(&cfg.api, jwt_secret, control_pin);
    let deps = Arc::new(PfApiDeps {
        cfg: api_cfg,
        run_id: run_id.clone(),
        state: state_rx,
        catalog: cat_rx,
        fees: Arc::new(fee_rows),
        out_tx: out_tx.clone(),
    });
    tokio::spawn(async move {
        if let Err(e) = serve(deps).await {
            error!(error = %e, "platform api stopped");
        }
    });

    // Catalog refresh loop (the recorded set stays pinned).
    {
        let catalog = Arc::clone(&catalog);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(refresh_min * 60)).await;
                catalog.refresh().await;
                let _ = cat_tx.send(Arc::new(catalog_dto(&catalog, refresh_min)));
            }
        });
    }

    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let shutdown = wait_for_shutdown_signal();
    tokio::pin!(shutdown);
    let mut last_events = 0u64;
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let state = build_state(&run_id, started, &panels, &dq, db, (n_full, n_bbo), &mut last_events);
                if let Some(bytes) = encode(&PfWsOut::PfState(state.clone())) {
                    let _ = out_tx.send(bytes);
                }
                let _ = state_tx.send(Arc::new(state));
            }
            () = &mut shutdown => break,
        }
    }
    info!("platform stopping");
    Ok(())
}

/// The five F1 connectors, as recorder sources and as catalog sources.
type Sources = (Vec<Arc<dyn MarketData>>, Vec<CatalogSource>);

fn build_sources() -> Result<Sources, String> {
    let cc = ConnectorConfig::default();
    let binance = Arc::new(BinanceUsdm::new(cc.clone()).map_err(|e| e.to_string())?);
    let bybit = Arc::new(BybitLinear::new(cc.clone()).map_err(|e| e.to_string())?);
    let okx = Arc::new(OkxSwap::new(cc.clone()).map_err(|e| e.to_string())?);
    let gate = Arc::new(GateSpot::new(cc.clone()).map_err(|e| e.to_string())?);
    let mexc = Arc::new(MexcSpot::new(cc).map_err(|e| e.to_string())?);
    let sources: Vec<Arc<dyn MarketData>> = vec![binance.clone(), bybit.clone(), okx.clone(), gate.clone(), mexc.clone()];
    let cat = vec![CatalogSource::Md(binance), CatalogSource::Md(bybit), CatalogSource::Md(okx), CatalogSource::Gate(gate), CatalogSource::Mexc(mexc)];
    Ok((sources, cat))
}

async fn subscribe_all(
    sources: &[Arc<dyn MarketData>],
    modes: &HashMap<InstrumentId, RecordMode>,
    live: &Arc<LiveStats>,
    panels: &Arc<Mutex<Panels>>,
) -> mpsc::Receiver<MdEvent> {
    // One subscription per venue and mode, all into one channel.
    let (tx, rx) = mpsc::channel::<MdEvent>(RECORDER_QUEUE);
    for src in sources {
        for (mode, streams) in [(RecordMode::Full, src.supported_streams().to_vec()), (RecordMode::Bbo, vec![Stream::Bbo])] {
            let mut ids: Vec<InstrumentId> =
                modes.iter().filter(|(id, m)| **m == mode && &id.venue == src.venue()).map(|(id, _)| id.clone()).collect();
            if ids.is_empty() {
                continue;
            }
            ids.sort();
            let n = ids.len();
            match src.subscribe(Subscription { instruments: ids, streams }).await {
                Ok(mut sub) => {
                    info!(venue = %src.venue(), mode = mode.as_str(), instruments = n, "subscribed");
                    let (tx, live, panels) = (tx.clone(), Arc::clone(live), Arc::clone(panels));
                    tokio::spawn(async move {
                        while let Some(ev) = sub.recv().await {
                            live.observe(&ev);
                            panels.lock().unwrap_or_else(std::sync::PoisonError::into_inner).observe(&ev);
                            if tx.send(ev).await.is_err() {
                                break;
                            }
                        }
                    });
                }
                Err(e) => error!(venue = %src.venue(), mode = mode.as_str(), error = %e, "subscribe failed"),
            }
        }
    }
    rx
}

/// Recorder when a DB is present, otherwise a DQ-only drain.
fn spawn_sink(pool: Option<PgPool>, rx: mpsc::Receiver<MdEvent>, dq: Arc<Dq>, sources: Vec<Arc<dyn MarketData>>) {
    if let Some(pool) = pool {
        tokio::spawn(recorder::run(pool, rx, dq, sources, recorder::SampleCfg::default()));
        return;
    }
    tokio::spawn(async move {
        let mut rx = rx;
        let mut clock = tokio::time::interval(Duration::from_mins(1));
        loop {
            tokio::select! {
                ev = rx.recv() => match ev { Some(ev) => dq.observe(&ev), None => break },
                _ = clock.tick() => for s in &sources {
                    if let Some(o) = s.clock_offset_ms() { dq.record_clock(s.venue().as_str(), o); }
                },
            }
        }
    });
}

fn api_config(api: &ApiSection, jwt_secret: String, control_pin: String) -> dashboard_api::ApiConfig {
    dashboard_api::ApiConfig {
        host: api.host.clone(),
        port: api.port,
        jwt_secret,
        auth_password_hash: String::new(),
        control_pin,
        jwt_expiry_secs: 3600,
        quote_interval_ms: 1000,
        stale_threshold_ms: 0,
        symbol: "PLATFORM".to_string(),
        limits: dashboard_api::LimitsInfo::default(),
        allowed_origins: api.allowed_origins.clone(),
        allowed_hosts: api.allowed_hosts.clone(),
    }
}

fn build_state(
    run_id: &str,
    started: DateTime<Utc>,
    panels: &Mutex<Panels>,
    dq: &Dq,
    db: bool,
    (n_full, n_bbo): (usize, usize),
    last_events: &mut u64,
) -> PfStateDto {
    let now = Utc::now();
    let (funding, liquidations, liq_totals, events) = {
        let p = panels.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        (p.funding(), p.liqs.iter().cloned().collect(), p.liq_totals.values().cloned().collect(), p.events)
    };
    let streams = dq
        .snapshot(now)
        .into_iter()
        .map(|s| PfStreamDto {
            venue: s.venue,
            stream: s.stream,
            rows_per_min: s.rows_per_min,
            last_age_s: s.last_age_s,
            gaps: s.gaps,
            last_gap: s.last_gap,
            clock_offset_ms: s.clock_offset_ms,
        })
        .collect();
    #[allow(clippy::cast_precision_loss)]
    let events_per_s = events.saturating_sub(*last_events) as f64;
    *last_events = events;
    PfStateDto {
        run_id: run_id.to_string(),
        started_at: started.to_rfc3339(),
        timestamp: now.to_rfc3339(),
        public_data_only: true,
        recorder: PfRecorderDto {
            db,
            full_instruments: u32::try_from(n_full).unwrap_or(u32::MAX),
            bbo_instruments: u32::try_from(n_bbo).unwrap_or(u32::MAX),
            events_total: events,
            events_per_s,
        },
        streams,
        funding,
        liquidations,
        liq_totals,
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::market::Liquidation;

    #[test]
    fn fee_rows_expand_groups_and_flat_tiers() {
        let s: FeeSchedule = serde_json::from_value(serde_json::json!({
            "venue": "bybit_linear", "checked": "2026-12-07", "source": "x",
            "groups": { "group1": ["BTCUSDT"] },
            "tiers": [
                { "id": "retail", "maker_bps": "2.0", "taker_bps": "5.5" },
                { "id": "mm1", "maker_bps": { "group1": "-0.2", "default": "-0.6" }, "taker_bps": "2.5", "what_if": true }
            ]
        }))
        .unwrap();
        let rows = fee_dtos(&BTreeMap::from([("bybit_linear".to_string(), s)]));
        assert_eq!(rows.len(), 3);
        assert_eq!((rows[0].tier.as_str(), rows[0].group.as_str(), rows[0].maker_bps), ("retail", "default", 2.0));
        let g1 = rows.iter().find(|r| r.tier == "mm1" && r.group == "group1").unwrap();
        assert!((g1.maker_bps + 0.2).abs() < 1e-12 && g1.what_if && g1.symbols == ["BTCUSDT"]);
        let d = rows.iter().find(|r| r.tier == "mm1" && r.group == "default").unwrap();
        assert!((d.maker_bps + 0.6).abs() < 1e-12);
    }

    #[test]
    fn liquidations_count_longs_on_sell_orders_with_contract_size() {
        let id: InstrumentId = "okx_swap:BTC-USDT-SWAP:perp".parse().unwrap();
        let mut p = Panels::default();
        p.contract.insert(id.clone(), 0.01);
        let liq = |side| MdEvent {
            instrument: id.clone(),
            ts_exchange: Utc::now(),
            ts_local: Utc::now(),
            payload: MdPayload::Liquidation(Liquidation { side, price: dec!(50000), qty: dec!(10) }),
        };
        p.observe(&liq(Side::Sell));
        p.observe(&liq(Side::Buy));
        let t = &p.liq_totals["okx_swap"];
        assert_eq!(t.count, 2);
        assert!((t.long_usd - 5000.0).abs() < 1e-9 && (t.short_usd - 5000.0).abs() < 1e-9);
        assert_eq!(p.liqs[0].side, "buy");
    }
}
