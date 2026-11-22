//! Stream aggregator: subscribes to the engine's broadcast channels and
//! produces the frontend's richer composite DTOs (`tick`, `orderbook`,
//! `health`, ...) at the §10.1 cadences.
//!
//! Encoded-once design (deviation from ADR-004's per-client encode, noted
//! in ARCHITECTURE review): the aggregator msgpack-encodes every outgoing
//! message a single time onto `broadcast::Sender<Arc<Vec<u8>>>`; each WS
//! client task only forwards bytes. This is strictly cheaper with N clients
//! and keeps dashboard lag well under the 250ms NFR.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Timelike, Utc};
use shared_core::math::decimal::to_f64;
use shared_core::math::stats::RealizedVolTracker;
use shared_core::types::{
    Alert, AlertKind, HealthSnapshot, Orderbook, PnLState, PositionState, Quote,
    RegimeState, SignalState, Trade, Venue, VenueStatus,
};
use tokio::sync::broadcast;
use tracing::{debug, info};

use crate::serializers::{
    ResourceHistoryPointDto,
    pnl_dto, position_dto, regime_dto, venue_str, AggregatedLevelDto, AggregatedOrderbookDto,
    AlertDto, ComponentHealthDto, ErrorRateBucketDto, FillDto, HealthDto, LatencyPointDto,
    PerExchangeStatDto, PhaseSpacePointDto, QuoteDto, ResourceUsageDto, SeriesPointDto, SignalDto,
    TickDto, TradeDto, VenueHealthDto, WsOut,
};
use crate::ApiDeps;

/// Max trades forwarded in a single 250ms tick.
const MAX_TRADES_PER_TICK: usize = 500;
/// Trailing cum-delta points sent per tick (the client merges by time).
const CUM_DELTA_WIRE_POINTS: usize = 240;
/// Trailing equity points sent per pnl message.
const EQUITY_WIRE_POINTS: usize = 300;
/// Resource samples kept (5 s cadence -> 1 h).
const RESOURCE_HISTORY_CAP: usize = 720;
/// Display scale for the memory gauge (MB).
const MEM_MAX_MB: f64 = 1024.0;
/// Window for `gap_events_1h`.
const GAP_WINDOW_SECS: i64 = 3600;
/// Cumulative-delta series points kept (one per second → 20 minutes).
const CUM_DELTA_SERIES_CAP: usize = 1200;
/// Equity-curve points kept (1s cadence → 1 hour).
const EQUITY_CAP: usize = 3600;
/// Mid-price samples for the ±1σ vol band (250ms cadence → 60s).
const VOL_BAND_WINDOW: usize = 240;
/// Latency-history points kept (5s cadence).
const LATENCY_HISTORY_CAP: usize = 720;
/// Realized-vol tracker window (1s samples → 1h).
const VOL_1H_WINDOW: usize = 3600;
/// Orderbook depth (levels per side) in the aggregated book DTO. Deep enough
/// for the liquidity heatmap to show resting walls far from mid — Binance now
/// maintains a full book (see `market_data::binance`); coinbase/kraken still
/// contribute their partial top-20, which is fine since the union is taken.
const AGG_BOOK_DEPTH: usize = 150;

/// Spawns the aggregator task, which publishes encoded frames onto
/// `deps.out_tx` (the channel WS client tasks subscribe to).
pub fn spawn(deps: Arc<ApiDeps>) {
    let tx = deps.out_tx.clone();
    tokio::spawn(async move {
        run(deps, tx).await;
    });
}

struct AggState {
    started_at: DateTime<Utc>,
    trades_pending: Vec<TradeDto>,
    cum_delta: f64,
    cum_delta_series: VecDeque<SeriesPointDto>,
    books: HashMap<Venue, Orderbook>,
    quotes: HashMap<Venue, Quote>,
    signal: Option<SignalState>,
    regime: Option<RegimeState>,
    position: Option<PositionState>,
    pnl: Option<PnLState>,
    equity: VecDeque<SeriesPointDto>,
    mid_window: VecDeque<f64>,
    vol_1h: RealizedVolTracker,
    health: HashMap<Venue, HealthSnapshot>,
    latency_history: VecDeque<LatencyPointDto>,
    error_rates: [ErrorRateBucketDto; 24],
    fills_today: u64,
    fees_today: HashMap<Venue, f64>,
    fills_per_venue: HashMap<Venue, u64>,
    quotes_per_venue: HashMap<Venue, u64>,
    quote_meta: HashMap<Venue, QuoteMeta>,
    gap_events: HashMap<Venue, VecDeque<DateTime<Utc>>>,
    resource_history: VecDeque<ResourceHistoryPointDto>,
    sys: Option<sysinfo::System>,
    resources: ResourceUsageDto,
}

/// When each side of a venue's quote was last (re)placed at a new price, and
/// when the venue's quote was last refreshed by the engine.
#[derive(Clone, Copy)]
struct QuoteMeta {
    bid_since: DateTime<Utc>,
    ask_since: DateTime<Utc>,
    last_seen: DateTime<Utc>,
}

/// Appends `(time, value)`, or overwrites the last point when it has the same
/// `time` (lightweight-charts needs strictly increasing times).
fn push_series(deque: &mut VecDeque<SeriesPointDto>, time: i64, value: f64, cap: usize) {
    if let Some(last) = deque.back_mut() {
        if last.time == time {
            last.value = value;
            return;
        }
    }
    push_capped(deque, SeriesPointDto { time, value }, cap);
}

fn tail<T: Clone>(deque: &VecDeque<T>, n: usize) -> Vec<T> {
    deque.iter().skip(deque.len().saturating_sub(n)).cloned().collect()
}

impl AggState {
    fn new(seed: &crate::AggSeed) -> Self {
        let error_rates = std::array::from_fn(|hour| ErrorRateBucketDto {
            #[allow(clippy::cast_possible_truncation)]
            hour: hour as u32,
            venue_error: 0,
            stale_data: 0,
            reconciliation: 0,
            risk_warning: 0,
        });
        Self {
            started_at: Utc::now(),
            trades_pending: Vec::new(),
            cum_delta: 0.0,
            cum_delta_series: VecDeque::new(),
            books: HashMap::new(),
            quotes: HashMap::new(),
            signal: None,
            regime: None,
            position: None,
            pnl: None,
            equity: VecDeque::new(),
            mid_window: VecDeque::new(),
            vol_1h: RealizedVolTracker::new(VOL_1H_WINDOW, 1.0),
            health: HashMap::new(),
            latency_history: VecDeque::new(),
            error_rates,
            fills_today: seed.fills_today,
            fees_today: seed.fees_per_venue.clone(),
            fills_per_venue: seed.fills_per_venue.clone(),
            quotes_per_venue: HashMap::new(),
            quote_meta: HashMap::new(),
            gap_events: HashMap::new(),
            resource_history: VecDeque::new(),
            sys: sysinfo::System::new().ok(),
            resources: ResourceUsageDto {
                cpu_pct: 0.0,
                mem_mb: 0.0,
                mem_max_mb: MEM_MAX_MB,
                net_kbps: 0.0,
                db_queue_depth: 0,
                redis_lag_ms: 0.0,
            },
        }
    }

    /// Records a venue health sample; counts transitions into Degraded/Down.
    fn on_health(&mut self, snapshot: HealthSnapshot) {
        let bad = |status: VenueStatus| status != VenueStatus::Connected;
        if let Some(prev) = self.health.get(&snapshot.venue) {
            if !bad(prev.status) && bad(snapshot.status) {
                self.gap_events
                    .entry(snapshot.venue)
                    .or_default()
                    .push_back(snapshot.timestamp);
            }
        }
        self.health.insert(snapshot.venue, snapshot);
    }

    fn gap_events_1h(&mut self, venue: Venue, now: DateTime<Utc>) -> u32 {
        let events = self.gap_events.entry(venue).or_default();
        while events
            .front()
            .is_some_and(|t| (now - *t).num_seconds() > GAP_WINDOW_SECS)
        {
            events.pop_front();
        }
        u32::try_from(events.len()).unwrap_or(u32::MAX)
    }

    /// Records a quote; a side's `since` only resets when its price changes.
    fn on_quote(&mut self, quote: &Quote) {
        let now = Utc::now();
        let prev = self.quotes.get(&quote.venue);
        let meta = self.quote_meta.get(&quote.venue).copied();
        let (bid_since, ask_since) = match (prev, meta) {
            (Some(p), Some(m)) => (
                if p.bid == quote.bid { m.bid_since } else { now },
                if p.ask == quote.ask { m.ask_since } else { now },
            ),
            _ => (now, now),
        };
        self.quote_meta.insert(
            quote.venue,
            QuoteMeta {
                bid_since,
                ask_since,
                last_seen: now,
            },
        );
    }

    /// Refreshes process CPU / RSS and appends to the resource history.
    fn sample_resources(&mut self, now: DateTime<Utc>) {
        use sysinfo::{ProcessRefreshKind, ProcessesToUpdate};
        if let (Some(sys), Ok(pid)) = (self.sys.as_mut(), sysinfo::get_current_pid()) {
            sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[pid]),
                true,
                ProcessRefreshKind::nothing().with_cpu().with_memory(),
            );
            if let Some(proc_) = sys.process(pid) {
                #[allow(clippy::cast_precision_loss)]
                let mem_mb = proc_.memory() as f64 / (1024.0 * 1024.0);
                self.resources.cpu_pct = f64::from(proc_.cpu_usage());
                self.resources.mem_mb = mem_mb;
            }
        }
        push_capped(
            &mut self.resource_history,
            ResourceHistoryPointDto {
                timestamp: now.to_rfc3339(),
                resources: self.resources.clone(),
            },
            RESOURCE_HISTORY_CAP,
        );
    }

    /// Aggregated mid across venue books (mean of available venue mids).
    fn agg_mid(&self) -> Option<f64> {
        let mids: Vec<f64> = self
            .books
            .values()
            .filter_map(|book| book.mid_price().map(to_f64))
            .collect();
        if mids.is_empty() {
            return None;
        }
        #[allow(clippy::cast_precision_loss)]
        let len = mids.len() as f64;
        Some(mids.iter().sum::<f64>() / len)
    }

    /// Best (highest) of our bids / best (lowest) of our asks across venues.
    fn bot_quotes(&self) -> (f64, f64) {
        let mut bot_bid = 0.0f64;
        let mut bot_ask = f64::MAX;
        for quote in self.quotes.values() {
            bot_bid = bot_bid.max(to_f64(quote.bid));
            bot_ask = bot_ask.min(to_f64(quote.ask));
        }
        if bot_ask >= f64::MAX {
            bot_ask = 0.0;
        }
        (bot_bid, bot_ask)
    }

    fn vol_band(&self, mid: f64) -> (f64, f64) {
        if self.mid_window.len() < 2 {
            return (mid, mid);
        }
        #[allow(clippy::cast_precision_loss)]
        let len = self.mid_window.len() as f64;
        let mean = self.mid_window.iter().sum::<f64>() / len;
        let var = self
            .mid_window
            .iter()
            .map(|value| (value - mean) * (value - mean))
            .sum::<f64>()
            / len;
        let sigma = var.sqrt();
        (mid + sigma, mid - sigma)
    }

    /// Average skew over current venue quotes (Panel 1.7 inventory skew).
    fn avg_skew_bps(&self) -> f64 {
        if self.quotes.is_empty() {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss)]
        let len = self.quotes.len() as f64;
        self.quotes.values().map(|quote| quote.skew_bps).sum::<f64>() / len
    }

    fn record_alert(&mut self, alert: &Alert) {
        let hour = alert.timestamp.hour() as usize;
        if let Some(bucket) = self.error_rates.get_mut(hour) {
            match alert.kind {
                AlertKind::VenueError => bucket.venue_error += 1,
                AlertKind::StaleData => bucket.stale_data += 1,
                AlertKind::Reconciliation => bucket.reconciliation += 1,
                AlertKind::RiskWarning => bucket.risk_warning += 1,
                AlertKind::System => {}
            }
        }
    }
}

fn push_capped<T>(deque: &mut VecDeque<T>, value: T, cap: usize) {
    deque.push_back(value);
    while deque.len() > cap {
        deque.pop_front();
    }
}

fn trade_dto(trade: &Trade) -> TradeDto {
    TradeDto {
        trade_id: trade.trade_id.clone(),
        venue: venue_str(trade.venue),
        side: format!("{:?}", trade.side),
        size: to_f64(trade.size),
        price: to_f64(trade.price),
        timestamp: trade.timestamp.to_rfc3339(),
        is_our_fill: trade.is_our_fill,
    }
}

fn send(out_tx: &broadcast::Sender<Arc<Vec<u8>>>, msg: &WsOut) {
    match rmp_serde::to_vec_named(msg) {
        Ok(bytes) => {
            let _ = out_tx.send(Arc::new(bytes));
        }
        Err(err) => debug!(error = %err, "failed to encode ws message"),
    }
}

#[allow(clippy::too_many_lines)]
async fn run(deps: Arc<ApiDeps>, out_tx: broadcast::Sender<Arc<Vec<u8>>>) {
    info!("dashboard aggregator started");

    let mut trade_rx = deps.trade_tx.subscribe();
    let mut orderbook_rx = deps.orderbook_tx.subscribe();
    let mut signal_rx = deps.signal_tx.subscribe();
    let mut regime_rx = deps.regime_tx.subscribe();
    let mut quote_rx = deps.quote_tx.subscribe();
    let mut fill_rx = deps.fill_tx.subscribe();
    let mut position_rx = deps.position_tx.subscribe();
    let mut pnl_rx = deps.pnl_tx.subscribe();
    let mut alert_rx = deps.alert_tx.subscribe();
    let mut health_rx = deps.health_tx.subscribe();

    let mut tick_timer = tokio::time::interval(Duration::from_millis(250));
    let mut book_timer = tokio::time::interval(Duration::from_millis(100));
    let mut second_timer = tokio::time::interval(Duration::from_secs(1));
    let mut health_timer = tokio::time::interval(Duration::from_secs(5));

    let mut state = AggState::new(&deps.seed);
    state.sample_resources(Utc::now());

    loop {
        tokio::select! {
            Ok(trade) = trade_rx.recv() => {
                if state.trades_pending.len() < MAX_TRADES_PER_TICK {
                    state.trades_pending.push(trade_dto(&trade));
                }
            }
            Ok(book) = orderbook_rx.recv() => {
                state.books.insert(book.venue, book);
            }
            Ok(signal) = signal_rx.recv() => {
                state.cum_delta = signal.cum_delta;
                state.signal = Some(signal);
            }
            Ok(regime) = regime_rx.recv() => {
                send(&out_tx, &WsOut::Regime(regime_dto(&regime, deps.cfg.quote_interval_ms)));
                state.regime = Some(regime);
            }
            Ok(quote) = quote_rx.recv() => {
                *state.quotes_per_venue.entry(quote.venue).or_insert(0) += 1;
                state.on_quote(&quote);
                state.quotes.insert(quote.venue, quote.clone());
                send(&out_tx, &WsOut::Quote(quote_dto(&quote, &state, deps.cfg.stale_threshold_ms)));
            }
            Ok(fill) = fill_rx.recv() => {
                state.fills_today += 1;
                *state.fills_per_venue.entry(fill.venue).or_insert(0) += 1;
                *state.fees_today.entry(fill.venue).or_insert(0.0) += to_f64(fill.fee);
                send(&out_tx, &WsOut::Fill(FillDto::from(&fill)));
            }
            Ok(position) = position_rx.recv() => {
                let halted = deps.kill_switch.load(std::sync::atomic::Ordering::Acquire);
                let dto = position_dto(
                    &position,
                    state.avg_skew_bps(),
                    state.vol_1h.current() * 100.0,
                    halted,
                    deps.halt.get().as_ref(),
                );
                send(&out_tx, &WsOut::Position(dto));
                state.position = Some(position);
            }
            Ok(pnl) = pnl_rx.recv() => {
                state.pnl = Some(pnl);
            }
            Ok(alert) = alert_rx.recv() => {
                state.record_alert(&alert);
                send(&out_tx, &WsOut::Alert(AlertDto::from(&alert)));
            }
            Ok(snapshot) = health_rx.recv() => {
                state.on_health(snapshot);
            }
            _ = tick_timer.tick() => {
                emit_tick(&out_tx, &mut state);
            }
            _ = book_timer.tick() => {
                emit_orderbook(&out_tx, &state);
            }
            _ = second_timer.tick() => {
                emit_second(&out_tx, &mut state);
                emit_quotes(&out_tx, &state, deps.cfg.stale_threshold_ms);
            }
            _ = health_timer.tick() => {
                emit_health(&out_tx, &mut state, &deps);
            }
        }
    }
}

fn quote_dto(quote: &Quote, state: &AggState, stale_threshold_ms: u64) -> QuoteDto {
    let now = Utc::now();
    #[allow(clippy::cast_precision_loss)]
    let age_since = |t: DateTime<Utc>| (now - t).num_milliseconds().max(0) as f64;
    let (bid_age_ms, ask_age_ms, last_refresh_ms) = state.quote_meta.get(&quote.venue).map_or_else(
        || {
            let a = age_since(quote.timestamp);
            (a, a, a)
        },
        |m| (age_since(m.bid_since), age_since(m.ask_since), age_since(m.last_seen)),
    );
    let mid = state.agg_mid().unwrap_or_else(|| {
        f64::midpoint(to_f64(quote.bid), to_f64(quote.ask))
    });
    let spread_bps = if mid > 0.0 {
        (to_f64(quote.ask) - to_f64(quote.bid)) / mid * 10_000.0
    } else {
        0.0
    };
    let is_stale = state.books.get(&quote.venue).is_none_or(|book| {
        u64::try_from((now - book.timestamp).num_milliseconds().max(0)).unwrap_or(0) > stale_threshold_ms
    });
    QuoteDto {
        venue: venue_str(quote.venue),
        bid: to_f64(quote.bid),
        ask: to_f64(quote.ask),
        bid_size: to_f64(quote.bid_size),
        ask_size: to_f64(quote.ask_size),
        skew_bps: quote.skew_bps,
        mid,
        spread_bps,
        bid_status: "ACK".to_string(),
        ask_status: "ACK".to_string(),
        bid_age_ms,
        ask_age_ms,
        last_refresh_ms,
        stale: is_stale,
        timestamp: quote.timestamp.to_rfc3339(),
    }
}

/// Re-emits the current quote of each venue once per second so ages tick.
fn emit_quotes(out_tx: &broadcast::Sender<Arc<Vec<u8>>>, state: &AggState, stale_threshold_ms: u64) {
    for quote in state.quotes.values() {
        send(out_tx, &WsOut::Quote(quote_dto(quote, state, stale_threshold_ms)));
    }
}

fn emit_tick(out_tx: &broadcast::Sender<Arc<Vec<u8>>>, state: &mut AggState) {
    let Some(mid) = state.agg_mid() else {
        state.trades_pending.clear();
        return;
    };

    push_capped(&mut state.mid_window, mid, VOL_BAND_WINDOW);
    let now = Utc::now();
    push_series(
        &mut state.cum_delta_series,
        now.timestamp(),
        state.cum_delta,
        CUM_DELTA_SERIES_CAP,
    );

    let (bot_bid, bot_ask) = state.bot_quotes();
    let (vol_band_upper, vol_band_lower) = state.vol_band(mid);
    let trades = std::mem::take(&mut state.trades_pending);

    let tick = TickDto {
        trades,
        mid,
        bot_bid,
        bot_ask,
        cum_delta: state.cum_delta,
        cum_delta_series: tail(&state.cum_delta_series, CUM_DELTA_WIRE_POINTS),
        vol_band_upper,
        vol_band_lower,
        timestamp: now.to_rfc3339(),
    };
    send(out_tx, &WsOut::Tick(tick));
}

fn emit_orderbook(out_tx: &broadcast::Sender<Arc<Vec<u8>>>, state: &AggState) {
    if state.books.is_empty() {
        return;
    }

    let mut bid_levels: BTreeMap<i64, AggregatedLevelDto> = BTreeMap::new();
    let mut ask_levels: BTreeMap<i64, AggregatedLevelDto> = BTreeMap::new();

    // Price keyed at 0.01 resolution for cross-venue merging.
    let key = |price: f64| -> i64 {
        #[allow(clippy::cast_possible_truncation)]
        let k = (price * 100.0).round() as i64;
        k
    };

    for book in state.books.values() {
        for (levels, side_is_bid) in [(&book.bids, true), (&book.asks, false)] {
            let target = if side_is_bid { &mut bid_levels } else { &mut ask_levels };
            for level in levels.iter().take(AGG_BOOK_DEPTH) {
                let price = to_f64(level.price);
                let size = to_f64(level.size);
                let entry = target.entry(key(price)).or_insert_with(|| AggregatedLevelDto {
                    price,
                    total: 0.0,
                    binance: 0.0,
                    coinbase: 0.0,
                    kraken: 0.0,
                });
                entry.total += size;
                match book.venue {
                    Venue::Binance => entry.binance += size,
                    Venue::Coinbase => entry.coinbase += size,
                    Venue::Kraken => entry.kraken += size,
                }
            }
        }
    }

    let bids: Vec<AggregatedLevelDto> = bid_levels.into_values().rev().take(AGG_BOOK_DEPTH).collect();
    let asks: Vec<AggregatedLevelDto> = ask_levels.into_values().take(AGG_BOOK_DEPTH).collect();

    let bid_volume: f64 = bids.iter().map(|level| level.total).sum();
    let ask_volume: f64 = asks.iter().map(|level| level.total).sum();
    let total = bid_volume + ask_volume;
    let imbalance = if total > 0.0 {
        (bid_volume - ask_volume) / total
    } else {
        0.0
    };

    let (bot_bid, bot_ask) = state.bot_quotes();
    let book = AggregatedOrderbookDto {
        bids,
        asks,
        imbalance,
        our_bid: (bot_bid > 0.0).then_some(bot_bid),
        our_ask: (bot_ask > 0.0).then_some(bot_ask),
        timestamp: Utc::now().to_rfc3339(),
    };
    send(out_tx, &WsOut::Orderbook(book));
}

fn emit_second(out_tx: &broadcast::Sender<Arc<Vec<u8>>>, state: &mut AggState) {
    if let Some(mid) = state.agg_mid() {
        state.vol_1h.observe(mid);
    }

    if let Some(signal) = &state.signal {
        let mut dto = SignalDto::from(signal);
        dto.regime_confidence = state.regime.as_ref().map_or(0.0, |regime| regime.confidence);
        send(out_tx, &WsOut::Signal(dto));

        let phase = PhaseSpacePointDto {
            imbalance: signal.ofi,
            momentum: signal.momentum,
            spread_bps: signal.spread_bps,
            regime: state
                .regime
                .as_ref()
                .map_or_else(|| "Ranging".to_string(), |regime| crate::serializers::regime_str(regime.regime)),
            timestamp: signal.timestamp.to_rfc3339(),
        };
        send(out_tx, &WsOut::PhaseSpace(phase));
    }

    if let Some(pnl) = &state.pnl {
        push_series(&mut state.equity, Utc::now().timestamp(), to_f64(pnl.net), EQUITY_CAP);
        let dto = pnl_dto(pnl, tail(&state.equity, EQUITY_WIRE_POINTS));
        send(out_tx, &WsOut::Pnl(dto));
    }

    let venue_stats: Vec<PerExchangeStatDto> = [Venue::Binance, Venue::Coinbase, Venue::Kraken]
        .into_iter()
        .map(|venue| {
            let health = state.health.get(&venue);
            let fills = *state.fills_per_venue.get(&venue).unwrap_or(&0);
            let quotes = *state.quotes_per_venue.get(&venue).unwrap_or(&0);
            #[allow(clippy::cast_precision_loss)]
            let fill_rate_pct = if quotes > 0 {
                (fills as f64 / quotes as f64 * 100.0).min(100.0)
            } else {
                0.0
            };
            // Paper post-only quoting cancels/replaces nearly every cycle.
            #[allow(clippy::cast_precision_loss)]
            let cancel_rate_pct = if quotes > 0 {
                ((quotes.saturating_sub(fills)) as f64 / quotes as f64 * 100.0).max(0.0)
            } else {
                0.0
            };
            PerExchangeStatDto {
                venue: venue_str(venue),
                latency_ms: health.and_then(|snapshot| snapshot.latency_ms).unwrap_or(0.0),
                fill_rate_pct,
                cancel_rate_pct,
                fees_today: *state.fees_today.get(&venue).unwrap_or(&0.0),
                status: health.map_or_else(
                    || "DOWN".to_string(),
                    |snapshot| venue_status_str(snapshot.status),
                ),
            }
        })
        .collect();
    send(out_tx, &WsOut::PerExchange(venue_stats));
}

fn venue_status_str(status: VenueStatus) -> String {
    match status {
        VenueStatus::Connected => "OK".to_string(),
        VenueStatus::Degraded => "DEGRADED".to_string(),
        VenueStatus::Down => "DOWN".to_string(),
    }
}

fn emit_health(
    out_tx: &broadcast::Sender<Arc<Vec<u8>>>,
    state: &mut AggState,
    deps: &ApiDeps,
) {
    let now = Utc::now();
    let latency_of = |venue: Venue| -> f64 {
        state
            .health
            .get(&venue)
            .and_then(|snapshot| snapshot.latency_ms)
            .unwrap_or(0.0)
    };
    push_capped(
        &mut state.latency_history,
        LatencyPointDto {
            timestamp: now.to_rfc3339(),
            binance_ms: latency_of(Venue::Binance),
            coinbase_ms: latency_of(Venue::Coinbase),
            kraken_ms: latency_of(Venue::Kraken),
        },
        LATENCY_HISTORY_CAP,
    );

    #[allow(clippy::cast_sign_loss)]
    let uptime_s = (now - state.started_at).num_seconds().max(0) as u64;

    let mut components = vec![ComponentHealthDto {
        name: "Bot Process".to_string(),
        status: "OK".to_string(),
        detail: format!("Uptime: {}h {}m", uptime_s / 3600, (uptime_s % 3600) / 60),
        latency_ms: None,
    }];
    for venue in [Venue::Binance, Venue::Coinbase, Venue::Kraken] {
        let snapshot = state.health.get(&venue);
        components.push(ComponentHealthDto {
            name: format!("{} WS", venue_str(venue)),
            status: snapshot.map_or_else(|| "DOWN".to_string(), |s| venue_status_str(s.status)),
            detail: snapshot
                .and_then(|s| s.latency_ms)
                .map_or_else(|| "no data".to_string(), |ms| format!("Latency: {ms:.0}ms")),
            latency_ms: snapshot.and_then(|s| s.latency_ms),
        });
    }
    components.push(ComponentHealthDto {
        name: "TimescaleDB".to_string(),
        status: if deps.db_connected.load(std::sync::atomic::Ordering::Relaxed) {
            "OK".to_string()
        } else {
            "DOWN".to_string()
        },
        detail: "persistence writer".to_string(),
        latency_ms: None,
    });
    components.push(ComponentHealthDto {
        name: "Dashboard API".to_string(),
        status: "OK".to_string(),
        detail: "serving".to_string(),
        latency_ms: None,
    });

    let gaps: HashMap<Venue, u32> = [Venue::Binance, Venue::Coinbase, Venue::Kraken]
        .into_iter()
        .map(|venue| (venue, state.gap_events_1h(venue, now)))
        .collect();
    let venues: Vec<VenueHealthDto> = [Venue::Binance, Venue::Coinbase, Venue::Kraken]
        .into_iter()
        .map(|venue| {
            let snapshot = state.health.get(&venue);
            VenueHealthDto {
                venue: venue_str(venue),
                status: snapshot.map_or_else(|| "DOWN".to_string(), |s| venue_status_str(s.status)),
                latency_ms: snapshot.and_then(|s| s.latency_ms).unwrap_or(0.0),
                update_rate_hz: snapshot.and_then(|s| s.update_rate).unwrap_or(0.0),
                gap_events_1h: gaps.get(&venue).copied().unwrap_or(0),
            }
        })
        .collect();

    state.sample_resources(now);
    let resources = state.resources.clone();

    let health = HealthDto {
        components,
        venues,
        latency_history: state.latency_history.iter().cloned().collect(),
        resources: resources.clone(),
        resource_history: state.resource_history.iter().cloned().collect(),
        error_rates: state.error_rates.to_vec(),
        uptime_s,
        symbol: deps.cfg.symbol.clone(),
        timestamp: now.to_rfc3339(),
    };
    send(out_tx, &WsOut::Health(health));
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants is intended
mod tests {
    use super::*;

    #[test]
    fn push_series_overwrites_same_second_and_appends_new() {
        let mut series = VecDeque::new();
        push_series(&mut series, 100, 1.0, 10);
        push_series(&mut series, 100, 2.0, 10);
        push_series(&mut series, 101, 3.0, 10);
        assert_eq!(series.len(), 2);
        assert_eq!(series[0].value, 2.0);
        assert_eq!(series[1].time, 101);
    }

    #[test]
    fn tail_returns_last_n() {
        let d: VecDeque<i32> = (0..10).collect();
        assert_eq!(tail(&d, 3), vec![7, 8, 9]);
        assert_eq!(tail(&d, 50).len(), 10);
    }
}
