//! Wire DTOs matching `dashboard/types/index.ts` (the FROZEN §10.1 contract).
//!
//! The frontend decodes msgpack maps with string keys, money as `f64`, and
//! timestamps as RFC3339 strings — so every DTO here uses `f64`/`String`
//! fields and must be encoded with [`rmp_serde::to_vec_named`] (positional
//! arrays would not match `msgpack-lite`'s object decode).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use crate::halt::HaltInfo;
use shared_core::math::decimal::to_f64;
use shared_core::types::{
    Alert, AlertSeverity, Fill, PnLState, PositionState, Regime, RegimeState, SignalState, Venue,
};

/// Top-level WS message union (§10.1). `#[serde(tag = "type", content =
/// "data")]` produces `{ "type": "...", "data": {...} }` exactly as the
/// frontend's `WsMessage` union expects.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum WsOut {
    Tick(TickDto),
    Fill(FillDto),
    Quote(QuoteDto),
    Regime(RegimeDto),
    Alert(AlertDto),
    Signal(SignalDto),
    Orderbook(AggregatedOrderbookDto),
    Pnl(PnlDto),
    Position(PositionDto),
    Health(HealthDto),
    PhaseSpace(PhaseSpacePointDto),
    PerExchange(Vec<PerExchangeStatDto>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TradeDto {
    pub trade_id: String,
    pub venue: String,
    pub side: String,
    pub size: f64,
    pub price: f64,
    pub timestamp: String,
    pub is_our_fill: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeriesPointDto {
    /// Unix seconds (lightweight-charts time).
    pub time: i64,
    pub value: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TickDto {
    pub trades: Vec<TradeDto>,
    pub mid: f64,
    pub bot_bid: f64,
    pub bot_ask: f64,
    pub cum_delta: f64,
    pub cum_delta_series: Vec<SeriesPointDto>,
    pub vol_band_upper: f64,
    pub vol_band_lower: f64,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FillDto {
    pub fill_id: String,
    pub venue: String,
    pub side: String,
    pub size: f64,
    pub price: f64,
    pub fee: f64,
    pub pnl: Option<f64>,
    pub order_id: String,
    pub timestamp: String,
    /// Aggregated mid when the order was decided (F-05); `None` for old fills.
    pub mid_at_quote: Option<f64>,
    /// Aggregated mid when the fill was seen (F-05); `None` for old fills.
    pub mid_at_fill: Option<f64>,
}

/// Mean markout of one slice (venue x side, `"all"` = not split) at one
/// horizon. Positive = good for us. `GET /api/history/markouts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkoutPointDto {
    /// Venue name, or `"all"`.
    pub venue: String,
    /// `"Buy"`, `"Sell"`, or `"all"`.
    pub side: String,
    pub horizon_s: i32,
    pub mean_bps: f64,
    pub mean_usd: f64,
    /// Number of fills in the mean.
    pub count: i64,
}

/// Markout curve response: every `(venue, side)` combination, including the
/// `all`/`all` total, at each horizon (1, 5, 30, 60 s).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkoutCurveDto {
    pub symbol: String,
    /// RFC3339 start of the window.
    pub since: String,
    /// Distinct fills with at least one markout in the window.
    pub fills: i64,
    pub points: Vec<MarkoutPointDto>,
}

/// Latest result of a research tool (S4), `GET /api/research/{kind}`. The
/// payload is the tool's own JSON; its shape depends on `kind`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResearchResultDto {
    pub kind: String,
    /// RFC3339 time the tool published it.
    pub created_at: String,
    pub payload: serde_json::Value,
}

/// P&L attribution over a window (F-05): `edge_usd + adverse_usd +
/// inventory_usd + fees_usd == net_usd` (fees are negative). `*_bps` are the
/// same parts as basis points of traded notional. `GET /api/history/attribution`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttributionDto {
    pub symbol: String,
    pub since: String,
    pub until: String,
    pub fills: i64,
    /// Fills with a reference mid (edge known).
    pub fills_with_edge: i64,
    /// Fills with a 5 s markout (adverse known).
    pub fills_with_markout: i64,
    pub notional_usd: f64,
    pub edge_usd: f64,
    pub adverse_usd: f64,
    pub inventory_usd: f64,
    pub fees_usd: f64,
    pub net_usd: f64,
    /// Parts in bps of traded notional; `None` when nothing traded.
    pub edge_bps: Option<f64>,
    pub adverse_bps: Option<f64>,
    pub inventory_bps: Option<f64>,
    pub fees_bps: Option<f64>,
    pub net_bps: Option<f64>,
    /// `-adverse / edge`; `None` while edge is not positive.
    pub adverse_share: Option<f64>,
    /// Business goal for `adverse_share` (vision section 1.2).
    pub adverse_share_goal: f64,
    /// Where `net_usd` came from (`"fills+snapshots"`).
    pub net_source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuoteDto {
    pub venue: String,
    pub bid: f64,
    pub ask: f64,
    pub bid_size: f64,
    pub ask_size: f64,
    pub skew_bps: f64,
    pub mid: f64,
    pub spread_bps: f64,
    pub bid_status: String,
    pub ask_status: String,
    pub bid_age_ms: f64,
    pub ask_age_ms: f64,
    pub last_refresh_ms: f64,
    pub stale: bool,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegimeDto {
    pub regime: String,
    pub confidence: f64,
    pub spread_mult: f64,
    pub size_mult: f64,
    pub ranging_prob: f64,
    pub trending_prob: f64,
    pub chaotic_prob: f64,
    pub interval_ms: u64,
    pub quote_mode: String,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PositionDto {
    pub net_eth: f64,
    pub net_usd: f64,
    pub avg_entry: f64,
    pub max_allowed_eth: f64,
    pub utilization_pct: f64,
    /// Fraction of peak equity (`0.05` = 5%), compare with `max_drawdown_pct`.
    pub drawdown_pct: f64,
    pub inventory_skew_bps: f64,
    pub side: String,
    pub delta_1pct: f64,
    pub gamma_1pct: f64,
    pub vega_1pct: f64,
    pub theta_1d: f64,
    pub hedge_ratio: f64,
    pub realized_vol_1h: f64,
    /// Kill switch active: trading is halted (risk-triggered or manual).
    pub halted: bool,
    /// Why trading halted (e.g. daily loss limit); `None` while running.
    pub halt_reason: Option<String>,
    /// RFC3339 time the halt was recorded; `None` while running.
    pub halted_at: Option<String>,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PnlDto {
    pub realized: f64,
    pub unrealized_mid: f64,
    pub fees_paid: f64,
    pub net: f64,
    pub spread_capture: f64,
    pub inventory_risk: f64,
    pub adverse_selection: f64,
    /// Risk-manager daily window P&L (what the daily-loss limit checks).
    pub daily_pnl: Option<f64>,
    pub equity_curve: Vec<SeriesPointDto>,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalDto {
    pub cum_delta: f64,
    pub ofi: f64,
    pub momentum: f64,
    pub vol_accel: f64,
    pub spread_bps: f64,
    pub regime_confidence: f64,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertDto {
    pub id: String,
    pub severity: String,
    pub kind: String,
    pub venue: Option<String>,
    pub message: String,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AggregatedLevelDto {
    pub price: f64,
    pub total: f64,
    pub binance: f64,
    pub coinbase: f64,
    pub kraken: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AggregatedOrderbookDto {
    pub bids: Vec<AggregatedLevelDto>,
    pub asks: Vec<AggregatedLevelDto>,
    pub imbalance: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub our_bid: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub our_ask: Option<f64>,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentHealthDto {
    pub name: String,
    pub status: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VenueHealthDto {
    pub venue: String,
    pub status: String,
    pub latency_ms: f64,
    pub update_rate_hz: f64,
    pub gap_events_1h: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceUsageDto {
    pub cpu_pct: f64,
    pub mem_mb: f64,
    pub mem_max_mb: f64,
    pub net_kbps: f64,
    pub db_queue_depth: u64,
    pub redis_lag_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LatencyPointDto {
    pub timestamp: String,
    pub binance_ms: f64,
    pub coinbase_ms: f64,
    pub kraken_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceHistoryPointDto {
    pub timestamp: String,
    pub resources: ResourceUsageDto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorRateBucketDto {
    pub hour: u32,
    pub venue_error: u32,
    pub stale_data: u32,
    pub reconciliation: u32,
    pub risk_warning: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthDto {
    pub components: Vec<ComponentHealthDto>,
    pub venues: Vec<VenueHealthDto>,
    pub latency_history: Vec<LatencyPointDto>,
    pub resources: ResourceUsageDto,
    pub resource_history: Vec<ResourceHistoryPointDto>,
    pub error_rates: Vec<ErrorRateBucketDto>,
    pub uptime_s: u64,
    /// Active trading pair (e.g. `"ETH/USDT"`).
    pub symbol: String,
    pub timestamp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PerExchangeStatDto {
    pub venue: String,
    pub latency_ms: f64,
    pub fill_rate_pct: f64,
    pub cancel_rate_pct: f64,
    pub fees_today: f64,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhaseSpacePointDto {
    pub imbalance: f64,
    pub momentum: f64,
    pub spread_bps: f64,
    pub regime: String,
    pub timestamp: String,
}

/// Venue name as the frontend `Venue` union expects ("Binance" | ...).
#[must_use]
pub fn venue_str(venue: Venue) -> String {
    match venue {
        Venue::Binance => "Binance".to_string(),
        Venue::Coinbase => "Coinbase".to_string(),
        Venue::Kraken => "Kraken".to_string(),
    }
}

#[must_use]
pub fn regime_str(regime: Regime) -> String {
    match regime {
        Regime::Ranging => "Ranging".to_string(),
        Regime::Trending => "Trending".to_string(),
        Regime::Chaotic => "Chaotic".to_string(),
    }
}

#[must_use]
pub fn severity_str(severity: AlertSeverity) -> String {
    match severity {
        AlertSeverity::Info => "INFO".to_string(),
        AlertSeverity::Warning => "WARNING".to_string(),
        AlertSeverity::Error => "ERROR".to_string(),
        AlertSeverity::Critical => "CRITICAL".to_string(),
    }
}

impl From<&Fill> for FillDto {
    fn from(fill: &Fill) -> Self {
        Self {
            fill_id: fill.fill_id.clone(),
            venue: venue_str(fill.venue),
            side: format!("{:?}", fill.side),
            size: to_f64(fill.size),
            price: to_f64(fill.price),
            fee: to_f64(fill.fee),
            pnl: fill.pnl.map(to_f64),
            order_id: fill.order_id.clone(),
            timestamp: fill.timestamp.to_rfc3339(),
            mid_at_quote: fill.mid_at_quote.map(to_f64),
            mid_at_fill: fill.mid_at_fill.map(to_f64),
        }
    }
}

impl From<&SignalState> for SignalDto {
    fn from(signal: &SignalState) -> Self {
        Self {
            cum_delta: signal.cum_delta,
            ofi: signal.ofi,
            momentum: signal.momentum,
            vol_accel: signal.vol_accel,
            spread_bps: signal.spread_bps,
            regime_confidence: 0.0, // enriched by the aggregator
            timestamp: signal.timestamp.to_rfc3339(),
        }
    }
}

impl From<&Alert> for AlertDto {
    fn from(alert: &Alert) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            severity: severity_str(alert.severity),
            kind: format!("{:?}", alert.kind),
            venue: alert.venue.map(venue_str),
            message: alert.message.clone(),
            timestamp: alert.timestamp.to_rfc3339(),
        }
    }
}

/// Builds the rich [`RegimeDto`] from the engine's [`RegimeState`]:
/// rule-based classification yields only (regime, confidence), so the
/// per-regime probabilities are derived as `current = confidence`, others
/// split the remainder evenly (documented MVP approximation).
#[must_use]
pub fn regime_dto(state: &RegimeState, interval_ms: u64) -> RegimeDto {
    let rest = ((1.0 - state.confidence) / 2.0).max(0.0);
    let (ranging_prob, trending_prob, chaotic_prob) = match state.regime {
        Regime::Ranging => (state.confidence, rest, rest),
        Regime::Trending => (rest, state.confidence, rest),
        Regime::Chaotic => (rest, rest, state.confidence),
    };
    RegimeDto {
        regime: regime_str(state.regime),
        confidence: state.confidence,
        spread_mult: state.spread_mult,
        size_mult: state.size_mult,
        ranging_prob,
        trending_prob,
        chaotic_prob,
        interval_ms,
        quote_mode: "NORMAL".to_string(),
        timestamp: state.timestamp.to_rfc3339(),
    }
}

/// Builds the rich [`PositionDto`]. Greeks are MVP linear approximations of
/// a spot position (delta-1 instrument): `delta_1pct = net_usd * 0.01`,
/// gamma/vega/theta ~ 0 for spot.
#[must_use]
pub fn position_dto(
    state: &PositionState,
    inventory_skew_bps: f64,
    realized_vol_1h_pct: f64,
    halted: bool,
    halt: Option<&HaltInfo>,
) -> PositionDto {
    let net_eth = to_f64(state.net_eth);
    let net_usd = to_f64(state.net_usd);
    let max_eth = to_f64(state.max_allowed_eth);
    let side = if net_eth > 0.0 {
        "LONG"
    } else if net_eth < 0.0 {
        "SHORT"
    } else {
        "FLAT"
    };
    let hedge_ratio = if max_eth > 0.0 { -net_eth / max_eth } else { 0.0 };
    PositionDto {
        net_eth,
        net_usd,
        avg_entry: to_f64(state.avg_entry),
        max_allowed_eth: max_eth,
        utilization_pct: state.utilization_pct,
        drawdown_pct: state.drawdown_pct,
        inventory_skew_bps,
        side: side.to_string(),
        delta_1pct: net_usd * 0.01,
        gamma_1pct: 0.0,
        vega_1pct: 0.0,
        theta_1d: 0.0,
        hedge_ratio,
        realized_vol_1h: realized_vol_1h_pct,
        halted,
        halt_reason: halted.then(|| halt.map_or_else(|| "kill switch triggered".to_string(), |h| h.reason.clone())),
        halted_at: halt.filter(|_| halted).map(|h| h.at.to_rfc3339()),
        timestamp: state.timestamp.to_rfc3339(),
    }
}

/// Builds [`PnlDto`] from the engine's [`PnLState`] plus the aggregator's
/// rolling equity curve.
#[must_use]
pub fn pnl_dto(state: &PnLState, equity_curve: Vec<SeriesPointDto>) -> PnlDto {
    PnlDto {
        realized: to_f64(state.realized),
        unrealized_mid: to_f64(state.unrealized_mid),
        fees_paid: to_f64(state.fees_paid),
        net: to_f64(state.net),
        spread_capture: to_f64(state.spread_capture),
        inventory_risk: to_f64(state.inventory_risk),
        adverse_selection: to_f64(state.adverse_selection),
        daily_pnl: state.daily_pnl.map(to_f64),
        equity_curve,
        timestamp: state.timestamp.to_rfc3339(),
    }
}

// ---------------------------------------------------------------------------
// S5 Polymarket paper rewards maker (`pm_bot`, :8082). Mirrors the `Pm*`
// types in dashboard/types/index.ts. Prices are YES probabilities, sizes are
// shares, money is USD; inventory > 0 = long YES, < 0 = long NO.
// ---------------------------------------------------------------------------

/// `pm_bot` WS message union, `{ "type": "pm_state" | "pm_fill" | "pm_event", "data": ... }`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum PmWsOut {
    PmState(PmStateDto),
    PmFill(PmFillDto),
    PmEvent(PmEventDto),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PmLevelDto {
    pub price: f64,
    pub size: f64,
}

/// One of our paper quotes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PmQuoteDto {
    pub price: f64,
    /// Remaining size (shares).
    pub size: f64,
    /// Displayed size ahead of us in the queue.
    pub ahead: f64,
    /// `false` while the placement latency runs.
    pub live: bool,
}

/// A market we make.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PmMarketDto {
    pub condition_id: String,
    pub question: String,
    pub slug: String,
    pub outcome_yes: String,
    pub outcome_no: String,
    pub end_date: Option<String>,
    pub pool_per_day: f64,
    pub min_size: f64,
    pub max_spread_c: f64,
    pub tick: f64,
    /// `quoting` | `one_sided` | `pulled`.
    pub state: String,
    pub pull_reason: Option<String>,
    pub mid: Option<f64>,
    /// Size-cutoff-adjusted mid used by the rewards scoring.
    pub adj_mid: Option<f64>,
    pub best_bid: Option<f64>,
    pub best_ask: Option<f64>,
    /// YES book, best first (top 10).
    pub bids: Vec<PmLevelDto>,
    pub asks: Vec<PmLevelDto>,
    pub our_bid: Option<PmQuoteDto>,
    pub our_ask: Option<PmQuoteDto>,
    pub inventory: f64,
    pub yes_shares: f64,
    pub no_shares: f64,
    pub cash: f64,
    /// cash + inventory x mid.
    pub trade_pnl: f64,
    /// Loss if the position resolves against us (marked at the mid).
    pub worst_loss: f64,
    pub rewards_usd: f64,
    pub last_share: f64,
    pub mean_share: f64,
    /// pool x mean share.
    pub reward_rate_day: f64,
    pub samples: u64,
    pub fills: u64,
    pub prints: u64,
    pub last_print: Option<String>,
}

/// A market the selector scored.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PmCandidateDto {
    pub condition_id: String,
    pub question: String,
    pub pool_per_day: f64,
    pub price: f64,
    pub end_date: Option<String>,
    pub est_share: Option<f64>,
    pub est_reward_day: Option<f64>,
    pub selected: bool,
    pub reject: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PmTotalsDto {
    pub rewards_usd: f64,
    pub trade_pnl: f64,
    pub net: f64,
    pub worst_loss: f64,
    pub reward_rate_day: f64,
    /// Cash tied up by our resting quotes (bid p x size + ask (1 - p) x size).
    pub capital_usd: f64,
    pub fills: u64,
    pub markets_quoting: u64,
}

/// Full `pm_bot` state, sent once a second and served by `GET /api/pm/state`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PmStateDto {
    pub run_id: String,
    pub started_at: String,
    pub timestamp: String,
    pub ws_connected: bool,
    pub last_selection: Option<String>,
    pub markets: Vec<PmMarketDto>,
    pub candidates: Vec<PmCandidateDto>,
    pub totals: PmTotalsDto,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PmFillDto {
    pub timestamp: String,
    pub condition_id: String,
    pub question: String,
    /// `bid` = bought YES, `ask` = sold YES (bought NO).
    pub side: String,
    pub price: f64,
    pub size: f64,
    pub through: bool,
    pub mid: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PmEventDto {
    pub timestamp: String,
    pub condition_id: String,
    pub question: String,
    /// `jump` | `print_burst` | `pulled` | `resumed` | `selected` | `deselected` | `ws` ...
    pub kind: String,
    pub detail: String,
}

/// Per-minute totals of a run, `GET /api/pm/pnl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PmPnlPointDto {
    /// Unix seconds.
    pub time: i64,
    pub rewards_usd: f64,
    pub trade_pnl: f64,
    pub net: f64,
    pub worst_loss: f64,
}

// ---------------------------------------------------------------------------
// S6-ARB live arbitrage monitor (`arb_bot`, :8083). Mirrors the `Arb*` types
// in dashboard/types/index.ts. Edges in bps of the reference mid, money USD,
// times RFC3339 (history points: unix seconds). Paper: nothing is traded.
// ---------------------------------------------------------------------------

/// `arb_bot` WS message union, `{ "type": "arb_state" | "arb_trade", "data": ... }`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum ArbWsOut {
    ArbState(ArbStateDto),
    ArbTrade(ArbTradeDto),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArbFeeDto {
    pub venue: String,
    pub taker_bps: f64,
}

/// The cost model in force (shown on the page next to every number).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ArbConfigDto {
    pub size_usd: f64,
    pub tri_size_usd: f64,
    pub latency_ms: f64,
    pub tick_ms: f64,
    pub haircut_fixed_bps: f64,
    pub haircut_z: f64,
    pub trade_threshold_bps: f64,
    pub zero_fee_threshold_bps: f64,
    pub taker: Vec<ArbFeeDto>,
    pub carry_rt_cost_bps: f64,
    pub carry_hold_days: f64,
    pub carry_leverage: f64,
}

/// Top of one venue book.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArbBookDto {
    pub symbol: String,
    pub venue: String,
    pub bid: Option<f64>,
    pub ask: Option<f64>,
    pub bid_size: Option<f64>,
    pub ask_size: Option<f64>,
    pub spread_bps: Option<f64>,
    /// Since the last book update (local receive time).
    pub age_ms: Option<i64>,
    pub fresh: bool,
    pub updates: u64,
    /// EWMA sigma of the mid per tick, bps.
    pub sigma_tick_bps: f64,
}

/// One route: `cross` (buy on `buy`, sell on `sell`) or `tri` (a cycle on one
/// venue, `buy` = `sell` = venue, `symbol` = the cycle).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArbRouteDto {
    pub kind: String,
    pub key: String,
    pub symbol: String,
    pub buy: String,
    pub sell: String,
    /// Live edge (None while a book is stale / missing).
    pub raw_top_bps: Option<f64>,
    pub gross_bps: Option<f64>,
    pub fees_bps: f64,
    pub haircut_bps: Option<f64>,
    pub net_bps: Option<f64>,
    pub zero_fee_bps: Option<f64>,
    /// Notional both books can fill at the chosen size.
    pub exec_usd: Option<f64>,
    /// Since start.
    pub ticks: u64,
    pub pos_share_pct: f64,
    pub zero_pos_share_pct: f64,
    pub episodes: u64,
    pub zero_episodes: u64,
    pub usd_per_h: f64,
    pub zero_usd_per_h: f64,
    pub best_net_bps: Option<f64>,
    pub best_zero_bps: Option<f64>,
    /// Ticks per bin of the zero-fee edge, edges in `ArbStateDto::hist_edges`.
    pub hist: Vec<u64>,
}

/// Funding / basis of one perp.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArbFundingDto {
    pub venue: String,
    pub coin: String,
    pub predicted_bps: Option<f64>,
    pub last_bps: Option<f64>,
    pub interval_h: f64,
    pub predicted_apr_pct: Option<f64>,
    pub avg7d_apr_pct: Option<f64>,
    pub avg30d_apr_pct: Option<f64>,
    pub neg_share_30d_pct: Option<f64>,
    pub mark: Option<f64>,
    pub index: Option<f64>,
    pub basis_bps: Option<f64>,
    pub next_funding: Option<String>,
    /// Long spot + short perp, net of the round trip over the holding horizon, on capital.
    pub carry_now_apr_pct: Option<f64>,
    pub carry_30d_apr_pct: Option<f64>,
    pub updated: Option<String>,
    pub error: Option<String>,
}

/// A closed positive episode (opportunity feed).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArbOppDto {
    pub kind: String,
    pub key: String,
    /// `retail` | `zero_fee`.
    pub fee_case: String,
    pub start: String,
    pub duration_ms: i64,
    pub first_bps: f64,
    pub peak_bps: f64,
    pub notional_usd: f64,
}

/// A paper would-trade: signalled at `timestamp`, re-priced `delay_ms` later.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArbTradeDto {
    pub id: u64,
    pub timestamp: String,
    pub kind: String,
    pub key: String,
    pub fee_case: String,
    pub notional_usd: f64,
    pub signal_gross_bps: f64,
    /// Edge the signal fired on (net of fees + haircut, or zero-fee edge).
    pub signal_edge_bps: f64,
    pub outcome_gross_bps: Option<f64>,
    /// Outcome net of the fee case's fees (no haircut: this is the realised price).
    pub outcome_net_bps: Option<f64>,
    pub pnl_usd: Option<f64>,
    pub delay_ms: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ArbTotalsDto {
    pub trades_retail: u64,
    pub wins_retail: u64,
    pub pnl_retail_usd: f64,
    pub trades_zero: u64,
    pub wins_zero: u64,
    pub pnl_zero_usd: f64,
    /// Mean (signal gross - outcome gross) of zero-fee would-trades: what latency costs.
    pub decay_zero_bps: Option<f64>,
}

/// Full `arb_bot` state, sent once a second and served by `GET /api/arb/state`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ArbStateDto {
    pub run_id: String,
    pub started_at: String,
    pub timestamp: String,
    pub paper: bool,
    pub config: ArbConfigDto,
    pub books: Vec<ArbBookDto>,
    pub routes: Vec<ArbRouteDto>,
    pub funding: Vec<ArbFundingDto>,
    pub opps: Vec<ArbOppDto>,
    pub totals: ArbTotalsDto,
    pub hist_edges: Vec<f64>,
}

/// One settled funding print, `GET /api/arb/funding_history`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArbFundingPrintDto {
    pub venue: String,
    pub coin: String,
    /// Unix seconds.
    pub time: i64,
    pub rate_bps: f64,
    pub apr_pct: f64,
}

/// One basis / predicted funding snapshot, `GET /api/arb/basis_history`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArbBasisPointDto {
    pub venue: String,
    pub coin: String,
    /// Unix seconds.
    pub time: i64,
    pub basis_bps: Option<f64>,
    pub predicted_apr_pct: Option<f64>,
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;

    #[test]
    fn ws_out_encodes_tagged_msgpack_map() {
        let msg = WsOut::Signal(SignalDto {
            cum_delta: 1.0,
            ofi: 0.5,
            momentum: -0.2,
            vol_accel: 0.0,
            spread_bps: 17.0,
            regime_confidence: 0.64,
            timestamp: "2026-06-13T00:00:00Z".to_string(),
        });
        let bytes = rmp_serde::to_vec_named(&msg).expect("encode");
        let value: rmp_serde::decode::Error = match rmp_serde::from_slice::<serde_json::Value>(&bytes) {
            Ok(v) => {
                assert_eq!(v["type"], "signal");
                assert_eq!(v["data"]["spread_bps"], 17.0);
                return;
            }
            Err(e) => e,
        };
        panic!("decode failed: {value}");
    }

    #[test]
    fn position_dto_carries_drawdown() {
        let state = PositionState {
            drawdown_pct: 0.0123,
            ..PositionState::default()
        };
        let dto = position_dto(&state, 0.0, 0.0, false, None);
        assert_eq!(dto.drawdown_pct, 0.0123);
        let bytes = rmp_serde::to_vec_named(&WsOut::Position(dto)).expect("encode");
        let v: serde_json::Value = rmp_serde::from_slice(&bytes).expect("decode");
        assert_eq!(v["data"]["drawdown_pct"], 0.0123);
    }

    #[test]
    fn position_dto_publishes_halt_reason_and_time() {
        let info = HaltInfo {
            reason: "daily loss limit".to_string(),
            at: chrono::Utc::now(),
        };
        let dto = position_dto(&PositionState::default(), 0.0, 0.0, true, Some(&info));
        let bytes = rmp_serde::to_vec_named(&WsOut::Position(dto)).expect("encode");
        let v: serde_json::Value = rmp_serde::from_slice(&bytes).expect("decode");
        assert_eq!(v["data"]["halted"], true);
        assert_eq!(v["data"]["halt_reason"], "daily loss limit");
        assert_eq!(v["data"]["halted_at"], info.at.to_rfc3339());
    }

    #[test]
    fn position_dto_halted_without_recorded_reason_has_fallback() {
        let dto = position_dto(&PositionState::default(), 0.0, 0.0, true, None);
        assert!(dto.halted);
        assert_eq!(dto.halt_reason.as_deref(), Some("kill switch triggered"));
        assert!(dto.halted_at.is_none());
    }

    #[test]
    fn position_dto_running_has_no_halt_fields() {
        let info = HaltInfo {
            reason: "stale".to_string(),
            at: chrono::Utc::now(),
        };
        let dto = position_dto(&PositionState::default(), 0.0, 0.0, false, Some(&info));
        assert!(!dto.halted);
        assert!(dto.halt_reason.is_none() && dto.halted_at.is_none());
    }

    #[test]
    fn phase_space_variant_uses_snake_case_tag() {
        let msg = WsOut::PhaseSpace(PhaseSpacePointDto {
            imbalance: 0.1,
            momentum: 0.2,
            spread_bps: 12.0,
            regime: "Ranging".to_string(),
            timestamp: "2026-06-13T00:00:00Z".to_string(),
        });
        let bytes = rmp_serde::to_vec_named(&msg).expect("encode");
        let v: serde_json::Value = rmp_serde::from_slice(&bytes).expect("decode");
        assert_eq!(v["type"], "phase_space");
    }
}

// ---------------------------------------------------------------------------
// S6 screener (`screener`, :8084, ADR-S6). Mirrored in dashboard/types/index.ts
// (`Scr*`). Spreads / edge / markout / net are bps; money is USDT. `None` = no
// data (e.g. no fills whose horizon ended inside the window).
// ---------------------------------------------------------------------------

/// One coin of the ranking (rolling window or one UTC day).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScrRowDto {
    pub venue: String,
    pub symbol: String,
    pub base: String,
    /// UTC day (YYYY-MM-DD) for daily rows, `None` for rolling windows.
    pub day: Option<String>,
    pub listed_at: Option<String>,
    pub age_days: Option<f64>,
    pub vol_24h_usd: Option<f64>,
    pub change_24h_pct: Option<f64>,
    pub last_price: Option<f64>,
    /// Sampling windows aggregated and their total length.
    pub windows: i32,
    pub sampled_s: f64,
    pub n_trades: i64,
    pub trades_per_h: f64,
    pub volume_usd: f64,
    pub spread_med_bps: Option<f64>,
    pub depth10_usd: Option<f64>,
    pub depth50_usd: Option<f64>,
    pub vol_1h_bps: Option<f64>,
    /// Simulated passive touch fills ($ quote per side).
    pub n_fills: i64,
    pub fill_usd: f64,
    pub edge_bps: Option<f64>,
    pub mk5_bps: Option<f64>,
    pub mk30_bps: Option<f64>,
    pub fee_bps: Option<f64>,
    /// edge + markout - maker fee.
    pub net5_bps: Option<f64>,
    pub net30_bps: Option<f64>,
    /// Fill notional per sampled hour x 24 x net5.
    pub est_day_usd: Option<f64>,
    pub lost_windows: i32,
    pub last_ts: Option<String>,
}

/// `GET /api/scr/ranking`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScrRankingDto {
    /// 1h | 6h | 24h | day
    pub window: String,
    pub date: Option<String>,
    pub generated_at: String,
    pub rows: Vec<ScrRowDto>,
}

/// One sampled window of a coin (drill-down series).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScrPointDto {
    /// Window end, unix seconds.
    pub time: i64,
    pub window_s: f64,
    pub n_trades: i32,
    pub volume_usd: f64,
    pub spread_med_bps: Option<f64>,
    pub depth10_usd: Option<f64>,
    pub depth50_usd: Option<f64>,
    pub vol_1h_bps: Option<f64>,
    pub n_fills: i32,
    pub fill_usd: f64,
    pub edge_bps: Option<f64>,
    pub mk5_bps: Option<f64>,
    pub mk30_bps: Option<f64>,
    pub net5_bps: Option<f64>,
    pub net30_bps: Option<f64>,
    pub trades_lost: bool,
}

/// `GET /api/scr/coin`: windows + daily rows of one coin.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScrCoinDto {
    pub venue: String,
    pub symbol: String,
    pub listed_at: Option<String>,
    pub listed_src: Option<String>,
    pub first_seen: Option<String>,
    pub maker_fee_bps: Option<f64>,
    pub vol_24h_usd: Option<f64>,
    pub samples: Vec<ScrPointDto>,
    pub daily: Vec<ScrRowDto>,
}

/// `GET /api/scr/listings`: recently listed coins with last-7-day metrics.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScrListingDto {
    pub venue: String,
    pub symbol: String,
    pub listed_at: Option<String>,
    pub listed_src: Option<String>,
    pub age_days: Option<f64>,
    pub vol_24h_usd: Option<f64>,
    pub change_24h_pct: Option<f64>,
    pub windows: i32,
    pub n_fills: i64,
    pub spread_med_bps: Option<f64>,
    pub mk5_bps: Option<f64>,
    pub net5_bps: Option<f64>,
}

/// A coin being sampled right now.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScrSlotDto {
    pub symbol: String,
    pub started_at: String,
    pub n_books: u32,
    pub n_trades: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScrVenueStatusDto {
    pub venue: String,
    pub universe: u32,
    pub candidates: u32,
    pub new_listings: u32,
    pub active: Vec<ScrSlotDto>,
    pub samples_done: u64,
    pub errors: u64,
    pub last_error: Option<String>,
    /// Venue clock minus host clock, ms.
    pub clock_offset_ms: Option<i64>,
    pub backoff_until: Option<String>,
    pub last_universe: Option<String>,
    pub default_fee_bps: f64,
}

/// `GET /api/scr/status`: the collector's live state.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScrStatusDto {
    pub run_id: String,
    pub started_at: String,
    pub timestamp: String,
    pub window_s: u64,
    pub quote_usd: f64,
    pub venues: Vec<ScrVenueStatusDto>,
}

// ---------------------------------------------------------------------------
// F1 platform data layer (`platform`, :8085). Mirrors the `Pf*` types in
// dashboard/types/index.ts. Public market data only: nothing is traded.
// Money USD, spreads / fees / funding in bps, times RFC3339.
// ---------------------------------------------------------------------------

/// `platform` WS message union, `{ "type": "pf_state", "data": ... }`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum PfWsOut {
    PfState(PfStateDto),
}

/// One catalog instrument (`platform_instruments` row).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PfInstrumentDto {
    pub venue: String,
    pub symbol: String,
    /// spot | perp
    pub kind: String,
    pub base: String,
    pub quote: String,
    pub status: String,
    pub tick_size: String,
    pub contract_size: String,
    pub funding_interval_h: Option<u32>,
    /// Per-pair maker fee where the venue publishes one (Gate, MEXC).
    pub maker_fee_bps: Option<f64>,
    pub vol_24h_usd: Option<f64>,
    pub median_spread_bps: Option<f64>,
    pub depth_10bps_usd: Option<f64>,
    pub depth_50bps_usd: Option<f64>,
    pub oi_usd: Option<f64>,
    /// T1 | T2 | T3, null without volume.
    pub class: Option<String>,
    /// full | bbo | off
    pub record_mode: String,
}

/// Instrument counts of one venue.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PfVenueCountDto {
    pub venue: String,
    pub instruments: u32,
    pub t1: u32,
    pub t2: u32,
    pub t3: u32,
    pub full: u32,
    pub bbo: u32,
    /// Error of the last refresh (the venue keeps its previous rows).
    pub error: Option<String>,
}

/// `GET /api/pf/catalog`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PfCatalogDto {
    pub refreshed_at: Option<String>,
    pub refresh_min: u64,
    pub venues: Vec<PfVenueCountDto>,
    /// Matching rows, best 24 h volume first (after the query's filter / limit).
    pub rows: Vec<PfInstrumentDto>,
    /// Rows matching the filter before the limit.
    pub total: u32,
}

/// Health of one (venue, stream), see `bot_core::platform::dq`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PfStreamDto {
    pub venue: String,
    pub stream: String,
    pub rows_per_min: u64,
    pub last_age_s: Option<f64>,
    pub gaps: u64,
    pub last_gap: Option<String>,
    /// Venue clock minus host clock, ms.
    pub clock_offset_ms: Option<i64>,
}

/// Latest funding / mark / OI of one recorded perp.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PfFundingDto {
    pub venue: String,
    pub symbol: String,
    /// Current (predicted) rate per interval, bps.
    pub rate_bps: Option<f64>,
    /// Rate annualised from the funding interval, percent.
    pub apr_pct: Option<f64>,
    pub next_funding: Option<String>,
    pub mark: Option<f64>,
    pub index: Option<f64>,
    /// (mark - index) / index, bps.
    pub basis_bps: Option<f64>,
    pub oi_usd: Option<f64>,
}

/// One forced liquidation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PfLiquidationDto {
    pub time: String,
    pub venue: String,
    pub symbol: String,
    /// Side of the liquidation ORDER: `sell` = a long was liquidated.
    pub side: String,
    pub price: f64,
    pub qty: f64,
    pub usd: f64,
}

/// Rolling liquidation totals of one venue (since start, capped window).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PfLiqTotalDto {
    pub venue: String,
    pub count: u64,
    pub long_usd: f64,
    pub short_usd: f64,
}

/// Recorder counters.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PfRecorderDto {
    pub db: bool,
    pub full_instruments: u32,
    pub bbo_instruments: u32,
    pub events_total: u64,
    pub events_per_s: f64,
}

/// `pf_state` (1 Hz) and `GET /api/pf/state`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PfStateDto {
    pub run_id: String,
    pub started_at: String,
    pub timestamp: String,
    pub public_data_only: bool,
    pub recorder: PfRecorderDto,
    pub streams: Vec<PfStreamDto>,
    pub funding: Vec<PfFundingDto>,
    /// Newest first.
    pub liquidations: Vec<PfLiquidationDto>,
    pub liq_totals: Vec<PfLiqTotalDto>,
}

/// One fee tier x symbol group (`GET /api/pf/fees`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PfFeeDto {
    pub venue: String,
    pub tier: String,
    /// Symbol group (`default` = every symbol not listed elsewhere).
    pub group: String,
    /// Symbols of the group (empty for `default`).
    pub symbols: Vec<String>,
    pub maker_bps: f64,
    pub taker_bps: f64,
    pub requirement: Option<String>,
    pub what_if: bool,
    pub checked: String,
    pub source: String,
}

// ------------------------------------------------------------------ terminal (F2, :8086)
// Manual paper trading terminal (BLUEPRINT ADR-P7). Mirrors `Tm*` in dashboard/types/index.ts.
// Prices / sizes are f64 for display; order commands carry decimal strings (parsed exactly server-side).

/// A tradable instrument of the terminal.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmInstrumentDto {
    pub symbol: String,
    pub venue: String,
    pub base: String,
    pub quote: String,
    /// Exact grid as decimal strings (the UI rounds with them).
    pub tick: String,
    pub lot: String,
    pub min_notional: Option<f64>,
    pub contract_size: f64,
    pub max_leverage: f64,
    /// Distance of the stop the server sets when an order brings none (0.003 =
    /// 0.3 %); `None`: stops are not mandatory (TERM-01).
    pub default_stop_pct: Option<f64>,
}

/// Top-N book frame (bids descending, asks ascending), `[price, size]` pairs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmBookDto {
    pub symbol: String,
    pub ts: i64,
    pub bids: Vec<(f64, f64)>,
    pub asks: Vec<(f64, f64)>,
}

/// Deep-book ladder frame (F2-06): rows at `bucket` = `step` x tick,
/// `[price, size, since_ms]`; bids descending, asks ascending. `full` frames
/// replace the client copy; delta frames carry changed rows and removals
/// (`size` 0). `synced` false = the local book is resyncing (show `tm_book`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmDepthDto {
    pub symbol: String,
    pub ts: i64,
    pub step: u32,
    pub bucket: f64,
    pub full: bool,
    pub synced: bool,
    pub bids: Vec<(f64, f64, i64)>,
    pub asks: Vec<(f64, f64, i64)>,
}

/// One cluster-search hit (F2-11).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmClusterDto {
    /// Bar open, ms.
    pub t: i64,
    pub o: f64,
    pub c: f64,
    pub v: f64,
    pub d: f64,
}

/// `GET /api/tm/clusters` answer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmClustersDto {
    pub symbol: String,
    pub bar: String,
    pub days: u32,
    pub metric: String,
    pub top: u32,
    /// Metric value at the top-X % rank.
    pub threshold: f64,
    /// Bars in the lookback.
    pub scanned: u64,
    /// Newest first (at most 500).
    pub hits: Vec<TmClusterDto>,
}

/// One density row (F2-07).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmDensLvlDto {
    /// Ladder row price (at the frame's step).
    pub p: f64,
    pub s: f64,
    pub bid: bool,
    pub huge: bool,
    /// Resting since, ms.
    pub since: i64,
    /// Separate times price traded into it.
    pub touches: u32,
}

/// Densities on the ladder, 2 Hz (F2-07).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmDensityDto {
    pub symbol: String,
    pub ts: i64,
    pub step: u32,
    /// `median` / `volume` / `manual`.
    pub mode: String,
    pub big: f64,
    pub huge: f64,
    pub median: f64,
    /// Traded volume per minute (5-min average).
    pub vol_min: f64,
    pub levels: Vec<TmDensLvlDto>,
}

/// Iceberg suspect at an exact price (F2-07).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmIcebergDto {
    pub symbol: String,
    pub ts: i64,
    pub p: f64,
    /// Resting side: `true` = bid absorbing sells.
    pub bid: bool,
    pub traded: f64,
    pub shown: f64,
    pub refills: u32,
}

/// One candle of `GET /api/tm/klines` (venue public klines, F2-05).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmKlineDto {
    /// Open time, ms.
    pub t: i64,
    pub o: f64,
    pub h: f64,
    pub l: f64,
    pub c: f64,
    /// Base-asset volume.
    pub v: f64,
}

/// One price cell of a footprint bar / profile (F2-08).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmFpCellDto {
    /// Bucket price (lower edge).
    pub p: f64,
    /// Sell-aggressor volume (on the bid).
    pub b: f64,
    /// Buy-aggressor volume (on the ask).
    pub a: f64,
    /// Imbalance: 1 buy, -1 sell, 2 / -2 stacked buy / sell, 0 none.
    pub imb: i8,
}

/// One footprint bar of `GET /api/tm/footprint`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmFpBarDto {
    /// Open time (time bars: bucket start), ms.
    pub t: i64,
    /// Last print time, ms.
    pub te: i64,
    pub o: f64,
    pub h: f64,
    pub l: f64,
    pub c: f64,
    pub v: f64,
    /// Delta (ask - bid volume).
    pub d: f64,
    /// CVD at the bar's close.
    pub cvd: f64,
    /// Open interest at the bar's close (last sample at or before it), when known.
    pub oi: Option<f64>,
    pub n: u32,
    pub poc: f64,
    pub va_lo: f64,
    pub va_hi: f64,
    pub cells: Vec<TmFpCellDto>,
}

/// `GET /api/tm/footprint` answer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmFootprintDto {
    pub symbol: String,
    /// Bar spec as asked (`1m`, `t500`, `r20`).
    pub bar: String,
    /// Price bucket.
    pub step: f64,
    /// Window, ms.
    pub from: i64,
    pub to: i64,
    /// Prints used; `source` = `recorded+live` / `recorded` / `rest+live` / `rest` (venue aggTrades) / `live` / `none`,
    /// plus ` (partial)` while REST history of the window is missing.
    pub prints: u64,
    pub source: String,
    pub bars: Vec<TmFpBarDto>,
}

/// `GET /api/tm/profile` answer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmProfileDto {
    pub symbol: String,
    pub step: f64,
    pub from: i64,
    pub to: i64,
    pub prints: u64,
    pub source: String,
    pub v: f64,
    pub d: f64,
    pub poc: f64,
    pub va_lo: f64,
    pub va_hi: f64,
    pub levels: Vec<TmFpCellDto>,
}

/// One print.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmTradeDto {
    pub ts: i64,
    pub price: f64,
    pub qty: f64,
    /// Aggressor side, "BUY" | "SELL".
    pub side: String,
    /// `true` for a forced liquidation order (not a regular print).
    pub liq: bool,
}

/// Prints batched per 50 ms.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmTradesDto {
    pub symbol: String,
    pub trades: Vec<TmTradeDto>,
}

/// Perp context of one symbol (1 Hz).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmMarketDto {
    pub symbol: String,
    pub ts: i64,
    pub mark: Option<f64>,
    pub index: Option<f64>,
    /// Predicted funding rate per interval (fraction).
    pub funding_rate: Option<f64>,
    pub next_funding: Option<i64>,
    /// Open interest in venue units.
    pub oi: Option<f64>,
    pub last: Option<f64>,
}

/// An order as the terminal shows it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmOrderDto {
    pub client_id: String,
    pub symbol: String,
    pub side: String,
    /// `limit` | `market` | `stop_market` | `stop_limit`
    pub kind: String,
    pub price: Option<f64>,
    pub trigger: Option<f64>,
    pub qty: f64,
    pub filled: f64,
    pub avg_price: Option<f64>,
    /// `pending` | `open` | `partially_filled` | `filled` | `cancelled` | `rejected`
    pub status: String,
    /// `gtc` | `ioc` | `fok` | `post_only`
    pub tif: String,
    pub reduce_only: bool,
    pub queue_ahead: Option<f64>,
    pub reason: Option<String>,
    pub created: i64,
    pub updated: i64,
    /// The stop that protects a position: it cannot be cancelled (TERM-01).
    pub protective: bool,
    /// Stop price the position gets once this order fills; `None`: the default.
    pub stop: Option<f64>,
    /// A stop-limit order that reached its trigger and is a limit order now.
    pub triggered: bool,
}

/// A position with its valuation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmPositionDto {
    pub symbol: String,
    /// Signed: > 0 long.
    pub qty: f64,
    pub avg_entry: f64,
    pub mark: Option<f64>,
    pub unrealized: f64,
    pub realized: f64,
    pub fees: f64,
    pub funding: f64,
    pub notional: f64,
    /// Trigger of the protecting stop.
    pub stop: Option<f64>,
    /// What the owner should know about the stop, e.g. that it was missing after a restart.
    pub stop_note: Option<String>,
}

/// Daily lock.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmLockDto {
    pub at: i64,
    pub reason: String,
    pub until: i64,
}

/// Paper account (on change + 1 Hz).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmAccountDto {
    pub account: String,
    pub deposit: f64,
    pub fee_tier: String,
    pub balance: f64,
    pub unrealized: f64,
    pub equity: f64,
    /// UTC day `YYYY-MM-DD`.
    pub day: String,
    pub day_start_equity: f64,
    pub daily_pnl: f64,
    /// Positive quote amount whose loss locks trading.
    pub daily_loss_limit: f64,
    /// Daily profit that locks trading (configured profit lock), else `None`.
    pub daily_profit_lock: Option<f64>,
    pub lock: Option<TmLockDto>,
    pub killed: bool,
    pub positions: Vec<TmPositionDto>,
    pub open_orders: Vec<TmOrderDto>,
    /// Symbols the terminal streams now.
    pub watched: Vec<String>,
}

/// An execution event.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmExecDto {
    pub ts: i64,
    pub client_id: String,
    pub symbol: String,
    pub side: String,
    /// "ack" | "reject" | "fill" | "cancelled" | "triggered"
    pub kind: String,
    pub price: Option<f64>,
    pub qty: Option<f64>,
    /// "maker" | "taker" for fills.
    pub role: Option<String>,
    pub fee: Option<f64>,
    pub remaining: Option<f64>,
    pub reason: Option<String>,
}

/// A stored fill.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmFillDto {
    pub ts: i64,
    pub client_id: String,
    pub symbol: String,
    pub side: String,
    pub price: f64,
    pub qty: f64,
    pub role: String,
    pub fee: f64,
}

/// Reply to an order command. `ok = false` with `reason` when refused
/// (validation or risk gate); `replayed = true` when the client id was seen.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmOrderResultDto {
    pub ok: bool,
    pub reason: Option<String>,
    pub replayed: bool,
    pub order: Option<TmOrderDto>,
    pub events: Vec<TmExecDto>,
}

/// A round trip built from paper fills (F2-14 / F2-15).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmRoundTripDto {
    pub id: String,
    pub symbol: String,
    pub long: bool,
    pub open_ts: i64,
    /// `None` while open.
    pub close_ts: Option<i64>,
    pub max_qty: f64,
    pub entry_qty: f64,
    pub exit_qty: f64,
    pub entry_avg: f64,
    pub exit_avg: f64,
    pub gross: f64,
    pub fees: f64,
    pub net: f64,
    pub fills: u32,
    pub contract_size: f64,
}

/// The owner's journal note on a round trip (F2-15, `tm_journal`); also the body of `POST /api/tm/journal`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TmJournalNoteDto {
    pub trip_id: String,
    /// `density_bounce` | `breakout` | `false_breakout` | `cvd_divergence` | `other` | empty.
    pub tag: String,
    pub notes: String,
    /// "IF ... THEN ..." rule taken from the trade.
    pub if_then: String,
    /// What could I do better.
    pub better: String,
    pub emotion: String,
    /// Planned risk in quote (loss at the stop) for the R multiple.
    pub risk: Option<f64>,
    pub snapshot_url: String,
    /// ms; ignored on input.
    pub updated_at: i64,
}

/// A journal row: trip + excursions from recorded trades + R + note (F2-15).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmJournalRowDto {
    pub trip: TmRoundTripDto,
    /// Worst / best open P&L in quote over the trip (largest position), from `pf_trades`; `None` when not recorded.
    pub mae: Option<f64>,
    pub mfe: Option<f64>,
    /// `net / note.risk` when a risk is set.
    pub r: Option<f64>,
    pub note: Option<TmJournalNoteDto>,
}

/// Closed-trip statistics of the UTC day (F2-14), `GET /api/tm/day_stats`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmDayStatsDto {
    pub day: String,
    pub trades: u32,
    pub wins: u32,
    pub losses: u32,
    /// `None` without closed trades.
    pub win_rate: Option<f64>,
    pub gross: f64,
    pub fees: f64,
    pub net: f64,
    pub max_dd: f64,
    pub best: f64,
    pub worst: f64,
}

/// An alert of the terminal (TERM-04). It fires once, then it is off until the owner arms it again.
#[allow(clippy::struct_excessive_bools)] // independent wire flags
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmAlertDto {
    pub id: String,
    pub symbol: String,
    /// `price` (the last trade reaches it) | `level` (the price comes near it) | `density` (a wall stands near the price)
    pub kind: String,
    /// `price` and `level`.
    pub price: Option<f64>,
    /// `level`: distance in ticks; `None`: `pct` counts.
    pub ticks: Option<u32>,
    /// `level` and `density`: distance in percent.
    pub pct: Option<f64>,
    /// `density`: only huge ones count.
    pub huge_only: bool,
    /// `density`: how long it has to stand.
    pub secs: Option<u32>,
    /// `density`: ladder step in ticks and thresholds, as they were when the alert was made.
    pub step: Option<u32>,
    pub mode: Option<String>,
    pub big: Option<f64>,
    pub huge: Option<f64>,
    pub note: String,
    pub armed: bool,
    pub armed_at: i64,
    /// The server has a feed of the symbol now; without one an armed alert cannot fire.
    pub watched: bool,
    pub fired_at: Option<i64>,
    /// The trade that fired it, or the price of the wall.
    pub fired_price: Option<f64>,
    /// What happened, in words.
    pub text: Option<String>,
    /// The price got there while the terminal was not running.
    pub while_down: bool,
    pub created: i64,
}

/// A large resting order found by the density screener (TERM-05).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmScanRowDto {
    pub symbol: String,
    pub bid: bool,
    pub price: f64,
    /// Distance to the mid of the last book, percent.
    pub dist_pct: f64,
    pub usd: f64,
    /// Size over the median row of the same book.
    pub ratio: f64,
    /// Since it was first seen as a wall; it stops with the book and when the wall is gone.
    pub age_s: i64,
    /// Times the price traded into it.
    pub touches: u32,
    /// `stands` | `eaten` (trades took it) | `pulled` (it went without trades); the last two stay for some seconds.
    pub state: String,
    /// No book for too long: the row is how it was `book_age_s` ago.
    pub stale: bool,
    pub book_age_s: i64,
    /// Found in the full book of an open symbol, not in the nearest 20 levels.
    pub deep: bool,
}

/// Table of the density screener (`GET /api/tm/scan`); `enabled = false`: switched off in the config.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmScanDto {
    pub enabled: bool,
    /// Symbols scanned, and those of them with a fresh book.
    pub symbols: u32,
    pub fresh: u32,
    /// Limits of the server: nothing below them is in the table.
    pub min_usd: f64,
    pub min_ratio: f64,
    /// Rows left out because the answer is full.
    pub hidden: u32,
    pub error: Option<String>,
    pub rows: Vec<TmScanRowDto>,
}

/// Reply to an alert command; `ok = false` with `reason` when refused.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmAlertResultDto {
    pub ok: bool,
    pub reason: Option<String>,
    pub alert: Option<TmAlertDto>,
}

/// Reply to `POST /api/tm/unlock`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmUnlockDto {
    pub trade_token: String,
    pub expires_at: i64,
}

/// A saved terminal setting (F2-12): a named grid layout or a per-symbol settings body.
/// `body` is the UI's own JSON object, stored as-is (`tm_layouts` / `tm_symbol_settings`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TmSettingDto {
    /// Layout name or symbol.
    pub name: String,
    pub body: serde_json::Value,
    /// ms since epoch.
    pub updated_at: i64,
}

/// `terminal` WS message union, `{ "type": "tm_book", "data": ... }`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum TmWsOut {
    TmBook(TmBookDto),
    TmDepth(TmDepthDto),
    TmDensity(TmDensityDto),
    TmIceberg(TmIcebergDto),
    TmTrades(TmTradesDto),
    TmMarket(TmMarketDto),
    TmAccount(TmAccountDto),
    TmExec(TmExecDto),
    /// The whole list, on every change (TERM-04).
    TmAlerts(Vec<TmAlertDto>),
}

// ---------------------------------------------------------------- strategy host (F3-22, :8087)
// Mirrored by the `St*` types of dashboard/types/index.ts. Times are RFC 3339, money is in quote units.
// `state`, `kind`, `status` and `reason` are open sets of strings: show an unknown one as it is.

/// One position of an instance.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StPositionDto {
    pub instrument: String,
    pub qty: f64,
    pub avg_entry: f64,
    /// Before fees and funding.
    pub realized: f64,
    pub fees: f64,
    pub funding: f64,
}

/// One configured instance. The first part is what its task last reported
/// (counters start at zero with every generation), the second what the host
/// knows about it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StInstanceDto {
    pub id: String,
    pub strategy: String,
    pub params_hash: String,
    /// Number of the last start; 0 = never started.
    pub generation: u64,
    /// `blocked`, `created`, `warmup`, `running`, `stopped`; more may come. A
    /// killed instance that held a position at the start of the host never trades:
    /// it is `closing`, `stuck` (its instrument does not trade, so the position
    /// stays) or `stopped`, which can still hold one.
    pub state: String,
    /// Why it is blocked, stopped, closing or stuck; of a running one, why a kill
    /// cannot close its position.
    pub reason: Option<String>,
    /// Daily loss lock of the account.
    pub locked: bool,
    pub lock_reason: Option<String>,
    pub instruments: Vec<String>,
    pub deposit: f64,
    pub equity: f64,
    pub unrealized: f64,
    pub positions: Vec<StPositionDto>,
    pub open_orders: usize,
    pub orders: u64,
    pub fills: u64,
    pub refused: u64,
    /// Times an instrument went stale.
    pub stale_events: u64,
    /// Times the instance fell behind the feed and had to resync.
    pub lags: u64,
    /// Results the database has not taken yet; new orders are refused meanwhile.
    pub unsaved_writes: usize,
    /// `off`, `on`, `done` or `failed`.
    pub capture: String,
    /// Digest of every decision so far.
    pub digest: String,
    /// Runtime clock of the instance.
    pub clock: Option<DateTime<Utc>>,
    /// Host wall clock of this report.
    pub updated_at: DateTime<Utc>,

    /// The host runs a task for it. Without one, `start` and `clear_kill` only
    /// count after a restart of the host.
    pub alive: bool,
    /// Start of that task.
    pub started_at: Option<DateTime<Utc>>,
    /// `candidate`, `paper` or `retired`; empty until the database was read.
    pub lifecycle: String,
    /// What the owner wants: `running` or `stopped`; empty until the database was read.
    pub desired_state: String,
    /// Killed by itself or with all others, until cleared.
    pub killed: bool,
    /// Why it must not open anything right now: a kill or the daily lock of the host.
    pub halt_reason: Option<String>,
    /// Equity against the start of the UTC day.
    pub day_pnl: Option<f64>,
    /// Loss of the day that locks the instance, as a positive amount.
    pub day_loss_limit: Option<f64>,
    /// Equity had the same fills paid retail fees; at most a minute old.
    pub equity_retail: Option<f64>,
    pub fills_1h: Option<u64>,
}

/// Limits and halts over all instances.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StHostDto {
    /// Global kill, until cleared.
    pub killed: bool,
    pub kill_reason: Option<String>,
    /// Daily loss lock of all instances.
    pub day_lock_reason: Option<String>,
    pub day_lock_until: Option<DateTime<Utc>>,
    /// Positions plus resting orders, the worse side.
    pub gross_usd: f64,
    pub max_gross_usd: f64,
    pub day_start_equity: f64,
    pub day_pnl: f64,
    /// Loss of the day that locks every instance, as a positive amount.
    pub day_loss_limit: f64,
    pub updated_at: DateTime<Utc>,
}

/// Payload of `GET /api/st/state` and of the 1 Hz WS message.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StStateDto {
    pub host: StHostDto,
    /// In config order.
    pub instances: Vec<StInstanceDto>,
}

/// One compiled-in strategy.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StStrategyDto {
    pub name: String,
    pub category: String,
    pub version: u32,
    pub description: String,
    /// JSON schema of the parameters.
    pub params_schema: serde_json::Value,
    /// Configured instances of it.
    pub instances: Vec<String>,
}

/// One instance with everything that is too large for the list.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StInstanceDetailDto {
    pub instance: StInstanceDto,
    /// The config file as loaded, `params` included. Read-only.
    pub config: serde_json::Value,
    /// The strategy's own view of itself, `null` without one.
    pub snapshot: serde_json::Value,
    pub snapshot_at: Option<DateTime<Utc>>,
    /// P&L split, markouts and drawdown of the last stored minute, `null` without one.
    /// Money in it is in decimal strings. `refused_by`: refusals by code, missing in
    /// minutes stored before F3-33.
    pub report: serde_json::Value,
}

/// One page of history, newest first.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StPageDto<T> {
    pub items: Vec<T>,
    /// `cursor` of the next, older page; `null` = the end.
    pub next: Option<String>,
}

/// Equity of one minute.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StEquityDto {
    pub ts: DateTime<Utc>,
    pub equity: f64,
    pub realized: f64,
    pub unrealized: f64,
    pub fees: f64,
    pub funding: f64,
    pub equity_retail: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StFillDto {
    pub id: i64,
    pub client_id: String,
    pub instrument: String,
    /// `BUY` or `SELL`.
    pub side: String,
    pub price: f64,
    pub qty: f64,
    /// `maker` or `taker`.
    pub role: String,
    pub fee: f64,
    pub ts: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StOrderDto {
    pub client_id: String,
    pub instrument: String,
    pub side: String,
    /// `limit`, `market`, `stop_market` or `stop_limit`.
    pub kind: String,
    pub price: Option<f64>,
    pub trigger: Option<f64>,
    pub qty: f64,
    pub filled: f64,
    pub avg_price: Option<f64>,
    pub tif: String,
    pub reduce_only: bool,
    pub status: String,
    /// Why it was rejected or cancelled.
    pub reason: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StEventDto {
    pub id: i64,
    pub generation: Option<i64>,
    pub ts: DateTime<Utc>,
    /// `state`, `stop`, `restore`, `kill`, `kill_cleared`, `lock`, `panic`, `lag`, `trouble`, ...
    pub kind: String,
    pub detail: serde_json::Value,
}

/// Answer to every accepted command.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StCommandDto {
    /// `null` for the commands of the whole host.
    pub id: Option<String>,
    /// `start`, `stop`, `kill`, `clear_kill`, `lifecycle`, `kill_all` or `clear_kill_all`.
    pub action: String,
    /// `false`: it was so already.
    pub changed: bool,
    /// `now` or `after_restart` (of the host).
    pub effect: String,
    /// One sentence for the owner.
    pub message: String,
}

/// Body of every refused `/api/st` call.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StErrorDto {
    /// Stable code, see `strategies.rs`.
    pub error: String,
    pub message: String,
}

/// `strategy_host` WS message union, `{ "type": "st_state", "data": ... }`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum StWsOut {
    StState(StStateDto),
}

fn enum_name<T: Serialize>(v: &T) -> String {
    serde_json::to_value(v).ok().and_then(|j| j.as_str().map(str::to_owned)).unwrap_or_default()
}

impl From<&shared_core::market::OrderView> for TmOrderDto {
    fn from(v: &shared_core::market::OrderView) -> Self {
        let (kind, price, trigger) = v.req.kind.parts();
        Self {
            client_id: v.req.client_id.clone(),
            symbol: v.req.instrument.symbol.clone(),
            side: enum_name(&v.req.side),
            kind: kind.into(),
            price: price.map(to_f64),
            trigger: trigger.map(to_f64),
            qty: to_f64(v.req.qty),
            filled: to_f64(v.filled_qty),
            avg_price: v.avg_price.map(to_f64),
            status: enum_name(&v.status),
            tif: enum_name(&v.req.tif),
            reduce_only: v.req.reduce_only,
            queue_ahead: v.queue_ahead.map(to_f64),
            reason: None,
            created: v.created_at.timestamp_millis(),
            updated: v.updated_at.timestamp_millis(),
            protective: false,
            stop: None,
            triggered: v.triggered,
        }
    }
}

impl From<&shared_core::market::ExecEvent> for TmExecDto {
    fn from(e: &shared_core::market::ExecEvent) -> Self {
        use shared_core::market::ExecKind;
        let mut d = Self {
            ts: e.ts.timestamp_millis(),
            client_id: e.client_id.clone(),
            symbol: e.instrument.symbol.clone(),
            side: enum_name(&e.side),
            ..Self::default()
        };
        match &e.kind {
            ExecKind::Ack => d.kind = "ack".into(),
            ExecKind::Reject { reason } => {
                d.kind = "reject".into();
                d.reason = Some(reason.clone());
            }
            ExecKind::Cancelled { reason } => {
                d.kind = "cancelled".into();
                d.reason = Some(reason.clone());
            }
            ExecKind::Triggered { price } => {
                d.kind = "triggered".into();
                d.price = Some(to_f64(*price));
            }
            ExecKind::Fill(f) => {
                d.kind = "fill".into();
                d.price = Some(to_f64(f.price));
                d.qty = Some(to_f64(f.qty));
                d.role = Some(enum_name(&f.role));
                d.fee = Some(to_f64(f.fee));
                d.remaining = Some(to_f64(f.remaining));
            }
        }
        d
    }
}
