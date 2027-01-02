//! Instrument catalog (F1-05, BLUEPRINT ADR-P6): every instrument of the five
//! venues with liquidity stats, a liquidity class and a record mode, refreshed
//! every 30 min into `platform_instruments`.
//!
//! Sources per refresh: the connectors' instrument lists (+ Gate/MEXC per-pair
//! maker fee) and one or two bulk public ticker calls per venue (24 h quote
//! volume, current BBO, OI where the venue has a bulk endpoint). Between
//! refreshes [`LiveStats`] watches the recorded streams: a spread sample every
//! 10 s (24 h window), depth within 10 / 50 bps from the last book, OI x mark.
//! Live numbers win over ticker numbers when present.
//!
//! Record mode: `full` = the configured list (all streams), `bbo` = the most
//! liquid T1/T2 instruments per venue up to a cap (BBO only), `off` = the rest.
//! The `platform` binary subscribes once at startup and then pins the modes
//! ([`Catalog::pin`]), so the table always shows what is actually recorded; a
//! different selection takes effect on the next restart.
//!
//! Public data only: unauthenticated GET requests, no keys.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use shared_core::market::{Instrument, InstrumentId, InstrumentStatus, MarketData, MdEvent, MdPayload, VenueId};
use shared_core::types::{BotError, Level};
use sqlx::{PgPool, QueryBuilder};
use tracing::{info, warn};

use super::connectors::{binance_usdm, get_json, get_json_paid, http_client, ConnectorConfig, GateSpot, MexcSpot};
use super::terminal::rest_budget::{self, weight, VenueBudget};

const SPREAD_SAMPLE_EVERY: Duration = Duration::from_secs(10);
const SPREAD_WINDOW: Duration = Duration::from_hours(24);
/// Ticker spread samples kept per instrument (48 x 30 min = 24 h).
const TICKER_SAMPLES: usize = 48;
/// Live samples needed before the live median replaces the ticker median.
const MIN_LIVE_SAMPLES: usize = 10;
const UPSERT_CHUNK: usize = 1000;
const USD_QUOTES: [&str; 5] = ["USDT", "USDC", "USD", "FDUSD", "USDE"];

/// Liquidity class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Class {
    T1,
    T2,
    T3,
}

impl Class {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::T1 => "T1",
            Self::T2 => "T2",
            Self::T3 => "T3",
        }
    }
}

/// What the recorder keeps for an instrument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordMode {
    /// Every stream the venue offers.
    Full,
    /// Best bid / offer only.
    Bbo,
    Off,
}

impl RecordMode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Bbo => "bbo",
            Self::Off => "off",
        }
    }
}

/// Minimum 24 h volume and maximum median spread of one class.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClassRule {
    pub min_vol_usd: f64,
    pub max_spread_bps: f64,
}

/// `catalog:` section of `config/platform.yaml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogCfg {
    pub refresh_min: u64,
    pub t1: ClassRule,
    pub t2: ClassRule,
    /// Recorded in full (`venue:SYMBOL:kind`).
    pub full: Vec<String>,
    /// BBO-only recording: at most this many per venue, best volume first,
    /// T1/T2 and USD-quoted only. A venue missing here records no BBO set.
    #[serde(default)]
    pub bbo_max: BTreeMap<String, usize>,
}

impl CatalogCfg {
    /// Parsed full list.
    ///
    /// # Errors
    /// A malformed id, a duplicate or a zero refresh period.
    pub fn full_ids(&self) -> Result<Vec<InstrumentId>, BotError> {
        if self.refresh_min == 0 {
            return Err(BotError::ConfigError("catalog.refresh_min must be > 0".into()));
        }
        let mut seen = HashSet::new();
        self.full
            .iter()
            .map(|s| {
                let id: InstrumentId = s.parse()?;
                if !seen.insert(id.clone()) {
                    return Err(BotError::ConfigError(format!("catalog.full: {s} listed twice")));
                }
                Ok(id)
            })
            .collect()
    }
}

/// T1 / T2 / T3 by thresholds; `None` when the volume is unknown. A missing
/// spread does not block a class (volume decides alone).
#[must_use]
pub fn classify(vol_usd: Option<f64>, spread_bps: Option<f64>, cfg: &CatalogCfg) -> Option<Class> {
    let vol = vol_usd?;
    let fits = |r: &ClassRule| vol >= r.min_vol_usd && spread_bps.is_none_or(|s| s <= r.max_spread_bps);
    Some(if fits(&cfg.t1) {
        Class::T1
    } else if fits(&cfg.t2) {
        Class::T2
    } else {
        Class::T3
    })
}

/// Bulk ticker numbers of one symbol, quote units.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ticker {
    pub vol_quote: Option<f64>,
    pub bid: Option<f64>,
    pub ask: Option<f64>,
    pub oi_usd: Option<f64>,
}

impl Ticker {
    fn spread_bps(&self) -> Option<f64> {
        spread_bps(self.bid?, self.ask?)
    }
}

fn spread_bps(bid: f64, ask: f64) -> Option<f64> {
    (bid > 0.0 && ask >= bid).then(|| (ask - bid) / f64::midpoint(bid, ask) * 1e4)
}

/// One catalog row (mirrors `platform_instruments`).
#[derive(Debug, Clone, PartialEq)]
pub struct CatalogRow {
    pub instrument: Instrument,
    /// Fraction (`0.002` = 20 bps) where the venue publishes it per pair.
    pub maker_fee: Option<Decimal>,
    pub vol_24h_usd: Option<f64>,
    pub median_spread_bps: Option<f64>,
    pub depth_10bps_usd: Option<f64>,
    pub depth_50bps_usd: Option<f64>,
    pub oi_usd: Option<f64>,
    pub class: Option<Class>,
    pub record_mode: RecordMode,
    pub updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------- live stats

#[derive(Debug, Default)]
struct Live {
    spreads: VecDeque<(DateTime<Utc>, f64)>,
    /// Quote-unit depth (both sides) within 10 / 50 bps, before contract size.
    depth: Option<(f64, f64)>,
    mark: Option<f64>,
    oi_qty: Option<f64>,
}

/// Rolling stats from the recorded streams (cheap: called for every event).
#[derive(Debug, Default)]
pub struct LiveStats {
    inner: Mutex<HashMap<InstrumentId, Live>>,
}

impl LiveStats {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(&self, ev: &MdEvent) {
        let now = ev.ts_local;
        let mut map = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let live = || Live::default();
        match &ev.payload {
            MdPayload::Bbo(b) => {
                let l = map.entry(ev.instrument.clone()).or_insert_with(live);
                if let (Some(bid), Some(ask)) = (b.bid.to_f64(), b.ask.to_f64()) {
                    push_spread(l, now, bid, ask);
                }
            }
            MdPayload::Book(book) => {
                let l = map.entry(ev.instrument.clone()).or_insert_with(live);
                if let (Some(b), Some(a)) = (book.bids.first(), book.asks.first()) {
                    if let (Some(bid), Some(ask)) = (b.price.to_f64(), a.price.to_f64()) {
                        push_spread(l, now, bid, ask);
                    }
                }
                l.depth = depth_within(&book.bids, &book.asks, 10.0).zip(depth_within(&book.bids, &book.asks, 50.0));
            }
            MdPayload::Mark(m) => map.entry(ev.instrument.clone()).or_insert_with(live).mark = m.mark.to_f64(),
            MdPayload::OpenInterest(o) => map.entry(ev.instrument.clone()).or_insert_with(live).oi_qty = o.qty.to_f64(),
            _ => {}
        }
    }

    /// (median spread bps if enough samples, depth 10, depth 50, OI notional)
    /// for one instrument; depth / OI multiplied by `contract_size`.
    fn get(&self, id: &InstrumentId, contract_size: f64, now: DateTime<Utc>) -> (Option<f64>, Option<f64>, Option<f64>, Option<f64>) {
        let mut map = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(l) = map.get_mut(id) else { return (None, None, None, None) };
        prune(&mut l.spreads, now);
        let spread = (l.spreads.len() >= MIN_LIVE_SAMPLES).then(|| median(l.spreads.iter().map(|s| s.1).collect())).flatten();
        let (d10, d50) = l.depth.map_or((None, None), |(a, b)| (Some(a * contract_size), Some(b * contract_size)));
        let oi = l.oi_qty.zip(l.mark).map(|(q, m)| q * m * contract_size);
        (spread, d10, d50, oi)
    }
}

fn push_spread(l: &mut Live, now: DateTime<Utc>, bid: f64, ask: f64) {
    let due = l.spreads.back().is_none_or(|(t, _)| (now - *t).to_std().unwrap_or(Duration::ZERO) >= SPREAD_SAMPLE_EVERY);
    if due {
        if let Some(s) = spread_bps(bid, ask) {
            l.spreads.push_back((now, s));
            prune(&mut l.spreads, now);
        }
    }
}

fn prune(v: &mut VecDeque<(DateTime<Utc>, f64)>, now: DateTime<Utc>) {
    while v.front().is_some_and(|(t, _)| (now - *t).to_std().unwrap_or(Duration::ZERO) > SPREAD_WINDOW) {
        v.pop_front();
    }
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { f64::midpoint(v[n / 2 - 1], v[n / 2]) })
}

/// Quote notional of both sides within `bps` of the mid, venue size units.
#[must_use]
pub fn depth_within(bids: &[Level], asks: &[Level], bps: f64) -> Option<f64> {
    let bid = bids.first()?.price.to_f64()?;
    let ask = asks.first()?.price.to_f64()?;
    let mid = f64::midpoint(bid, ask);
    let (lo, hi) = (mid * (1.0 - bps / 1e4), mid * (1.0 + bps / 1e4));
    let side = |levels: &[Level], inside: &dyn Fn(f64) -> bool| -> f64 {
        levels
            .iter()
            .filter_map(|l| Some((l.price.to_f64()?, l.size.to_f64()?)))
            .take_while(|(p, _)| inside(*p))
            .map(|(p, s)| p * s)
            .sum()
    };
    Some(side(bids, &|p| p >= lo) + side(asks, &|p| p <= hi))
}

// ---------------------------------------------------------------- tickers

fn num(v: &Value, key: &str) -> Option<f64> {
    match v.get(key)? {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
    .filter(|x: &f64| x.is_finite())
}

fn rows<'a>(v: &'a Value, path: &[&str]) -> &'a [Value] {
    path.iter().try_fold(v, |acc, k| acc.get(k)).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn by_symbol(list: &[Value], key: &str, f: impl Fn(&Value) -> Ticker) -> HashMap<String, Ticker> {
    list.iter().filter_map(|r| Some((r.get(key)?.as_str()?.to_string(), f(r)))).collect()
}

/// Binance USD-M: `/fapi/v1/ticker/24hr` + `/fapi/v1/ticker/bookTicker`.
#[must_use]
pub fn parse_binance(day: &Value, book: &Value) -> HashMap<String, Ticker> {
    let mut out = by_symbol(rows(day, &[]), "symbol", |r| Ticker { vol_quote: num(r, "quoteVolume"), ..Ticker::default() });
    for r in rows(book, &[]) {
        if let Some(s) = r.get("symbol").and_then(Value::as_str) {
            let t = out.entry(s.to_string()).or_default();
            t.bid = num(r, "bidPrice");
            t.ask = num(r, "askPrice");
        }
    }
    out
}

/// Bybit `/v5/market/tickers?category=linear`.
#[must_use]
pub fn parse_bybit(v: &Value) -> HashMap<String, Ticker> {
    by_symbol(rows(v, &["result", "list"]), "symbol", |r| Ticker {
        vol_quote: num(r, "turnover24h"),
        bid: num(r, "bid1Price"),
        ask: num(r, "ask1Price"),
        oi_usd: num(r, "openInterestValue"),
    })
}

/// OKX `/api/v5/market/tickers?instType=SWAP` + `/api/v5/public/open-interest?instType=SWAP`.
/// `volCcy24h` is in base coins for swaps, so quote volume = `volCcy24h x last`.
#[must_use]
pub fn parse_okx(tickers: &Value, oi: &Value) -> HashMap<String, Ticker> {
    let mut out = by_symbol(rows(tickers, &["data"]), "instId", |r| Ticker {
        vol_quote: num(r, "volCcy24h").zip(num(r, "last")).map(|(v, p)| v * p),
        bid: num(r, "bidPx"),
        ask: num(r, "askPx"),
        oi_usd: None,
    });
    for r in rows(oi, &["data"]) {
        if let Some(t) = r.get("instId").and_then(Value::as_str).and_then(|s| out.get_mut(s)) {
            t.oi_usd = num(r, "oiUsd");
        }
    }
    out
}

/// Gate `/api/v4/spot/tickers`.
#[must_use]
pub fn parse_gate(v: &Value) -> HashMap<String, Ticker> {
    by_symbol(rows(v, &[]), "currency_pair", |r| Ticker {
        vol_quote: num(r, "quote_volume"),
        bid: num(r, "highest_bid"),
        ask: num(r, "lowest_ask"),
        oi_usd: None,
    })
}

/// MEXC `/api/v3/ticker/24hr` (carries the BBO too).
#[must_use]
pub fn parse_mexc(v: &Value) -> HashMap<String, Ticker> {
    by_symbol(rows(v, &[]), "symbol", |r| Ticker {
        vol_quote: num(r, "quoteVolume"),
        bid: num(r, "bidPrice"),
        ask: num(r, "askPrice"),
        oi_usd: None,
    })
}

/// `usdm` = REST base of Binance USD-M and the budget its calls pay from.
pub(super) async fn fetch_tickers(http: &reqwest::Client, venue: &VenueId, usdm: (&str, &VenueBudget)) -> Result<HashMap<String, Ticker>, BotError> {
    let get = |url: &'static str| get_json::<Value>(http, venue, url);
    Ok(match venue.as_str() {
        "binance_usdm" => parse_binance(
            &get_json_paid(http, venue, &format!("{}/fapi/v1/ticker/24hr", usdm.0), usdm.1, weight::TICKER_24H_ALL).await?,
            &get_json_paid(http, venue, &format!("{}/fapi/v1/ticker/bookTicker", usdm.0), usdm.1, weight::BOOK_TICKER_ALL).await?,
        ),
        "bybit_linear" => parse_bybit(&get("https://api.bybit.com/v5/market/tickers?category=linear").await?),
        "okx_swap" => parse_okx(
            &get("https://www.okx.com/api/v5/market/tickers?instType=SWAP").await?,
            &get("https://www.okx.com/api/v5/public/open-interest?instType=SWAP").await?,
        ),
        "gate" => parse_gate(&get("https://api.gateio.ws/api/v4/spot/tickers").await?),
        "mexc" => parse_mexc(&get("https://api.mexc.com/api/v3/ticker/24hr").await?),
        other => return Err(BotError::ConfigError(format!("catalog: no ticker source for venue {other}"))),
    })
}

// ---------------------------------------------------------------- catalog

/// A venue the catalog lists. Gate/MEXC carry their per-pair maker fee.
#[derive(Clone)]
pub enum CatalogSource {
    Md(Arc<dyn MarketData>),
    Gate(Arc<GateSpot>),
    Mexc(Arc<MexcSpot>),
}

impl CatalogSource {
    fn venue(&self) -> &VenueId {
        match self {
            Self::Md(m) => m.venue(),
            Self::Gate(g) => g.venue(),
            Self::Mexc(m) => m.venue(),
        }
    }

    async fn instruments(&self) -> Result<Vec<(Instrument, Option<Decimal>)>, BotError> {
        match self {
            Self::Md(m) => Ok(m.instruments().await?.into_iter().map(|i| (i, None)).collect()),
            Self::Gate(g) => g.instruments_with_fees().await,
            Self::Mexc(m) => m.instruments_with_fees().await,
        }
    }
}

/// Joins instruments with ticker + live numbers. Pure (no I/O).
fn build_rows(
    instruments: Vec<(Instrument, Option<Decimal>)>,
    tickers: &HashMap<String, Ticker>,
    ticker_spreads: &HashMap<InstrumentId, VecDeque<f64>>,
    live: &LiveStats,
    cfg: &CatalogCfg,
    now: DateTime<Utc>,
) -> Vec<CatalogRow> {
    instruments
        .into_iter()
        .map(|(instrument, maker_fee)| {
            let t = tickers.get(&instrument.id.symbol);
            let usd = USD_QUOTES.contains(&instrument.quote.as_str());
            let contract = instrument.contract_size.to_f64().unwrap_or(1.0);
            let (live_spread, d10, d50, live_oi) = live.get(&instrument.id, contract, now);
            let ticker_spread = ticker_spreads.get(&instrument.id).and_then(|v| median(v.iter().copied().collect()));
            let median_spread_bps = live_spread.or(ticker_spread);
            let vol_24h_usd = t.and_then(|t| t.vol_quote).filter(|_| usd);
            let oi_usd = live_oi.filter(|_| usd).or_else(|| t.and_then(|t| t.oi_usd));
            CatalogRow {
                class: classify(vol_24h_usd, median_spread_bps, cfg),
                instrument,
                maker_fee,
                vol_24h_usd,
                median_spread_bps,
                depth_10bps_usd: d10.filter(|_| usd),
                depth_50bps_usd: d50.filter(|_| usd),
                oi_usd,
                record_mode: RecordMode::Off,
                updated_at: now,
            }
        })
        .collect()
}

/// Record modes for a fresh selection: `full` list, then the best-volume
/// trading T1/T2 USD-quoted instruments per venue up to `bbo_max`.
#[must_use]
pub fn select_modes(rows: &[CatalogRow], cfg: &CatalogCfg, full: &[InstrumentId]) -> HashMap<InstrumentId, RecordMode> {
    let mut out: HashMap<InstrumentId, RecordMode> = full.iter().map(|id| (id.clone(), RecordMode::Full)).collect();
    let mut cands: Vec<&CatalogRow> = rows
        .iter()
        .filter(|r| {
            r.instrument.status == InstrumentStatus::Trading
                && matches!(r.class, Some(Class::T1 | Class::T2))
                && r.vol_24h_usd.is_some()
                && !out.contains_key(&r.instrument.id)
        })
        .collect();
    cands.sort_by(|a, b| b.vol_24h_usd.unwrap_or(0.0).total_cmp(&a.vol_24h_usd.unwrap_or(0.0)));
    let mut taken: HashMap<&str, usize> = HashMap::new();
    for r in cands {
        let venue = r.instrument.id.venue.as_str();
        let cap = cfg.bbo_max.get(venue).copied().unwrap_or(0);
        let n = taken.entry(venue).or_default();
        if *n < cap {
            *n += 1;
            out.insert(r.instrument.id.clone(), RecordMode::Bbo);
        }
    }
    out
}

#[derive(Default)]
struct State {
    /// Last good rows per venue (a failed venue keeps its previous rows).
    rows: BTreeMap<String, Vec<CatalogRow>>,
    ticker_spreads: HashMap<InstrumentId, VecDeque<f64>>,
    pinned: Option<HashMap<InstrumentId, RecordMode>>,
    last_refresh: Option<DateTime<Utc>>,
    errors: BTreeMap<String, String>,
}

/// The catalog: refreshes, keeps the last snapshot for the API, upserts the DB.
pub struct Catalog {
    cfg: CatalogCfg,
    full: Vec<InstrumentId>,
    sources: Vec<CatalogSource>,
    live: Arc<LiveStats>,
    http: reqwest::Client,
    pool: Option<PgPool>,
    state: RwLock<State>,
}

impl Catalog {
    /// # Errors
    /// Bad config or HTTP client construction failure.
    pub fn new(cfg: CatalogCfg, sources: Vec<CatalogSource>, live: Arc<LiveStats>, pool: Option<PgPool>) -> Result<Self, BotError> {
        let full = cfg.full_ids()?;
        let http = http_client(&ConnectorConfig::default())?;
        Ok(Self { cfg, full, sources, live, http, pool, state: RwLock::new(State::default()) })
    }

    #[must_use]
    pub fn full_ids(&self) -> &[InstrumentId] {
        &self.full
    }

    /// Fixes the record modes to what the binary actually subscribed and
    /// writes them to the DB at once (the next refresh is 30 min away).
    pub async fn pin(&self, modes: HashMap<InstrumentId, RecordMode>) {
        let rows: Vec<CatalogRow> = {
            let mut st = self.state.write().unwrap_or_else(std::sync::PoisonError::into_inner);
            for rows in st.rows.values_mut() {
                apply_modes(rows, &modes);
            }
            st.pinned = Some(modes);
            st.rows.values().flatten().cloned().collect()
        };
        if let Some(pool) = &self.pool {
            if let Err(e) = upsert(pool, &rows).await {
                warn!(error = %e, "catalog upsert after pin failed");
            }
        }
    }

    /// Fresh selection from the current rows (used once before subscribing).
    #[must_use]
    pub fn select(&self) -> HashMap<InstrumentId, RecordMode> {
        select_modes(&self.rows(), &self.cfg, &self.full)
    }

    /// Current rows, all venues.
    #[must_use]
    pub fn rows(&self) -> Vec<CatalogRow> {
        let st = self.state.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.rows.values().flatten().cloned().collect()
    }

    /// Last refresh time and per-venue errors of the last refresh.
    #[must_use]
    pub fn status(&self) -> (Option<DateTime<Utc>>, BTreeMap<String, String>) {
        let st = self.state.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        (st.last_refresh, st.errors.clone())
    }

    /// One refresh of every venue; returns the number of rows upserted.
    pub async fn refresh(&self) -> usize {
        let now = Utc::now();
        let mut fresh: Vec<(String, Result<Vec<CatalogRow>, BotError>)> = Vec::new();
        for src in &self.sources {
            let venue = src.venue().clone();
            let res = async {
                let instruments = src.instruments().await?;
                let tickers = fetch_tickers(&self.http, &venue, (binance_usdm::REST, &rest_budget::usdm())).await?;
                Ok::<_, BotError>((instruments, tickers))
            }
            .await;
            let rows = res.map(|(instruments, tickers)| {
                let mut st = self.state.write().unwrap_or_else(std::sync::PoisonError::into_inner);
                for i in &instruments {
                    if let Some(s) = tickers.get(&i.0.id.symbol).and_then(Ticker::spread_bps) {
                        let v = st.ticker_spreads.entry(i.0.id.clone()).or_default();
                        v.push_back(s);
                        while v.len() > TICKER_SAMPLES {
                            v.pop_front();
                        }
                    }
                }
                build_rows(instruments, &tickers, &st.ticker_spreads, &self.live, &self.cfg, now)
            });
            fresh.push((venue.to_string(), rows));
        }
        let mut changed: Vec<CatalogRow> = Vec::new();
        {
            let mut st = self.state.write().unwrap_or_else(std::sync::PoisonError::into_inner);
            let pinned = st.pinned.clone();
            for (venue, res) in fresh {
                match res {
                    Ok(mut rows) => {
                        if let Some(p) = &pinned {
                            apply_modes(&mut rows, p);
                        }
                        st.errors.remove(&venue);
                        changed.extend(rows.iter().cloned());
                        st.rows.insert(venue, rows);
                    }
                    Err(e) => {
                        warn!(%venue, error = %e, "catalog refresh failed; keeping previous rows");
                        st.errors.insert(venue, e.to_string());
                    }
                }
            }
            st.last_refresh = Some(now);
        }
        let n = changed.len();
        if let Some(pool) = &self.pool {
            if let Err(e) = upsert(pool, &changed).await {
                warn!(error = %e, "catalog upsert failed");
            }
        }
        info!(rows = n, "catalog refreshed");
        n
    }

    /// Refreshes every `refresh_min` forever (the first refresh is the
    /// caller's, so this sleeps first).
    pub async fn run(self: Arc<Self>) {
        let every = Duration::from_secs(self.cfg.refresh_min * 60);
        loop {
            tokio::time::sleep(every).await;
            self.refresh().await;
        }
    }
}

fn apply_modes(rows: &mut [CatalogRow], modes: &HashMap<InstrumentId, RecordMode>) {
    for r in rows {
        r.record_mode = modes.get(&r.instrument.id).copied().unwrap_or(RecordMode::Off);
    }
}

/// Upserts rows into `platform_instruments`.
///
/// # Errors
/// On any SQL error.
pub async fn upsert(pool: &PgPool, rows: &[CatalogRow]) -> Result<(), sqlx::Error> {
    for chunk in rows.chunks(UPSERT_CHUNK) {
        let mut qb = QueryBuilder::new(
            "INSERT INTO platform_instruments (venue, symbol, kind, base, quote, settle, status, tick_size, lot_size, \
             min_notional, contract_size, funding_interval_h, maker_fee, listed_at, vol_24h_usd, median_spread_bps, \
             depth_10bps_usd, depth_50bps_usd, oi_usd, liquidity_class, record_mode, updated_at) ",
        );
        qb.push_values(chunk, |mut b, r| {
            let i = &r.instrument;
            b.push_bind(i.id.venue.as_str())
                .push_bind(i.id.symbol.as_str())
                .push_bind(i.id.kind.as_str())
                .push_bind(i.base.as_str())
                .push_bind(i.quote.as_str())
                .push_bind(i.settle.as_str())
                .push_bind(status_str(i.status))
                .push_bind(i.tick_size)
                .push_bind(i.lot_size)
                .push_bind(i.min_notional)
                .push_bind(i.contract_size)
                .push_bind(i.funding_interval_h.and_then(|h| i32::try_from(h).ok()))
                .push_bind(r.maker_fee)
                .push_bind(i.listed_at)
                .push_bind(r.vol_24h_usd)
                .push_bind(r.median_spread_bps)
                .push_bind(r.depth_10bps_usd)
                .push_bind(r.depth_50bps_usd)
                .push_bind(r.oi_usd)
                .push_bind(r.class.map(Class::as_str))
                .push_bind(r.record_mode.as_str())
                .push_bind(r.updated_at);
        });
        qb.push(
            " ON CONFLICT (venue, symbol, kind) DO UPDATE SET base = EXCLUDED.base, quote = EXCLUDED.quote, \
             settle = EXCLUDED.settle, status = EXCLUDED.status, tick_size = EXCLUDED.tick_size, \
             lot_size = EXCLUDED.lot_size, min_notional = EXCLUDED.min_notional, contract_size = EXCLUDED.contract_size, \
             funding_interval_h = EXCLUDED.funding_interval_h, maker_fee = EXCLUDED.maker_fee, \
             listed_at = EXCLUDED.listed_at, vol_24h_usd = EXCLUDED.vol_24h_usd, \
             median_spread_bps = EXCLUDED.median_spread_bps, depth_10bps_usd = EXCLUDED.depth_10bps_usd, \
             depth_50bps_usd = EXCLUDED.depth_50bps_usd, oi_usd = EXCLUDED.oi_usd, \
             liquidity_class = EXCLUDED.liquidity_class, record_mode = EXCLUDED.record_mode, updated_at = EXCLUDED.updated_at",
        );
        qb.build().execute(pool).await?;
    }
    Ok(())
}

const fn status_str(s: InstrumentStatus) -> &'static str {
    match s {
        InstrumentStatus::Trading => "trading",
        InstrumentStatus::Halted => "halted",
        InstrumentStatus::PreLaunch => "prelaunch",
        InstrumentStatus::Delisted => "delisted",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::market::{Bbo, BookSnapshot};

    fn cfg() -> CatalogCfg {
        CatalogCfg {
            refresh_min: 30,
            t1: ClassRule { min_vol_usd: 5e8, max_spread_bps: 2.0 },
            t2: ClassRule { min_vol_usd: 2e7, max_spread_bps: 10.0 },
            full: vec!["binance_usdm:BTCUSDT:perp".into()],
            bbo_max: BTreeMap::from([("binance_usdm".into(), 1), ("gate".into(), 1)]),
        }
    }

    fn inst(id: &str, quote: &str, contract: Decimal) -> Instrument {
        Instrument {
            id: id.parse().unwrap(),
            base: "X".into(),
            quote: quote.into(),
            settle: quote.into(),
            tick_size: dec!(0.1),
            lot_size: dec!(0.001),
            min_notional: None,
            contract_size: contract,
            funding_interval_h: Some(8),
            status: InstrumentStatus::Trading,
            listed_at: None,
        }
    }

    fn row(id: &str, vol: f64, class: Class) -> CatalogRow {
        CatalogRow {
            instrument: inst(id, "USDT", dec!(1)),
            maker_fee: None,
            vol_24h_usd: Some(vol),
            median_spread_bps: None,
            depth_10bps_usd: None,
            depth_50bps_usd: None,
            oi_usd: None,
            class: Some(class),
            record_mode: RecordMode::Off,
            updated_at: Utc::now(),
        }
    }

    fn lv(p: Decimal, s: Decimal) -> Level {
        Level { price: p, size: s }
    }

    #[test]
    fn should_classify_by_volume_and_spread() {
        let c = cfg();
        assert_eq!(classify(Some(1e9), Some(0.5), &c), Some(Class::T1));
        // T1 volume but too wide for T1 -> T2.
        assert_eq!(classify(Some(1e9), Some(5.0), &c), Some(Class::T2));
        // Wide even for T2 -> T3.
        assert_eq!(classify(Some(1e9), Some(50.0), &c), Some(Class::T3));
        assert_eq!(classify(Some(3e7), None, &c), Some(Class::T2));
        assert_eq!(classify(Some(1e6), Some(0.1), &c), Some(Class::T3));
        assert_eq!(classify(None, Some(0.1), &c), None);
        // Boundaries are inclusive.
        assert_eq!(classify(Some(5e8), Some(2.0), &c), Some(Class::T1));
    }

    #[test]
    fn should_select_full_list_then_capped_bbo_by_volume() {
        let c = cfg();
        let full = c.full_ids().unwrap();
        let rows = vec![
            row("binance_usdm:BTCUSDT:perp", 9e9, Class::T1),
            row("binance_usdm:ETHUSDT:perp", 5e9, Class::T1),
            row("binance_usdm:SOLUSDT:perp", 8e9, Class::T1),
            row("binance_usdm:XYZUSDT:perp", 9e9, Class::T3),
            row("gate:BTC_USDT:spot", 1e9, Class::T1),
            row("bybit_linear:BTCUSDT:perp", 9e9, Class::T1),
        ];
        let m = select_modes(&rows, &c, &full);
        assert_eq!(m.get(&full[0]), Some(&RecordMode::Full));
        // Cap 1 on binance: SOL (8e9) beats ETH (5e9); T3 never picked.
        assert_eq!(m.get(&"binance_usdm:SOLUSDT:perp".parse().unwrap()), Some(&RecordMode::Bbo));
        assert!(!m.contains_key(&"binance_usdm:ETHUSDT:perp".parse().unwrap()));
        assert!(!m.contains_key(&"binance_usdm:XYZUSDT:perp".parse().unwrap()));
        assert_eq!(m.get(&"gate:BTC_USDT:spot".parse().unwrap()), Some(&RecordMode::Bbo));
        // Venue without a cap records no BBO set.
        assert!(!m.contains_key(&"bybit_linear:BTCUSDT:perp".parse().unwrap()));
    }

    #[test]
    fn should_reject_bad_full_lists() {
        let mut c = cfg();
        c.full.push("binance_usdm:BTCUSDT:perp".into());
        assert!(c.full_ids().is_err());
        let mut c = cfg();
        c.full = vec!["binance_usdm:BTCUSDT".into()];
        assert!(c.full_ids().is_err());
        let mut c = cfg();
        c.refresh_min = 0;
        assert!(c.full_ids().is_err());
    }

    #[test]
    fn should_sum_depth_inside_the_band_on_both_sides() {
        // mid 100; 10 bps band = [99.9, 100.1].
        let bids = [lv(dec!(99.95), dec!(1)), lv(dec!(99.9), dec!(2)), lv(dec!(99.0), dec!(100))];
        let asks = [lv(dec!(100.05), dec!(1)), lv(dec!(100.2), dec!(5))];
        let d = depth_within(&bids, &asks, 10.0).unwrap();
        assert!((d - (99.95 + 199.8 + 100.05)).abs() < 1e-9, "{d}");
        assert!(depth_within(&[], &asks, 10.0).is_none());
    }

    #[test]
    fn should_take_live_stats_over_tickers_and_apply_contract_size() {
        let c = cfg();
        let live = LiveStats::new();
        let id: InstrumentId = "okx_swap:BTC-USDT-SWAP:perp".parse().unwrap();
        let t0 = Utc::now();
        for k in 0..12 {
            let ev = MdEvent {
                instrument: id.clone(),
                ts_exchange: t0,
                ts_local: t0 + chrono::Duration::seconds(10 * k),
                payload: MdPayload::Bbo(Bbo { bid: dec!(99.995), bid_size: dec!(1), ask: dec!(100.005), ask_size: dec!(1) }),
            };
            live.observe(&ev);
        }
        let book = BookSnapshot { bids: vec![lv(dec!(99.99), dec!(10))], asks: vec![lv(dec!(100.01), dec!(10))], sequence: None };
        live.observe(&MdEvent { instrument: id.clone(), ts_exchange: t0, ts_local: t0 + chrono::Duration::seconds(125), payload: MdPayload::Book(book) });
        let tickers = HashMap::from([(
            "BTC-USDT-SWAP".to_string(),
            Ticker { vol_quote: Some(1e9), bid: Some(99.0), ask: Some(101.0), oi_usd: Some(5e8) },
        )]);
        let now = t0 + chrono::Duration::seconds(130);
        let rows = build_rows(vec![(inst("okx_swap:BTC-USDT-SWAP:perp", "USDT", dec!(0.01)), None)], &tickers, &HashMap::new(), &live, &c, now);
        let r = &rows[0];
        // Live spread 1 bp (not the ticker's 200 bps), so T1.
        assert!((r.median_spread_bps.unwrap() - 1.0).abs() < 1e-9);
        assert_eq!(r.class, Some(Class::T1));
        // depth = (99.99 + 100.01) * 10 contracts * 0.01.
        assert!((r.depth_10bps_usd.unwrap() - 20.0).abs() < 1e-9);
        // No live OI (no mark) -> ticker OI.
        assert_eq!(r.oi_usd, Some(5e8));
    }

    #[test]
    fn should_not_count_non_usd_quotes_as_usd_volume() {
        let tickers = HashMap::from([("ETH_BTC".to_string(), Ticker { vol_quote: Some(1e9), ..Ticker::default() })]);
        let rows = build_rows(vec![(inst("gate:ETH_BTC:spot", "BTC", dec!(1)), Some(dec!(0.002)))], &tickers, &HashMap::new(), &LiveStats::new(), &cfg(), Utc::now());
        assert_eq!(rows[0].vol_24h_usd, None);
        assert_eq!(rows[0].class, None);
        assert_eq!(rows[0].maker_fee, Some(dec!(0.002)));
    }

    #[test]
    fn should_parse_recorded_ticker_bodies() {
        // Rows recorded live 2026-12-07 (trimmed to one symbol).
        let bn_day: Value = serde_json::from_str(r#"[{"symbol":"BTCUSDT","quoteVolume":"18625297605.89","lastPrice":"46227.00"}]"#).unwrap();
        let bn_book: Value = serde_json::from_str(r#"[{"symbol":"BTCUSDT","bidPrice":"46241.10","bidQty":"2.275","askPrice":"46241.20","askQty":"0.482","time":1796607145057}]"#).unwrap();
        let b = &parse_binance(&bn_day, &bn_book)["BTCUSDT"];
        assert_eq!(b.vol_quote, Some(18_625_297_605.89));
        assert!((b.spread_bps().unwrap() - 0.0216).abs() < 1e-3);

        let by: Value = serde_json::from_str(r#"{"retCode":0,"result":{"category":"linear","list":[{"symbol":"BTCUSDT","openInterestValue":"3219395734.51","turnover24h":"5767550304.7351","bid1Price":"46246.30","ask1Price":"46246.40"}]}}"#).unwrap();
        let b = &parse_bybit(&by)["BTCUSDT"];
        assert_eq!((b.vol_quote, b.oi_usd), (Some(5_767_550_304.735_1), Some(3_219_395_734.51)));

        let okt: Value = serde_json::from_str(r#"{"code":"0","data":[{"instType":"SWAP","instId":"BTC-USDT-SWAP","last":"46236.1","askPx":"46236.2","bidPx":"46236.1","volCcy24h":"207956.3723","vol24h":"20795637.23"}]}"#).unwrap();
        let oki: Value = serde_json::from_str(r#"{"code":"0","data":[{"instId":"BTC-USDT-SWAP","instType":"SWAP","oi":"3088614.08","oiCcy":"30886.14","oiUsd":"1425589980.607"}]}"#).unwrap();
        let o = &parse_okx(&okt, &oki)["BTC-USDT-SWAP"];
        assert!((o.vol_quote.unwrap() - 207_956.372_3 * 46_236.1).abs() < 1.0);
        assert_eq!(o.oi_usd, Some(1_425_589_980.607));

        let gt: Value = serde_json::from_str(r#"[{"currency_pair":"BTC_USDT","last":"46189.3","lowest_ask":"46261.6","highest_bid":"46261.5","quote_volume":"1172401537.4981805"}]"#).unwrap();
        let g = &parse_gate(&gt)["BTC_USDT"];
        assert_eq!((g.bid, g.ask), (Some(46_261.5), Some(46_261.6)));

        let mx: Value = serde_json::from_str(r#"[{"symbol":"BTCUSDT","bidPrice":"46249.99","askPrice":"46250","quoteVolume":"241234242.56","count":null}]"#).unwrap();
        assert_eq!(parse_mexc(&mx)["BTCUSDT"].vol_quote, Some(241_234_242.56));
        // Garbage shapes give empty maps, never a panic.
        assert!(parse_bybit(&Value::Null).is_empty());
        assert!(parse_gate(&serde_json::json!({"label":"TOO_MANY_REQUESTS"})).is_empty());
    }

    /// OPS-02: the catalog shares the host IP with the depth snapshots and the polls.
    #[tokio::test]
    async fn should_obey_and_start_the_common_pause_of_binance() {
        use super::super::terminal::mock_venue::MockVenue;
        let v = MockVenue::start(1, 1).await;
        let budget = VenueBudget::isolated();
        let http = http_client(&ConnectorConfig::default()).unwrap();
        let venue = VenueId::new("binance_usdm").unwrap();
        let fetch = || fetch_tickers(&http, &venue, (&v.base, &budget));

        assert!(fetch().await.is_ok());
        assert_eq!(v.requests(), 2);
        v.refuse_after(0, 418, Some("60"));
        assert!(fetch().await.is_err());
        assert!(budget.check().is_err(), "a refusal of the catalog stops the others");
        let n = v.requests();
        v.recover();
        assert!(fetch().await.unwrap_err().to_string().contains("on hold"));
        assert_eq!(v.requests(), n, "nothing is sent during the pause");
    }

    /// Live: one refresh of all five venues without a DB.
    #[tokio::test]
    #[ignore = "live network"]
    async fn live_refresh_lists_every_venue() {
        use super::super::connectors::{BinanceUsdm, BybitLinear, OkxSwap};
        let cc = ConnectorConfig::default();
        let sources = vec![
            CatalogSource::Md(Arc::new(BinanceUsdm::new(cc.clone()).unwrap())),
            CatalogSource::Md(Arc::new(BybitLinear::new(cc.clone()).unwrap())),
            CatalogSource::Md(Arc::new(OkxSwap::new(cc.clone()).unwrap())),
            CatalogSource::Gate(Arc::new(GateSpot::new(cc.clone()).unwrap())),
            CatalogSource::Mexc(Arc::new(MexcSpot::new(cc).unwrap())),
        ];
        let cat = Catalog::new(cfg(), sources, Arc::new(LiveStats::new()), None).unwrap();
        assert!(cat.refresh().await > 0);
        let (_, errors) = cat.status();
        assert!(errors.is_empty(), "{errors:?}");
        let rows = cat.rows();
        for v in ["binance_usdm", "bybit_linear", "okx_swap", "gate", "mexc"] {
            let n = rows.iter().filter(|r| r.instrument.id.venue.as_str() == v).count();
            let t1 = rows.iter().filter(|r| r.instrument.id.venue.as_str() == v && r.class == Some(Class::T1)).count();
            let with_vol = rows.iter().filter(|r| r.instrument.id.venue.as_str() == v && r.vol_24h_usd.is_some()).count();
            println!("{v}: {n} rows, {with_vol} with volume, {t1} T1");
            assert!(n > 0 && with_vol > 0, "{v}");
        }
        let btc = rows.iter().find(|r| r.instrument.id.to_string() == "binance_usdm:BTCUSDT:perp").unwrap();
        println!("{btc:?}");
        assert_eq!(btc.class, Some(Class::T1));
        let sel = cat.select();
        println!("selected: {} full, {} bbo", sel.values().filter(|m| **m == RecordMode::Full).count(), sel.values().filter(|m| **m == RecordMode::Bbo).count());
    }

    #[test]
    fn should_keep_median_robust_to_outliers() {
        assert_eq!(median(vec![1.0, 100.0, 2.0]), Some(2.0));
        assert_eq!(median(vec![1.0, 3.0]), Some(2.0));
        assert_eq!(median(vec![]), None);
    }
}
