//! Quoting decisions (§5.4) as a synchronous state machine (F3-13).
//!
//! [`QuotingCore`] takes market data, own-order news and the cycle as plain
//! calls with an explicit `now` and answers with ordered [`QuoteAction`]s. It
//! reads no clock, no channel and no random source (order ids come from the
//! injected generator), so the same inputs always give the same actions. The
//! hosts are [`super::engine::QuotingEngine`] (async bus) and the strategy
//! runtime plugin (F3-15).
//!
//! Each cycle produces a [`Quote`] per venue from the latest orderbook, regime
//! state, and net position.
//!
//! ```text
//! base_spread     = base_spread_bps * regime.spread_mult
//! max_position    = capital_usd * max_position_pct / mid        (base units)
//! inventory_skew  = (net_base / max_position) * max_skew_bps
//! bid = mid - half_spread - skew
//! ask = mid + half_spread - skew
//! size = (capital_usd * quote_notional_pct / mid) * regime.size_mult
//! ```
//!
//! Limits are capital-relative and pair-agnostic (H-B11): size and max
//! position are recomputed from each venue mid every cycle, and a venue
//! without a valid mid is not quoted.
//!
//! On stale orderbook data (age > `market_data.stale_threshold_ms`) the
//! core cancels all open orders on that venue (`OrderCmd::CancelAllVenue`)
//! and skips quoting it until fresh data arrives (§5.1, §5.4). When the run
//! mode is `Paused` or `Killed`, all venues are cancelled and no quotes are
//! produced.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::types::{
    Alert, AlertKind, AlertSeverity, OrderCmd, Orderbook, PlaceOrderCmd, Quote, RegimeState, RunMode, Side, Trade,
    Venue,
};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::bus::PlaceReject;
use crate::config::{usd_to_base, QuotingConfig, VenueSpreadOffsets};

use super::avellaneda::{AsModel, AsSettings};
use super::episode_log::EpisodeLog;
use super::event_requote::{EventRequoteSettings, OrderBudget, RequoteTrigger, EVENT_RESERVE_ORDERS};
use super::fair_value::{FairValue, FairValueSettings};
use super::inventory_age::InventoryAge;
use super::lead::{caught_up, mask_pulled, LeadSettings, LeadState};
use super::sizer::quote_size;
use super::skew::{inventory_skew_bps, skewed_quotes};
use super::spread::effective_spread;
use super::toxicity::{ToxicitySettings, ToxicityState};

/// Lead venue for the fair value (microprice and OFI come from its book).
const LEAD_VENUE: Venue = Venue::Binance;

/// Configuration needed by the [`QuotingCore`] beyond [`QuotingConfig`]:
/// the capital and position fraction (for inventory skew, §8.2) and the
/// staleness threshold (for the §5.1/§5.4 stale-data pause).
#[derive(Debug, Clone, Copy)]
pub struct QuotingEngineConfig {
    pub quoting: QuotingConfigValues,
    /// Notional capital (USD) per pair; the base of every limit.
    pub capital_usd: Decimal,
    /// Max |net position| as a fraction of `capital_usd`.
    pub max_position_pct: Decimal,
    pub stale_threshold_ms: u64,
}

impl QuotingEngineConfig {
    /// Per-side quote notional in USD.
    #[must_use]
    pub fn quote_notional_usd(&self) -> Decimal {
        self.capital_usd * self.quoting.quote_notional_pct
    }

    /// Max |net position| in base units at `mid` (zero while `mid` is unknown).
    #[must_use]
    pub fn max_position_base(&self, mid: Decimal) -> Decimal {
        usd_to_base(self.capital_usd * self.max_position_pct, mid)
    }
}

/// Plain-data copy of the [`QuotingConfig`] fields the engine needs, so the
/// engine module does not need to depend on `serde`/`Deserialize`.
#[derive(Debug, Clone, Copy)]
pub struct QuotingConfigValues {
    pub cycle_interval_ms: u64,
    pub base_spread_bps: Decimal,
    pub max_skew_bps: Decimal,
    pub quote_notional_pct: Decimal,
    pub requote_threshold_bps: Decimal,
    pub max_quote_life_ms: u64,
}

impl From<&QuotingConfig> for QuotingConfigValues {
    fn from(cfg: &QuotingConfig) -> Self {
        Self {
            cycle_interval_ms: cfg.cycle_interval_ms,
            base_spread_bps: cfg.base_spread_bps,
            max_skew_bps: cfg.max_skew_bps,
            quote_notional_pct: cfg.quote_notional_pct,
            requote_threshold_bps: cfg.requote_threshold_bps,
            max_quote_life_ms: cfg.max_quote_life_ms,
        }
    }
}

/// Our two-sided paper order on one venue, as last sent to the router.
/// A side is `None` once it has been filled (it is re-placed next cycle).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestingQuote {
    pub bid: Option<Decimal>,
    pub ask: Option<Decimal>,
    pub size: Decimal,
    pub placed_at: DateTime<Utc>,
}

/// Inputs of one requote decision (prices are absolute, not bps).
#[derive(Debug, Clone, Copy)]
pub struct RequoteInput {
    pub desired_bid: Decimal,
    pub desired_ask: Decimal,
    pub size: Decimal,
    pub half_spread: Decimal,
    /// `requote_threshold_bps` converted to a price distance at the current mid.
    pub threshold: Decimal,
    pub max_life_ms: u64,
    pub now: DateTime<Utc>,
}

/// Milliseconds since the last entry of `venue`; `u64::MAX` without one.
fn n_since(at: &HashMap<Venue, DateTime<Utc>>, venue: Venue, now: DateTime<Utc>) -> u64 {
    at.get(&venue).map_or(u64::MAX, |t| u64::try_from((now - *t).num_milliseconds()).unwrap_or(0))
}

/// Decides which bid/ask should rest on a venue, or `None` if the resting
/// orders stay as they are.
///
/// Passive-maker rule (why fills happen at all): a side the market is moving
/// *toward* keeps its price so the market can trade into it. A side is moved
/// to the desired price only when
/// - it is missing (first quote, or filled),
/// - it fell behind: desired is more aggressive by more than `threshold`
///   (market moved away; tighten back to the target spread),
/// - the market ran through it without a fill: desired is less aggressive by
///   more than a full half-spread,
/// - the quote is older than `max_life_ms` (both sides re-centred).
///
/// A size change alone re-sends both sides at the prices chosen above.
///
/// Re-centring both sides every cycle keeps the quotes a constant
/// half-spread from mid, so a print could only reach them on a move larger
/// than the half-spread within one cycle.
#[must_use]
pub fn plan_requote(input: &RequoteInput, resting: Option<&RestingQuote>) -> Option<(Decimal, Decimal)> {
    let desired = (input.desired_bid, input.desired_ask);
    let Some(r) = resting else {
        return Some(desired);
    };
    let age_ms = (input.now - r.placed_at).num_milliseconds();
    if age_ms > i64::try_from(input.max_life_ms).unwrap_or(i64::MAX) {
        return Some(desired);
    }
    let bid = match r.bid {
        Some(rb) if input.desired_bid <= rb + input.threshold && input.desired_bid >= rb - input.half_spread => rb,
        _ => input.desired_bid,
    };
    let ask = match r.ask {
        Some(ra) if input.desired_ask >= ra - input.threshold && input.desired_ask <= ra + input.half_spread => ra,
        _ => input.desired_ask,
    };
    if bid >= ask {
        return Some(desired);
    }
    // A size change (regime flip) re-sends at the passive prices: re-centring
    // here would reset the side the market is moving toward every few seconds.
    if r.size == input.size && r.bid == Some(bid) && r.ask == Some(ask) {
        None
    } else {
        Some((bid, ask))
    }
}

/// Keeps a post-only pair off the other side's touch: a bid at or above the
/// best ask joins the best bid, an ask at or below the best bid joins the best
/// ask. Sides that rest inside the spread are left alone (a passive quote the
/// market is moving toward is the point of the strategy).
#[must_use]
pub fn clamp_to_touch(bid: Decimal, ask: Decimal, best_bid: Decimal, best_ask: Decimal) -> (Decimal, Decimal) {
    let bid = if bid >= best_ask { best_bid } else { bid };
    let ask = if ask <= best_bid { best_ask } else { ask };
    (bid, ask)
}

/// [`clamp_to_touch`] with a safety `margin` (price units): a side within
/// `margin` of the opposite touch counts as crossing and joins its own touch
/// instead, but never closer than `margin` to the other side. `margin == 0`
/// is the plain rule (R-25: the book moves between the engine's decision and
/// the venue seeing the order).
#[must_use]
pub fn clamp_to_touch_margin(
    bid: Decimal,
    ask: Decimal,
    best_bid: Decimal,
    best_ask: Decimal,
    margin: Decimal,
) -> (Decimal, Decimal) {
    let bid = if bid + margin >= best_ask { best_bid.min(best_ask - margin) } else { bid };
    let ask = if ask - margin <= best_bid { best_ask.max(best_bid + margin) } else { ask };
    (bid, ask)
}

/// Puts a quote on the price grid: the bid rounds down and the ask up, so
/// rounding only ever moves a side away from the touch. `tick <= 0` is a no-op.
#[must_use]
pub fn round_to_tick(bid: Decimal, ask: Decimal, tick: Decimal) -> (Decimal, Decimal) {
    if tick <= Decimal::ZERO {
        return (bid, ask);
    }
    ((bid / tick).floor() * tick, (ask / tick).ceil() * tick)
}

/// Smallest size step visible in the top of `book` (same rule as
/// [`touch_tick`], on level sizes): venue sizes sit on the lot grid, so this is
/// always a whole multiple of the venue lot step.
#[must_use]
pub fn book_lot_step(book: &Orderbook) -> Decimal {
    let scale = book
        .bids
        .iter()
        .take(5)
        .chain(book.asks.iter().take(5))
        .map(|l| l.size.normalize().scale())
        .max()
        .unwrap_or(0);
    Decimal::new(1, scale)
}

/// Rounds a quote size down to `step`. The step is estimated from the book and
/// can be coarser than the venue lot (a book showing only whole sizes says 1),
/// so a rounding that would cut more than 1% of the size is not trusted and the
/// size is returned unchanged: rounding never grows a quote or shrinks it much.
#[must_use]
pub fn round_size_to_step(size: Decimal, step: Decimal) -> Decimal {
    if step <= Decimal::ZERO || size <= Decimal::ZERO {
        return size;
    }
    let rounded = (size / step).floor() * step;
    if rounded < size * Decimal::new(99, 2) {
        size
    } else {
        rounded
    }
}

/// Smallest price step visible in the top of `book`: `10^-s` for the finest
/// scale `s` among the best five levels per side (trailing zeros ignored).
#[must_use]
pub fn touch_tick(book: &Orderbook) -> Decimal {
    let scale = book
        .bids
        .iter()
        .take(5)
        .chain(book.asks.iter().take(5))
        .map(|l| l.price.normalize().scale())
        .max()
        .unwrap_or(0);
    Decimal::new(1, scale)
}

/// One output of the core. The host must carry the actions out in order.
#[derive(Debug, Clone)]
pub enum QuoteAction {
    Order(OrderCmd),
    /// What rests (or is wanted) on a venue, for display and recording.
    Quote(Quote),
    Alert(Alert),
}

/// Quoting state machine (§5.4). Maintains the latest per-venue [`Orderbook`],
/// [`RegimeState`], and net position, and on each cycle produces a [`Quote`]
/// per venue (or cancels on stale data / non-running mode).
pub struct QuotingCore {
    pub(super) cfg: QuotingEngineConfig,
    pub(super) orderbooks: HashMap<Venue, Orderbook>,
    pub(super) regime: RegimeState,
    pub(super) net_base: Decimal,
    /// Venues for which a stale-data alert has already been emitted, so we
    /// don't spam the alert channel every cycle while stale.
    stale_alerted: HashSet<Venue>,
    /// Orders we believe are resting per venue (cleared on cancel/fill).
    pub(super) resting: HashMap<Venue, RestingQuote>,
    /// Client id of the last Place sent per venue and side, so a router
    /// reject only clears the side it belongs to (R-09).
    pub(super) sent_ids: HashMap<(Venue, Side), Uuid>,
    /// Distance kept from the opposite touch, in price ticks (R-25).
    touch_margin_ticks: u32,
    /// Fair-value reference (S2-T03): microprice offset and OFI shift of the
    /// lead venue's book. Default = plain mid, no shift.
    fair_value: FairValue,
    /// Toxicity-adaptive spread (S2-T02); inert unless enabled.
    pub(super) toxicity: ToxicityState,
    /// Half-spread multipliers `(bid, ask)` of the current cycle; exactly
    /// `(1, 1)` while the feature is off, which skips every adjustment.
    pub(super) tox_mults: (Decimal, Decimal),
    /// Per (venue, side) re-post backoff after a router reject (S2R-02).
    pub(super) reject_backoff: HashMap<(Venue, Side), RejectBackoff>,
    /// Largest `(bid, ask)` the host lets us post on a venue (F3-34); a venue
    /// without an entry has no such limit, which is the case in the `bot`.
    room: HashMap<Venue, (Decimal, Decimal)>,
    /// Sides left out for lack of room since their last post; nothing of ours
    /// rests there.
    left_out: HashSet<(Venue, Side)>,
    /// Risk price collar in bps (`risk.price_collar_bps`); `None` = no clamp.
    price_collar_bps: Option<Decimal>,
    /// The collar clamp has been logged once.
    collar_clamp_logged: std::sync::atomic::AtomicBool,
    /// Max distance (bps) of a venue mid from its nearest fresh peer before
    /// the venue is paused; zero = off.
    max_venue_divergence_bps: Decimal,
    /// Venues paused for divergence (alert sent once per episode).
    divergent: HashSet<Venue>,
    /// What the log was told about stale books and divergent mids, indexed by
    /// `venue as usize`.
    stale_log: [EpisodeLog<u64>; Venue::ALL.len()],
    divergence_log: [EpisodeLog<Decimal>; Venue::ALL.len()],
    /// Inventory age limit (T-09); inert unless configured.
    inventory_age: InventoryAge,
    /// The aged-inventory mode is on (logged once per episode).
    inventory_aged: bool,
    /// Per-venue extra distance per side in bps (T-06); zero = none.
    venue_spread_offsets: VenueSpreadOffsets,
    /// Event-driven requote (S3-E01); off by default.
    pub(super) event: EventRequoteSettings,
    /// Places sent per venue in the risk order-rate window (unlimited while
    /// the event path is off).
    pub(super) budget: OrderBudget,
    /// Last time a requote was sent per venue (any trigger).
    last_requote: HashMap<Venue, DateTime<Utc>>,
    /// The cycle keeps `min_requote_ms` after any requote too (F3-31); off by
    /// default: the cycle requotes whenever its plan says so.
    paced_cycle: bool,
    /// Last immediate pull per venue, paced by `min_requote_ms` (S3R-05).
    last_pull: HashMap<Venue, DateTime<Utc>>,
    /// Requotes skipped because the order budget was spent.
    pub(super) budget_skips: u64,
    /// Lead-venue fair value and side pull (S3-E03 / S3-E02); inert unless enabled.
    pub(super) lead: LeadState,
    /// Avellaneda-Stoikov spread and skew (S3-T01, `quoting.model: as`);
    /// `None` = the linear model.
    pub(super) avellaneda: Option<AsModel>,
    /// Source of client order ids, called once per Place in sending order.
    next_id: Box<dyn FnMut() -> Uuid + Send>,
    /// Actions of the current input, moved to the caller at its end.
    out: Vec<QuoteAction>,
}

/// Inventory age limit (T-09): an aged position's reducing side joins its
/// own touch; the increasing side is left alone.
#[must_use]
pub fn aged_quotes(
    aged: Option<Side>,
    (bid, ask): (Decimal, Decimal),
    (best_bid, best_ask): (Decimal, Decimal),
) -> (Decimal, Decimal) {
    match aged {
        Some(Side::Sell) => (bid, ask.min(best_ask)),
        Some(Side::Buy) => (bid.max(best_bid), ask),
        None => (bid, ask),
    }
}

/// Logs entering / leaving the aged-inventory mode once per episode.
fn note_inventory_age(flag: &mut bool, aged: Option<Side>, net: Decimal) {
    if aged.is_some() == *flag {
        return;
    }
    *flag = aged.is_some();
    if *flag {
        warn!(net = %net, "inventory held past the age limit, reducing side joins the touch");
    } else {
        info!(net = %net, "inventory age limit cleared");
    }
}

/// Only a divergence episode the log was told about is told as over.
fn note_back_in_line(log: &mut EpisodeLog<Decimal>, venue: Venue) {
    if log.end() {
        info!(venue = ?venue, "venue mid back in line with peers, quoting resumed");
    } else {
        debug!(venue = ?venue, "venue mid back in line with peers, quoting resumed");
    }
}

/// Corrections on top of [`plan_requote`]:
/// - a held side keeps its old price; after a gap that price can sit at or
///   through the new touch while `plan_requote` still says "keep": re-post;
/// - `plan_requote` leaves a passive side where it rests, but a side widened
///   by toxicity must move out at once (restoring is the "fell behind" rule).
///
/// `touch` is `(best bid, best ask, margin)`, `mults` the toxicity multipliers,
/// `pulled` the side the lead-move pull takes off the book (S3-E02).
fn adjust_plan(
    mut plan: Option<(Decimal, Decimal)>,
    resting: Option<&RestingQuote>,
    input: &RequoteInput,
    (best_bid, best_ask, margin): (Decimal, Decimal, Decimal),
    (bid_mult, ask_mult): (Decimal, Decimal),
    pulled: Option<Side>,
) -> Option<(Decimal, Decimal)> {
    let Some(r) = resting else {
        return plan;
    };
    let (desired_bid, desired_ask) = (input.desired_bid, input.desired_ask);
    if plan.is_none() {
        let crossing = r.bid.is_some_and(|b| b + margin >= best_ask) || r.ask.is_some_and(|a| a - margin <= best_bid);
        // A pulled side that still rests has to go even if nothing moved.
        let pull_rests = match pulled {
            Some(Side::Sell) => r.ask.is_some(),
            Some(Side::Buy) => r.bid.is_some(),
            None => false,
        };
        if crossing || pull_rests {
            plan = Some((r.bid.unwrap_or(desired_bid), r.ask.unwrap_or(desired_ask)));
        }
    }
    let force_bid = bid_mult > Decimal::ONE && r.bid.is_some_and(|b| b > desired_bid + input.threshold);
    let force_ask = ask_mult > Decimal::ONE && r.ask.is_some_and(|a| a < desired_ask - input.threshold);
    if force_bid || force_ask {
        let (kb, ka) = plan.unwrap_or((r.bid.unwrap_or(desired_bid), r.ask.unwrap_or(desired_ask)));
        plan = Some((if force_bid { desired_bid } else { kb }, if force_ask { desired_ask } else { ka }));
    }
    plan
}

/// Consecutive-reject state of one (venue, side).
#[derive(Debug, Clone, Copy)]
pub(super) struct RejectBackoff {
    pub(super) streak: u32,
    /// No re-post of the side before this instant.
    pub(super) until: DateTime<Utc>,
}

/// First backoff after a reject; doubles per consecutive reject.
const REJECT_BACKOFF_BASE_MS: i64 = 1_000;
/// Upper bound of the reject backoff.
const REJECT_BACKOFF_MAX_MS: i64 = 30_000;
/// Share of the price collar the widened quotes may use (the rest is margin
/// for the fair-value offset, S2R-03).
pub const COLLAR_USE_FRACTION: Decimal = Decimal::from_parts(9, 0, 0, false, 1);

impl QuotingCore {
    /// `now` stamps the initial regime; `next_id` supplies the client order ids.
    #[must_use]
    pub fn new(cfg: QuotingEngineConfig, now: DateTime<Utc>, next_id: impl FnMut() -> Uuid + Send + 'static) -> Self {
        Self {
            cfg,
            orderbooks: HashMap::new(),
            regime: RegimeState {
                regime: shared_core::types::Regime::Ranging,
                confidence: 1.0,
                spread_mult: 1.0,
                size_mult: 1.0,
                timestamp: now,
            },
            net_base: Decimal::ZERO,
            stale_alerted: HashSet::new(),
            resting: HashMap::new(),
            sent_ids: HashMap::new(),
            touch_margin_ticks: 1,
            fair_value: FairValue::new(FairValueSettings::default()),
            toxicity: ToxicityState::new(ToxicitySettings::default()),
            tox_mults: (Decimal::ONE, Decimal::ONE),
            reject_backoff: HashMap::new(),
            room: HashMap::new(),
            left_out: HashSet::new(),
            price_collar_bps: None,
            collar_clamp_logged: std::sync::atomic::AtomicBool::new(false),
            max_venue_divergence_bps: Decimal::ZERO,
            divergent: HashSet::new(),
            stale_log: Default::default(),
            divergence_log: Default::default(),
            inventory_age: InventoryAge::new(0, Decimal::ONE),
            inventory_aged: false,
            venue_spread_offsets: VenueSpreadOffsets::default(),
            event: EventRequoteSettings::default(),
            budget: OrderBudget::new(usize::MAX, 10_000),
            last_requote: HashMap::new(),
            paced_cycle: false,
            last_pull: HashMap::new(),
            budget_skips: 0,
            lead: LeadState::new(LeadSettings::default()),
            avellaneda: None,
            next_id: Box::new(next_id),
            out: Vec::new(),
        }
    }

    /// Sets `quoting.model: as` (S3-T01); `None` keeps the linear model.
    #[must_use]
    pub fn with_avellaneda(mut self, settings: Option<AsSettings>) -> Self {
        if let Some(s) = settings {
            info!(
                gamma = s.gamma,
                tau_s = s.tau_s,
                vol_halflife_s = s.vol_halflife_s,
                k_binance = s.k.binance,
                k_coinbase = s.k.coinbase,
                k_kraken = s.k.kraken,
                min_spread_bps = s.min_spread_bps,
                max_spread_bps = s.max_spread_bps,
                "Avellaneda-Stoikov quoting active"
            );
        }
        self.avellaneda = settings.map(AsModel::new);
        self
    }

    /// Half-spread (price units) and skew (bps) of one venue. The AS model
    /// replaces the regime-scaled base spread and the linear skew once its
    /// variance estimate is warm; the venue offset (T-06) and the skew cap
    /// `max_skew_bps` apply to both models.
    fn spread_and_skew(&self, venue: Venue, mid: Decimal, max_position: Decimal) -> (Decimal, Decimal) {
        let q = if max_position > Decimal::ZERO { shared_core::math::to_f64(self.net_base / max_position) } else { 0.0 };
        let as_bps = self
            .avellaneda
            .as_ref()
            .and_then(|m| m.quote(venue, q))
            .and_then(|a| Some((Decimal::try_from(a.half_spread_bps).ok()?, Decimal::try_from(a.skew_bps).ok()?)));
        let Some((half_bps, skew)) = as_bps else {
            let skew = inventory_skew_bps(self.net_base, max_position, self.cfg.quoting.max_skew_bps);
            return (self.venue_half_spread(venue, mid), skew);
        };
        let bps = half_bps + self.venue_spread_offsets.get(venue);
        let cap = self.cfg.quoting.max_skew_bps.abs();
        (mid * shared_core::math::bps_to_fraction(bps), skew.clamp(-cap, cap))
    }

    /// Sets `quoting.event_driven` / `min_requote_ms` and the order budget
    /// (S3-E01). Disabled settings leave the core as before.
    #[must_use]
    pub fn with_event_requote(mut self, settings: EventRequoteSettings) -> Self {
        if settings.enabled {
            info!(
                min_requote_ms = settings.min_requote_ms,
                max_orders_per_window = settings.max_orders_per_window,
                window_ms = settings.window_ms,
                "event-driven requote active"
            );
        }
        self.event = settings;
        self.set_budget();
        self
    }

    /// The cycle requote of a venue waits `min_requote_ms` after its last
    /// requote, like the event path (F3-31): with both paths paced the order
    /// budget is spent evenly instead of in bursts. Stale, divergent and paused
    /// venues are still cancelled on the cycle.
    #[must_use]
    pub const fn with_paced_cycle(mut self, on: bool) -> Self {
        self.paced_cycle = on;
        self
    }

    /// The order budget applies as soon as any path can send between cycles:
    /// book events or lead pulls (S3R-05).
    fn set_budget(&mut self) {
        if self.event.enabled || self.lead.settings.pull.enabled {
            self.budget = OrderBudget::new(self.event.max_orders_per_window, self.event.window_ms);
        }
    }

    /// Sets `quoting.lead_fair_value` / `basis_halflife_s` / `lead_pull` (S3-E03 / S3-E02).
    #[must_use]
    pub fn with_lead(mut self, settings: LeadSettings) -> Self {
        if settings.active() {
            info!(
                lead_fair_value = settings.fair_value,
                basis_halflife_s = settings.basis_halflife_s,
                lead_pull = settings.pull.enabled,
                pull_move_bps = %settings.pull.move_bps,
                pull_window_ms = settings.pull.window_ms,
                pull_catchup_bps = %settings.pull.catchup_bps,
                pull_max_ms = settings.pull.max_ms,
                "lead-venue quoting active"
            );
        }
        self.lead = LeadState::new(settings);
        self.set_budget();
        self
    }

    /// Sets `quoting.venue_spread_offset_bps` (T-06).
    #[must_use]
    pub fn with_venue_spread_offsets(mut self, offsets: VenueSpreadOffsets) -> Self {
        self.venue_spread_offsets = offsets;
        self
    }

    /// Half-spread of one venue: regime-scaled base spread plus the venue's
    /// fixed offset (T-06).
    fn venue_half_spread(&self, venue: Venue, mid: Decimal) -> Decimal {
        let (half, _full_bps) = effective_spread(mid, self.cfg.quoting.base_spread_bps, self.regime.spread_mult);
        half + mid * shared_core::math::bps_to_fraction(self.venue_spread_offsets.get(venue))
    }

    /// Sets `quoting.inventory_age_secs` / `inventory_age_min_frac` (0 s = off).
    #[must_use]
    pub fn with_inventory_age(mut self, secs: u64, min_frac: Decimal) -> Self {
        self.inventory_age = InventoryAge::new(secs, min_frac);
        if secs > 0 {
            info!(secs, min_frac = %min_frac, "inventory age limit active");
        }
        self
    }

    /// Sets `market_data.max_venue_divergence_bps` (0 = off).
    #[must_use]
    pub fn with_max_venue_divergence_bps(mut self, bps: Decimal) -> Self {
        self.max_venue_divergence_bps = bps.max(Decimal::ZERO);
        self
    }

    /// Distance in bps from `mid` to the NEAREST other venue mid that is fresh
    /// at `now`, when that distance exceeds the limit. A stuck or desynced
    /// book drifts away from every peer, while a correct venue keeps at least
    /// one peer close; with no fresh peer nothing can be judged (`None`).
    fn divergence_bps(&self, venue: Venue, mid: Decimal, now: DateTime<Utc>) -> Option<Decimal> {
        if self.max_venue_divergence_bps.is_zero() || mid <= Decimal::ZERO {
            return None;
        }
        let stale_ms = i64::try_from(self.cfg.stale_threshold_ms).unwrap_or(i64::MAX);
        let nearest = self
            .orderbooks
            .iter()
            .filter(|(v, b)| **v != venue && (now - b.timestamp).num_milliseconds() <= stale_ms)
            .filter_map(|(_, b)| b.mid_price())
            .filter(|m| *m > Decimal::ZERO)
            .map(|m| ((mid - m) / m).abs() * Decimal::from(10_000))
            .min()?;
        (nearest > self.max_venue_divergence_bps).then_some(nearest.round_dp(1))
    }

    /// Pulls a venue whose book diverges from every peer; alerts once.
    fn handle_divergent(&mut self, venue: Venue, bps: Decimal, now: DateTime<Utc>) {
        self.cancel_venue(venue);
        let new = self.divergent.insert(venue);
        if let Some(line) = self.divergence_log[venue as usize].observe(now, new, bps, 0) {
            let message = if line.lasting {
                "venue mid still diverges from every peer, quoting for venue stays paused"
            } else {
                "venue mid diverges from every peer, pausing quoting for venue"
            };
            warn!(venue = ?venue, divergence_bps = %bps, episodes = line.episodes, max_bps = %line.worst, "{message}");
        }
        if new {
            let alert = Alert {
                severity: AlertSeverity::Warning,
                kind: AlertKind::StaleData,
                venue: Some(venue),
                message: format!(
                    "{venue:?} mid {bps} bps from the nearest venue (limit {} bps), quoting paused",
                    self.max_venue_divergence_bps
                ),
                timestamp: now,
            };
            self.out.push(QuoteAction::Alert(alert));
        }
    }

    /// Sets the risk price collar (`risk.price_collar_bps`): the widened
    /// quotes are kept within `COLLAR_USE_FRACTION` of it from the fair value
    /// so the pre-trade check never rejects them (S2R-03).
    #[must_use]
    pub fn with_price_collar_bps(mut self, collar_bps: Decimal) -> Self {
        self.price_collar_bps = Some(collar_bps).filter(|c| *c > Decimal::ZERO);
        self
    }

    /// Sets `quoting.toxicity` (S2-T02). Disabled settings change nothing.
    #[must_use]
    pub fn with_toxicity(mut self, settings: ToxicitySettings) -> Self {
        if settings.enabled {
            info!(
                max_factor = settings.max_factor,
                dir_widen_mult = settings.dir_widen_mult,
                dir_hold_ms = settings.dir_hold_ms,
                "toxicity-adaptive spread active"
            );
            self.fair_value.set_track_ofi(true);
        }
        self.toxicity = ToxicityState::new(settings);
        self
    }

    /// Sets `quoting.fair_value` / `ofi_*` (S2-T03).
    #[must_use]
    pub fn with_fair_value(mut self, settings: FairValueSettings) -> Self {
        info!(
            fair_value = ?settings.mode,
            ofi_alpha_bps = %settings.ofi_alpha_bps,
            ofi_clip = %settings.ofi_clip,
            ofi_max_shift_bps = %settings.ofi_max_shift_bps,
            "quoting fair value active"
        );
        self.fair_value = FairValue::new(settings);
        self
    }

    /// Stores the latest book of a venue; lead-venue updates also feed the OFI tracker.
    pub fn on_orderbook(&mut self, ob: Orderbook) {
        if ob.venue == LEAD_VENUE {
            self.fair_value.on_lead_book(&ob);
        }
        let venue = ob.venue;
        self.orderbooks.insert(venue, ob);
        if self.lead.settings.active() {
            self.track_lead(venue);
        }
    }

    /// Lead-venue bookkeeping on a book update of `venue`: basis samples of the
    /// lagging venues (both books within the stale threshold of each other) and,
    /// on a lead update, the side-pull trigger. Venues pulled now are queued in
    /// `lead.new_pulls` for [`Self::flush_pulls`].
    fn track_lead(&mut self, venue: Venue) {
        let stale = i64::try_from(self.cfg.stale_threshold_ms).unwrap_or(i64::MAX);
        let Some(lead) = self.orderbooks.get(&LEAD_VENUE) else {
            return;
        };
        let Some(lead_mid) = lead.mid_price().filter(|m| *m > Decimal::ZERO) else {
            return;
        };
        let lead_ts = lead.timestamp;
        for v in Venue::ALL.into_iter().filter(|v| *v != LEAD_VENUE && (venue == LEAD_VENUE || *v == venue)) {
            // A venue that is behind a lead move would drag its own basis along.
            if self.lead.pull.get(v).is_some() {
                continue;
            }
            let Some(b) = self.orderbooks.get(&v) else { continue };
            let Some(vm) = b.mid_price() else { continue };
            if (lead_ts - b.timestamp).num_milliseconds().abs() > stale {
                continue;
            }
            let bps = shared_core::math::to_f64((vm - lead_mid) / lead_mid * Decimal::from(10_000));
            self.lead.basis.sample(v, bps, lead_ts.max(b.timestamp));
        }
        if venue != LEAD_VENUE {
            return;
        }
        if let Some(side) = self.lead.pull.on_lead_mid(lead_ts, lead_mid) {
            for v in Venue::ALL.into_iter().filter(|v| *v != LEAD_VENUE) {
                if self.lead.pull.start(v, side, lead_ts) && !self.lead.new_pulls.contains(&v) {
                    self.lead.new_pulls.push(v);
                }
            }
        }
    }

    /// Acts at once on the side pulls the last lead update started (S3-E02):
    /// the venue is requoted now, which cancels the pulled side. A venue pulled
    /// less than `min_requote_ms` ago waits for a later book update, so a lead
    /// that bounces cannot flood it (S3R-05). Call after every
    /// [`Self::on_orderbook`] that leaves [`Self::has_pulls`] true.
    pub fn flush_pulls(&mut self, mode: RunMode, now: DateTime<Utc>, out: &mut Vec<QuoteAction>) {
        let venues = std::mem::take(&mut self.lead.new_pulls);
        if mode != RunMode::Running {
            return;
        }
        let min_ms = i64::try_from(self.event.min_requote_ms).unwrap_or(i64::MAX);
        for v in venues {
            if self.last_pull.get(&v).is_some_and(|t| (now - *t).num_milliseconds() < min_ms) {
                self.lead.new_pulls.push(v);
                continue;
            }
            if self.divergent.contains(&v) || self.stale_alerted.contains(&v) || !self.resting.contains_key(&v) {
                continue;
            }
            self.last_pull.insert(v, now);
            self.quote_venue_as(v, now, RequoteTrigger::Pull);
        }
        self.take_actions(out);
    }

    /// Side pulls are waiting for [`Self::flush_pulls`].
    pub fn has_pulls(&self) -> bool {
        !self.lead.new_pulls.is_empty()
    }

    /// Fair value of `venue` and its pulled side (S3-E03 / S3-E02). With
    /// `lead_fair_value` a lagging venue is centred on `binance_mid + basis`
    /// while the Binance book is fresh; otherwise on its own `mid`.
    fn lead_inputs(&self, venue: Venue, mid: Decimal, now: DateTime<Utc>) -> (Decimal, Option<Side>) {
        let lead_book = self.fresh_lead_book(now);
        let centre = if venue != LEAD_VENUE && self.lead.settings.fair_value {
            lead_book
                .and_then(Orderbook::mid_price)
                .and_then(|l| self.lead.basis.centre(venue, l))
                .unwrap_or(mid)
        } else {
            mid
        };
        let fair = self.fair_value.fair(centre, lead_book, now);
        (fair, self.active_pull(venue, mid, now))
    }

    /// The side currently pulled on `venue`; `None` once the venue caught up,
    /// `pull_max_ms` passed or the lead book went stale (the caller then clears it).
    fn active_pull(&self, venue: Venue, mid: Decimal, now: DateTime<Utc>) -> Option<Side> {
        let (side, _) = self.lead.pull.get(venue)?;
        let basis = self.lead.basis.bps(venue).unwrap_or(0.0);
        let catchup = self.lead.pull.catchup_bps();
        let caught = self
            .fresh_lead_book(now)
            .and_then(Orderbook::mid_price)
            .is_none_or(|l| caught_up(side, mid, l, basis, catchup));
        (!self.lead.pull.expired(venue, now, caught)).then_some(side)
    }

    /// [`mask_pulled`] with the engine state: the requote action without the pulled side.
    fn pulled_action(
        &self,
        venue: Venue,
        action: Option<(bool, bool, bool)>,
        pulled: Option<Side>,
        resting: Option<&RestingQuote>,
        (bid, ask): (Decimal, Decimal),
        now: DateTime<Utc>,
    ) -> Option<(bool, bool, bool)> {
        let Some(side) = pulled else {
            return action;
        };
        let rests = (resting.is_some_and(|r| r.bid.is_some()), resting.is_some_and(|r| r.ask.is_some()));
        let (kept, kept_held) = if side == Side::Sell {
            (Side::Buy, resting.is_some_and(|r| r.bid == Some(bid)))
        } else {
            (Side::Sell, resting.is_some_and(|r| r.ask == Some(ask)))
        };
        mask_pulled(action, side, rests, kept_held, !self.backed_off(venue, kept, now) && !self.no_room(venue, kept))
    }

    /// Sets `quoting.touch_margin_ticks`.
    #[must_use]
    pub fn with_touch_margin_ticks(mut self, ticks: u32) -> Self {
        self.touch_margin_ticks = ticks;
        self
    }

    /// A Place the router did not put on the book: the side is no longer
    /// resting, so the next cycle re-posts it (R-09). Rejects of orders that
    /// were already replaced are ignored.
    pub fn on_place_reject_at(&mut self, reject: &PlaceReject, now: DateTime<Utc>) {
        if self.sent_ids.get(&(reject.venue, reject.side)) != Some(&reject.client_order_id) {
            return;
        }
        if let Some(r) = self.resting.get_mut(&reject.venue) {
            match reject.side {
                Side::Buy => r.bid = None,
                Side::Sell => r.ask = None,
            }
        }
        // Exponential backoff (S2R-02): a persistent reject must not turn into
        // a cancel/re-post of the whole venue every cycle. The streak restarts
        // when the last backoff ended more than the maximum backoff ago.
        let key = (reject.venue, reject.side);
        let streak = match self.reject_backoff.get(&key) {
            Some(b) if (now - b.until).num_milliseconds() <= REJECT_BACKOFF_MAX_MS => b.streak.saturating_add(1),
            _ => 1,
        };
        let wait_ms = REJECT_BACKOFF_BASE_MS
            .saturating_mul(1_i64 << streak.saturating_sub(1).min(20))
            .min(REJECT_BACKOFF_MAX_MS)
            .min(i64::try_from(self.cfg.quoting.max_quote_life_ms).unwrap_or(i64::MAX));
        self.reject_backoff
            .insert(key, RejectBackoff { streak, until: now + chrono::Duration::milliseconds(wait_ms) });
        debug!(venue = ?reject.venue, side = ?reject.side, reason = %reject.reason, streak, wait_ms, "place rejected: side re-post backed off");
    }

    /// Keeps the widened quotes inside `COLLAR_USE_FRACTION` of the risk price
    /// collar around the fair value (S2R-03); logs the first clamp.
    fn clamp_to_collar(&self, venue: Venue, fair: Decimal, bid: Decimal, ask: Decimal) -> (Decimal, Decimal) {
        let Some(collar) = self.price_collar_bps else {
            return (bid, ask);
        };
        let max_dist = fair * shared_core::math::bps_to_fraction(collar * COLLAR_USE_FRACTION);
        let (lo, hi) = (fair - max_dist, fair + max_dist);
        if bid >= lo && ask <= hi {
            return (bid, ask);
        }
        if !self.collar_clamp_logged.swap(true, std::sync::atomic::Ordering::Relaxed) {
            warn!(venue = ?venue, collar_bps = %collar, "quote distance clamped to the price collar (logged once)");
        }
        (bid.max(lo), ask.min(hi))
    }

    /// What to send for a requote of `(bid, ask)` after the reject backoff
    /// (S2R-02): `(post bid, post ask, cancel resting first)`, or `None` when
    /// nothing may be sent this cycle.
    fn repost_action(
        &self,
        venue: Venue,
        resting: Option<&RestingQuote>,
        (bid, ask): (Decimal, Decimal),
        now: DateTime<Utc>,
    ) -> Option<(bool, bool, bool)> {
        let (full_bid, full_ask) = (self.no_room(venue, Side::Buy), self.no_room(venue, Side::Sell));
        let skip_bid = full_bid || self.backed_off(venue, Side::Buy, now);
        let skip_ask = full_ask || self.backed_off(venue, Side::Sell, now);
        let bid_held = resting.is_some_and(|r| r.bid == Some(bid));
        let ask_held = resting.is_some_and(|r| r.ask == Some(ask));
        let alone = |side| self.reject_backoff.contains_key(&(venue, side)) || self.left_out.contains(&(venue, side));
        let bid_missing = resting.is_some_and(|r| r.bid.is_none());
        let ask_missing = resting.is_some_and(|r| r.ask.is_none());
        // A side without room for its replacement may still rest at the old
        // price (a rejected side never does): it is taken off.
        let bid_outdated = full_bid && !bid_held && !bid_missing && resting.is_some();
        let ask_outdated = full_ask && !ask_held && !ask_missing && resting.is_some();
        match (skip_bid, skip_ask) {
            (true, true) => (bid_outdated || ask_outdated).then_some((false, false, true)),
            (true, false) => (!ask_held || bid_outdated).then_some((false, true, true)),
            (false, true) => (!bid_held || ask_outdated).then_some((true, false, true)),
            // Re-post only the side that was rejected or had no room, leave the
            // other resting.
            (false, false) if alone(Side::Buy) && bid_missing && ask_held => Some((true, false, false)),
            (false, false) if alone(Side::Sell) && ask_missing && bid_held => Some((false, true, false)),
            (false, false) => Some((true, true, true)),
        }
    }

    /// The side may not be re-posted yet after a reject.
    fn backed_off(&self, venue: Venue, side: Side, now: DateTime<Utc>) -> bool {
        self.reject_backoff.get(&(venue, side)).is_some_and(|b| b.until > now)
    }

    /// A public trade received at `now`; only the lead venue's flow is used.
    pub fn on_trade(&mut self, trade: &Trade, now: DateTime<Utc>) {
        if trade.venue == LEAD_VENUE {
            self.toxicity.on_trade(trade, now);
        }
    }

    pub fn on_regime(&mut self, regime: RegimeState) {
        self.regime = regime;
    }

    /// The net position over all venues, in base units.
    pub fn on_position(&mut self, net_base: Decimal) {
        self.net_base = net_base;
    }

    /// The largest bid and ask that may be posted on `venue` from now on, in
    /// base units and on the lot grid of the venue (F3-34). Quotes are cut to
    /// it; a side with zero is not quoted until it has room again.
    pub fn on_venue_room(&mut self, venue: Venue, buy: Decimal, sell: Decimal) {
        self.room.insert(venue, (buy, sell));
    }

    /// The host leaves no room for an order on this side.
    fn no_room(&self, venue: Venue, side: Side) -> bool {
        self.room.get(&venue).is_some_and(|(buy, sell)| {
            let room = if side == Side::Buy { buy } else { sell };
            *room <= Decimal::ZERO
        })
    }

    /// `size` of a quote, cut to the room of each side.
    fn sizes(&self, venue: Venue, size: Decimal) -> (Decimal, Decimal) {
        self.room.get(&venue).map_or((size, size), |(buy, sell)| (size.min(*buy), size.min(*sell)))
    }

    /// A filled side is no longer resting; the next cycle re-places it.
    pub fn on_fill(&mut self, venue: Venue, side: Side, price: Decimal, now: DateTime<Utc>) {
        self.toxicity.on_fill(side, price, now);
        // A fill proves the side's quotes are accepted.
        self.reject_backoff.remove(&(venue, side));
        // A late fill of an order on its way out: not known to be empty any more.
        self.left_out.remove(&(venue, side));
        if let Some(r) = self.resting.get_mut(&venue) {
            match side {
                Side::Buy => r.bid = None,
                Side::Sell => r.ask = None,
            }
        }
    }

    /// Runs a single quoting cycle for all venues.
    pub fn on_cycle(&mut self, mode: RunMode, now: DateTime<Utc>, out: &mut Vec<QuoteAction>) {
        if mode == RunMode::Running {
            self.quote_all(now);
        } else {
            for venue in Venue::ALL {
                self.cancel_venue(venue);
            }
        }
        self.take_actions(out);
    }

    fn quote_all(&mut self, now: DateTime<Utc>) {
        self.refresh_toxicity(now);
        if self.avellaneda.is_some() {
            let mid = self.aggregated_mid(now).map(shared_core::math::to_f64);
            if let (Some(model), Some(mid)) = (self.avellaneda.as_mut(), mid) {
                model.observe(mid, now);
            }
        }
        for venue in Venue::ALL {
            self.quote_venue(venue, now);
        }
    }

    /// Event path (S3-E01): re-runs the requote decision of the venue whose
    /// book just changed. Paced by `min_requote_ms`; stale, divergent,
    /// not-yet-quoted and non-running venues are left to the cycle, which
    /// cancels and alerts. Does nothing unless [`Self::book_event_due`].
    pub fn on_book_event(&mut self, venue: Venue, mode: RunMode, now: DateTime<Utc>, out: &mut Vec<QuoteAction>) {
        if mode == RunMode::Running && self.book_event_due(venue, now) {
            self.quote_venue_as(venue, now, RequoteTrigger::BookEvent);
            self.take_actions(out);
        }
    }

    /// The event path is on and `venue` may be requoted at `now`.
    pub fn book_event_due(&self, venue: Venue, now: DateTime<Utc>) -> bool {
        if !self.event.enabled {
            return false;
        }
        let min_ms = i64::try_from(self.event.min_requote_ms).unwrap_or(i64::MAX);
        if self.last_requote.get(&venue).is_some_and(|t| (now - *t).num_milliseconds() < min_ms) {
            return false;
        }
        !self.divergent.contains(&venue) && !self.stale_alerted.contains(&venue) && self.resting.contains_key(&venue)
    }

    /// Moves the collected actions to the caller, in order.
    pub(super) fn take_actions(&mut self, out: &mut Vec<QuoteAction>) {
        out.append(&mut self.out);
    }

    /// Recomputes the toxicity multipliers once per cycle (S2-T02): takes the
    /// 5 s markouts that came due, then evaluates factor and hit side.
    pub(super) fn refresh_toxicity(&mut self, now: DateTime<Utc>) {
        if !self.toxicity.enabled() {
            return;
        }
        let mid = self.aggregated_mid(now);
        self.toxicity.poll_markouts(now, mid);
        let ofi = self.fair_value.ofi_norm(now).map(shared_core::math::to_f64);
        let view = self.toxicity.evaluate(now, ofi);
        let dec = |m: f64| Decimal::try_from(m).map_or(Decimal::ONE, |d| d.max(Decimal::ONE));
        let mults = (dec(view.bid_mult), dec(view.ask_mult));
        if mults != self.tox_mults {
            debug!(factor = view.factor, score = view.score, hit = ?view.hit_side, bid_mult = %mults.0, ask_mult = %mults.1, "toxicity multipliers changed");
        }
        self.tox_mults = mults;
    }

    /// Mean of the venues' mids whose book is fresh at `now` (same definition
    /// as the mark in `main`, R-08): the reference mid of the F-05 edge.
    fn aggregated_mid(&self, now: chrono::DateTime<Utc>) -> Option<Decimal> {
        let fresh: Vec<Decimal> = self
            .orderbooks
            .values()
            .filter(|b| (now - b.timestamp).num_milliseconds() <= i64::try_from(self.cfg.stale_threshold_ms).unwrap_or(i64::MAX))
            .filter_map(Orderbook::mid_price)
            .filter(|m| *m > Decimal::ZERO)
            .collect();
        (!fresh.is_empty()).then(|| fresh.iter().copied().sum::<Decimal>() / Decimal::from(fresh.len()))
    }

    /// The lead venue's book when it is fresh at `now` (else fair value = mid).
    fn fresh_lead_book(&self, now: DateTime<Utc>) -> Option<&Orderbook> {
        self.orderbooks.get(&LEAD_VENUE).filter(|b| {
            (now - b.timestamp).num_milliseconds() <= i64::try_from(self.cfg.stale_threshold_ms).unwrap_or(i64::MAX)
        })
    }

    /// Quote size in base units before lot rounding (notional x regime mult).
    fn raw_quote_size(&self, mid: Decimal) -> Decimal {
        quote_size(self.cfg.quote_notional_usd(), mid, self.regime.size_mult)
    }

    /// Quotes a single venue, or cancels it if data is missing/stale.
    pub(super) fn quote_venue(&mut self, venue: Venue, now: DateTime<Utc>) {
        self.quote_venue_as(venue, now, RequoteTrigger::Cycle);
    }

    /// One requote decision of `venue`. The event path publishes a [`Quote`]
    /// only when it sent something.
    fn quote_venue_as(&mut self, venue: Venue, now: DateTime<Utc>, trigger: RequoteTrigger) {
        let Some(orderbook) = self.orderbooks.get(&venue) else {
            self.handle_stale(venue, u64::MAX, now);
            return;
        };

        let age_ms = (now - orderbook.timestamp).num_milliseconds().max(0) as u64;
        if age_ms > self.cfg.stale_threshold_ms {
            self.handle_stale(venue, age_ms, now);
            return;
        }

        let (Some(mid), Some(best_bid), Some(best_ask)) =
            (orderbook.mid_price(), orderbook.best_bid(), orderbook.best_ask())
        else {
            self.handle_stale(venue, age_ms, now);
            return;
        };
        // Size and limit are derived from the mid: no valid mid, no quote.
        if mid <= Decimal::ZERO {
            self.handle_stale(venue, age_ms, now);
            return;
        }

        self.stale_log[venue as usize].end();
        if let Some(bps) = self.divergence_bps(venue, mid, now) {
            self.handle_divergent(venue, bps, now);
            return;
        }
        if self.divergent.remove(&venue) {
            note_back_in_line(&mut self.divergence_log[venue as usize], venue);
        }

        // Fresh data: clear any prior stale-alert flag for this venue.
        self.stale_alerted.remove(&venue);

        let max_position = self.cfg.max_position_base(mid);
        let (half_spread, skew_bps) = self.spread_and_skew(venue, mid, max_position);
        // Only the centre moves (S2-T03): spread, skew and size stay on `mid`,
        // and the touch clamps below bound the result as before.
        let (fair, pulled) = self.lead_inputs(venue, mid, now);
        if pulled.is_none() && self.lead.pull.get(venue).is_some() {
            self.lead.pull.clear(venue);
            debug!(venue = ?venue, "lead pull ended");
        }
        let (mut desired_bid, mut desired_ask) = skewed_quotes(fair, half_spread, skew_bps);
        // Toxicity widening (S2-T02): sides only move away from the fair value.
        let (bid_mult, ask_mult) = self.tox_mults;
        if bid_mult > Decimal::ONE {
            desired_bid -= half_spread * (bid_mult - Decimal::ONE);
        }
        if ask_mult > Decimal::ONE {
            desired_ask += half_spread * (ask_mult - Decimal::ONE);
        }
        let (desired_bid, desired_ask) = self.clamp_to_collar(venue, fair, desired_bid, desired_ask);
        // Post-only never crosses the touch: when |skew| exceeds the half
        // spread, join the best bid/ask instead of resting through it.
        let clamped = (desired_bid.min(best_bid.price), desired_ask.max(best_ask.price));
        let aged = self.inventory_age.update(self.net_base, max_position, now);
        note_inventory_age(&mut self.inventory_aged, aged, self.net_base);
        let (desired_bid, desired_ask) = aged_quotes(aged, clamped, (best_bid.price, best_ask.price));
        let size = round_size_to_step(self.raw_quote_size(mid), book_lot_step(orderbook));
        let input = RequoteInput {
            desired_bid,
            desired_ask,
            size,
            half_spread,
            threshold: mid * shared_core::math::bps_to_fraction(self.cfg.quoting.requote_threshold_bps),
            max_life_ms: self.cfg.quoting.max_quote_life_ms,
            now,
        };
        // Publish what actually rests in the (paper) book, not the target.
        let resting = self.resting.get(&venue).copied();
        let margin = touch_tick(orderbook) * Decimal::from(self.touch_margin_ticks);
        let plan = adjust_plan(
            plan_requote(&input, resting.as_ref()),
            resting.as_ref(),
            &input,
            (best_bid.price, best_ask.price, margin),
            (bid_mult, ask_mult),
            pulled,
        );
        let mut sent = false;
        let (bid, ask) = if let Some((bid, ask)) = plan {
            // Final clamp on what is actually sent (held sides included).
            let (bid, ask) = clamp_to_touch_margin(bid, ask, best_bid.price, best_ask.price, margin);
            // Venues reject off-grid prices; the book's finest visible step is
            // always a multiple of the venue tick, so this stays valid.
            let (bid, ask) = round_to_tick(bid, ask, touch_tick(orderbook));
            let mid_at_quote = self.aggregated_mid(now).unwrap_or(mid);
            let action = self.repost_action(venue, resting.as_ref(), (bid, ask), now);
            let action = self.pulled_action(venue, action, pulled, resting.as_ref(), (bid, ask), now);
            if let Some(sides) = action {
                sent = self.send_within_budget(venue, (bid, ask), sides, (size, mid_at_quote), now, trigger);
            }
            (bid, ask)
        } else {
            let r = self.resting[&venue];
            (r.bid.unwrap_or(desired_bid), r.ask.unwrap_or(desired_ask))
        };
        if trigger != RequoteTrigger::Cycle && !sent {
            return;
        }

        let (bid_size, ask_size) = self.sizes(venue, size);
        self.out.push(QuoteAction::Quote(Quote {
            venue,
            bid,
            ask,
            bid_size,
            ask_size,
            skew_bps: shared_core::math::to_f64(skew_bps),
            timestamp: now,
        }));
    }

    /// Sends the requote when the venue's order budget has room for its
    /// Places (the event paths also leave [`EVENT_RESERVE_ORDERS`] to the
    /// cycle). Without room the Places are skipped and logged, but a cancel
    /// never needs budget (S3R-06): a pull and the cycle still take the outdated
    /// quotes off; a plain book event leaves that to the next cycle. Returns
    /// whether the requote was sent.
    fn send_within_budget(
        &mut self,
        venue: Venue,
        prices: (Decimal, Decimal),
        sides: (bool, bool, bool),
        (size, mid_at_quote): (Decimal, Decimal),
        now: DateTime<Utc>,
        trigger: RequoteTrigger,
    ) -> bool {
        if trigger == RequoteTrigger::Cycle && self.paced_cycle && n_since(&self.last_requote, venue, now) < self.event.min_requote_ms {
            return false;
        }
        let n = usize::from(sides.0) + usize::from(sides.1);
        let reserve = if trigger == RequoteTrigger::Cycle { 0 } else { EVENT_RESERVE_ORDERS };
        if !self.budget.allows(venue, n, reserve, now) {
            self.budget_skips += 1;
            if self.budget_skips.is_power_of_two() {
                warn!(venue = ?venue, trigger = ?trigger, skips = self.budget_skips, "order budget spent, requote skipped");
            }
            let rests = self.resting.get(&venue).is_some_and(|r| r.bid.is_some() || r.ask.is_some());
            if sides.2 && rests && trigger != RequoteTrigger::BookEvent {
                self.place_quote(venue, prices, (false, false, true), size, now, mid_at_quote);
            }
            return false;
        }
        self.budget.record(venue, n, now);
        self.last_requote.insert(venue, now);
        self.place_quote(venue, prices, sides, size, now, mid_at_quote);
        true
    }

    /// Replaces this venue's orders: cancel everything resting, then post a
    /// post-only bid and ask. The paper venue has no queue position, so
    /// re-posting an unchanged side at the same price loses nothing.
    fn place_quote(
        &mut self,
        venue: Venue,
        (bid, ask): (Decimal, Decimal),
        (post_bid, post_ask, cancel): (bool, bool, bool),
        size: Decimal,
        now: DateTime<Utc>,
        mid_at_quote: Decimal,
    ) {
        // Always cancel first, even when `resting` has no entry: it is cleared
        // on stale/pause, and a cancel that did not land must not leave the old
        // pair next to the new one (double send).
        if cancel {
            self.out.push(QuoteAction::Order(OrderCmd::CancelAllVenue(venue)));
        }
        let (bid_size, ask_size) = self.sizes(venue, size);
        for (post, side, price, size) in [(post_bid, Side::Buy, bid, bid_size), (post_ask, Side::Sell, ask, ask_size)] {
            if !post {
                if cancel && self.no_room(venue, side) {
                    self.left_out.insert((venue, side));
                }
                continue;
            }
            self.left_out.remove(&(venue, side));
            let client_order_id = (self.next_id)();
            self.out.push(QuoteAction::Order(OrderCmd::Place(PlaceOrderCmd {
                client_order_id,
                venue,
                side,
                price,
                size,
                post_only: true,
                mid_at_quote: Some(mid_at_quote),
            })));
            self.sent_ids.insert((venue, side), client_order_id);
        }
        // A side that is not posted stays as it was, unless the cancel swept it.
        let prev = self.resting.get(&venue).copied();
        let kept = |old: Option<Decimal>| if cancel { None } else { old };
        self.resting.insert(
            venue,
            RestingQuote {
                bid: if post_bid { Some(bid) } else { kept(prev.and_then(|r| r.bid)) },
                ask: if post_ask { Some(ask) } else { kept(prev.and_then(|r| r.ask)) },
                size,
                placed_at: if cancel { now } else { prev.map_or(now, |r| r.placed_at) },
            },
        );
    }

    /// Cancels all open orders on `venue` (stale data or non-running mode)
    /// and, on first transition into stale, emits a [`AlertKind::StaleData`]
    /// alert. The log gets fewer lines than there are alerts (`EpisodeLog`).
    fn handle_stale(&mut self, venue: Venue, age_ms: u64, now: DateTime<Utc>) {
        self.cancel_venue(venue);
        // No book yet: pulled, nothing to report.
        if age_ms == u64::MAX {
            return;
        }

        let new = self.stale_alerted.insert(venue);
        let known_ms = i64::try_from(age_ms).unwrap_or(i64::MAX);
        if let Some(line) = self.stale_log[venue as usize].observe(now, new, age_ms, known_ms) {
            let message = if line.lasting {
                "orderbook data stale for over 5 s, quoting for venue stays paused"
            } else {
                "orderbook data stale, pausing quoting for venue"
            };
            warn!(venue = ?venue, age_ms, episodes = line.episodes, max_age_ms = line.worst, "{message}");
        }
        if new {
            let alert = Alert {
                severity: AlertSeverity::Warning,
                kind: AlertKind::StaleData,
                venue: Some(venue),
                message: format!("orderbook data stale ({age_ms}ms), quoting paused for {venue:?}"),
                timestamp: now,
            };
            self.out.push(QuoteAction::Alert(alert));
        }
    }

    /// Cancels everything on `venue` and forgets what rested there.
    fn cancel_venue(&mut self, venue: Venue) {
        self.resting.remove(&venue);
        self.out.push(QuoteAction::Order(OrderCmd::CancelAllVenue(venue)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::{Level, Regime, Trade};

    use crate::quoting::lead::LeadPullSettings;

    fn cfg() -> QuotingEngineConfig {
        QuotingEngineConfig {
            quoting: QuotingConfigValues {
                cycle_interval_ms: 500,
                base_spread_bps: dec!(10),
                max_skew_bps: dec!(25),
                quote_notional_pct: dec!(0.02),
                requote_threshold_bps: dec!(1),
                max_quote_life_ms: 30_000,
            },
            capital_usd: dec!(10000),
            max_position_pct: dec!(0.40),
            stale_threshold_ms: 500,
        }
    }

    fn t0() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-26T10:00:00Z").unwrap().with_timezone(&Utc)
    }

    fn at(ms: i64) -> DateTime<Utc> {
        t0() + chrono::Duration::milliseconds(ms)
    }

    /// Ids 1, 2, 3, ... in the order the core asks for them.
    fn core() -> QuotingCore {
        let mut n = 0_u128;
        QuotingCore::new(cfg(), t0(), move || {
            n += 1;
            Uuid::from_u128(n)
        })
    }

    fn book(venue: Venue, mid: Decimal, timestamp: DateTime<Utc>) -> Orderbook {
        Orderbook {
            venue,
            bids: vec![Level::new(mid - dec!(0.5), dec!(1))],
            asks: vec![Level::new(mid + dec!(0.5), dec!(1))],
            timestamp,
            sequence: 1,
        }
    }

    /// One short line per action, so a test can compare whole sequences.
    fn lines(out: &[QuoteAction]) -> Vec<String> {
        out.iter()
            .map(|a| match a {
                QuoteAction::Order(OrderCmd::Place(p)) => {
                    format!("place {:?} {:?} {} #{}", p.venue, p.side, p.price.normalize(), p.client_order_id.as_u128())
                }
                QuoteAction::Order(OrderCmd::CancelAllVenue(v)) => format!("cancel {v:?}"),
                QuoteAction::Order(OrderCmd::Cancel(c)) => format!("unexpected {c:?}"),
                QuoteAction::Quote(q) => format!("quote {:?} {} {}", q.venue, q.bid.normalize(), q.ask.normalize()),
                QuoteAction::Alert(a) => format!("alert {:?} {}", a.venue, a.timestamp.timestamp_millis()),
            })
            .collect()
    }

    fn cycle(core: &mut QuotingCore, mode: RunMode, now: DateTime<Utc>) -> Vec<String> {
        let mut out = Vec::new();
        core.on_cycle(mode, now, &mut out);
        lines(&out)
    }

    #[test]
    fn should_emit_cancel_bid_ask_quote_per_venue_in_order_with_injected_ids() {
        let mut c = core();
        c.on_orderbook(book(Venue::Binance, dec!(2000), t0()));
        c.on_orderbook(book(Venue::Kraken, dec!(2000), t0()));
        assert_eq!(
            cycle(&mut c, RunMode::Running, t0()),
            [
                "cancel Binance",
                "place Binance Buy 1999 #1",
                "place Binance Sell 2001 #2",
                "quote Binance 1999 2001",
                "cancel Coinbase", // no book yet: pulled, no alert
                "cancel Kraken",
                "place Kraken Buy 1999 #3",
                "place Kraken Sell 2001 #4",
                "quote Kraken 1999 2001",
            ]
        );
        // Same market next cycle: quotes are published, nothing is re-sent.
        assert_eq!(
            cycle(&mut c, RunMode::Running, at(100)),
            ["quote Binance 1999 2001", "cancel Coinbase", "quote Kraken 1999 2001"]
        );
    }

    #[test]
    fn should_only_cancel_every_venue_when_not_running() {
        for mode in [RunMode::Paused, RunMode::Killed] {
            let mut c = core();
            c.on_orderbook(book(Venue::Binance, dec!(2000), t0()));
            assert_eq!(cycle(&mut c, mode, t0()), ["cancel Binance", "cancel Coinbase", "cancel Kraken"]);
        }
    }

    #[test]
    fn should_alert_once_at_the_given_now_when_a_book_goes_stale() {
        let mut c = core();
        c.on_orderbook(book(Venue::Binance, dec!(2000), t0()));
        let alert = format!("alert Some(Binance) {}", at(600).timestamp_millis());
        assert_eq!(
            cycle(&mut c, RunMode::Running, at(600)),
            ["cancel Binance", alert.as_str(), "cancel Coinbase", "cancel Kraken"]
        );
        assert_eq!(
            cycle(&mut c, RunMode::Running, at(1_100)),
            ["cancel Binance", "cancel Coinbase", "cancel Kraken"]
        );
    }

    #[test]
    fn should_repost_only_the_rejected_side_after_the_backoff() {
        let mut c = core();
        c.on_orderbook(book(Venue::Binance, dec!(2000), t0()));
        cycle(&mut c, RunMode::Running, t0());
        let reject = |id: u128| PlaceReject {
            venue: Venue::Binance,
            side: Side::Buy,
            client_order_id: Uuid::from_u128(id),
            reason: "post_only_cross".into(),
        };
        c.on_place_reject_at(&reject(99), t0()); // not our last bid: ignored
        assert!(c.resting[&Venue::Binance].bid.is_some());
        c.on_place_reject_at(&reject(1), t0());
        assert_eq!(cycle(&mut c, RunMode::Running, at(400))[0], "quote Binance 1999 2001", "backed off");

        c.on_orderbook(book(Venue::Binance, dec!(2000), at(1_000)));
        assert_eq!(
            cycle(&mut c, RunMode::Running, at(1_000))[..2],
            ["place Binance Buy 1999 #3", "quote Binance 1999 2001"]
        );
    }

    #[test]
    fn should_leave_out_the_side_without_room_and_bring_it_back_alone() {
        let mut c = core();
        c.on_orderbook(book(Venue::Binance, dec!(2000), t0()));
        c.on_venue_room(Venue::Binance, dec!(0), dec!(100));
        let binance = |c: &mut QuotingCore, ms: i64| -> Vec<String> {
            cycle(c, RunMode::Running, at(ms)).into_iter().filter(|a| a.contains("Binance")).collect()
        };
        assert_eq!(binance(&mut c, 0), ["cancel Binance", "place Binance Sell 2001 #1", "quote Binance 1999 2001"]);
        assert_eq!(binance(&mut c, 100), ["quote Binance 1999 2001"], "the ask keeps its place");
        c.on_venue_room(Venue::Binance, dec!(100), dec!(100));
        assert_eq!(binance(&mut c, 200), ["place Binance Buy 1999 #2", "quote Binance 1999 2001"]);
    }

    #[test]
    fn should_take_an_outdated_side_off_when_its_replacement_has_no_room() {
        let mut c = core();
        c.on_orderbook(book(Venue::Binance, dec!(2000), t0()));
        cycle(&mut c, RunMode::Running, t0());
        c.on_venue_room(Venue::Binance, dec!(0), dec!(100));
        // Nothing to replace: both stay.
        assert_eq!(cycle(&mut c, RunMode::Running, at(100))[0], "quote Binance 1999 2001");
        // The market runs through the bid; the ask is held or moved, the bid must go.
        c.on_orderbook(book(Venue::Binance, dec!(1990), at(200)));
        let out = cycle(&mut c, RunMode::Running, at(200));
        assert_eq!(out[0], "cancel Binance");
        assert!(!out.iter().any(|a| a.contains("place Binance Buy")), "{out:?}");
        assert!(c.resting[&Venue::Binance].bid.is_none() && c.resting[&Venue::Binance].ask.is_some());
    }

    #[test]
    fn should_replace_the_filled_side_and_follow_position_and_regime() {
        let mut c = core();
        c.on_orderbook(book(Venue::Binance, dec!(2000), t0()));
        cycle(&mut c, RunMode::Running, t0());
        c.on_fill(Venue::Binance, Side::Buy, dec!(1999), t0());
        c.on_position(dec!(0.1)); // 5% of the limit: skew 1.25 bps = 0.25
        c.on_regime(RegimeState {
            regime: Regime::Ranging,
            confidence: 1.0,
            spread_mult: 2.0, // half-spread 1 -> 2
            size_mult: 1.0,
            timestamp: t0(),
        });
        // raw bid 1997.75 on the 0.1 grid; the resting ask is held (desired 2001.75 is further out)
        assert_eq!(
            cycle(&mut c, RunMode::Running, at(100))[..3],
            ["cancel Binance", "place Binance Buy 1997.7 #3", "place Binance Sell 2001 #4"]
        );
    }

    #[test]
    fn should_feed_toxicity_from_lead_venue_trades_only() {
        let widened = |venue: Venue| {
            let mut c = core().with_toxicity(ToxicitySettings { enabled: true, ..ToxicitySettings::default() });
            for i in 0..124 {
                c.on_orderbook(book(Venue::Binance, dec!(2000), at(i * 250)));
            }
            let now = at(31_000);
            let mut surge = book(Venue::Binance, dec!(2000), now);
            surge.bids[0].size = dec!(500);
            c.on_orderbook(surge);
            for _ in 0..20 {
                let trade = Trade {
                    trade_id: "t".into(),
                    venue,
                    side: Side::Buy,
                    size: dec!(0.1),
                    price: dec!(2000),
                    timestamp: now,
                    is_our_fill: false,
                };
                c.on_trade(&trade, now);
            }
            cycle(&mut c, RunMode::Running, now);
            c.tox_mults.1 > Decimal::ONE
        };
        assert!(widened(Venue::Binance));
        assert!(!widened(Venue::Kraken));
    }

    fn event_on() -> EventRequoteSettings {
        EventRequoteSettings { enabled: true, min_requote_ms: 100, max_orders_per_window: 45, window_ms: 10_000 }
    }

    #[test]
    fn should_requote_on_a_book_event_only_when_due_and_running() {
        let event = |c: &mut QuotingCore, mode: RunMode, now: DateTime<Utc>| {
            let mut out = Vec::new();
            c.on_book_event(Venue::Binance, mode, now, &mut out);
            lines(&out)
        };
        let quoted = |c: QuotingCore| {
            let mut c = c;
            c.on_orderbook(book(Venue::Binance, dec!(2000), t0()));
            cycle(&mut c, RunMode::Running, t0());
            c.on_orderbook(book(Venue::Binance, dec!(2001), at(50)));
            c
        };
        let mut c = quoted(core().with_event_requote(event_on()));
        assert!(!c.book_event_due(Venue::Binance, at(50)), "inside min_requote_ms");
        assert!(event(&mut c, RunMode::Running, at(50)).is_empty());
        assert!(!c.book_event_due(Venue::Coinbase, at(100)), "a venue that is not quoted is left to the cycle");
        assert!(c.book_event_due(Venue::Binance, at(100)));
        assert!(event(&mut c, RunMode::Paused, at(100)).is_empty());
        // half-spread 5 bps of 2001 = 1.0005: 1999.9995 rounds down to the 0.1 grid
        assert_eq!(event(&mut c, RunMode::Running, at(100))[..2], ["cancel Binance", "place Binance Buy 1999.9 #3"]);

        let mut off = quoted(core());
        assert!(!off.book_event_due(Venue::Binance, at(100)), "off by default");
        assert!(event(&mut off, RunMode::Running, at(100)).is_empty());
    }

    #[test]
    fn should_pull_the_lagging_side_at_once_and_drop_pulls_when_not_running() {
        let pull = LeadSettings {
            pull: LeadPullSettings { enabled: true, ..LeadPullSettings::default() },
            ..LeadSettings::default()
        };
        let moved = || {
            let mut c = core().with_lead(pull);
            c.on_orderbook(book(Venue::Binance, dec!(2000), t0()));
            c.on_orderbook(book(Venue::Coinbase, dec!(2000), t0()));
            cycle(&mut c, RunMode::Running, t0());
            assert!(!c.has_pulls());
            c.on_orderbook(book(Venue::Binance, dec!(2000.8), at(100)));
            assert!(c.has_pulls());
            c
        };
        let mut c = moved();
        let mut out = Vec::new();
        c.flush_pulls(RunMode::Running, at(100), &mut out);
        assert_eq!(
            lines(&out),
            ["cancel Coinbase", "place Coinbase Buy 1999 #5", "quote Coinbase 1999 2001"]
        );

        let mut c = moved();
        out.clear();
        c.flush_pulls(RunMode::Paused, at(100), &mut out);
        assert!(out.is_empty());
        assert!(!c.has_pulls(), "pulls queued while paused are dropped");
    }

    #[test]
    fn should_give_the_same_actions_for_the_same_inputs() {
        let run = || {
            let mut c = core().with_event_requote(event_on());
            let mut out = Vec::new();
            for i in 0..200_i64 {
                let now = at(i * 100);
                let mid = dec!(2000) + Decimal::from(i * 7 % 13) / dec!(10);
                let venue = Venue::ALL[usize::try_from(i % 3).unwrap()];
                c.on_orderbook(book(venue, mid, now));
                c.on_book_event(venue, RunMode::Running, now, &mut out);
                if i % 5 == 0 {
                    c.on_cycle(RunMode::Running, now, &mut out);
                }
                if i % 17 == 0 {
                    c.on_fill(venue, Side::Sell, mid, now);
                }
            }
            format!("{out:?}")
        };
        assert_eq!(run(), run());
    }

    /// S3R-05 (S3R-26): a second pull of the same venue inside `min_requote_ms`
    /// waits, is not lost, and goes out as soon as the pause is over.
    #[test]
    fn should_hold_a_second_pull_until_min_requote_ms_has_passed() {
        let mut c = core()
            .with_event_requote(EventRequoteSettings { enabled: false, ..event_on() })
            .with_lead(LeadSettings {
                pull: LeadPullSettings { enabled: true, ..LeadPullSettings::default() },
                ..LeadSettings::default()
            });
        let flush = |c: &mut QuotingCore, ms: i64| {
            let mut out = Vec::new();
            c.flush_pulls(RunMode::Running, at(ms), &mut out);
            lines(&out)
        };
        c.on_orderbook(book(Venue::Binance, dec!(2000), t0()));
        c.on_orderbook(book(Venue::Coinbase, dec!(2000), t0()));
        cycle(&mut c, RunMode::Running, t0());

        c.on_orderbook(book(Venue::Binance, dec!(2000.8), at(100))); // +4 bps: asks off
        assert_eq!(flush(&mut c, 100)[..2], ["cancel Coinbase", "place Coinbase Buy 1999 #5"]);

        c.on_orderbook(book(Venue::Binance, dec!(1999.2), at(150))); // -8 bps: bids off
        for ms in [150, 199] {
            assert!(flush(&mut c, ms).is_empty(), "{} ms after the last pull", ms - 100);
            assert!(c.has_pulls(), "the pull waits, it is not dropped");
        }
        assert_eq!(flush(&mut c, 200)[..2], ["cancel Coinbase", "place Coinbase Sell 2001 #6"]);
        assert!(!c.has_pulls());
    }
}
