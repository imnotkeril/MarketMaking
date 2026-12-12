//! Quoting Engine (§5.4): runs on a fixed cycle (default 500ms,
//! `quoting.cycle_interval_ms`), producing a [`Quote`] per venue from the
//! latest orderbook, regime state, and net position.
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
//! engine cancels all open orders on that venue (`OrderCmd::CancelAllVenue`)
//! and skips quoting it until fresh data arrives (§5.1, §5.4). When the run
//! mode is `Paused` or `Killed`, all venues are cancelled and no quotes are
//! produced.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::types::{
    Alert, AlertKind, AlertSeverity, Fill, OrderCmd, Orderbook, PlaceOrderCmd, Quote, RegimeState, RunMode, Side,
    Venue,
};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::bus::{Bus, PlaceReject};
use crate::clock::SharedClock;
use crate::config::{usd_to_base, QuotingConfig, VenueSpreadOffsets};

use super::avellaneda::{AsModel, AsSettings};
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

/// Configuration needed by the [`QuotingEngine`] beyond [`QuotingConfig`]:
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

/// Quoting Engine task (§5.4). Maintains the latest per-venue [`Orderbook`],
/// [`RegimeState`], and net position from the bus, and on each cycle
/// produces a [`Quote`] per venue (or cancels on stale data / non-running
/// mode).
pub struct QuotingEngine {
    bus: Bus,
    cfg: QuotingEngineConfig,
    orderbooks: HashMap<Venue, Orderbook>,
    regime: RegimeState,
    net_base: Decimal,
    /// Venues for which a stale-data alert has already been emitted, so we
    /// don't spam the alert channel every cycle while stale.
    stale_alerted: HashSet<Venue>,
    /// Orders we believe are resting per venue (cleared on cancel/fill).
    resting: HashMap<Venue, RestingQuote>,
    /// Client id of the last Place sent per venue and side, so a router
    /// reject only clears the side it belongs to (R-09).
    sent_ids: HashMap<(Venue, Side), Uuid>,
    /// Distance kept from the opposite touch, in price ticks (R-25).
    touch_margin_ticks: u32,
    /// Fair-value reference (S2-T03): microprice offset and OFI shift of the
    /// lead venue's book. Default = plain mid, no shift.
    fair_value: FairValue,
    /// Toxicity-adaptive spread (S2-T02); inert unless enabled.
    toxicity: ToxicityState,
    /// Half-spread multipliers `(bid, ask)` of the current cycle; exactly
    /// `(1, 1)` while the feature is off, which skips every adjustment.
    tox_mults: (Decimal, Decimal),
    /// Per (venue, side) re-post backoff after a router reject (S2R-02).
    reject_backoff: HashMap<(Venue, Side), RejectBackoff>,
    /// Risk price collar in bps (`risk.price_collar_bps`); `None` = no clamp.
    price_collar_bps: Option<Decimal>,
    /// The collar clamp has been logged once.
    collar_clamp_logged: std::sync::atomic::AtomicBool,
    /// Max distance (bps) of a venue mid from its nearest fresh peer before
    /// the venue is paused; zero = off.
    max_venue_divergence_bps: Decimal,
    /// Venues paused for divergence (alert sent once per episode).
    divergent: HashSet<Venue>,
    /// Inventory age limit (T-09); inert unless configured.
    inventory_age: InventoryAge,
    /// The aged-inventory mode is on (logged once per episode).
    inventory_aged: bool,
    /// Per-venue extra distance per side in bps (T-06); zero = none.
    venue_spread_offsets: VenueSpreadOffsets,
    /// Event-driven requote (S3-E01); off by default.
    event: EventRequoteSettings,
    /// Places sent per venue in the risk order-rate window (unlimited while
    /// the event path is off).
    budget: OrderBudget,
    /// Last time a requote was sent per venue (any trigger).
    last_requote: HashMap<Venue, DateTime<Utc>>,
    /// Last immediate pull per venue, paced by `min_requote_ms` (S3R-05).
    last_pull: HashMap<Venue, DateTime<Utc>>,
    /// Requotes skipped because the order budget was spent.
    budget_skips: u64,
    /// Time source (S3-B01): the wall clock live, simulated time in the backtest.
    clock: SharedClock,
    /// Lead-venue fair value and side pull (S3-E03 / S3-E02); inert unless enabled.
    lead: LeadState,
    /// Avellaneda-Stoikov spread and skew (S3-T01, `quoting.model: as`);
    /// `None` = the linear model.
    avellaneda: Option<AsModel>,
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
struct RejectBackoff {
    streak: u32,
    /// No re-post of the side before this instant.
    until: DateTime<Utc>,
}

/// First backoff after a reject; doubles per consecutive reject.
const REJECT_BACKOFF_BASE_MS: i64 = 1_000;
/// Upper bound of the reject backoff.
const REJECT_BACKOFF_MAX_MS: i64 = 30_000;
/// Share of the price collar the widened quotes may use (the rest is margin
/// for the fair-value offset, S2R-03).
pub const COLLAR_USE_FRACTION: Decimal = Decimal::from_parts(9, 0, 0, false, 1);

impl QuotingEngine {
    #[must_use]
    pub fn new(bus: Bus, cfg: QuotingEngineConfig) -> Self {
        let clock = crate::clock::system();
        Self {
            bus,
            cfg,
            orderbooks: HashMap::new(),
            regime: RegimeState {
                regime: shared_core::types::Regime::Ranging,
                confidence: 1.0,
                spread_mult: 1.0,
                size_mult: 1.0,
                timestamp: clock.now(),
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
            price_collar_bps: None,
            collar_clamp_logged: std::sync::atomic::AtomicBool::new(false),
            max_venue_divergence_bps: Decimal::ZERO,
            divergent: HashSet::new(),
            inventory_age: InventoryAge::new(0, Decimal::ONE),
            inventory_aged: false,
            venue_spread_offsets: VenueSpreadOffsets::default(),
            event: EventRequoteSettings::default(),
            budget: OrderBudget::new(usize::MAX, 10_000),
            last_requote: HashMap::new(),
            last_pull: HashMap::new(),
            budget_skips: 0,
            clock,
            lead: LeadState::new(LeadSettings::default()),
            avellaneda: None,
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

    /// Replaces the time source (backtest: simulated time). Live keeps the
    /// default wall clock.
    #[must_use]
    pub fn with_clock(mut self, clock: SharedClock) -> Self {
        self.regime.timestamp = clock.now();
        self.clock = clock;
        self
    }

    /// Sets `quoting.event_driven` / `min_requote_ms` and the order budget
    /// (S3-E01). Disabled settings leave the engine as before.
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
    async fn handle_divergent(&mut self, venue: Venue, bps: Decimal) {
        self.cancel_venue(venue).await;
        if self.divergent.insert(venue) {
            warn!(venue = ?venue, divergence_bps = %bps, "venue mid diverges from every peer, pausing quoting for venue");
            let alert = Alert {
                severity: AlertSeverity::Warning,
                kind: AlertKind::StaleData,
                venue: Some(venue),
                message: format!(
                    "{venue:?} mid {bps} bps from the nearest venue (limit {} bps), quoting paused",
                    self.max_venue_divergence_bps
                ),
                timestamp: self.clock.now(),
            };
            let _ = self.bus.alert_tx.send(alert);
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
    fn on_orderbook(&mut self, ob: Orderbook) {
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
    /// that bounces cannot flood it (S3R-05).
    async fn flush_pulls(&mut self) {
        self.flush_pulls_at(self.clock.now()).await;
    }

    async fn flush_pulls_at(&mut self, now: DateTime<Utc>) {
        let venues = std::mem::take(&mut self.lead.new_pulls);
        if venues.is_empty() || self.bus.run_mode().await != RunMode::Running {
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
            self.quote_venue_as(v, now, RequoteTrigger::Pull).await;
        }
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
        mask_pulled(action, side, rests, kept_held, !self.backed_off(venue, kept, now))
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
    fn on_place_reject(&mut self, reject: &PlaceReject) {
        self.on_place_reject_at(reject, self.clock.now());
    }

    fn on_place_reject_at(&mut self, reject: &PlaceReject, now: DateTime<Utc>) {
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
        let (skip_bid, skip_ask) = (self.backed_off(venue, Side::Buy, now), self.backed_off(venue, Side::Sell, now));
        let bid_held = resting.is_some_and(|r| r.bid == Some(bid));
        let ask_held = resting.is_some_and(|r| r.ask == Some(ask));
        let rej_bid = self.reject_backoff.contains_key(&(venue, Side::Buy));
        let rej_ask = self.reject_backoff.contains_key(&(venue, Side::Sell));
        let bid_missing = resting.is_some_and(|r| r.bid.is_none());
        let ask_missing = resting.is_some_and(|r| r.ask.is_none());
        match (skip_bid, skip_ask) {
            (true, true) => None,
            (true, false) => (!ask_held).then_some((false, true, true)),
            (false, true) => (!bid_held).then_some((true, false, true)),
            // Backoff over: re-post only the rejected side, leave the other resting.
            (false, false) if rej_bid && bid_missing && ask_held => Some((true, false, false)),
            (false, false) if rej_ask && ask_missing && bid_held => Some((false, true, false)),
            (false, false) => Some((true, true, true)),
        }
    }

    /// The side may not be re-posted yet after a reject.
    fn backed_off(&self, venue: Venue, side: Side, now: DateTime<Utc>) -> bool {
        self.reject_backoff.get(&(venue, side)).is_some_and(|b| b.until > now)
    }

    /// Runs the quoting loop until the kill switch is triggered. Intended to
    /// be spawned as a `tokio` task.
    pub async fn run(mut self) {
        let mut orderbook_rx = self.bus.subscribe_orderbook();
        let mut regime_rx = self.bus.subscribe_regime();
        let mut position_rx = self.bus.subscribe_positions();
        let mut fill_rx = self.bus.subscribe_fills();
        let mut reject_rx = self.bus.subscribe_place_rejects();
        let mut trade_rx = self.bus.subscribe_trades();
        let tox_on = self.toxicity.enabled();

        let mut ticker = tokio::time::interval(Duration::from_millis(self.cfg.quoting.cycle_interval_ms));

        loop {
            if self.bus.is_killed() {
                debug!("quoting engine stopping: kill switch active");
                break;
            }

            // Fixed priority instead of tokio's random pick, so a replay is
            // reproducible (S3R-02): own-order news first (rare, and the next
            // decision depends on it), then the cycle, then the two busy feeds.
            // The cycle drains the books, so it can never be starved by them.
            tokio::select! {
                biased;
                Ok(fill) = fill_rx.recv() => {
                    self.on_fill(&fill);
                }
                Ok(reject) = reject_rx.recv() => {
                    self.on_place_reject(&reject);
                }
                Ok(position) = position_rx.recv() => {
                    self.net_base = position.net_eth;
                }
                Ok(regime) = regime_rx.recv() => {
                    self.regime = regime;
                }
                _ = ticker.tick() => {
                    self.drain_updates(&mut orderbook_rx, &mut regime_rx, &mut position_rx);
                    self.run_cycle().await;
                }
                Ok(trade) = trade_rx.recv(), if tox_on => {
                    if trade.venue == LEAD_VENUE {
                        self.toxicity.on_trade(&trade, self.clock.now());
                    }
                }
                Ok(ob) = orderbook_rx.recv() => {
                    let venue = ob.venue;
                    self.on_orderbook(ob);
                    self.flush_pulls().await;
                    if self.event.enabled {
                        self.on_book_event(venue, self.clock.now()).await;
                    }
                }
            }
        }
    }

    /// Drains any additional pending broadcast messages without blocking, so
    /// a cycle uses the freshest available state even if multiple updates
    /// arrived between ticks.
    fn drain_updates(
        &mut self,
        orderbook_rx: &mut tokio::sync::broadcast::Receiver<Orderbook>,
        regime_rx: &mut tokio::sync::broadcast::Receiver<RegimeState>,
        position_rx: &mut tokio::sync::broadcast::Receiver<shared_core::types::PositionState>,
    ) {
        while let Ok(ob) = orderbook_rx.try_recv() {
            self.on_orderbook(ob);
        }
        while let Ok(regime) = regime_rx.try_recv() {
            self.regime = regime;
        }
        while let Ok(position) = position_rx.try_recv() {
            self.net_base = position.net_eth;
        }
    }

    /// A filled side is no longer resting; the next cycle re-places it.
    fn on_fill(&mut self, fill: &Fill) {
        self.toxicity.on_fill(fill.side, fill.price, self.clock.now());
        // A fill proves the side's quotes are accepted.
        self.reject_backoff.remove(&(fill.venue, fill.side));
        if let Some(r) = self.resting.get_mut(&fill.venue) {
            match fill.side {
                Side::Buy => r.bid = None,
                Side::Sell => r.ask = None,
            }
        }
    }

    /// Runs a single quoting cycle for all venues.
    async fn run_cycle(&mut self) {
        let mode = self.bus.run_mode().await;
        if mode != RunMode::Running {
            for venue in Venue::ALL {
                self.cancel_venue(venue).await;
            }
            return;
        }

        let now = self.clock.now();
        self.refresh_toxicity(now);
        if self.avellaneda.is_some() {
            let mid = self.aggregated_mid(now).map(shared_core::math::to_f64);
            if let (Some(model), Some(mid)) = (self.avellaneda.as_mut(), mid) {
                model.observe(mid, now);
            }
        }
        for venue in Venue::ALL {
            self.quote_venue(venue, now).await;
        }
    }

    /// Event path (S3-E01): re-runs the requote decision of the venue whose
    /// book just changed. Paced by `min_requote_ms`; stale, divergent,
    /// not-yet-quoted and non-running venues are left to the cycle, which
    /// cancels and alerts.
    async fn on_book_event(&mut self, venue: Venue, now: DateTime<Utc>) {
        let min_ms = i64::try_from(self.event.min_requote_ms).unwrap_or(i64::MAX);
        if self.last_requote.get(&venue).is_some_and(|t| (now - *t).num_milliseconds() < min_ms) {
            return;
        }
        if self.divergent.contains(&venue) || self.stale_alerted.contains(&venue) || !self.resting.contains_key(&venue) {
            return;
        }
        if self.bus.run_mode().await != RunMode::Running {
            return;
        }
        self.quote_venue_as(venue, now, RequoteTrigger::BookEvent).await;
    }

    /// Recomputes the toxicity multipliers once per cycle (S2-T02): takes the
    /// 5 s markouts that came due, then evaluates factor and hit side.
    fn refresh_toxicity(&mut self, now: DateTime<Utc>) {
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

    /// Quotes a single venue, or cancels it if data is missing/stale.
    /// Quote size in base units before lot rounding (notional x regime mult).
    fn raw_quote_size(&self, mid: Decimal) -> Decimal {
        quote_size(self.cfg.quote_notional_usd(), mid, self.regime.size_mult)
    }

    async fn quote_venue(&mut self, venue: Venue, now: chrono::DateTime<Utc>) {
        self.quote_venue_as(venue, now, RequoteTrigger::Cycle).await;
    }

    /// One requote decision of `venue`. The event path publishes a [`Quote`]
    /// only when it sent something.
    async fn quote_venue_as(&mut self, venue: Venue, now: chrono::DateTime<Utc>, trigger: RequoteTrigger) {
        let Some(orderbook) = self.orderbooks.get(&venue) else {
            self.handle_stale(venue, u64::MAX).await;
            return;
        };

        let age_ms = (now - orderbook.timestamp).num_milliseconds().max(0) as u64;
        if age_ms > self.cfg.stale_threshold_ms {
            self.handle_stale(venue, age_ms).await;
            return;
        }

        let (Some(mid), Some(best_bid), Some(best_ask)) =
            (orderbook.mid_price(), orderbook.best_bid(), orderbook.best_ask())
        else {
            self.handle_stale(venue, age_ms).await;
            return;
        };
        // Size and limit are derived from the mid: no valid mid, no quote.
        if mid <= Decimal::ZERO {
            self.handle_stale(venue, age_ms).await;
            return;
        }

        if let Some(bps) = self.divergence_bps(venue, mid, now) {
            self.handle_divergent(venue, bps).await;
            return;
        }
        if self.divergent.remove(&venue) {
            info!(venue = ?venue, "venue mid back in line with peers, quoting resumed");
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
                sent = self.send_within_budget(venue, (bid, ask), sides, (size, mid_at_quote), now, trigger).await;
            }
            (bid, ask)
        } else {
            let r = self.resting[&venue];
            (r.bid.unwrap_or(desired_bid), r.ask.unwrap_or(desired_ask))
        };
        if trigger != RequoteTrigger::Cycle && !sent {
            return;
        }

        let quote = Quote {
            venue,
            bid,
            ask,
            bid_size: size,
            ask_size: size,
            skew_bps: shared_core::math::to_f64(skew_bps),
            timestamp: now,
        };

        if self.bus.quote_tx.send(quote).is_err() {
            debug!(venue = ?venue, "no subscribers for quote_tx");
        }
    }

    /// Sends the requote when the venue's order budget has room for its
    /// Places (the event paths also leave [`EVENT_RESERVE_ORDERS`] to the
    /// cycle). Without room the Places are skipped and logged, but a cancel
    /// never needs budget (S3R-06): a pull and the cycle still take the outdated
    /// quotes off; a plain book event leaves that to the next cycle. Returns
    /// whether the requote was sent.
    async fn send_within_budget(
        &mut self,
        venue: Venue,
        prices: (Decimal, Decimal),
        sides: (bool, bool, bool),
        (size, mid_at_quote): (Decimal, Decimal),
        now: DateTime<Utc>,
        trigger: RequoteTrigger,
    ) -> bool {
        let n = usize::from(sides.0) + usize::from(sides.1);
        let reserve = if trigger == RequoteTrigger::Cycle { 0 } else { EVENT_RESERVE_ORDERS };
        if !self.budget.allows(venue, n, reserve, now) {
            self.budget_skips += 1;
            if self.budget_skips.is_power_of_two() {
                warn!(venue = ?venue, trigger = ?trigger, skips = self.budget_skips, "order budget spent, requote skipped");
            }
            let rests = self.resting.get(&venue).is_some_and(|r| r.bid.is_some() || r.ask.is_some());
            if sides.2 && rests && trigger != RequoteTrigger::BookEvent {
                self.place_quote(venue, prices, (false, false, true), size, now, mid_at_quote).await;
            }
            return false;
        }
        self.budget.record(venue, n, now);
        self.last_requote.insert(venue, now);
        self.place_quote(venue, prices, sides, size, now, mid_at_quote).await;
        true
    }

    /// Replaces this venue's orders: cancel everything resting, then post a
    /// post-only bid and ask. The paper venue has no queue position, so
    /// re-posting an unchanged side at the same price loses nothing.
    async fn place_quote(
        &mut self,
        venue: Venue,
        (bid, ask): (Decimal, Decimal),
        (post_bid, post_ask, cancel): (bool, bool, bool),
        size: Decimal,
        now: DateTime<Utc>,
        mid_at_quote: Decimal,
    ) {
        let tx = &self.bus.order_cmd_tx;
        let (bid_id, ask_id) = (Uuid::new_v4(), Uuid::new_v4());
        let place = |side: Side, price: Decimal| {
            OrderCmd::Place(PlaceOrderCmd {
                client_order_id: if side == Side::Buy { bid_id } else { ask_id },
                venue,
                side,
                price,
                size,
                post_only: true,
                mid_at_quote: Some(mid_at_quote),
            })
        };
        // Always cancel first, even when `resting` has no entry: it is cleared
        // on stale/pause, and a cancel that did not land must not leave the old
        // pair next to the new one (double send).
        if cancel && tx.send(OrderCmd::CancelAllVenue(venue)).await.is_err() {
            warn!(venue = ?venue, "order_cmd_tx closed, cannot requote");
            return;
        }
        if post_bid && tx.send(place(Side::Buy, bid)).await.is_err() {
            warn!(venue = ?venue, "order_cmd_tx closed, cannot place quote");
            return;
        }
        if post_ask && tx.send(place(Side::Sell, ask)).await.is_err() {
            warn!(venue = ?venue, "order_cmd_tx closed, cannot place quote");
            return;
        }
        if post_bid {
            self.sent_ids.insert((venue, Side::Buy), bid_id);
        }
        if post_ask {
            self.sent_ids.insert((venue, Side::Sell), ask_id);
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
    /// alert.
    async fn handle_stale(&mut self, venue: Venue, age_ms: u64) {
        self.cancel_venue(venue).await;

        if age_ms != u64::MAX && self.stale_alerted.insert(venue) {
            warn!(venue = ?venue, age_ms, "orderbook data stale, pausing quoting for venue");
            let alert = Alert {
                severity: AlertSeverity::Warning,
                kind: AlertKind::StaleData,
                venue: Some(venue),
                message: format!("orderbook data stale ({age_ms}ms), quoting paused for {venue:?}"),
                timestamp: self.clock.now(),
            };
            let _ = self.bus.alert_tx.send(alert);
        }
    }

    /// Sends `OrderCmd::CancelAllVenue(venue)` on the order-command pipe.
    async fn cancel_venue(&mut self, venue: Venue) {
        self.resting.remove(&venue);
        if self.bus.order_cmd_tx.send(OrderCmd::CancelAllVenue(venue)).await.is_err() {
            warn!(venue = ?venue, "order_cmd_tx closed, cannot cancel venue");
        }
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::{Level, Regime};

    fn cfg() -> QuotingEngineConfig {
        QuotingEngineConfig {
            quoting: QuotingConfigValues {
                cycle_interval_ms: 500,
                base_spread_bps: dec!(10),
                max_skew_bps: dec!(25),
                // 2% of $10k = $200 = 0.1 base at mid 2000
                quote_notional_pct: dec!(0.02),
                requote_threshold_bps: dec!(1),
                max_quote_life_ms: 30_000,
            },
            capital_usd: dec!(10000),
            // 40% of $10k = $4000 = 2 base at mid 2000
            max_position_pct: dec!(0.40),
            stale_threshold_ms: 500,
        }
    }

    /// H-U1 defaults: 5% quote, 50% max position of $10k.
    fn cfg_h_u1() -> QuotingEngineConfig {
        let mut c = cfg();
        c.quoting.quote_notional_pct = dec!(0.05);
        c.max_position_pct = dec!(0.50);
        c
    }

    fn orderbook(venue: Venue, mid: Decimal, timestamp: chrono::DateTime<Utc>) -> Orderbook {
        let half = dec!(0.5);
        Orderbook {
            venue,
            bids: vec![Level::new(mid - half, dec!(1))],
            asks: vec![Level::new(mid + half, dec!(1))],
            timestamp,
            sequence: 1,
        }
    }

    #[tokio::test]
    async fn fresh_orderbook_produces_quote_with_zero_skew_when_flat() {
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let mut quote_rx = bus.subscribe_quotes();

        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));

        engine.quote_venue(Venue::Binance, now).await;

        let quote = quote_rx.try_recv().expect("quote sent");
        assert_eq!(quote.venue, Venue::Binance);
        assert_eq!(quote.skew_bps, 0.0);
        // half_spread = 5bps of 2000 = 1.0; bid = 2000-1=1999, ask=2000+1=2001
        assert_eq!(quote.bid, dec!(1999));
        assert_eq!(quote.ask, dec!(2001));
        assert_eq!(quote.bid_size, dec!(0.1));
    }

    #[tokio::test]
    async fn btc_and_eth_quote_the_same_usd_notional_in_their_own_units() {
        // H-B11: $500 per side whatever the pair.
        for (mid, expected_size) in [(dec!(60000), dec!(0.00833)), (dec!(3000), dec!(0.1667))] {
            let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
            let mut engine = QuotingEngine::new(bus.clone(), cfg_h_u1());
            let mut quote_rx = bus.subscribe_quotes();
            let now = Utc::now();
            engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, mid, now));
            engine.quote_venue(Venue::Binance, now).await;
            let q = quote_rx.try_recv().expect("quote sent");
            assert_eq!(q.bid_size.round_dp(expected_size.scale()), expected_size, "mid {mid}");
            assert!((q.bid_size * mid - dec!(500)).abs() < dec!(0.001), "mid {mid}");
            assert_eq!(q.bid_size, q.ask_size);
        }
    }

    #[tokio::test]
    async fn skew_uses_the_max_position_derived_from_the_current_mid() {
        // $5000 max position: 0.0833 BTC at 60k. Long 0.0416667 BTC = half the
        // limit -> skew = half of max_skew (12.5 bps). The same base position
        // on ETH at 3k is only 2.5% of its 1.667 limit.
        let now = Utc::now();
        let skew_at = |mid: Decimal| async move {
            let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
            let mut engine = QuotingEngine::new(bus.clone(), cfg_h_u1());
            let mut quote_rx = bus.subscribe_quotes();
            engine.net_base = dec!(0.0416667);
            engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, mid, now));
            engine.quote_venue(Venue::Binance, now).await;
            quote_rx.try_recv().expect("quote sent").skew_bps
        };
        assert!((skew_at(dec!(60000)).await - 12.5).abs() < 0.01);
        assert!((skew_at(dec!(3000)).await - 0.625).abs() < 0.01);
    }

    #[tokio::test]
    async fn no_valid_mid_means_no_quote_and_a_cancel() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg_h_u1());
        let mut quote_rx = bus.subscribe_quotes();
        let now = Utc::now();
        // zero-priced book: bid 0 / ask 0 -> mid 0
        let mut ob = orderbook(Venue::Binance, dec!(0.5), now);
        ob.bids = vec![Level::new(dec!(0), dec!(1))];
        ob.asks = vec![Level::new(dec!(0), dec!(1))];
        engine.orderbooks.insert(Venue::Binance, ob);
        engine.quote_venue(Venue::Binance, now).await;
        assert!(quote_rx.try_recv().is_err());
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::CancelAllVenue(Venue::Binance))));
        assert!(order_cmd_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn stale_orderbook_sends_cancel_and_alert() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let mut alert_rx = bus.subscribe_alerts();

        let now = Utc::now();
        let stale_time = now - chrono::Duration::milliseconds(1000);
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), stale_time));

        engine.quote_venue(Venue::Binance, now).await;

        let cmd = order_cmd_rx.try_recv().expect("cancel sent");
        assert!(matches!(cmd, OrderCmd::CancelAllVenue(Venue::Binance)));

        let alert = alert_rx.try_recv().expect("alert sent");
        assert_eq!(alert.kind, AlertKind::StaleData);
    }

    #[tokio::test]
    async fn missing_orderbook_sends_cancel_without_alert() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let mut alert_rx = bus.subscribe_alerts();

        let now = Utc::now();
        engine.quote_venue(Venue::Coinbase, now).await;

        let cmd = order_cmd_rx.try_recv().expect("cancel sent");
        assert!(matches!(cmd, OrderCmd::CancelAllVenue(Venue::Coinbase)));
        assert!(alert_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn non_running_mode_cancels_all_venues() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        bus.set_run_mode(RunMode::Paused).await;
        let mut engine = QuotingEngine::new(bus.clone(), cfg());

        let now = Utc::now();
        for venue in Venue::ALL {
            engine.orderbooks.insert(venue, orderbook(venue, dec!(2000), now));
        }

        engine.run_cycle().await;

        for venue in Venue::ALL {
            let cmd = order_cmd_rx.try_recv().expect("cancel sent");
            assert!(matches!(cmd, OrderCmd::CancelAllVenue(v) if v == venue));
        }
    }

    #[tokio::test]
    async fn short_position_applies_negative_skew() {
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let mut quote_rx = bus.subscribe_quotes();

        engine.net_base = dec!(-0.847);
        engine.regime = RegimeState {
            regime: Regime::Ranging,
            confidence: 1.0,
            spread_mult: 1.0,
            size_mult: 1.0,
            timestamp: Utc::now(),
        };

        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;

        let quote = quote_rx.try_recv().expect("quote sent");
        // skew = (-0.847/2.0)*25 = -10.5875bps -> negative skew
        assert!(quote.skew_bps < 0.0);
        // short: both sides move up vs. the flat case (1999 / 2001) so we buy back
        assert!(quote.bid > dec!(1999));
        assert!(quote.ask > dec!(2001));
        // ...but the bid never crosses the touch (book 1999.5 / 2000.5)
        assert!(quote.bid <= dec!(1999.5));
    }

    #[tokio::test]
    async fn should_move_the_reducing_side_to_the_touch_after_the_age_limit() {
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_inventory_age(60, dec!(0.05));
        let mut quote_rx = bus.subscribe_quotes();
        engine.net_base = dec!(0.1); // 5% of max 2.0, skew 1.25 bps

        let t0 = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), t0));
        engine.quote_venue(Venue::Binance, t0).await;
        let q = quote_rx.try_recv().expect("quote sent");
        assert!(q.ask > dec!(2000.5), "ask {} already at the touch", q.ask);
        let young_bid = q.bid;

        let t1 = t0 + chrono::Duration::seconds(61);
        engine.resting.clear();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), t1));
        engine.quote_venue(Venue::Binance, t1).await;
        let q = quote_rx.try_recv().expect("quote sent");
        assert_eq!(q.ask, dec!(2000.5), "aged long: ask joins the best ask");
        assert_eq!(q.bid, young_bid, "the increasing side is unchanged");
    }

    #[tokio::test]
    async fn should_widen_only_the_venue_with_a_spread_offset() {
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
        let offsets = VenueSpreadOffsets { kraken: dec!(2), ..VenueSpreadOffsets::default() };
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_venue_spread_offsets(offsets);
        let mut quote_rx = bus.subscribe_quotes();
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));
        engine.orderbooks.insert(Venue::Kraken, orderbook(Venue::Kraken, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        let plain = quote_rx.try_recv().expect("binance quote");
        engine.quote_venue(Venue::Kraken, now).await;
        let wide = quote_rx.try_recv().expect("kraken quote");
        // 2 bps of 2000 = 0.4 per side
        assert_eq!(plain.bid - wide.bid, dec!(0.4));
        assert_eq!(wide.ask - plain.ask, dec!(0.4));
    }

    #[tokio::test]
    async fn avellaneda_model_takes_over_spread_and_skew_once_the_variance_is_warm() {
        use crate::quoting::avellaneda::{AsSettings, VenueK, MIN_VOL_SAMPLES};
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
        let settings = AsSettings {
            gamma: 0.1,
            tau_s: 60.0,
            vol_halflife_s: 60.0,
            k: VenueK { binance: 0.5, coinbase: 0.27, kraken: 0.38 },
            min_spread_bps: 2.0,
            max_spread_bps: 40.0,
        };
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_avellaneda(Some(settings));
        let mut quote_rx = bus.subscribe_quotes();
        let t0 = Utc::now();
        engine.net_base = dec!(1); // half the 2.0 limit: q = 0.5
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), t0));

        // Cold variance: the linear model (skew 0.5 * 25 = 12.5 bps).
        engine.quote_venue(Venue::Binance, t0).await;
        let q = quote_rx.try_recv().expect("quote sent");
        assert!((q.skew_bps - 12.5).abs() < 1e-9, "{}", q.skew_bps);

        // +-1 bp every 0.5 s -> sigma^2 = 2 bps^2/s.
        let mut mid = 2000.0_f64;
        for i in 0..=MIN_VOL_SAMPLES {
            engine.avellaneda.as_mut().unwrap().observe(mid, t0 + chrono::Duration::milliseconds(500 * i64::from(i)));
            mid *= if i % 2 == 0 { (1e-4_f64).exp() } else { (-1e-4_f64).exp() };
        }
        engine.resting.clear();
        engine.quote_venue(Venue::Binance, t0).await;
        let q = quote_rx.try_recv().expect("quote sent");
        // skew = 0.5 * 0.1 * 2 * 60 = 6 bps; half = 6 + 10 ln 1.2 = 7.82 bps
        assert!((q.skew_bps - 6.0).abs() < 1e-6, "{}", q.skew_bps);
        // bid = 2000 - 2000 * (7.8232 + 6) bps = 1997.235 -> 1997.2 on the 0.1 grid
        assert_eq!(q.bid, dec!(1997.2));
        // ask = 2000 + 1.5646 - 1.2 = 2000.36 is inside the book: joins the best ask
        assert_eq!(q.ask, dec!(2000.5));
    }

    #[tokio::test]
    async fn heavy_skew_never_crosses_the_book() {
        // H-B10: skew larger than the half-spread put asks 16-19 bps below the
        // market and every buy print filled them.
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let mut quote_rx = bus.subscribe_quotes();
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));

        engine.net_base = dec!(2); // long at the limit: skew +25bps, half-spread 5bps
        engine.quote_venue(Venue::Binance, now).await;
        let q = quote_rx.try_recv().expect("quote sent");
        assert!(q.ask >= dec!(2000.5), "ask {} crosses best ask", q.ask);
        assert!(q.bid < q.ask);

        engine.resting.clear();
        engine.net_base = dec!(-2); // short at the limit
        engine.quote_venue(Venue::Binance, now).await;
        let q = quote_rx.try_recv().expect("quote sent");
        assert!(q.bid <= dec!(1999.5), "bid {} crosses best bid", q.bid);
        assert!(q.bid < q.ask);
    }

    // ---- order placement / passive requote (H-B7: the engine never placed orders) ----

    fn input(bid: Decimal, ask: Decimal, now: chrono::DateTime<Utc>) -> RequoteInput {
        RequoteInput {
            desired_bid: bid,
            desired_ask: ask,
            size: dec!(0.1),
            half_spread: dec!(1),
            threshold: dec!(0.2),
            max_life_ms: 30_000,
            now,
        }
    }

    fn resting(bid: Decimal, ask: Decimal, placed_at: chrono::DateTime<Utc>) -> RestingQuote {
        RestingQuote { bid: Some(bid), ask: Some(ask), size: dec!(0.1), placed_at }
    }

    #[test]
    fn requote_first_quote_uses_desired() {
        let now = Utc::now();
        assert_eq!(plan_requote(&input(dec!(1999), dec!(2001), now), None), Some((dec!(1999), dec!(2001))));
    }

    #[test]
    fn requote_unchanged_market_keeps_orders() {
        let now = Utc::now();
        let r = resting(dec!(1999), dec!(2001), now);
        assert_eq!(plan_requote(&input(dec!(1999.1), dec!(2001.1), now), Some(&r)), None);
    }

    #[test]
    fn requote_market_falling_keeps_bid_and_tightens_ask() {
        // mid 2000 -> 1999.5: desired bid 1998.5 (toward our bid: hold 1999),
        // desired ask 2000.5 is 0.5 below the resting 2001 (> 0.2 threshold): move it
        let now = Utc::now();
        let r = resting(dec!(1999), dec!(2001), now);
        assert_eq!(
            plan_requote(&input(dec!(1998.5), dec!(2000.5), now), Some(&r)),
            Some((dec!(1999), dec!(2000.5)))
        );
    }

    #[test]
    fn requote_market_ran_through_bid_pulls_it() {
        // desired bid 1997.8 is more than a half-spread (1.0) below the resting 1999
        let now = Utc::now();
        let r = resting(dec!(1999), dec!(2001), now);
        let (bid, _) = plan_requote(&input(dec!(1997.8), dec!(1999.8), now), Some(&r)).expect("requote");
        assert_eq!(bid, dec!(1997.8));
    }

    #[test]
    fn requote_filled_side_is_replaced() {
        let now = Utc::now();
        let mut r = resting(dec!(1999), dec!(2001), now);
        r.bid = None;
        assert_eq!(
            plan_requote(&input(dec!(1999), dec!(2001), now), Some(&r)),
            Some((dec!(1999), dec!(2001)))
        );
    }

    #[test]
    fn requote_size_change_keeps_passive_prices() {
        // Regime flips change size_mult every few seconds; re-centring on a
        // size change would throw away the passive side's progress (H-B7b).
        let now = Utc::now();
        let r = resting(dec!(1999), dec!(2001), now);
        let mut inp = input(dec!(1998.5), dec!(2000.5), now);
        inp.size = dec!(0.05);
        assert_eq!(plan_requote(&inp, Some(&r)), Some((dec!(1999), dec!(2000.5))));
        // unchanged prices still re-send so the new size reaches the book
        let mut same = input(dec!(1999), dec!(2001), now);
        same.size = dec!(0.05);
        assert_eq!(plan_requote(&same, Some(&r)), Some((dec!(1999), dec!(2001))));
    }

    #[test]
    fn requote_old_quote_is_refreshed() {
        let now = Utc::now();
        let r = resting(dec!(1999), dec!(2001), now - chrono::Duration::seconds(31));
        assert_eq!(
            plan_requote(&input(dec!(1999.1), dec!(2001.1), now), Some(&r)),
            Some((dec!(1999.1), dec!(2001.1)))
        );
    }

    #[tokio::test]
    async fn fresh_quote_places_post_only_bid_and_ask() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));

        engine.quote_venue(Venue::Binance, now).await;

        let mut placed = Vec::new();
        while let Ok(cmd) = order_cmd_rx.try_recv() {
            if let OrderCmd::Place(p) = cmd {
                assert!(p.post_only);
                assert_eq!(p.venue, Venue::Binance);
                placed.push((p.side, p.price, p.size));
            }
        }
        assert_eq!(placed, vec![(Side::Buy, dec!(1999), dec!(0.1)), (Side::Sell, dec!(2001), dec!(0.1))]);

        // same market next cycle: nothing re-sent
        engine.quote_venue(Venue::Binance, now).await;
        assert!(order_cmd_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn f05_orders_carry_the_aggregated_mid_of_the_fresh_venues() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));
        engine.orderbooks.insert(Venue::Coinbase, orderbook(Venue::Coinbase, dec!(2002), now));
        // A dead feed must not drag the aggregated mid.
        engine.orderbooks.insert(
            Venue::Kraken,
            orderbook(Venue::Kraken, dec!(3000), now - chrono::Duration::seconds(30)),
        );

        engine.quote_venue(Venue::Binance, now).await;

        let mut mids = Vec::new();
        while let Ok(cmd) = order_cmd_rx.try_recv() {
            if let OrderCmd::Place(p) = cmd {
                mids.push(p.mid_at_quote);
            }
        }
        assert_eq!(mids, vec![Some(dec!(2001)), Some(dec!(2001))], "bid and ask carry the aggregated mid");
    }

    fn placed_count(rx: &mut crate::bus::OrderCmdReceiver) -> (usize, usize) {
        let (mut places, mut cancels) = (0, 0);
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                OrderCmd::Place(_) => places += 1,
                OrderCmd::CancelAllVenue(_) => cancels += 1,
                OrderCmd::Cancel(_) => {}
            }
        }
        (places, cancels)
    }

    #[tokio::test]
    async fn should_not_quote_a_venue_whose_mid_is_far_from_every_peer() {
        // Live 2026-11-23: Coinbase ETH book stuck 60 bps under Binance and
        // Kraken; the bot sold there below the real market until the daily
        // loss kill.
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut alerts = bus.subscribe_alerts();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_max_venue_divergence_bps(dec!(25));
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(1800.5), now));
        engine.orderbooks.insert(Venue::Kraken, orderbook(Venue::Kraken, dec!(1800.6), now));
        engine.orderbooks.insert(Venue::Coinbase, orderbook(Venue::Coinbase, dec!(1789.7), now));

        engine.quote_venue(Venue::Coinbase, now).await;
        assert_eq!(placed_count(&mut order_cmd_rx), (0, 1), "diverged venue is pulled, not quoted");
        let alert = alerts.try_recv().expect("one alert");
        assert!(alert.message.contains("bps from the nearest venue"), "{}", alert.message);
        engine.quote_venue(Venue::Coinbase, now).await;
        assert!(alerts.try_recv().is_err(), "alert once per episode");

        // The correct venues still quote: each has a close peer.
        while order_cmd_rx.try_recv().is_ok() {}
        engine.quote_venue(Venue::Binance, now).await;
        assert_eq!(placed_count(&mut order_cmd_rx).0, 2);

        // Book back in line: Coinbase quotes again.
        engine.orderbooks.insert(Venue::Coinbase, orderbook(Venue::Coinbase, dec!(1800.4), now));
        engine.quote_venue(Venue::Coinbase, now).await;
        assert_eq!(placed_count(&mut order_cmd_rx).0, 2);
    }

    #[tokio::test]
    async fn should_quote_when_no_fresh_peer_exists_or_the_check_is_off() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_max_venue_divergence_bps(dec!(25));
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Coinbase, orderbook(Venue::Coinbase, dec!(1789.7), now));
        // The only peer is stale: nothing to judge against.
        engine.orderbooks.insert(
            Venue::Binance,
            orderbook(Venue::Binance, dec!(1800.5), now - chrono::Duration::seconds(30)),
        );
        engine.quote_venue(Venue::Coinbase, now).await;
        assert_eq!(placed_count(&mut order_cmd_rx).0, 2);

        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()); // default: off
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(1800.5), now));
        engine.orderbooks.insert(Venue::Coinbase, orderbook(Venue::Coinbase, dec!(1789.7), now));
        engine.quote_venue(Venue::Coinbase, now).await;
        assert_eq!(placed_count(&mut order_cmd_rx).0, 2);
    }

    fn book(bid: Decimal, ask: Decimal, timestamp: chrono::DateTime<Utc>) -> Orderbook {
        Orderbook {
            venue: Venue::Binance,
            bids: vec![Level::new(bid, dec!(1))],
            asks: vec![Level::new(ask, dec!(1))],
            timestamp,
            sequence: 1,
        }
    }

    #[tokio::test]
    async fn adv_held_bid_after_a_gap_is_never_above_the_best_ask() {
        // H-R1 R-04: short at the limit, bid joined 1999.5, book gaps to
        // 1998.7 / 1998.8; the held bid used to be re-sent through the ask.
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.net_base = dec!(-2);
        engine.orderbooks.insert(Venue::Binance, book(dec!(1999.5), dec!(2000.5), now));
        engine.quote_venue(Venue::Binance, now).await;
        while order_cmd_rx.try_recv().is_ok() {}

        engine.orderbooks.insert(Venue::Binance, book(dec!(1998.7), dec!(1998.8), now));
        engine.quote_venue(Venue::Binance, now).await;
        let mut bid = None;
        let mut ask = None;
        while let Ok(cmd) = order_cmd_rx.try_recv() {
            if let OrderCmd::Place(p) = cmd {
                match p.side {
                    Side::Buy => bid = Some(p.price),
                    Side::Sell => ask = Some(p.price),
                }
            }
        }
        let (bid, ask) = (bid.expect("bid re-posted"), ask.expect("ask re-posted"));
        assert!(bid < dec!(1998.8), "bid {bid} crosses best ask 1998.8");
        assert!(ask > dec!(1998.7), "ask {ask} crosses best bid 1998.7");
    }

    #[tokio::test]
    async fn held_quote_that_the_market_ran_through_without_requote_trigger_is_pulled() {
        // Plan says "keep" (desired within the hold band) but the resting bid
        // now sits at or above the best ask: it must be re-posted.
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, book(dec!(1999.5), dec!(2000.5), now));
        engine.resting.insert(
            Venue::Binance,
            RestingQuote { bid: Some(dec!(1999.5)), ask: Some(dec!(2001)), size: dec!(0.1), placed_at: now },
        );
        // gap down: desired bid ~1998.2 is within a half-spread (1.0) of the held 1999.5? no -
        // make the gap small enough that the plan holds: best ask 1999.4 < held bid 1999.5
        engine.orderbooks.insert(Venue::Binance, book(dec!(1999.3), dec!(1999.4), now));
        engine.quote_venue(Venue::Binance, now).await;
        let mut bids = Vec::new();
        while let Ok(cmd) = order_cmd_rx.try_recv() {
            if let OrderCmd::Place(p) = cmd {
                if p.side == Side::Buy {
                    bids.push(p.price);
                }
            }
        }
        assert_eq!(bids.len(), 1, "crossing held bid must be re-posted");
        assert!(bids[0] < dec!(1999.4));
    }

    #[tokio::test]
    async fn first_quote_after_a_stale_period_cancels_the_venue_before_posting() {
        // H-B14: the engine forgets `resting` when it goes stale; the re-post
        // must still be preceded by a CancelAllVenue for that venue.
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        while order_cmd_rx.try_recv().is_ok() {}

        let later = now + chrono::Duration::milliseconds(1000);
        engine.quote_venue(Venue::Binance, later).await; // stale
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::CancelAllVenue(Venue::Binance))));
        while order_cmd_rx.try_recv().is_ok() {}

        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), later));
        engine.quote_venue(Venue::Binance, later).await; // fresh again
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::CancelAllVenue(Venue::Binance))));
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::Place(p)) if p.side == Side::Buy));
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::Place(p)) if p.side == Side::Sell));
    }

    #[tokio::test]
    async fn fill_clears_side_and_next_cycle_requotes() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        while order_cmd_rx.try_recv().is_ok() {}

        engine.on_fill(&Fill {
            fill_id: "f1".into(),
            order_id: "o1".into(),
            venue: Venue::Binance,
            side: Side::Buy,
            size: dec!(0.1),
            price: dec!(1999),
            fee: Decimal::ZERO,
            pnl: None,
            timestamp: now,
            mid_at_quote: None,
            mid_at_fill: None,
        });
        engine.quote_venue(Venue::Binance, now).await;

        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::CancelAllVenue(Venue::Binance))));
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::Place(p)) if p.side == Side::Buy));
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::Place(p)) if p.side == Side::Sell));
    }

    // ---- B-01: venue-touch margin (R-25) and reject feedback (R-09) ----

    fn tight_book(timestamp: chrono::DateTime<Utc>) -> Orderbook {
        Orderbook {
            venue: Venue::Binance,
            bids: vec![Level::new(dec!(2000.00), dec!(1)), Level::new(dec!(1999.99), dec!(1))],
            asks: vec![Level::new(dec!(2000.01), dec!(1)), Level::new(dec!(2000.02), dec!(1))],
            timestamp,
            sequence: 1,
        }
    }

    fn drain_places(rx: &mut crate::bus::OrderCmdReceiver) -> Vec<PlaceOrderCmd> {
        let mut out = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            if let OrderCmd::Place(p) = cmd {
                out.push(p);
            }
        }
        out
    }

    #[test]
    fn touch_tick_is_the_finest_price_step_in_the_top_of_the_book() {
        let now = Utc::now();
        assert_eq!(touch_tick(&tight_book(now)), dec!(0.01));
        assert_eq!(touch_tick(&book(dec!(1999.5), dec!(2000.5), now)), dec!(0.1));
        assert_eq!(touch_tick(&book(dec!(60000), dec!(60001), now)), dec!(1));
    }

    #[test]
    fn should_round_the_bid_down_and_the_ask_up_to_the_tick() {
        let (bid, ask) = round_to_tick(dec!(61535.428336123456789), dec!(61560.000000000000001), dec!(0.01));
        assert_eq!((bid, ask), (dec!(61535.42), dec!(61560.01)));
        // already on the grid: unchanged
        assert_eq!(round_to_tick(dec!(2000.10), dec!(2000.30), dec!(0.1)), (dec!(2000.1), dec!(2000.3)));
        // whole-dollar tick
        assert_eq!(round_to_tick(dec!(60000.9), dec!(60001.1), dec!(1)), (dec!(60000), dec!(60002)));
        // a non-positive tick is a no-op
        assert_eq!(round_to_tick(dec!(1.2345), dec!(1.2355), Decimal::ZERO), (dec!(1.2345), dec!(1.2355)));
    }

    #[test]
    fn should_round_the_size_down_to_the_book_lot_step() {
        let now = Utc::now();
        let mut b = book(dec!(1999.5), dec!(2000.5), now);
        b.bids[0].size = dec!(1.2345);
        assert_eq!(book_lot_step(&b), dec!(0.0001));
        assert_eq!(round_size_to_step(dec!(0.24999918273645), dec!(0.0001)), dec!(0.2499));
        // a coarse estimated step would cut >1% (0.25 -> 0 at step 1): left as is
        assert_eq!(round_size_to_step(dec!(0.25), dec!(1)), dec!(0.25));
        assert_eq!(round_size_to_step(dec!(0.25), dec!(0.1)), dec!(0.25));
        assert_eq!(round_size_to_step(dec!(0.5), Decimal::ZERO), dec!(0.5));
    }

    #[tokio::test]
    async fn should_send_quote_prices_on_the_book_tick_grid() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(1800.5), now));
        let tick = touch_tick(&engine.orderbooks[&Venue::Binance]);
        let lot = book_lot_step(&engine.orderbooks[&Venue::Binance]);
        engine.quote_venue(Venue::Binance, now).await;
        let mut placed = 0;
        while let Ok(cmd) = order_cmd_rx.try_recv() {
            if let OrderCmd::Place(p) = cmd {
                assert_eq!(p.price % tick, Decimal::ZERO, "{} not on the {tick} grid", p.price);
                assert!(p.size > Decimal::ZERO && p.size <= dec!(1), "size {} vs lot {lot}", p.size);
                placed += 1;
            }
        }
        assert_eq!(placed, 2);
    }

    #[test]
    fn clamp_with_margin_keeps_both_sides_a_margin_off_the_opposite_touch() {
        let (bb, ba, tick) = (dec!(1999.5), dec!(2000.5), dec!(0.1));
        // A bid one tick under the ask is within the margin: join the bid instead.
        assert_eq!(clamp_to_touch_margin(dec!(2000.4), dec!(2001), bb, ba, tick), (dec!(1999.5), dec!(2001)));
        // ...two ticks under is fine.
        assert_eq!(clamp_to_touch_margin(dec!(2000.3), dec!(2001), bb, ba, tick), (dec!(2000.3), dec!(2001)));
        // An ask one tick over the bid is within the margin: join the ask instead.
        assert_eq!(clamp_to_touch_margin(dec!(1999), dec!(1999.6), bb, ba, tick), (dec!(1999), dec!(2000.5)));
        // Zero margin is the old rule: only at or through the touch.
        assert_eq!(clamp_to_touch_margin(dec!(2000.4), dec!(1999.6), bb, ba, Decimal::ZERO), (dec!(2000.4), dec!(1999.6)));
    }

    #[tokio::test]
    async fn quotes_keep_the_configured_margin_off_the_venues_own_touch() {
        // One-tick spread 2000.00 / 2000.01, short at the limit (skew pushes the bid up).
        let now = Utc::now();
        for (margin, expected_bid) in [(1, dec!(2000.00)), (2, dec!(1999.99))] {
            let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
            let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_touch_margin_ticks(margin);
            engine.net_base = dec!(-2);
            engine.orderbooks.insert(Venue::Binance, tight_book(now));
            engine.quote_venue(Venue::Binance, now).await;
            let bid = drain_places(&mut order_cmd_rx).into_iter().find(|p| p.side == Side::Buy).expect("bid").price;
            assert_eq!(bid, expected_bid, "margin {margin} ticks");
        }
    }

    #[tokio::test]
    async fn a_rejected_side_is_cleared_and_reposted_next_cycle() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        let first = drain_places(&mut order_cmd_rx);
        let bid_id = first.iter().find(|p| p.side == Side::Buy).expect("bid").client_order_id;

        engine.on_place_reject(&PlaceReject {
            venue: Venue::Binance,
            side: Side::Buy,
            client_order_id: bid_id,
            reason: "post_only_cross".into(),
        });
        let r = engine.resting[&Venue::Binance];
        assert_eq!((r.bid, r.ask.is_some()), (None, true), "only the rejected side is cleared");

        // Same market, inside the 1 s backoff: nothing is sent, the resting ask stays.
        engine.quote_venue(Venue::Binance, now).await;
        assert!(order_cmd_rx.try_recv().is_err(), "backed off: no cancel, no place");
        assert!(engine.resting[&Venue::Binance].ask.is_some());

        // Backoff over: only the rejected side is re-posted, without a cancel.
        let later = now + chrono::Duration::milliseconds(1_100);
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), later));
        engine.quote_venue(Venue::Binance, later).await;
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::Place(p)) if p.side == Side::Buy));
        assert!(order_cmd_rx.try_recv().is_err(), "no cancel, no ask re-post");
        let r = engine.resting[&Venue::Binance];
        assert!(r.bid.is_some() && r.ask.is_some());
    }

    fn reject_of(engine: &QuotingEngine, side: Side) -> PlaceReject {
        PlaceReject {
            venue: Venue::Binance,
            side,
            client_order_id: engine.sent_ids[&(Venue::Binance, side)],
            reason: "price_collar".into(),
        }
    }

    #[tokio::test]
    async fn a_persistent_reject_backs_off_exponentially_up_to_30s_and_a_fill_resets_it() {
        let (bus, mut rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        let mut now = Utc::now();
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        while rx.try_recv().is_ok() {}
        let mut waits = Vec::new();
        for i in 0..8 {
            let rej = reject_of(&engine, Side::Buy);
            engine.on_place_reject_at(&rej, now);
            let until = engine.reject_backoff[&(Venue::Binance, Side::Buy)].until;
            waits.push((until - now).num_milliseconds());
            // the instant the backoff ends the bid is posted again (and rejected again)
            now = until;
            engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
            engine.quote_venue(Venue::Binance, now).await;
            let places = drain_places(&mut rx);
            assert!(places.iter().any(|p| p.side == Side::Buy), "the bid is re-posted");
            if i < 4 {
                assert_eq!(places.len(), 1, "only the bid is re-posted");
            } // later the 30 s quote life also expires: a normal full requote
        }
        assert_eq!(waits, vec![1_000, 2_000, 4_000, 8_000, 16_000, 30_000, 30_000, 30_000]);

        // Within the wait the cycle sends nothing at all.
        let rej = reject_of(&engine, Side::Buy);
        engine.on_place_reject_at(&rej, now);
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        assert!(rx.try_recv().is_err());

        // A fill of that side resets the streak.
        assert!(engine.reject_backoff.contains_key(&(Venue::Binance, Side::Buy)));
        engine.on_fill(&Fill {
            fill_id: "f1".into(),
            order_id: "o1".into(),
            venue: Venue::Binance,
            side: Side::Buy,
            size: dec!(0.1),
            price: dec!(1999),
            fee: Decimal::ZERO,
            pnl: None,
            timestamp: now,
            mid_at_quote: None,
            mid_at_fill: None,
        });
        assert!(!engine.reject_backoff.contains_key(&(Venue::Binance, Side::Buy)));
    }

    #[tokio::test]
    async fn a_reject_streak_restarts_after_a_quiet_period() {
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        let now = Utc::now();
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        let rej = reject_of(&engine, Side::Buy);
        engine.on_place_reject_at(&rej, now);
        engine.on_place_reject_at(&rej, now + chrono::Duration::seconds(1));
        assert_eq!(engine.reject_backoff[&(Venue::Binance, Side::Buy)].streak, 2);
        engine.on_place_reject_at(&rej, now + chrono::Duration::seconds(120));
        assert_eq!(engine.reject_backoff[&(Venue::Binance, Side::Buy)].streak, 1);
    }

    #[tokio::test]
    async fn both_sides_backed_off_sends_nothing_and_one_side_backed_off_leaves_it_out() {
        let now = Utc::now();
        let (bus, mut rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        while rx.try_recv().is_ok() {}
        let (rb, ra) = (reject_of(&engine, Side::Buy), reject_of(&engine, Side::Sell));
        engine.on_place_reject_at(&rb, now);
        engine.on_place_reject_at(&ra, now);
        engine.quote_venue(Venue::Binance, now).await;
        assert!(rx.try_recv().is_err(), "both sides backed off");

        // The market moves: the ask must follow but the bid stays out (backed off).
        let (bus, mut rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        while rx.try_recv().is_ok() {}
        let rb = reject_of(&engine, Side::Buy);
        engine.on_place_reject_at(&rb, now);
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2010), now));
        engine.quote_venue(Venue::Binance, now).await;
        assert!(matches!(rx.try_recv(), Ok(OrderCmd::CancelAllVenue(_))));
        assert!(matches!(rx.try_recv(), Ok(OrderCmd::Place(p)) if p.side == Side::Sell));
        assert!(rx.try_recv().is_err(), "no bid while backed off");
        assert!(engine.resting[&Venue::Binance].bid.is_none());
    }

    // ---- S2R-03: widening is clamped to the price collar ----

    #[tokio::test]
    async fn chaotic_regime_full_skew_and_max_toxicity_stay_inside_the_collar() {
        // Review numbers: base 10 bps, chaotic x2.5 -> half-spread 12.5 bps;
        // toxicity factor 2 x direction 1.5 = x3; long at the limit -> skew 25 bps.
        // Unclamped the bid sits 62.5 bps under mid, past the 50 bps collar.
        let now = Utc::now();
        let setup = |collar: Option<Decimal>| {
            let (bus, _rx, _p) = Bus::new();
            let mut engine = QuotingEngine::new(bus, cfg());
            if let Some(c) = collar {
                engine = engine.with_price_collar_bps(c);
            }
            engine.regime.spread_mult = 2.5;
            engine.net_base = dec!(2);
            engine.tox_mults = (dec!(3), dec!(2));
            engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
            engine
        };
        let (bid, _) = quote_bid_ask(&mut setup(None), now).await;
        assert_eq!(bid, dec!(1987.5), "62.5 bps under mid without the clamp");
        let (bid, ask) = quote_bid_ask(&mut setup(Some(dec!(50))), now).await;
        assert_eq!(bid, dec!(1991), "clamped to 0.9 x 50 bps = 45 bps from fair");
        assert!((dec!(2000) - bid) / dec!(2000) * dec!(10000) <= dec!(50));
        assert!(ask >= dec!(2000.5));
    }

    #[tokio::test]
    async fn the_collar_clamp_leaves_ordinary_quotes_alone() {
        let now = Utc::now();
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_price_collar_bps(dec!(50));
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        assert_eq!(quote_bid_ask(&mut engine, now).await, (dec!(1999), dec!(2001)));
    }

    #[tokio::test]
    async fn a_reject_for_an_order_that_was_already_replaced_is_ignored() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        while order_cmd_rx.try_recv().is_ok() {}

        engine.on_place_reject(&PlaceReject {
            venue: Venue::Binance,
            side: Side::Buy,
            client_order_id: Uuid::new_v4(), // not the bid we last sent
            reason: "old".into(),
        });
        assert!(engine.resting[&Venue::Binance].bid.is_some());
        engine.quote_venue(Venue::Binance, now).await;
        assert!(order_cmd_rx.try_recv().is_err(), "nothing re-sent");
    }

    // ---- S2-T03: fair value (microprice / OFI) ----

    fn touch_book(venue: Venue, bid: (Decimal, Decimal), ask: (Decimal, Decimal), ts: DateTime<Utc>) -> Orderbook {
        Orderbook {
            venue,
            bids: vec![Level::new(bid.0, bid.1)],
            asks: vec![Level::new(ask.0, ask.1)],
            timestamp: ts,
            sequence: 1,
        }
    }

    async fn quote_bid_ask(engine: &mut QuotingEngine, now: DateTime<Utc>) -> (Decimal, Decimal) {
        let mut quote_rx = engine.bus.subscribe_quotes();
        engine.quote_venue(Venue::Binance, now).await;
        let q = quote_rx.try_recv().expect("quote sent");
        (q.bid, q.ask)
    }

    #[tokio::test]
    async fn microprice_mode_centres_the_quotes_on_the_size_weighted_touch() {
        let now = Utc::now();
        // mid 2000, micro (1999.5*3 + 2000.5*1)/4 = 1999.75: heavy ask pushes fair down.
        let book = touch_book(Venue::Binance, (dec!(1999.5), dec!(1)), (dec!(2000.5), dec!(3)), now);
        let settings = FairValueSettings { mode: crate::config::FairValueMode::Microprice, ..FairValueSettings::default() };
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_fair_value(settings);
        engine.on_orderbook(book.clone());
        let (bid, ask) = quote_bid_ask(&mut engine, now).await;
        // raw 1998.75 / 2000.75 on the book's 0.1 grid: bid down, ask up,
        // centre still the microprice
        assert_eq!((bid, ask), (dec!(1998.7), dec!(2000.8)));
        assert_eq!((bid + ask) / dec!(2), dec!(1999.75), "centred on the microprice");

        // default (mid) with the same book: centred on 2000
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        engine.on_orderbook(book);
        assert_eq!(quote_bid_ask(&mut engine, now).await, (dec!(1999), dec!(2001)));
    }

    #[tokio::test]
    async fn ofi_shift_moves_the_centre_but_keeps_spread_and_touch_bounds() {
        let now = Utc::now();
        for (bid_qty, ask_qty, sign) in [(dec!(500), dec!(5), 1), (dec!(5), dec!(500), -1)] {
            let settings = FairValueSettings { ofi_alpha_bps: dec!(1), ..FairValueSettings::default() };
            let (bus, _rx, _p) = Bus::new();
            let mut engine = QuotingEngine::new(bus, cfg()).with_fair_value(settings);
            // 31 s of a steady touch (depth 5), then one-sided flow at `now`.
            let mut ms = 31_000;
            while ms > 0 {
                let ts = now - chrono::Duration::milliseconds(ms);
                engine.on_orderbook(touch_book(Venue::Binance, (dec!(1999.5), dec!(5)), (dec!(2000.5), dec!(5)), ts));
                ms -= 250;
            }
            engine.on_orderbook(touch_book(Venue::Binance, (dec!(1999.5), bid_qty), (dec!(2000.5), ask_qty), now));
            let (bid, ask) = quote_bid_ask(&mut engine, now).await;
            // |shift| capped at 0.5 bps of 2000 = 0.1
            let shift = dec!(0.1) * Decimal::from(sign);
            assert_eq!((bid, ask), (dec!(1999) + shift, dec!(2001) + shift));
            assert!(bid < ask);
            assert_eq!(ask - bid, dec!(2), "spread unchanged");
            assert!(bid <= dec!(1999.5) && ask >= dec!(2000.5), "never through the touch");
        }
    }

    #[tokio::test]
    async fn stale_lead_book_falls_back_to_mid() {
        let now = Utc::now();
        let settings = FairValueSettings { mode: crate::config::FairValueMode::Microprice, ..FairValueSettings::default() };
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_fair_value(settings);
        // Coinbase is fresh; the Binance book is 2 s old (stale threshold 500 ms).
        engine.on_orderbook(touch_book(Venue::Binance, (dec!(1999.5), dec!(1)), (dec!(2000.5), dec!(3)), now - chrono::Duration::seconds(2)));
        engine.on_orderbook(touch_book(Venue::Coinbase, (dec!(1999.5), dec!(1)), (dec!(2000.5), dec!(1)), now));
        let mut quote_rx = engine.bus.subscribe_quotes();
        engine.quote_venue(Venue::Coinbase, now).await;
        let q = quote_rx.try_recv().expect("quote sent");
        assert_eq!((q.bid, q.ask), (dec!(1999), dec!(2001)));
    }

    // ---- S2-T02: toxicity-adaptive spread ----

    fn tox_on() -> ToxicitySettings {
        ToxicitySettings { enabled: true, ..ToxicitySettings::default() }
    }

    fn flow_trade(side: Side) -> shared_core::types::Trade {
        shared_core::types::Trade {
            trade_id: "t".to_string(),
            venue: Venue::Binance,
            side,
            size: dec!(0.1),
            price: dec!(2000),
            timestamp: Utc::now(),
            is_our_fill: false,
        }
    }

    #[tokio::test]
    async fn toxicity_off_leaves_quotes_and_orders_identical() {
        let now = Utc::now();
        let book = orderbook(Venue::Binance, dec!(2000), now);
        let run = |engine: QuotingEngine, book: Orderbook| async move {
            let mut engine = engine;
            engine.on_orderbook(book);
            let mut quote_rx = engine.bus.subscribe_quotes();
            // heavy buy flow and a fill must not matter while disabled
            for _ in 0..30 {
                engine.toxicity.on_trade(&flow_trade(Side::Buy), now);
            }
            engine.refresh_toxicity(now);
            engine.quote_venue(Venue::Binance, now).await;
            let q = quote_rx.try_recv().expect("quote");
            (q.bid, q.ask, q.bid_size, engine.tox_mults)
        };
        let (bus, mut rx_a, _p) = Bus::new();
        let a = run(QuotingEngine::new(bus, cfg()), book.clone()).await;
        let (bus, mut rx_b, _p) = Bus::new();
        let b = run(QuotingEngine::new(bus, cfg()).with_toxicity(ToxicitySettings::default()), book).await;
        assert_eq!(a, b);
        assert_eq!((a.0, a.1), (dec!(1999), dec!(2001)));
        assert_eq!(a.3, (Decimal::ONE, Decimal::ONE));
        let (pa, pb) = (drain_places(&mut rx_a), drain_places(&mut rx_b));
        assert_eq!(pa.len(), 2);
        assert_eq!(
            pa.iter().map(|p| (p.side, p.price, p.size)).collect::<Vec<_>>(),
            pb.iter().map(|p| (p.side, p.price, p.size)).collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn both_side_widening_moves_each_quote_away_from_fair_value() {
        let now = Utc::now();
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.tox_mults = (dec!(1.5), dec!(1.5)); // half-spread 1.0 -> 1.5
        let (bid, ask) = quote_bid_ask(&mut engine, now).await;
        assert_eq!((bid, ask), (dec!(1998.5), dec!(2001.5)));
    }

    #[tokio::test]
    async fn asymmetric_widening_moves_only_the_hit_side() {
        let now = Utc::now();
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.tox_mults = (Decimal::ONE, dec!(2));
        assert_eq!(quote_bid_ask(&mut engine, now).await, (dec!(1999), dec!(2002)));

        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.tox_mults = (dec!(2), Decimal::ONE);
        assert_eq!(quote_bid_ask(&mut engine, now).await, (dec!(1998), dec!(2001)));
    }

    #[tokio::test]
    async fn widening_keeps_inventory_skew_and_never_goes_inside_the_touch() {
        let now = Utc::now();
        let (bus, _rx, _p) = Bus::new();
        let mut plain = QuotingEngine::new(bus, cfg());
        plain.net_base = dec!(0.1); // 5% of the limit: skew 1.25 bps = 0.25
        plain.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        let (pb, pa) = quote_bid_ask(&mut plain, now).await;

        let (bus, _rx, _p) = Bus::new();
        let mut wide = QuotingEngine::new(bus, cfg());
        wide.net_base = dec!(0.1);
        wide.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        wide.tox_mults = (dec!(2), dec!(2));
        let (wb, wa) = quote_bid_ask(&mut wide, now).await;
        assert!(wb <= pb && wa >= pa, "never narrower: ({wb},{wa}) vs ({pb},{pa})");
        assert_eq!((pb - wb, wa - pa), (dec!(1), dec!(1)), "one extra half-spread per side, skew intact");
        assert!(wb <= dec!(1999.5) && wa >= dec!(2000.5), "never inside the touch");
    }

    #[tokio::test]
    async fn a_resting_side_is_moved_out_when_widened_and_back_when_restored() {
        let now = Utc::now();
        let (bus, mut rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        let first = drain_places(&mut rx);
        assert_eq!(first.iter().map(|p| p.price).collect::<Vec<_>>(), vec![dec!(1999), dec!(2001)]);

        // same market, widened: the passive rule alone would keep the old prices
        engine.tox_mults = (dec!(1.5), dec!(1.5));
        engine.quote_venue(Venue::Binance, now).await;
        let wide = drain_places(&mut rx);
        assert_eq!(wide.iter().map(|p| p.price).collect::<Vec<_>>(), vec![dec!(1998.5), dec!(2001.5)]);

        // restored: the quotes come back to the normal spread
        engine.tox_mults = (Decimal::ONE, Decimal::ONE);
        engine.quote_venue(Venue::Binance, now).await;
        let back = drain_places(&mut rx);
        assert_eq!(back.iter().map(|p| p.price).collect::<Vec<_>>(), vec![dec!(1999), dec!(2001)]);
    }

    #[tokio::test]
    async fn directional_flow_widens_the_ask_via_the_engine_cycle_then_restores() {
        let now = Utc::now();
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_toxicity(tox_on());
        // 31 s of a steady touch (depth 5), then a bid-side surge: OFI_norm >> threshold.
        let mut ms = 31_000;
        while ms > 0 {
            let ts = now - chrono::Duration::milliseconds(ms);
            engine.on_orderbook(touch_book(Venue::Binance, (dec!(1999.5), dec!(5)), (dec!(2000.5), dec!(5)), ts));
            ms -= 250;
        }
        engine.on_orderbook(touch_book(Venue::Binance, (dec!(1999.5), dec!(500)), (dec!(2000.5), dec!(5)), now));
        for _ in 0..20 {
            engine.toxicity.on_trade(&flow_trade(Side::Buy), now);
        }
        engine.refresh_toxicity(now);
        assert_eq!(engine.tox_mults.0, Decimal::ONE);
        assert_eq!(engine.tox_mults.1, dec!(1.5));
        assert_eq!(quote_bid_ask(&mut engine, now).await, (dec!(1999), dec!(2001.5)));

        // flow gone and the 3 s hold over: restored
        let later = now + chrono::Duration::milliseconds(4_000);
        engine.on_orderbook(touch_book(Venue::Binance, (dec!(1999.5), dec!(5)), (dec!(2000.5), dec!(5)), later));
        engine.refresh_toxicity(later);
        assert_eq!(engine.tox_mults, (Decimal::ONE, Decimal::ONE));
    }

    // --- S3-E01 event-driven requote ---

    fn event_on(cap: usize) -> EventRequoteSettings {
        EventRequoteSettings { enabled: true, min_requote_ms: 100, max_orders_per_window: cap, window_ms: 10_000 }
    }

    fn places(rx: &mut crate::bus::OrderCmdReceiver) -> usize {
        let mut n = 0;
        while let Ok(cmd) = rx.try_recv() {
            if matches!(cmd, OrderCmd::Place(_)) {
                n += 1;
            }
        }
        n
    }

    fn ms(t: chrono::DateTime<Utc>, d: i64) -> chrono::DateTime<Utc> {
        t + chrono::Duration::milliseconds(d)
    }

    #[tokio::test]
    async fn e01_book_move_triggers_a_requote_of_that_venue() {
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_event_requote(event_on(45));
        let t0 = Utc::now();
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), t0));
        engine.quote_venue(Venue::Binance, t0).await;
        assert_eq!(places(&mut rx), 2);
        let mut quote_rx = bus.subscribe_quotes();

        // mid +1: the bid fell 1.0 behind (> 1 bps threshold), so it follows.
        let t1 = ms(t0, 150);
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2001), t1));
        engine.on_book_event(Venue::Binance, t1).await;
        assert!(places(&mut rx) >= 1, "book move must requote at once");
        assert!(quote_rx.try_recv().expect("quote published").bid > dec!(1999), "bid followed the move");
    }

    #[tokio::test]
    async fn e01_no_requote_when_nothing_moved() {
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_event_requote(event_on(45));
        let t0 = Utc::now();
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), t0));
        engine.quote_venue(Venue::Binance, t0).await;
        let _ = places(&mut rx);
        let mut quote_rx = bus.subscribe_quotes();

        let t1 = ms(t0, 500);
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), t1));
        engine.on_book_event(Venue::Binance, t1).await;
        assert_eq!(places(&mut rx), 0);
        assert!(rx.try_recv().is_err(), "no cancel either");
        assert!(quote_rx.try_recv().is_err(), "event path publishes only what it sent");
    }

    #[tokio::test]
    async fn e01_min_requote_ms_is_respected() {
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_event_requote(event_on(45));
        let t0 = Utc::now();
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), t0));
        engine.quote_venue(Venue::Binance, t0).await;
        let _ = places(&mut rx);

        let t1 = ms(t0, 50); // < 100 ms after the last requote
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2001), t1));
        engine.on_book_event(Venue::Binance, t1).await;
        assert_eq!(places(&mut rx), 0, "inside min_requote_ms");

        let t2 = ms(t0, 100);
        engine.on_book_event(Venue::Binance, t2).await;
        assert!(places(&mut rx) >= 1, "allowed once min_requote_ms has passed");
    }

    #[tokio::test]
    async fn e01_order_budget_is_never_exceeded() {
        let cap = 12;
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_event_requote(event_on(cap));
        let t0 = Utc::now();
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), t0));
        engine.quote_venue(Venue::Binance, t0).await;
        let mut sent: Vec<i64> = vec![0, 0];
        let _ = places(&mut rx);
        // A trending market: +1 every 100 ms for 30 s, a cycle every 500 ms.
        for step in 1..=300_i64 {
            let t = ms(t0, step * 100);
            let mid = dec!(2000) + Decimal::from(step);
            engine.on_orderbook(orderbook(Venue::Binance, mid, t));
            engine.on_book_event(Venue::Binance, t).await;
            if step % 5 == 0 {
                engine.quote_venue(Venue::Binance, t).await;
            }
            for _ in 0..places(&mut rx) {
                sent.push(step * 100);
            }
        }
        for (i, start) in sent.iter().enumerate() {
            let in_window = sent[i..].iter().take_while(|t| **t - start < 10_000).count();
            assert!(in_window <= cap, "{in_window} places in 10 s from {start} ms (cap {cap})");
        }
        assert!(engine.budget_skips > 0, "the trend must have hit the budget");
    }

    #[tokio::test]
    async fn e01_event_path_leaves_the_reserve_to_the_cycle() {
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_event_requote(event_on(6));
        let t0 = Utc::now();
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), t0));
        engine.quote_venue(Venue::Binance, t0).await; // 2 of 6 used
        let _ = places(&mut rx);
        let t1 = ms(t0, 200);
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2005), t1));
        engine.on_book_event(Venue::Binance, t1).await;
        assert_eq!(places(&mut rx), 0, "4 left = the reserve: the event path may not use it");
        engine.quote_venue(Venue::Binance, t1).await;
        assert!(places(&mut rx) >= 1, "the cycle may");
    }

    #[tokio::test]
    async fn e01_off_by_default_keeps_an_unlimited_budget() {
        let (bus, _rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        assert!(!engine.event.enabled);
        assert!(engine.budget.allows(Venue::Binance, 1_000, 0, Utc::now()));
    }

    /// A clock frozen at a fixed time (S3-B01 tests).
    struct FixedClock(DateTime<Utc>);

    impl crate::clock::Clock for FixedClock {
        fn now(&self) -> DateTime<Utc> {
            self.0
        }
    }

    fn sim_t0() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-26T10:00:00Z").unwrap().with_timezone(&Utc)
    }

    #[tokio::test]
    async fn should_quote_on_injected_time_when_clock_is_simulated() {
        // A book from a day ago is stale on the wall clock but fresh at the
        // injected time: the cycle must judge staleness on the injected clock.
        let (bus, mut rx, _f) = Bus::new();
        let clock: crate::clock::SharedClock = std::sync::Arc::new(FixedClock(ms(sim_t0(), 100)));
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_clock(clock);
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), sim_t0()));
        engine.run_cycle().await;
        assert_eq!(places(&mut rx), 2, "fresh at the injected time: both sides posted");
        assert_eq!(engine.resting[&Venue::Binance].placed_at, ms(sim_t0(), 100));
    }

    #[tokio::test]
    async fn should_cancel_on_injected_time_when_book_is_old_there() {
        let (bus, mut rx, _f) = Bus::new();
        let clock: crate::clock::SharedClock = std::sync::Arc::new(FixedClock(ms(sim_t0(), 600)));
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_clock(clock);
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), sim_t0()));
        engine.run_cycle().await;
        assert_eq!(places(&mut rx), 0, "600 ms old at the injected time: stale");
    }

    #[test]
    fn should_default_to_the_wall_clock_when_no_clock_injected() {
        let (bus, _rx, _f) = Bus::new();
        let engine = QuotingEngine::new(bus, cfg());
        let drift = (engine.clock.now() - Utc::now()).num_milliseconds().abs();
        assert!(drift < 1_000, "live default must read Utc::now()");
    }

    // --- S3-E03 lead fair value / S3-E02 lead-move side pull ---

    fn lead_fv() -> LeadSettings {
        LeadSettings { fair_value: true, ..LeadSettings::default() }
    }

    fn lead_pull_on() -> LeadSettings {
        LeadSettings {
            pull: super::super::lead::LeadPullSettings { enabled: true, ..Default::default() },
            ..LeadSettings::default()
        }
    }

    /// `(bid, ask)` quoted for `venue` (the quote is published on every cycle path).
    async fn quote_of(engine: &mut QuotingEngine, venue: Venue, now: DateTime<Utc>) -> (Decimal, Decimal) {
        let mut rx = engine.bus.subscribe_quotes();
        engine.quote_venue(venue, now).await;
        let q = rx.try_recv().expect("quote sent");
        (q.bid, q.ask)
    }

    fn cmds(rx: &mut crate::bus::OrderCmdReceiver) -> Vec<OrderCmd> {
        let mut v = Vec::new();
        while let Ok(c) = rx.try_recv() {
            v.push(c);
        }
        v
    }

    fn placed(cmds: &[OrderCmd], venue: Venue, side: Side) -> bool {
        cmds.iter().any(|c| matches!(c, OrderCmd::Place(p) if p.venue == venue && p.side == side))
    }

    fn cancelled(cmds: &[OrderCmd], venue: Venue) -> bool {
        cmds.iter().any(|c| matches!(c, OrderCmd::CancelAllVenue(v) if *v == venue))
    }

    /// Books: Binance `lead`, Coinbase `cb`, both stamped `ts`.
    fn feed(engine: &mut QuotingEngine, lead: Decimal, cb: Decimal, ts: DateTime<Utc>) {
        engine.on_orderbook(orderbook(Venue::Binance, lead, ts));
        engine.on_orderbook(orderbook(Venue::Coinbase, cb, ts));
    }

    #[tokio::test]
    async fn e03_lagging_venue_is_centred_on_binance_plus_basis() {
        let t0 = Utc::now();
        let (bus, _rx, _f) = Bus::new();
        let mut lead = QuotingEngine::new(bus, cfg()).with_lead(lead_fv());
        let (bus, _rx2, _f2) = Bus::new();
        let mut own = QuotingEngine::new(bus, cfg());
        // Coinbase trades 1 (5 bps) under Binance: the basis settles at -5 bps.
        for e in [&mut lead, &mut own] {
            feed(e, dec!(2000), dec!(1999), t0);
        }
        assert!((lead.lead.basis.bps(Venue::Coinbase).unwrap() + 5.0).abs() < 1e-6);
        // Binance drops to 1998, Coinbase has not moved yet.
        let t1 = ms(t0, 100);
        lead.on_orderbook(orderbook(Venue::Binance, dec!(1998), t1));
        own.on_orderbook(orderbook(Venue::Binance, dec!(1998), t1));
        let (lead_bid, _) = quote_of(&mut lead, Venue::Coinbase, t1).await;
        let (own_bid, _) = quote_of(&mut own, Venue::Coinbase, t1).await;
        // own mid 1999 -> bid 1998; lead centre ~1997.0 -> bid ~1996
        assert!(own_bid >= dec!(1997.9), "{own_bid}");
        assert!(lead_bid <= dec!(1996.1), "{lead_bid}");
    }

    #[tokio::test]
    async fn e03_stale_lead_falls_back_to_the_venue_mid() {
        let t0 = Utc::now();
        let (bus, _rx, _f) = Bus::new();
        let mut lead = QuotingEngine::new(bus, cfg()).with_lead(lead_fv());
        let (bus, _rx2, _f2) = Bus::new();
        let mut own = QuotingEngine::new(bus, cfg());
        feed(&mut lead, dec!(2000), dec!(1999), t0);
        feed(&mut own, dec!(2000), dec!(1999), t0);
        // Only Coinbase keeps updating; the Binance book is 800 ms old (> 500 ms).
        let t1 = ms(t0, 800);
        lead.on_orderbook(orderbook(Venue::Coinbase, dec!(1999), t1));
        own.on_orderbook(orderbook(Venue::Coinbase, dec!(1999), t1));
        assert_eq!(quote_of(&mut lead, Venue::Coinbase, t1).await, quote_of(&mut own, Venue::Coinbase, t1).await);
    }

    #[tokio::test]
    async fn e03_binance_quotes_are_unchanged() {
        let t0 = Utc::now();
        let (bus, _rx, _f) = Bus::new();
        let mut lead = QuotingEngine::new(bus, cfg()).with_lead(lead_fv());
        let (bus, _rx2, _f2) = Bus::new();
        let mut own = QuotingEngine::new(bus, cfg());
        feed(&mut lead, dec!(2000), dec!(1990), t0);
        feed(&mut own, dec!(2000), dec!(1990), t0);
        assert_eq!(quote_of(&mut lead, Venue::Binance, t0).await, quote_of(&mut own, Venue::Binance, t0).await);
    }

    #[tokio::test]
    async fn e03_off_leaves_the_lagging_venue_on_its_own_mid() {
        let t0 = Utc::now();
        let (bus, _rx, _f) = Bus::new();
        let mut off = QuotingEngine::new(bus, cfg()).with_lead(LeadSettings::default());
        let (bus, _rx2, _f2) = Bus::new();
        let mut own = QuotingEngine::new(bus, cfg());
        feed(&mut off, dec!(1990), dec!(2000), t0);
        feed(&mut own, dec!(1990), dec!(2000), t0);
        assert_eq!(quote_of(&mut off, Venue::Coinbase, t0).await, quote_of(&mut own, Venue::Coinbase, t0).await);
        assert_eq!(off.lead.basis.bps(Venue::Coinbase), None, "nothing is tracked while off");
    }

    /// Binance + Coinbase + Kraken quoted at 2000, then Binance +4 bps at t0+100 ms.
    async fn pull_setup(engine: &mut QuotingEngine, rx: &mut crate::bus::OrderCmdReceiver, t0: DateTime<Utc>) {
        engine.on_orderbook(orderbook(Venue::Kraken, dec!(2000), t0));
        feed(engine, dec!(2000), dec!(2000), t0);
        for v in Venue::ALL {
            engine.quote_venue(v, t0).await;
        }
        let _ = cmds(rx);
    }

    #[tokio::test]
    async fn e02_up_move_pulls_the_asks_of_the_lagging_venues_only() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;

        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000.8), ms(t0, 100)));
        engine.flush_pulls().await;
        let c = cmds(&mut rx);
        for v in [Venue::Coinbase, Venue::Kraken] {
            assert!(cancelled(&c, v), "{v:?} cancelled at once");
            assert!(placed(&c, v, Side::Buy), "{v:?} bid kept");
            assert!(!placed(&c, v, Side::Sell), "{v:?} ask pulled");
        }
        assert!(!cancelled(&c, Venue::Binance) && !placed(&c, Venue::Binance, Side::Sell), "Binance unaffected");
        assert_eq!(engine.resting[&Venue::Coinbase].ask, None);
        assert!(engine.resting[&Venue::Coinbase].bid.is_some());

        // while the venue lags the cycle keeps the ask off and leaves the bid alone
        let t1 = ms(t0, 400);
        feed(&mut engine, dec!(2000.8), dec!(2000), t1);
        engine.quote_venue(Venue::Coinbase, t1).await;
        assert!(cmds(&mut rx).is_empty(), "no ask re-posted, bid not touched");
    }

    #[tokio::test]
    async fn e02_down_move_pulls_the_bids() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;
        engine.on_orderbook(orderbook(Venue::Binance, dec!(1999.2), ms(t0, 100)));
        engine.flush_pulls().await;
        let c = cmds(&mut rx);
        assert!(cancelled(&c, Venue::Coinbase) && placed(&c, Venue::Coinbase, Side::Sell));
        assert!(!placed(&c, Venue::Coinbase, Side::Buy));
        assert_eq!(engine.resting[&Venue::Coinbase].bid, None);
    }

    #[tokio::test]
    async fn e02_side_is_restored_when_the_venue_catches_up() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000.8), ms(t0, 100)));
        engine.flush_pulls().await;
        let _ = cmds(&mut rx);

        // Coinbase follows to 2000.8: caught up, the ask comes back
        let t1 = ms(t0, 300);
        feed(&mut engine, dec!(2000.8), dec!(2000.8), t1);
        engine.quote_venue(Venue::Coinbase, t1).await;
        let c = cmds(&mut rx);
        assert!(placed(&c, Venue::Coinbase, Side::Sell), "ask restored");
        assert!(engine.lead.pull.get(Venue::Coinbase).is_none(), "pull ended on catch-up");
    }

    #[tokio::test]
    async fn e02_side_is_restored_after_pull_max_ms_even_without_catch_up() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000.8), ms(t0, 100)));
        engine.flush_pulls().await;
        let _ = cmds(&mut rx);

        // 2.2 s later Coinbase still sits at 2000: held side comes back anyway
        let t1 = ms(t0, 2_300);
        feed(&mut engine, dec!(2000.8), dec!(2000), t1);
        assert_eq!(engine.lead.pull.get(Venue::Coinbase).map(|p| p.0), Some(Side::Sell));
        engine.quote_venue(Venue::Coinbase, t1).await;
        let c = cmds(&mut rx);
        assert!(placed(&c, Venue::Coinbase, Side::Sell), "ask restored after pull_max_ms");
        assert_eq!(engine.lead.pull.get(Venue::Coinbase), None);
    }

    #[tokio::test]
    async fn e02_a_reversal_pulls_the_other_side_and_never_both() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000.8), ms(t0, 100)));
        engine.flush_pulls().await;
        let _ = cmds(&mut rx);

        // Binance falls back 6 bps within the window: bids are pulled, the ask returns
        engine.on_orderbook(orderbook(Venue::Binance, dec!(1999.6), ms(t0, 300)));
        engine.flush_pulls_at(Utc::now() + chrono::Duration::milliseconds(200)).await;
        let c = cmds(&mut rx);
        assert!(placed(&c, Venue::Coinbase, Side::Sell), "ask back");
        assert!(!placed(&c, Venue::Coinbase, Side::Buy), "bid pulled");
        let r = engine.resting[&Venue::Coinbase];
        assert!(r.ask.is_some() && r.bid.is_none(), "exactly one side off");
        assert_eq!(engine.lead.pull.get(Venue::Coinbase).map(|p| p.0), Some(Side::Buy));
    }

    #[tokio::test]
    async fn e02_stale_lead_releases_the_pull() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000.8), ms(t0, 100)));
        engine.flush_pulls().await;
        let _ = cmds(&mut rx);
        // Coinbase alone updates 700 ms later: the Binance book is stale, the pull ends
        let t1 = ms(t0, 800);
        engine.on_orderbook(orderbook(Venue::Coinbase, dec!(2000), t1));
        engine.quote_venue(Venue::Coinbase, t1).await;
        assert!(placed(&cmds(&mut rx), Venue::Coinbase, Side::Sell));
    }

    #[tokio::test]
    async fn e02_off_by_default_nothing_is_pulled() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        pull_setup(&mut engine, &mut rx, t0).await;
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2010), ms(t0, 100)));
        engine.flush_pulls().await;
        assert!(cmds(&mut rx).is_empty());
        assert!(engine.lead.new_pulls.is_empty());
    }

    fn pull_budget(cap: usize, enabled: bool) -> EventRequoteSettings {
        EventRequoteSettings { enabled, ..event_on(cap) }
    }

    /// S3R-05: pulls alone (no event path) also respect the order budget and
    /// `min_requote_ms`.
    #[tokio::test]
    async fn e02_a_bouncing_lead_cannot_flood_a_venue() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_event_requote(pull_budget(45, false)).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;
        let (mut posted, mut sweeps) = (0, 0);
        for step in 1..=200_i64 {
            // The lead jumps 10 bps up or down every 150 ms; the others follow nothing.
            let t = ms(t0, step * 50);
            let mid = if step / 3 % 2 == 0 { dec!(2000) } else { dec!(2002) };
            for v in [Venue::Coinbase, Venue::Kraken] {
                engine.on_orderbook(orderbook(v, dec!(2000), t));
            }
            engine.on_orderbook(orderbook(Venue::Binance, mid, t));
            engine.flush_pulls_at(t).await;
            let c = cmds(&mut rx);
            posted += c.iter().filter(|c| matches!(c, OrderCmd::Place(p) if p.venue == Venue::Coinbase)).count();
            sweeps += usize::from(cancelled(&c, Venue::Coinbase));
        }
        assert!(posted <= 45, "{posted} Places in 10 s");
        assert!(sweeps <= 101, "{sweeps} pulls in 10 s at min_requote_ms 100");
        assert!(posted > 10, "the probe must exercise the pull ({posted})");
    }

    /// S3R-06: with the budget spent the exposed side still comes off.
    #[tokio::test]
    async fn e02_a_pull_cancels_even_when_the_order_budget_is_spent() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        // Two Places per venue fit: the first quote uses them all.
        let mut engine = QuotingEngine::new(bus, cfg()).with_event_requote(pull_budget(2, true)).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2003), ms(t0, 100)));
        engine.flush_pulls_at(ms(t0, 100)).await;
        let c = cmds(&mut rx);
        assert!(cancelled(&c, Venue::Coinbase), "a cancel needs no budget");
        assert!(!c.iter().any(|c| matches!(c, OrderCmd::Place(_))), "no Place beyond the budget");
        let r = engine.resting[&Venue::Coinbase];
        assert!(r.bid.is_none() && r.ask.is_none(), "the engine knows nothing rests");
    }
}
