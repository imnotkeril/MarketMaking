//! S6-ARB engine: book feeds (the bot's Binance / Coinbase / Kraken connectors,
//! one [`Bus`] per symbol), the evaluation tick, route statistics, the paper
//! would-trade log, the funding poller and the 1 Hz dashboard state.
//!
//! Every tick the engine reads the latest book of each (symbol, venue) from a
//! shared board, updates the EWMA mid variance, computes every route's edge at
//! the configured size and records it. A would-trade opens when a route's edge
//! crosses its threshold (retail: net after both takers + haircut; zero-fee:
//! gross - haircut); `latency_ms` later the same size is re-priced on the then
//! books and that realised edge (fees, no haircut) is its outcome.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeZone, Utc};
use dashboard_api::arbitrage::SharedArbHistory;
use dashboard_api::serializers::{
    ArbBasisPointDto, ArbBookDto, ArbConfigDto, ArbFeeDto, ArbFundingDto, ArbFundingPrintDto, ArbOppDto, ArbRouteDto, ArbStateDto,
    ArbTotalsDto, ArbTradeDto, ArbWsOut,
};
use rust_decimal::prelude::ToPrimitive;
use serde::Deserialize;
use shared_core::types::{Level, Venue};
use tokio::sync::{broadcast, mpsc, watch};
use tracing::{info, warn};

use super::funding::{summarize, CarryCfg, FundingClient, FundingPrint, FundingSnap, PerpVenue};
use super::math::{cross_edge, cross_reprice, latency_haircut_bps, mid, triangle_edge, Costs, Cycle, Triangle};
use super::stats::{FeeCase, MinuteAgg, RouteStats, TickEvents, VolEwma, HIST_EDGES};
use super::store::Row;
use crate::bus::Bus;
use crate::config::ReconnectConfig;
use crate::market_data;

// ---------------------------------------------------------------- config

/// Venue spellings of one spot symbol (missing = not listed there).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SymbolCfg {
    pub name: String,
    pub binance: Option<String>,
    pub coinbase: Option<String>,
    pub kraken: Option<String>,
}

/// Triangle on Binance: X/USDT, Y/USDT (both from `symbols`) and Y/X.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriCfg {
    pub enabled: bool,
    /// e.g. `BTC/USDT`.
    pub x: String,
    /// e.g. `ETH/USDT`.
    pub y: String,
    /// Display name of Y/X, e.g. `ETH/BTC`.
    pub cross: String,
    /// Binance spelling of Y/X, e.g. `ETHBTC`.
    pub cross_binance: String,
}

/// Lowest retail taker fee per spot venue, bps.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TakerCfg {
    pub binance: f64,
    pub coinbase: f64,
    pub kraken: f64,
}

impl TakerCfg {
    #[must_use]
    pub fn of(&self, v: Venue) -> f64 {
        match v {
            Venue::Binance => self.binance,
            Venue::Coinbase => self.coinbase,
            Venue::Kraken => self.kraken,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FundingCfg {
    pub poll_s: u64,
    pub history_refresh_s: u64,
    pub history_days: i64,
    pub coins: Vec<String>,
    /// Round trip (enter + exit, spot + perp legs), bps of notional.
    pub rt_cost_bps: f64,
    pub hold_days: f64,
    pub leverage: f64,
    /// Basis snapshots kept in memory per (venue, coin).
    pub basis_keep: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineConfig {
    pub tick_ms: u64,
    pub stale_ms: i64,
    pub size_usd: f64,
    pub tri_size_usd: f64,
    pub latency_ms: u64,
    pub haircut_fixed_bps: f64,
    pub haircut_z: f64,
    pub vol_halflife_s: f64,
    pub trade_threshold_bps: f64,
    pub zero_fee_threshold_bps: f64,
    /// Minimum gap between two would-trades of one route and fee case.
    pub trade_cooldown_ms: i64,
    pub max_pending: usize,
    /// Levels kept per side from each book.
    pub book_levels: usize,
    /// Depth requested from the Coinbase / Kraken feeds.
    pub feed_depth: usize,
    pub symbols: Vec<SymbolCfg>,
    pub triangular: TriCfg,
    pub taker_bps: TakerCfg,
    pub funding: FundingCfg,
}

impl EngineConfig {
    /// # Errors
    /// On a nonsensical value.
    pub fn validate(&self) -> Result<(), String> {
        if self.tick_ms == 0 || self.tick_ms > 1000 {
            return Err("tick_ms must be in 1..=1000".into());
        }
        if self.size_usd <= 0.0 || self.tri_size_usd <= 0.0 {
            return Err("size_usd / tri_size_usd must be > 0".into());
        }
        if self.symbols.is_empty() {
            return Err("symbols is empty".into());
        }
        if self.triangular.enabled {
            for s in [&self.triangular.x, &self.triangular.y] {
                if !self.symbols.iter().any(|c| &c.name == s && c.binance.is_some()) {
                    return Err(format!("triangular leg {s} needs a binance symbol"));
                }
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- books

/// Latest book of one (symbol, venue), levels as `f64`, best first.
#[derive(Debug, Clone, Default)]
pub struct BookSnap {
    pub bids: Vec<(f64, f64)>,
    pub asks: Vec<(f64, f64)>,
    pub recv_ms: i64,
    pub updates: u64,
}

pub type BookBoard = Arc<Mutex<HashMap<(String, Venue), BookSnap>>>;

fn to_levels(v: &[Level], n: usize) -> Vec<(f64, f64)> {
    v.iter().take(n).filter_map(|l| Some((l.price.to_f64()?, l.size.to_f64()?))).collect()
}

/// Spawns the public book feeds (the bot's connectors) and one forwarder per
/// symbol that keeps `board` current. Returns the buses (keep them alive).
#[must_use]
pub fn spawn_feeds(cfg: &EngineConfig, board: &BookBoard, reconnect: &ReconnectConfig) -> Vec<Bus> {
    let mut feeds: Vec<(String, Vec<(Venue, String)>)> = cfg
        .symbols
        .iter()
        .map(|s| {
            let mut v = Vec::new();
            for (venue, native) in [(Venue::Binance, &s.binance), (Venue::Coinbase, &s.coinbase), (Venue::Kraken, &s.kraken)] {
                if let Some(n) = native {
                    v.push((venue, n.clone()));
                }
            }
            (s.name.clone(), v)
        })
        .collect();
    if cfg.triangular.enabled {
        feeds.push((cfg.triangular.cross.clone(), vec![(Venue::Binance, cfg.triangular.cross_binance.clone())]));
    }
    let mut buses = Vec::new();
    for (symbol, venues) in feeds {
        let (bus, _, _) = Bus::new();
        let mut rx = bus.orderbook_tx.subscribe();
        let board = Arc::clone(board);
        let levels = cfg.book_levels;
        let sym = symbol.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ob) => {
                        let snap_bids = to_levels(&ob.bids, levels);
                        let snap_asks = to_levels(&ob.asks, levels);
                        if let Ok(mut b) = board.lock() {
                            let e = b.entry((sym.clone(), ob.venue)).or_default();
                            e.bids = snap_bids;
                            e.asks = snap_asks;
                            e.recv_ms = Utc::now().timestamp_millis();
                            e.updates += 1;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => return,
                }
            }
        });
        for (venue, native) in venues {
            info!(%symbol, %venue, %native, "arb feed");
            let (b, r) = (bus.clone(), reconnect.clone());
            match venue {
                Venue::Binance => drop(tokio::spawn(market_data::binance::run(b, native, cfg.feed_depth, r))),
                Venue::Coinbase => drop(tokio::spawn(market_data::coinbase::run(b, native, cfg.feed_depth, r))),
                Venue::Kraken => drop(tokio::spawn(market_data::kraken::run(b, native, cfg.feed_depth, r))),
            }
        }
        buses.push(bus);
    }
    buses
}

// ---------------------------------------------------------------- funding poller

#[derive(Debug, Clone)]
pub enum FundingMsg {
    Snap { venue: PerpVenue, coin: String, at_ms: i64, res: Result<FundingSnap, String> },
    History { venue: PerpVenue, coin: String, prints: Vec<FundingPrint> },
}

/// Polls every perp's live funding every `poll_s` and its settled history
/// every `history_refresh_s`. Requests are spaced 200 ms apart.
pub async fn funding_loop(client: FundingClient, cfg: FundingCfg, tx: mpsc::Sender<FundingMsg>) {
    let mut last_history: Option<std::time::Instant> = None;
    loop {
        let history_due = last_history.is_none_or(|t| t.elapsed() >= Duration::from_secs(cfg.history_refresh_s));
        for coin in &cfg.coins {
            for venue in PerpVenue::ALL {
                let res = client.snapshot(venue, coin).await;
                if let Err(e) = &res {
                    warn!(venue = venue.as_str(), %coin, error = %e, "funding snapshot failed");
                }
                let msg = FundingMsg::Snap { venue, coin: coin.clone(), at_ms: Utc::now().timestamp_millis(), res };
                if tx.send(msg).await.is_err() {
                    return;
                }
                if history_due {
                    let start = Utc::now().timestamp_millis() - cfg.history_days * 86_400_000;
                    match client.history(venue, coin, start).await {
                        Ok(prints) => {
                            if tx.send(FundingMsg::History { venue, coin: coin.clone(), prints }).await.is_err() {
                                return;
                            }
                        }
                        Err(e) => warn!(venue = venue.as_str(), %coin, error = %e, "funding history failed"),
                    }
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
        if history_due {
            last_history = Some(std::time::Instant::now());
        }
        tokio::time::sleep(Duration::from_secs(cfg.poll_s.max(5))).await;
    }
}

// ---------------------------------------------------------------- routes

#[derive(Debug, Clone, PartialEq)]
enum RouteKind {
    Cross { symbol: String, buy: Venue, sell: Venue },
    Tri { cycle: Cycle },
}

/// The live edge of a route on one tick.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Live {
    raw_top: Option<f64>,
    gross: f64,
    haircut: f64,
    net: f64,
    zero: f64,
    notional: f64,
    /// Cross: base size; triangle: USDT in.
    size: f64,
    ref_mid: f64,
}

struct Route {
    kind: RouteKind,
    key: String,
    fees_bps: f64,
    stats: RouteStats,
    minute: Option<MinuteAgg>,
    live: Option<Live>,
    above: [bool; 2],
    last_trade_ms: [i64; 2],
}

const fn case_idx(c: FeeCase) -> usize {
    match c {
        FeeCase::Retail => 0,
        FeeCase::ZeroFee => 1,
    }
}

impl Route {
    fn kind_str(&self) -> &'static str {
        match self.kind {
            RouteKind::Cross { .. } => "cross",
            RouteKind::Tri { .. } => "tri",
        }
    }
}

struct Pending {
    id: u64,
    signal_ms: i64,
    due_ms: i64,
    route: usize,
    case: FeeCase,
    live: Live,
    signal_edge: f64,
}

#[derive(Default)]
struct FundingEntry {
    snap: Option<FundingSnap>,
    prints: Vec<FundingPrint>,
    updated_ms: Option<i64>,
    error: Option<String>,
}

#[derive(Default)]
struct Totals {
    trades: [u64; 2],
    wins: [u64; 2],
    pnl: [f64; 2],
    decay_sum: f64,
    decay_n: u64,
}

fn ts(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms).single().unwrap_or_else(Utc::now)
}

fn finite(v: f64) -> Option<f64> {
    v.is_finite().then_some(v)
}

/// Channels the engine publishes on.
pub struct Outputs {
    pub store: Option<mpsc::Sender<Row>>,
    pub state: watch::Sender<Arc<ArbStateDto>>,
    pub ws: broadcast::Sender<Arc<Vec<u8>>>,
    pub history: SharedArbHistory,
}

pub struct Engine {
    cfg: EngineConfig,
    run_id: String,
    started: DateTime<Utc>,
    board: BookBoard,
    vols: HashMap<(String, Venue), VolEwma>,
    routes: Vec<Route>,
    pending: Vec<Pending>,
    next_id: u64,
    totals: Totals,
    opps: VecDeque<ArbOppDto>,
    funding: HashMap<(PerpVenue, String), FundingEntry>,
    out: Outputs,
    last_publish_ms: i64,
}

const OPPS_KEEP: usize = 200;
const TRADES_KEEP: usize = 2000;

impl Engine {
    #[must_use]
    pub fn new(cfg: EngineConfig, run_id: String, board: BookBoard, out: Outputs) -> Self {
        let mut routes = Vec::new();
        for s in &cfg.symbols {
            let listed: Vec<Venue> = [(Venue::Binance, &s.binance), (Venue::Coinbase, &s.coinbase), (Venue::Kraken, &s.kraken)]
                .into_iter()
                .filter(|(_, n)| n.is_some())
                .map(|(v, _)| v)
                .collect();
            for &buy in &listed {
                for &sell in &listed {
                    if buy != sell {
                        routes.push(Route {
                            key: format!("{} {}>{}", s.name, buy.as_str(), sell.as_str()),
                            fees_bps: cfg.taker_bps.of(buy) + cfg.taker_bps.of(sell),
                            kind: RouteKind::Cross { symbol: s.name.clone(), buy, sell },
                            stats: RouteStats::default(),
                            minute: None,
                            live: None,
                            above: [false; 2],
                            last_trade_ms: [i64::MIN / 2; 2],
                        });
                    }
                }
            }
        }
        if cfg.triangular.enabled {
            let (x, y) = (coin_of(&cfg.triangular.x), coin_of(&cfg.triangular.y));
            for (cycle, path) in [(Cycle::ViaXFirst, format!("USDT>{x}>{y}>USDT")), (Cycle::ViaYFirst, format!("USDT>{y}>{x}>USDT"))] {
                routes.push(Route {
                    key: format!("binance {path}"),
                    fees_bps: 3.0 * cfg.taker_bps.binance,
                    kind: RouteKind::Tri { cycle },
                    stats: RouteStats::default(),
                    minute: None,
                    live: None,
                    above: [false; 2],
                    last_trade_ms: [i64::MIN / 2; 2],
                });
            }
        }
        Self {
            cfg,
            run_id,
            started: Utc::now(),
            board,
            vols: HashMap::new(),
            routes,
            pending: Vec::new(),
            next_id: 1,
            totals: Totals::default(),
            opps: VecDeque::new(),
            funding: HashMap::new(),
            out,
            last_publish_ms: i64::MIN / 2,
        }
    }

    fn tick_ms(&self) -> f64 {
        self.cfg.tick_ms as f64
    }

    /// One evaluation tick at `now_ms`.
    #[allow(clippy::too_many_lines)]
    pub fn on_tick(&mut self, now_ms: i64) {
        let board = Arc::clone(&self.board);
        let Ok(books) = board.lock() else { return };
        let fresh: HashMap<&(String, Venue), &BookSnap> = books
            .iter()
            .filter(|(_, b)| {
                now_ms - b.recv_ms <= self.cfg.stale_ms
                    && matches!((b.bids.first(), b.asks.first()), (Some(bb), Some(aa)) if bb.0 < aa.0)
            })
            .collect();
        let halflife = self.cfg.vol_halflife_s * 1000.0 / self.tick_ms();
        for (k, b) in &fresh {
            if let Some(m) = mid(&b.bids, &b.asks) {
                self.vols.entry((*k).clone()).or_insert_with(|| VolEwma::new(halflife)).update(m);
            }
        }
        let mut events: Vec<(usize, TickEvents)> = Vec::new();
        for i in 0..self.routes.len() {
            let live = self.eval(i, &fresh);
            let r = &mut self.routes[i];
            r.live = live;
            let ev = match live {
                Some(l) => {
                    let minute = now_ms.div_euclid(60_000);
                    if r.minute.as_ref().is_some_and(|m| m.minute != minute) {
                        if let Some(m) = r.minute.take() {
                            emit_minute(self.out.store.as_ref(), r, &m);
                        }
                    }
                    r.minute.get_or_insert_with(|| MinuteAgg::new(minute)).add(l.gross, l.net, l.zero);
                    r.stats.record(l.net, l.zero, l.notional, now_ms)
                }
                None => r.stats.gap(now_ms),
            };
            events.push((i, ev));
        }
        // would-trade signals
        for i in 0..self.routes.len() {
            let Some(l) = self.routes[i].live else {
                self.routes[i].above = [false; 2];
                continue;
            };
            for (case, edge, thr) in
                [(FeeCase::Retail, l.net, self.cfg.trade_threshold_bps), (FeeCase::ZeroFee, l.zero, self.cfg.zero_fee_threshold_bps)]
            {
                let c = case_idx(case);
                let above = edge > thr;
                let r = &mut self.routes[i];
                let crossed = above && !r.above[c];
                r.above[c] = above;
                if crossed && now_ms - r.last_trade_ms[c] >= self.cfg.trade_cooldown_ms && self.pending.len() < self.cfg.max_pending {
                    r.last_trade_ms[c] = now_ms;
                    self.pending.push(Pending {
                        id: self.next_id,
                        signal_ms: now_ms,
                        due_ms: now_ms + self.cfg.latency_ms as i64,
                        route: i,
                        case,
                        live: l,
                        signal_edge: edge,
                    });
                    self.next_id += 1;
                }
            }
        }
        // outcomes
        let due: Vec<Pending> = {
            let (d, keep): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.pending).into_iter().partition(|p| p.due_ms <= now_ms);
            self.pending = keep;
            d
        };
        let resolved: Vec<ArbTradeDto> = due.into_iter().map(|p| self.resolve(&p, now_ms, &fresh)).collect();
        drop(fresh);
        drop(books);
        for (i, ev) in events {
            for (case, ep, end_ms) in ev.closed {
                self.close_opp(i, case, ep, end_ms);
            }
        }
        for t in resolved {
            self.record_trade(t);
        }
        if now_ms - self.last_publish_ms >= 1000 {
            self.last_publish_ms = now_ms;
            self.publish(now_ms);
        }
    }

    fn haircut(&self, keys: &[(String, Venue)]) -> f64 {
        let vars: Vec<f64> = keys.iter().map(|k| self.vols.get(k).map_or(0.0, |v| v.var)).collect();
        latency_haircut_bps(self.cfg.haircut_fixed_bps, self.cfg.haircut_z, &vars, self.cfg.latency_ms as f64, self.tick_ms())
    }

    #[allow(clippy::many_single_char_names)]
    fn eval(&self, i: usize, fresh: &HashMap<&(String, Venue), &BookSnap>) -> Option<Live> {
        let r = &self.routes[i];
        match &r.kind {
            RouteKind::Cross { symbol, buy, sell } => {
                let (ka, kb) = ((symbol.clone(), *buy), (symbol.clone(), *sell));
                let (a, b) = (fresh.get(&ka)?, fresh.get(&kb)?);
                let base = self.cfg.size_usd / mid(&a.bids, &a.asks)?;
                let haircut = self.haircut(&[ka, kb]);
                let e = cross_edge(&a.bids, &a.asks, &b.bids, &b.asks, base, Costs { fee_bps: r.fees_bps, haircut_bps: haircut })?;
                Some(Live {
                    raw_top: Some(e.raw_top_bps),
                    gross: e.gross_bps,
                    haircut,
                    net: e.net_bps,
                    zero: e.zero_fee_bps,
                    notional: e.notional,
                    size: e.base,
                    ref_mid: e.mid,
                })
            }
            RouteKind::Tri { cycle } => {
                let t = &self.cfg.triangular;
                let keys = [(t.x.clone(), Venue::Binance), (t.y.clone(), Venue::Binance), (t.cross.clone(), Venue::Binance)];
                let (x, y, yx) = (fresh.get(&keys[0])?, fresh.get(&keys[1])?, fresh.get(&keys[2])?);
                let tri = Triangle { x_bids: &x.bids, x_asks: &x.asks, y_bids: &y.bids, y_asks: &y.asks, yx_bids: &yx.bids, yx_asks: &yx.asks };
                let haircut = self.haircut(&keys);
                let e = triangle_edge(&tri, *cycle, self.cfg.tri_size_usd, self.cfg.taker_bps.binance, haircut)?;
                Some(Live {
                    raw_top: None,
                    gross: e.gross_bps,
                    haircut,
                    net: e.net_bps,
                    zero: e.zero_fee_bps,
                    notional: e.usd_in,
                    size: e.usd_in,
                    ref_mid: 1.0,
                })
            }
        }
    }

    /// Re-prices a pending would-trade on the current books.
    #[allow(clippy::many_single_char_names)]
    fn resolve(&self, p: &Pending, now_ms: i64, fresh: &HashMap<&(String, Venue), &BookSnap>) -> ArbTradeDto {
        let r = &self.routes[p.route];
        let fee = if p.case == FeeCase::Retail { r.fees_bps } else { 0.0 };
        let (gross, net) = match &r.kind {
            RouteKind::Cross { symbol, buy, sell } => {
                let a = fresh.get(&(symbol.clone(), *buy));
                let b = fresh.get(&(symbol.clone(), *sell));
                let g = a.zip(b).and_then(|(a, b)| cross_reprice(&a.asks, &b.bids, p.live.size, p.live.ref_mid));
                (g, g.map(|g| g - fee))
            }
            RouteKind::Tri { cycle } => {
                let t = &self.cfg.triangular;
                let get = |s: &String| fresh.get(&(s.clone(), Venue::Binance));
                let e = get(&t.x).zip(get(&t.y)).zip(get(&t.cross)).and_then(|((x, y), yx)| {
                    let tri = Triangle { x_bids: &x.bids, x_asks: &x.asks, y_bids: &y.bids, y_asks: &y.asks, yx_bids: &yx.bids, yx_asks: &yx.asks };
                    let leg_fee = if p.case == FeeCase::Retail { self.cfg.taker_bps.binance } else { 0.0 };
                    triangle_edge(&tri, *cycle, p.live.size, leg_fee, 0.0)
                });
                (e.map(|e| e.gross_bps), e.map(|e| e.net_bps))
            }
        };
        ArbTradeDto {
            id: p.id,
            timestamp: ts(p.signal_ms).to_rfc3339(),
            kind: r.kind_str().to_string(),
            key: r.key.clone(),
            fee_case: p.case.as_str().to_string(),
            notional_usd: p.live.notional,
            signal_gross_bps: p.live.gross,
            signal_edge_bps: p.signal_edge,
            outcome_gross_bps: gross,
            outcome_net_bps: net,
            pnl_usd: net.map(|n| n / 1e4 * p.live.notional),
            delay_ms: now_ms - p.signal_ms,
        }
    }

    fn record_trade(&mut self, t: ArbTradeDto) {
        let c = usize::from(t.fee_case == FeeCase::ZeroFee.as_str());
        self.totals.trades[c] += 1;
        if let Some(n) = t.outcome_net_bps {
            self.totals.wins[c] += u64::from(n > 0.0);
            self.totals.pnl[c] += t.pnl_usd.unwrap_or(0.0);
            if c == 1 {
                if let Some(g) = t.outcome_gross_bps {
                    self.totals.decay_sum += t.signal_gross_bps - g;
                    self.totals.decay_n += 1;
                }
            }
        }
        if let Some(tx) = &self.out.store {
            let _ = tx.try_send(Row::Trade {
                ts: DateTime::parse_from_rfc3339(&t.timestamp).map_or_else(|_| Utc::now(), |d| d.with_timezone(&Utc)),
                kind: if t.kind == "tri" { "tri" } else { "cross" },
                route: t.key.clone(),
                fee_case: if c == 1 { "zero_fee" } else { "retail" },
                notional_usd: t.notional_usd,
                signal_gross_bps: t.signal_gross_bps,
                signal_edge_bps: t.signal_edge_bps,
                outcome_gross_bps: t.outcome_gross_bps,
                outcome_net_bps: t.outcome_net_bps,
                pnl_usd: t.pnl_usd,
                delay_ms: t.delay_ms as i32,
            });
        }
        if let Some(frame) = dashboard_api::arbitrage::encode(&ArbWsOut::ArbTrade(t.clone())) {
            let _ = self.out.ws.send(frame);
        }
        if let Ok(mut h) = self.out.history.write() {
            h.trades.push_back(t);
            while h.trades.len() > TRADES_KEEP {
                h.trades.pop_front();
            }
        }
    }

    fn close_opp(&mut self, i: usize, case: FeeCase, ep: super::stats::Episode, end_ms: i64) {
        let r = &self.routes[i];
        let o = ArbOppDto {
            kind: r.kind_str().to_string(),
            key: r.key.clone(),
            fee_case: case.as_str().to_string(),
            start: ts(ep.start_ms).to_rfc3339(),
            duration_ms: end_ms - ep.start_ms,
            first_bps: ep.first_bps,
            peak_bps: ep.peak_bps,
            notional_usd: ep.notional,
        };
        if let Some(tx) = &self.out.store {
            let _ = tx.try_send(Row::Opp {
                ts: ts(ep.start_ms),
                kind: r.kind_str(),
                route: r.key.clone(),
                fee_case: case.as_str(),
                duration_ms: o.duration_ms as i32,
                first_bps: o.first_bps,
                peak_bps: o.peak_bps,
                notional_usd: o.notional_usd,
            });
        }
        self.opps.push_front(o);
        self.opps.truncate(OPPS_KEEP);
    }

    /// Applies a funding poller message.
    pub fn on_funding(&mut self, msg: FundingMsg) {
        let carry = self.carry();
        match msg {
            FundingMsg::Snap { venue, coin, at_ms, res } => {
                let e = self.funding.entry((venue, coin.clone())).or_default();
                match res {
                    Ok(s) => {
                        let sum = summarize(&s, &e.prints, at_ms, carry);
                        e.snap = Some(s.clone());
                        e.updated_ms = Some(at_ms);
                        e.error = None;
                        if let Some(tx) = &self.out.store {
                            let _ = tx.try_send(Row::Funding {
                                ts: ts(at_ms),
                                venue: venue.as_str(),
                                coin: coin.clone(),
                                predicted_rate: s.predicted,
                                mark: s.mark,
                                index_px: s.index,
                                basis_bps: sum.basis_bps,
                                predicted_apr_pct: sum.predicted_apr_pct,
                                carry_now_apr_pct: sum.carry_now_apr_pct,
                            });
                        }
                        if let Ok(mut h) = self.out.history.write() {
                            h.basis.push_back(ArbBasisPointDto {
                                venue: venue.as_str().to_string(),
                                coin,
                                time: at_ms / 1000,
                                basis_bps: sum.basis_bps,
                                predicted_apr_pct: sum.predicted_apr_pct,
                            });
                            let cap = self.cfg.funding.basis_keep * PerpVenue::ALL.len() * self.cfg.funding.coins.len().max(1);
                            while h.basis.len() > cap {
                                h.basis.pop_front();
                            }
                        }
                    }
                    Err(err) => e.error = Some(err),
                }
            }
            FundingMsg::History { venue, coin, prints } => {
                self.funding.entry((venue, coin)).or_default().prints = prints;
                self.rebuild_prints();
            }
        }
    }

    fn carry(&self) -> CarryCfg {
        CarryCfg { rt_cost_bps: self.cfg.funding.rt_cost_bps, hold_days: self.cfg.funding.hold_days, leverage: self.cfg.funding.leverage }
    }

    fn rebuild_prints(&self) {
        let mut all = Vec::new();
        for ((venue, coin), e) in &self.funding {
            let interval = e.snap.as_ref().and_then(|s| s.interval_h).unwrap_or_else(|| super::funding::interval_from_prints(&e.prints));
            all.extend(e.prints.iter().map(|p| ArbFundingPrintDto {
                venue: venue.as_str().to_string(),
                coin: coin.clone(),
                time: p.time_ms / 1000,
                rate_bps: p.rate * 1e4,
                apr_pct: super::math::funding_apr_pct(p.rate, interval),
            }));
        }
        all.sort_by_key(|p| p.time);
        if let Ok(mut h) = self.out.history.write() {
            h.funding_prints = all;
        }
    }

    fn publish(&self, now_ms: i64) {
        let state = Arc::new(self.state(now_ms));
        if let Some(frame) = dashboard_api::arbitrage::encode(&ArbWsOut::ArbState((*state).clone())) {
            let _ = self.out.ws.send(frame);
        }
        let _ = self.out.state.send(state);
    }

    fn config_dto(&self) -> ArbConfigDto {
        let c = &self.cfg;
        ArbConfigDto {
            size_usd: c.size_usd,
            tri_size_usd: c.tri_size_usd,
            latency_ms: c.latency_ms as f64,
            tick_ms: self.tick_ms(),
            haircut_fixed_bps: c.haircut_fixed_bps,
            haircut_z: c.haircut_z,
            trade_threshold_bps: c.trade_threshold_bps,
            zero_fee_threshold_bps: c.zero_fee_threshold_bps,
            taker: Venue::ALL.iter().map(|v| ArbFeeDto { venue: v.as_str().to_string(), taker_bps: c.taker_bps.of(*v) }).collect(),
            carry_rt_cost_bps: c.funding.rt_cost_bps,
            carry_hold_days: c.funding.hold_days,
            carry_leverage: c.funding.leverage,
        }
    }

    /// The dashboard state at `now_ms`.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn state(&self, now_ms: i64) -> ArbStateDto {
        let books = self.books_dto(now_ms);
        let tick = self.tick_ms();
        let routes = self
            .routes
            .iter()
            .map(|r| {
                let (symbol, buy, sell) = match &r.kind {
                    RouteKind::Cross { symbol, buy, sell } => (symbol.clone(), buy.as_str().to_string(), sell.as_str().to_string()),
                    RouteKind::Tri { .. } => (r.key.trim_start_matches("binance ").to_string(), "binance".to_string(), "binance".to_string()),
                };
                let (usd_h, zero_usd_h) = r.stats.usd_per_h(tick);
                ArbRouteDto {
                    kind: r.kind_str().to_string(),
                    key: r.key.clone(),
                    symbol,
                    buy,
                    sell,
                    raw_top_bps: r.live.and_then(|l| l.raw_top),
                    gross_bps: r.live.map(|l| l.gross),
                    fees_bps: r.fees_bps,
                    haircut_bps: r.live.map(|l| l.haircut),
                    net_bps: r.live.map(|l| l.net),
                    zero_fee_bps: r.live.map(|l| l.zero),
                    exec_usd: r.live.map(|l| l.notional),
                    ticks: r.stats.ticks,
                    pos_share_pct: r.stats.pos_share_pct(),
                    zero_pos_share_pct: r.stats.zero_pos_share_pct(),
                    episodes: r.stats.episodes,
                    zero_episodes: r.stats.zero_episodes,
                    usd_per_h: usd_h,
                    zero_usd_per_h: zero_usd_h,
                    best_net_bps: finite(r.stats.best_net),
                    best_zero_bps: finite(r.stats.best_zero),
                    hist: r.stats.hist.to_vec(),
                }
            })
            .collect();
        let carry = self.carry();
        let mut funding: Vec<ArbFundingDto> = self
            .funding
            .iter()
            .map(|((venue, coin), e)| {
                let snap = e.snap.clone().unwrap_or_default();
                let s = summarize(&snap, &e.prints, now_ms, carry);
                ArbFundingDto {
                    venue: venue.as_str().to_string(),
                    coin: coin.clone(),
                    predicted_bps: s.predicted_bps,
                    last_bps: s.last_bps,
                    interval_h: s.interval_h,
                    predicted_apr_pct: s.predicted_apr_pct,
                    avg7d_apr_pct: s.avg7d_apr_pct,
                    avg30d_apr_pct: s.avg30d_apr_pct,
                    neg_share_30d_pct: s.neg_share_30d_pct,
                    mark: snap.mark,
                    index: snap.index,
                    basis_bps: s.basis_bps,
                    next_funding: snap.next_ms.map(|t| ts(t).to_rfc3339()),
                    carry_now_apr_pct: s.carry_now_apr_pct,
                    carry_30d_apr_pct: s.carry_30d_apr_pct,
                    updated: e.updated_ms.map(|t| ts(t).to_rfc3339()),
                    error: e.error.clone(),
                }
            })
            .collect();
        funding.sort_by(|a, b| (&a.coin, &a.venue).cmp(&(&b.coin, &b.venue)));
        let t = &self.totals;
        ArbStateDto {
            run_id: self.run_id.clone(),
            started_at: self.started.to_rfc3339(),
            timestamp: ts(now_ms).to_rfc3339(),
            paper: true,
            config: self.config_dto(),
            books,
            routes,
            funding,
            opps: self.opps.iter().take(100).cloned().collect(),
            totals: ArbTotalsDto {
                trades_retail: t.trades[0],
                wins_retail: t.wins[0],
                pnl_retail_usd: t.pnl[0],
                trades_zero: t.trades[1],
                wins_zero: t.wins[1],
                pnl_zero_usd: t.pnl[1],
                decay_zero_bps: (t.decay_n > 0).then(|| t.decay_sum / t.decay_n as f64),
            },
            hist_edges: HIST_EDGES.to_vec(),
        }
    }

    fn books_dto(&self, now_ms: i64) -> Vec<ArbBookDto> {
        let Ok(books) = self.board.lock() else { return Vec::new() };
        let mut out: Vec<ArbBookDto> = books
            .iter()
            .map(|((symbol, venue), b)| {
                let (bid, ask) = (b.bids.first().copied(), b.asks.first().copied());
                let age = now_ms - b.recv_ms;
                let m = mid(&b.bids, &b.asks);
                ArbBookDto {
                    symbol: symbol.clone(),
                    venue: venue.as_str().to_string(),
                    bid: bid.map(|l| l.0),
                    ask: ask.map(|l| l.0),
                    bid_size: bid.map(|l| l.1),
                    ask_size: ask.map(|l| l.1),
                    spread_bps: bid.zip(ask).zip(m).map(|((b, a), m)| (a.0 - b.0) / m * 1e4),
                    age_ms: Some(age),
                    fresh: age <= self.cfg.stale_ms && bid.zip(ask).is_some_and(|(b, a)| b.0 < a.0),
                    updates: b.updates,
                    sigma_tick_bps: self.vols.get(&(symbol.clone(), *venue)).map_or(0.0, |v| v.var.sqrt()),
                }
            })
            .collect();
        out.sort_by(|a, b| (&a.symbol, &a.venue).cmp(&(&b.symbol, &b.venue)));
        out
    }

    /// Flushes the open minute aggregates (on shutdown).
    pub fn flush_minutes(&mut self) {
        for r in &mut self.routes {
            if let Some(m) = r.minute.take() {
                emit_minute(self.out.store.as_ref(), r, &m);
            }
        }
    }
}

fn emit_minute(store: Option<&mpsc::Sender<Row>>, r: &Route, m: &MinuteAgg) {
    let Some(tx) = store else { return };
    if m.ticks == 0 {
        return;
    }
    let n = f64::from(m.ticks);
    let _ = tx.try_send(Row::Minute {
        ts: ts(m.minute * 60_000),
        kind: r.kind_str(),
        route: r.key.clone(),
        ticks: m.ticks as i32,
        pos: m.pos as i32,
        zero_pos: m.zero_pos as i32,
        max_gross: m.max_gross,
        max_net: m.max_net,
        mean_net: m.sum_net / n,
        mean_zero: m.sum_zero / n,
    });
}

fn coin_of(symbol: &str) -> &str {
    symbol.split('/').next().unwrap_or(symbol)
}

#[cfg(test)]
#[allow(clippy::float_cmp)]
mod tests {
    use super::*;

    fn cfg() -> EngineConfig {
        EngineConfig {
            tick_ms: 50,
            stale_ms: 2000,
            size_usd: 1000.0,
            tri_size_usd: 1000.0,
            latency_ms: 100,
            haircut_fixed_bps: 0.0,
            haircut_z: 0.0,
            vol_halflife_s: 60.0,
            trade_threshold_bps: 0.0,
            zero_fee_threshold_bps: 0.5,
            trade_cooldown_ms: 0,
            max_pending: 100,
            book_levels: 20,
            feed_depth: 20,
            symbols: vec![
                SymbolCfg { name: "BTC/USDT".into(), binance: Some("BTCUSDT".into()), coinbase: None, kraken: Some("BTC/USDT".into()) },
                SymbolCfg { name: "ETH/USDT".into(), binance: Some("ETHUSDT".into()), coinbase: None, kraken: None },
            ],
            triangular: TriCfg { enabled: true, x: "BTC/USDT".into(), y: "ETH/USDT".into(), cross: "ETH/BTC".into(), cross_binance: "ETHBTC".into() },
            taker_bps: TakerCfg { binance: 7.5, coinbase: 50.0, kraken: 80.0 },
            funding: FundingCfg { poll_s: 30, history_refresh_s: 3600, history_days: 30, coins: vec!["BTC".into()], rt_cost_bps: 25.0, hold_days: 30.0, leverage: 3.0, basis_keep: 10 },
        }
    }

    fn put(board: &BookBoard, sym: &str, v: Venue, bid: f64, ask: f64, now: i64) {
        board.lock().unwrap().insert((sym.into(), v), BookSnap { bids: vec![(bid, 100.0)], asks: vec![(ask, 100.0)], recv_ms: now, updates: 1 });
    }

    fn engine() -> (Engine, BookBoard, watch::Receiver<Arc<ArbStateDto>>) {
        let board: BookBoard = Arc::default();
        let (state, rx) = watch::channel(Arc::new(ArbStateDto::default()));
        let out = Outputs { store: None, state, ws: broadcast::channel(16).0, history: Arc::default() };
        (Engine::new(cfg(), "r".into(), Arc::clone(&board), out), board, rx)
    }

    #[test]
    fn routes_built_per_listed_pair_and_triangle() {
        let (e, _, _) = engine();
        let keys: Vec<&str> = e.routes.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, ["BTC/USDT binance>kraken", "BTC/USDT kraken>binance", "binance USDT>BTC>ETH>USDT", "binance USDT>ETH>BTC>USDT"]);
        assert_eq!(e.routes[0].fees_bps, 87.5);
        assert_eq!(e.routes[2].fees_bps, 22.5);
    }

    #[test]
    fn zero_fee_gap_opens_a_would_trade_and_its_outcome_is_repriced() {
        let (mut e, board, _rx) = engine();
        // Kraken bid 2 bps above Binance ask: zero-fee edge +2, retail -85.5
        put(&board, "BTC/USDT", Venue::Binance, 49_999.0, 50_000.0, 0);
        put(&board, "BTC/USDT", Venue::Kraken, 50_010.0, 50_011.0, 0);
        e.on_tick(0);
        assert_eq!(e.pending.len(), 1);
        assert_eq!(e.pending[0].case, FeeCase::ZeroFee);
        // 100 ms later the gap has closed to -0.6 bps (reverse route +0.2, under its 0.5 threshold)
        put(&board, "BTC/USDT", Venue::Kraken, 49_997.0, 49_998.0, 100);
        put(&board, "BTC/USDT", Venue::Binance, 49_999.0, 50_000.0, 100);
        e.on_tick(100);
        assert!(e.pending.is_empty());
        let h = e.out.history.read().unwrap();
        let t = h.trades.back().unwrap();
        assert_eq!((t.fee_case.as_str(), t.delay_ms), ("zero_fee", 100));
        assert!(t.signal_gross_bps > 1.9 && t.outcome_gross_bps.unwrap() < 0.0);
        assert!(t.pnl_usd.unwrap() < 0.0);
        drop(h);
        let s = e.state(100);
        assert_eq!(s.totals.trades_zero, 1);
        assert_eq!(s.totals.wins_zero, 0);
        assert!(s.totals.decay_zero_bps.unwrap() > 2.4);
        // the zero-fee episode closed -> one opportunity in the feed
        assert_eq!(s.opps.len(), 1);
        assert_eq!(s.opps[0].duration_ms, 100);
    }

    #[test]
    fn stale_book_is_a_gap() {
        let (mut e, board, _) = engine();
        put(&board, "BTC/USDT", Venue::Binance, 49_999.0, 50_000.0, 0);
        put(&board, "BTC/USDT", Venue::Kraken, 50_010.0, 50_011.0, 0);
        e.on_tick(5_000);
        assert!(e.routes[0].live.is_none());
        assert_eq!(e.routes[0].stats.ticks, 0);
        let s = e.state(5_000);
        assert!(s.books.iter().all(|b| !b.fresh));
    }

    #[test]
    fn triangle_route_evaluates() {
        let (mut e, board, _) = engine();
        put(&board, "BTC/USDT", Venue::Binance, 50_000.0, 50_001.0, 0);
        put(&board, "ETH/USDT", Venue::Binance, 2_500.0, 2_500.5, 0);
        put(&board, "ETH/BTC", Venue::Binance, 0.0499, 0.050_01, 0);
        e.on_tick(0);
        let tri = e.routes.iter().find(|r| r.key == "binance USDT>BTC>ETH>USDT").unwrap();
        let l = tri.live.unwrap();
        assert!((l.gross - l.net - 22.5).abs() < 0.1);
    }
}
