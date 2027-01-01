//! The paper matching engine.
//!
//! Fill model (S4-H01 honest profile, adapted to manual trading):
//! - A limit order that does not cross rests at the BACK of the displayed
//!   queue at its price. Prints at our price eat the queue ahead first, then
//!   us; the displayed size shrinking below the queue ahead moves us up
//!   (cancels ahead of us). A print through our price fills us.
//!   An order at a price with no displayed size (it creates the level) is
//!   first. How a shrinking displayed size moves us up is the queue model
//!   (MM-Q1, [`QueueModel`]): by default every cancel is assumed behind us.
//!   Every fill is capped by the printed volume: one print never fills more
//!   than its own size across all our orders.
//! - A marketable order (market, crossing limit, triggered stop) walks the
//!   last book snapshot level by level as taker; liquidity it takes is removed
//!   from the local copy until the next snapshot. A thinner book gives a
//!   partial fill and the rest is cancelled (market / IOC) or rests (GTC limit).
//! - Stops trigger on the last trade price and execute as market at once.
//! - A stop-limit order (TERM-03) triggers the same way, at the venue and so
//!   without a second latency, and is a limit order from then on: it takes what
//!   its price reaches and rests with the remainder, at the back of the queue
//!   if it takes nothing. Its time in force applies from the trigger.
//! - Fill-or-kill (TERM-03) looks at the book on arrival: unless the levels
//!   within its price hold all of it, it is cancelled without a fill.
//!   Reduce-only: all of it is what the position left on arrival allows.
//! - Post-only rejects when it would cross on arrival; reduce-only is clamped
//!   to the position at every fill and cancelled when the position is gone.
//! - Orders reach the venue after `order_latency`; cancels take effect after
//!   `cancel_latency` (fills can still happen in between).
//! - Fees per fill from the venue schedule at the account tier: maker for
//!   resting fills, taker for walking fills.
//! - Sensitivity options (SIM-01, never defaults): [`QueueModel::Front`] and
//!   [`QueueModel::ThroughOnly`] bound the queue model; cross fills
//!   ([`PaperExecution::with_cross_fill`]) fill a resting order that the
//!   recorded opposite side reaches without a print, at its own price.
//!
//! Several venues (F3-08): latency and fee tier can be set per venue
//! ([`PaperExecution::with_venue_latency`], [`FeeBook::with_venue_tier`]);
//! venues without an entry use [`PaperConfig`] and the account tier.
//! `market_data` latency is added to every order and cancel instead of delaying
//! the feed: a decision made on data that is `market_data` old reaches the venue
//! `market_data + order` after the event it reacted to (S4-H01). Whatever is due
//! at one call happens in time order, also across venues.
//!
//! Protecting stops of the manual account (TERM-01) are in `paper/protect.rs`.
//!
//! Halted instrument (set with [`PaperExecution::register`]): new orders are
//! refused, also those still in flight when the halt is registered. Cancels and
//! reduce-only orders work; the latter fill against the last known book, which
//! is optimistic for a venue that really stopped matching. Resting orders stay.
//!
//! # Differences from `shared_core::venues::PaperVenueClient` (queue model)
//!
//! Results of the old `backtest` / `bot` and of this engine differ for these
//! reasons alone (F3-17 measures them):
//!
//! | rule | here | `PaperVenueClient` |
//! |---|---|---|
//! | print through our price | fills at most the print size | fills the whole order, uses none of the print |
//! | level deeper than the shown book | queue ahead counted as 0: fills at our price (optimistic) | queue unknown: no fill at our price until the level is shown |
//! | our level vanishes inside the shown book | queue ahead kept | queue ahead becomes 0 |
//! | own orders hit by one print | in submission order | best price first, then submission order |
//! | side of a print through our price | any aggressor | only the opposite aggressor |
//! | repeated or > 5 s old prints | matched; the feed must drop them | dropped |
//! | post-only that crosses | rejected on arrival only | rejected at send and on arrival |
//! | order types | limit, market, stop, stop-limit, IOC, FOK, reduce-only | post-only limit |
//! | lot, tick, minimum notional, halt | checked | not checked |
//! | fees | maker and taker from the venue schedule | one maker rate |
//!
//! # Cancel-replace (F3-29)
//!
//! [`PaperExecution::cancel_replace`] follows Binance `order.cancelReplace`:
//! one request that cancels one order and places a new one on the same
//! instrument. It travels with the order latency of the new order's venue; at
//! arrival the cancel is tried first, then the new order. It is not atomic:
//! - cancel ok, new order ok: the old order is cancelled, the new one rests;
//! - cancel ok, new order fails (post-only cross, halt, bad tick, ...): the old
//!   order is gone all the same;
//! - cancel fails (the old order already ended or is unknown), with
//!   [`ReplaceMode::StopOnFailure`]: the new order is rejected, never placed;
//! - cancel fails with [`ReplaceMode::AllowFailure`]: the new order is placed.
//!
//! Until the request arrives both orders are open: the old one can still fill
//! and the new one is pending, so every exposure count sees both. A new order
//! that fails its checks at the call is rejected at once; its cancel still goes.
//! A request whose new order is on another instrument than the old one, or
//! whose client id was used before, does nothing else.

mod protect;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use shared_core::fees::{FeeSchedule, Role};
use shared_core::market::{
    Bbo, ExecEvent, ExecKind, Execution, FillInfo, Instrument, InstrumentId, InstrumentStatus, MdEvent, MdPayload, OrderKind,
    OrderRequest, OrderStatus, OrderView, Position, Tif, VenueId,
};
use shared_core::types::{Level, Side};

/// Engine tunables.
#[derive(Debug, Clone)]
pub struct PaperConfig {
    /// Decision -> order resting at the venue.
    pub order_latency: Duration,
    /// Cancel request -> order gone.
    pub cancel_latency: Duration,
    /// Terminal orders kept in memory for [`Execution::order`] lookups.
    pub retain_terminal: usize,
}

impl Default for PaperConfig {
    fn default() -> Self {
        Self { order_latency: Duration::milliseconds(50), cancel_latency: Duration::milliseconds(50), retain_terminal: 2_000 }
    }
}

/// What a cancel-replace does when its cancel fails (Binance
/// `cancelReplaceMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplaceMode {
    /// The new order is not placed.
    StopOnFailure,
    /// The new order is placed anyway.
    AllowFailure,
}

/// How cancels at our price move a resting order up (MM-Q1). Trades at our
/// price eat the queue ahead first under both; an order that creates its
/// level is first under both; a cancel-replace is a new order (new priority)
/// under both, also at the same price, as Binance `order.cancelReplace`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueModel {
    /// Every cancel is behind us: the queue ahead only drops when the
    /// displayed size falls below it (the model of every run before MM-Q1).
    #[default]
    CancelsBehind,
    /// A cancel is ahead of us in proportion to our queue ahead within the
    /// level: a fall of the displayed size by `d` that trades do not explain
    /// moves us up by `d x ahead / shown before`.
    ProRata,
    /// Optimistic bound for sensitivity runs (SIM-01), never a default: the
    /// queue ahead is always 0, so every print at our price with the
    /// aggressor on the other side fills us ("fill on touch").
    Front,
    /// Pessimistic bound for sensitivity runs (SIM-01), never a default:
    /// prints at our price never fill us, only prints strictly through it
    /// (and, with [`PaperExecution::with_cross_fill`], a book through it).
    ThroughOnly,
}

/// Own impact (BIG-03), per venue: every fill is priced worse than the
/// recorded book by `a_bps x (fill notional / ref_usd)^d` bps, and a maker
/// fill also by `rest_bps x (order notional / ref_usd)^d` bps for the size it
/// displayed. The recorded book itself never moves: the model charges what
/// the market would have moved against us, at the price of the fill, so
/// position, equity and markout all see it. Coefficients come from
/// `research/big_account/impact`. A venue without an entry has no impact,
/// which is the model of every run before BIG-03.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImpactModel {
    /// Adverse move in bps of a fill of `ref_usd` notional.
    pub a_bps: Decimal,
    /// Exponent of the size law.
    pub d: Decimal,
    /// Notional the coefficients refer to.
    #[serde(default = "default_impact_ref")]
    pub ref_usd: Decimal,
    /// Adverse bps of a maker fill from an order of `ref_usd` displayed.
    #[serde(default)]
    pub rest_bps: Decimal,
}

fn default_impact_ref() -> Decimal {
    Decimal::from(100_000)
}

impl ImpactModel {
    /// Adverse bps of one fill.
    #[must_use]
    pub fn bps(&self, fill_notional: Decimal, order_notional: Decimal, role: Role) -> Decimal {
        use rust_decimal::prelude::ToPrimitive;
        let law = |coef: Decimal, n: Decimal| -> f64 {
            let (Some(c), Some(n), Some(r), Some(d)) = (coef.to_f64(), n.abs().to_f64(), self.ref_usd.to_f64(), self.d.to_f64()) else {
                return 0.0;
            };
            if c == 0.0 || n == 0.0 || r <= 0.0 {
                return 0.0;
            }
            c * (n / r).powf(d)
        };
        let rest = if role == Role::Maker { law(self.rest_bps, order_notional) } else { 0.0 };
        Decimal::try_from(law(self.a_bps, fill_notional) + rest).unwrap_or_default().round_dp(6)
    }
}

/// The order a cancel-replace cancels on arrival.
#[derive(Debug, Clone)]
struct Replace {
    client_id: String,
    mode: ReplaceMode,
}

/// Simulated one-way latencies of one venue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VenueLatency {
    /// Our order -> venue.
    pub order: Duration,
    /// Our cancel -> venue.
    pub cancel: Duration,
    /// Venue -> us; added to both of the above (see the module docs).
    pub market_data: Duration,
}

/// Fee schedules by venue id plus the account's tier.
#[derive(Debug, Clone)]
pub struct FeeBook {
    schedules: BTreeMap<String, FeeSchedule>,
    tier: String,
    /// Venues where the account has another tier than `tier`.
    venue_tiers: BTreeMap<String, String>,
}

impl FeeBook {
    #[must_use]
    pub const fn new(schedules: BTreeMap<String, FeeSchedule>, tier: String) -> Self {
        Self { schedules, tier, venue_tiers: BTreeMap::new() }
    }

    /// Sets the tier of one venue. A tier the venue's schedule does not have
    /// makes [`Self::fee`] return `None`, so its orders are rejected.
    #[must_use]
    pub fn with_venue_tier(mut self, venue: &VenueId, tier: impl Into<String>) -> Self {
        self.venue_tiers.insert(venue.as_str().to_owned(), tier.into());
        self
    }

    /// Fee in quote units; `None` when the venue has no schedule or tier.
    #[must_use]
    pub fn fee(&self, inst: &InstrumentId, role: Role, notional: Decimal) -> Option<Decimal> {
        let s = self.schedules.get(inst.venue.as_str())?;
        s.rates(&inst.symbol, self.tier_of(&inst.venue)).ok().map(|r| r.fee(role, notional))
    }

    /// Account tier: used by every venue without its own.
    #[must_use]
    pub fn tier(&self) -> &str {
        &self.tier
    }

    /// Tier that applies at `venue`.
    #[must_use]
    pub fn tier_of(&self, venue: &VenueId) -> &str {
        self.venue_tiers.get(venue.as_str()).unwrap_or(&self.tier)
    }
}

#[derive(Debug, Default, Clone)]
struct Market {
    bids: Vec<Level>,
    asks: Vec<Level>,
    /// A depth stream was seen: BBO events no longer overwrite the book.
    has_depth: bool,
    /// Last touch (F3-31): laid over the depth book, which may be older.
    touch: Option<Bbo>,
    last: Option<Decimal>,
    mark: Option<Decimal>,
    /// Opposite size our buy / sell orders already took in cross fills
    /// (SIM-01) since the book last stopped crossing them: a crossed level
    /// that stays in the recorded book is not filled twice.
    cross_used: [Decimal; 2],
}

/// The book with `touch` as its top (F3-31): the touch level on each side,
/// then the depth levels behind it. A touch and a depth book of the same
/// update carry the same top, so laying the last touch over every depth book
/// only changes a book that is older than the touch.
#[must_use]
pub fn with_touch(bids: &[Level], asks: &[Level], touch: &Bbo) -> (Vec<Level>, Vec<Level>) {
    let side = |top: Level, levels: &[Level], behind: &dyn Fn(Decimal) -> bool| {
        std::iter::once(top).chain(levels.iter().copied().filter(|l| behind(l.price))).collect::<Vec<_>>()
    };
    (
        side(Level::new(touch.bid, touch.bid_size), bids, &|p| p < touch.bid),
        side(Level::new(touch.ask, touch.ask_size), asks, &|p| p > touch.ask),
    )
}

impl Market {
    fn side(&self, side: Side) -> &[Level] {
        match side {
            Side::Buy => &self.bids,
            Side::Sell => &self.asks,
        }
    }

    fn side_mut(&mut self, side: Side) -> &mut Vec<Level> {
        match side {
            Side::Buy => &mut self.bids,
            Side::Sell => &mut self.asks,
        }
    }

    fn mid(&self) -> Option<Decimal> {
        Some((self.bids.first()?.price + self.asks.first()?.price) / Decimal::TWO)
    }

    /// Mark, else mid, else last trade.
    fn reference(&self) -> Option<Decimal> {
        self.mark.or_else(|| self.mid()).or(self.last)
    }
}

#[derive(Debug, Clone)]
struct Order {
    view: OrderView,
    activate_at: Option<DateTime<Utc>>,
    cancel_at: Option<DateTime<Utc>>,
    /// Rested before a restart, so a halt does not refuse it on re-arming.
    at_venue: bool,
    /// Sum of fill notional, for the average price.
    notional: Decimal,
    /// Cancel-replace: the order to cancel when this one arrives.
    replaces: Option<Replace>,
    /// Displayed size of others at our price after the last book and trades
    /// (MM-Q1, [`QueueModel::ProRata`]); `None` until it rests.
    shown: Option<Decimal>,
    /// A protecting stop that reached its trigger and is closing the position.
    fired: bool,
}

/// `price` is at least as aggressive as `other` for an order of `side`.
fn at_or_better(side: Side, price: Decimal, other: Decimal) -> bool {
    match side {
        Side::Buy => price >= other,
        Side::Sell => price <= other,
    }
}

/// Paper [`Execution`] over normalized public market data.
#[derive(Debug)]
pub struct PaperExecution {
    cfg: PaperConfig,
    queue: QueueModel,
    /// Fill resting orders on a recorded book that crosses them (SIM-01).
    cross_fill: bool,
    /// Own impact per venue (BIG-03); empty = none.
    impact: HashMap<VenueId, ImpactModel>,
    /// Venues with their own latency; the rest use `cfg`.
    latency: HashMap<VenueId, VenueLatency>,
    fees: FeeBook,
    instruments: HashMap<InstrumentId, Instrument>,
    markets: HashMap<InstrumentId, Market>,
    /// Submission order = matching priority among our own orders.
    orders: BTreeMap<u64, Order>,
    /// Keys of `orders` that are not terminal. Work per event loops over these,
    /// never over the retained terminal orders.
    open: BTreeSet<u64>,
    /// The protecting stops among `open` (TERM-01).
    protecting: BTreeSet<u64>,
    /// Keys of `orders` that are terminal, in the order they ended: the oldest
    /// to end is retired first. Never by submission order: an order resting
    /// while many younger ones end would be retired by the fill that closes it
    /// (F3-35).
    closed: VecDeque<u64>,
    by_client: HashMap<String, u64>,
    /// Every client id ever accepted or rejected (idempotency).
    seen: HashSet<String>,
    positions: BTreeMap<InstrumentId, Position>,
    seq: u64,
}

impl PaperExecution {
    #[must_use]
    pub fn new(cfg: PaperConfig, fees: FeeBook) -> Self {
        Self {
            cfg,
            queue: QueueModel::default(),
            cross_fill: false,
            impact: HashMap::new(),
            latency: HashMap::new(),
            fees,
            instruments: HashMap::new(),
            markets: HashMap::new(),
            orders: BTreeMap::new(),
            open: BTreeSet::new(),
            protecting: BTreeSet::new(),
            closed: VecDeque::new(),
            by_client: HashMap::new(),
            seen: HashSet::new(),
            positions: BTreeMap::new(),
            seq: 0,
        }
    }

    /// Sets the queue model (MM-Q1); the default is [`QueueModel::CancelsBehind`].
    #[must_use]
    pub const fn with_queue_model(mut self, queue: QueueModel) -> Self {
        self.queue = queue;
        self
    }

    #[must_use]
    pub const fn queue_model(&self) -> QueueModel {
        self.queue
    }

    /// Cross fills (SIM-01, off by default = every run before SIM-01): a
    /// resting limit order whose price the recorded opposite side reaches or
    /// passes is filled as maker at its own price, capped by the opposite size
    /// at or through it. The recording never shows such a cross with a print,
    /// because our order was not in the market: the order that moved the
    /// other side onto our price would have traded with us.
    #[must_use]
    pub const fn with_cross_fill(mut self, on: bool) -> Self {
        self.cross_fill = on;
        self
    }

    #[must_use]
    pub const fn cross_fill(&self) -> bool {
        self.cross_fill
    }

    /// Sets the own-impact model of one venue (BIG-03).
    #[must_use]
    pub fn with_impact(mut self, venue: VenueId, model: ImpactModel) -> Self {
        self.impact.insert(venue, model);
        self
    }

    /// Sets the latency of one venue.
    #[must_use]
    pub fn with_venue_latency(mut self, venue: VenueId, latency: VenueLatency) -> Self {
        self.latency.insert(venue, latency);
        self
    }

    /// Decision -> order at the venue.
    fn order_delay(&self, venue: &VenueId) -> Duration {
        self.latency.get(venue).map_or(self.cfg.order_latency, |l| l.order + l.market_data)
    }

    /// Decision -> cancel at the venue.
    fn cancel_delay(&self, venue: &VenueId) -> Duration {
        self.latency.get(venue).map_or(self.cfg.cancel_latency, |l| l.cancel + l.market_data)
    }

    #[must_use]
    pub const fn fees(&self) -> &FeeBook {
        &self.fees
    }

    /// Makes an instrument known (metadata from the venue catalog). Register it
    /// again when the venue changes its status, e.g. to `Halted`.
    pub fn register(&mut self, inst: Instrument) {
        self.instruments.insert(inst.id.clone(), inst);
    }

    #[must_use]
    pub fn instrument(&self, id: &InstrumentId) -> Option<&Instrument> {
        self.instruments.get(id)
    }

    /// Mark, else mid, else last trade.
    #[must_use]
    pub fn reference_price(&self, id: &InstrumentId) -> Option<Decimal> {
        self.markets.get(id).and_then(Market::reference)
    }

    /// Position (flat if never traded).
    #[must_use]
    pub fn position(&self, id: &InstrumentId) -> Position {
        self.positions.get(id).cloned().unwrap_or_else(|| {
            Position::flat(id.clone(), self.instruments.get(id).map_or(Decimal::ONE, |i| i.contract_size))
        })
    }

    /// Settles funding on an open position at `rate` and `mark`; returns the
    /// amount credited (negative = paid).
    pub fn accrue_funding(&mut self, id: &InstrumentId, rate: Decimal, mark: Decimal) -> Decimal {
        self.positions.get_mut(id).map_or(Decimal::ZERO, |p| p.accrue_funding(rate, mark))
    }

    /// `true` until the first order, fill or restored state. Also an order that
    /// ended without a fill counts.
    #[must_use]
    pub fn is_untouched(&self) -> bool {
        self.seen.is_empty() && self.positions.is_empty()
    }

    /// Restores a position after a restart (F2-02 persistence).
    pub fn restore_position(&mut self, p: Position) {
        self.positions.insert(p.instrument.clone(), p);
    }

    /// Re-arms an open order after a restart: same client id (never
    /// duplicated), fills kept, back of the queue at the next activation.
    /// Market orders are not restored (they never outlive their latency).
    pub fn restore_order(&mut self, view: OrderView, now: DateTime<Utc>) {
        if view.status.is_terminal() || view.req.kind == OrderKind::Market || !self.seen.insert(view.req.client_id.clone()) {
            return;
        }
        self.seq += 1;
        let notional = view.avg_price.unwrap_or_default() * view.filled_qty;
        let at_venue = view.status != OrderStatus::Pending;
        let status = if view.filled_qty.is_zero() { OrderStatus::Pending } else { OrderStatus::PartiallyFilled };
        self.by_client.insert(view.req.client_id.clone(), self.seq);
        self.open.insert(self.seq);
        self.orders.insert(
            self.seq,
            Order {
                view: OrderView { status, queue_ahead: None, updated_at: now, ..view },
                activate_at: Some(now),
                cancel_at: None,
                at_venue,
                notional,
                replaces: None,
                shown: None,
                fired: false,
            },
        );
    }

    fn ev(view: &OrderView, ts: DateTime<Utc>, kind: ExecKind) -> ExecEvent {
        ExecEvent { ts, client_id: view.req.client_id.clone(), instrument: view.req.instrument.clone(), side: view.req.side, kind }
    }

    /// A halted instrument takes only reduce-only orders. A plain closing order
    /// does not count: it is not clamped and could flip the position.
    fn check_status(inst: &Instrument, req: &OrderRequest) -> Result<(), String> {
        match inst.status {
            InstrumentStatus::Trading => Ok(()),
            InstrumentStatus::Halted if req.reduce_only => Ok(()),
            status => Err(format!("instrument not trading ({status:?})")),
        }
    }

    fn validate(&self, req: &OrderRequest) -> Result<(), String> {
        let inst = self.instruments.get(&req.instrument).ok_or("unknown instrument")?;
        Self::check_status(inst, req)?;
        if req.qty <= Decimal::ZERO {
            return Err("qty must be > 0".into());
        }
        if inst.floor_qty(req.qty) != req.qty {
            return Err(format!("qty {} not a multiple of lot {}", req.qty, inst.lot_size));
        }
        if self.fees.fee(&req.instrument, Role::Taker, Decimal::ONE).is_none() {
            return Err(format!("no fee schedule for {} tier {}", req.instrument.venue, self.fees.tier_of(&req.instrument.venue)));
        }
        let on_tick = |p: Decimal| {
            if p <= Decimal::ZERO || inst.floor_price(p) != p {
                return Err(format!("price {p} not on tick {}", inst.tick_size));
            }
            Ok(p)
        };
        let px = match req.kind {
            OrderKind::Limit { price } => Some(price),
            OrderKind::StopMarket { trigger } => {
                if req.tif != Tif::Gtc {
                    return Err("stop orders are GTC only".into());
                }
                Some(trigger)
            }
            OrderKind::StopLimit { trigger, price } => {
                on_tick(trigger)?;
                Some(price)
            }
            OrderKind::Market => {
                if req.tif == Tif::PostOnly {
                    return Err("market order cannot be post-only".into());
                }
                if req.tif == Tif::Fok {
                    return Err("fill-or-kill needs a limit price".into());
                }
                None
            }
        };
        if let Some(p) = px {
            on_tick(p)?;
        }
        let reference = px.or_else(|| self.reference_price(&req.instrument));
        if let (Some(min), Some(r)) = (inst.min_notional, reference) {
            if !req.reduce_only && inst.notional(req.qty, r) < min {
                return Err(format!("notional below venue minimum {min}"));
            }
        }
        if req.reduce_only && self.reduce_capacity(&req.instrument, req.side).is_zero() {
            return Err("reduce-only order would not reduce the position".into());
        }
        Ok(())
    }

    /// How much an order of `side` can reduce the current position.
    fn reduce_capacity(&self, id: &InstrumentId, side: Side) -> Decimal {
        let q = self.positions.get(id).map_or(Decimal::ZERO, |p| p.qty);
        match side {
            Side::Buy if q < Decimal::ZERO => -q,
            Side::Sell if q > Decimal::ZERO => q,
            _ => Decimal::ZERO,
        }
    }

    /// Quantity this order may fill now (reduce-only clamp).
    fn fillable(&self, o: &Order) -> Decimal {
        let rem = o.view.remaining();
        if o.view.req.reduce_only {
            rem.min(self.reduce_capacity(&o.view.req.instrument, o.view.req.side))
        } else {
            rem
        }
    }

    fn apply_fill(&mut self, seq: u64, price: Decimal, qty: Decimal, role: Role, ts: DateTime<Utc>) -> ExecEvent {
        let o = self.orders.get_mut(&seq).expect("order exists");
        let id = o.view.req.instrument.clone();
        let side = o.view.req.side;
        let inst = &self.instruments[&id];
        let price = match self.impact.get(&id.venue) {
            Some(m) => {
                let bps = m.bps(inst.notional(qty, price), inst.notional(o.view.req.qty, price), role);
                let adverse = price * bps / Decimal::from(10_000);
                match side {
                    Side::Buy => price + adverse,
                    Side::Sell => price - adverse,
                }
            }
            None => price,
        };
        let notional = inst.notional(qty, price);
        let fee = self.fees.fee(&id, role, notional).unwrap_or_default();
        o.view.filled_qty += qty;
        o.notional += price * qty;
        o.view.avg_price = Some(o.notional / o.view.filled_qty);
        o.view.updated_at = ts;
        let remaining = o.view.remaining();
        o.view.status = if remaining.is_zero() { OrderStatus::Filled } else { OrderStatus::PartiallyFilled };
        let ev = Self::ev(&o.view, ts, ExecKind::Fill(FillInfo { price, qty, role, fee, remaining }));
        let cs = inst.contract_size;
        if remaining.is_zero() {
            self.close(seq);
        }
        self.positions.entry(id.clone()).or_insert_with(|| Position::flat(id.clone(), cs)).apply_fill(side, qty, price, fee);
        self.follow_position(&id);
        ev
    }

    /// Files an order under the terminal ones.
    fn close(&mut self, seq: u64) {
        self.protecting.remove(&seq);
        if self.open.remove(&seq) {
            self.closed.push_back(seq);
        }
    }

    /// Ends an order; `status` is a terminal one.
    fn finish(&mut self, seq: u64, status: OrderStatus, ts: DateTime<Utc>, kind: ExecKind) -> ExecEvent {
        self.close(seq);
        let o = self.orders.get_mut(&seq).expect("order exists");
        o.view.status = status;
        o.view.updated_at = ts;
        o.view.queue_ahead = None;
        Self::ev(&o.view, ts, kind)
    }

    /// Walks the opposite side of the book as taker, up to `limit`.
    fn take(&mut self, seq: u64, limit: Option<Decimal>, ts: DateTime<Utc>, out: &mut Vec<ExecEvent>) {
        let (id, side) = {
            let o = &self.orders[&seq];
            (o.view.req.instrument.clone(), o.view.req.side)
        };
        loop {
            let want = self.fillable(&self.orders[&seq]);
            if want.is_zero() {
                return;
            }
            let Some(level) = self.markets.get(&id).and_then(|m| m.side(side.opposite()).first().copied()) else {
                return;
            };
            if limit.is_some_and(|l| !at_or_better(side, l, level.price)) {
                return;
            }
            let q = want.min(level.size);
            let book = self.markets.get_mut(&id).expect("market exists").side_mut(side.opposite());
            if q >= book[0].size {
                book.remove(0);
            } else {
                book[0].size -= q;
            }
            if q > Decimal::ZERO {
                out.push(self.apply_fill(seq, level.price, q, Role::Taker, ts));
            }
        }
    }

    /// Order reaches the venue.
    fn activate(&mut self, seq: u64, ts: DateTime<Utc>, out: &mut Vec<ExecEvent>) {
        let (req, at_venue, market) = {
            let o = self.orders.get_mut(&seq).expect("order exists");
            o.activate_at = None;
            (o.view.req.clone(), o.at_venue, self.markets.get(&o.view.req.instrument).cloned().unwrap_or_default())
        };
        if req.reduce_only && self.fillable(&self.orders[&seq]).is_zero() {
            out.push(self.finish(seq, OrderStatus::Cancelled, ts, ExecKind::Cancelled { reason: "reduce-only: no position to reduce".into() }));
            return;
        }
        let status = self.instruments.get(&req.instrument).map_or(Ok(()), |i| Self::check_status(i, &req));
        if let (Err(reason), false) = (status, at_venue) {
            out.push(self.finish(seq, OrderStatus::Rejected, ts, ExecKind::Reject { reason }));
            return;
        }
        let opposite_best = market.side(req.side.opposite()).first().map(|l| l.price);
        match req.kind {
            OrderKind::Market => {
                if opposite_best.is_none() {
                    out.push(self.finish(seq, OrderStatus::Rejected, ts, ExecKind::Reject { reason: "no book".into() }));
                    return;
                }
                out.push(Self::ev(&self.orders[&seq].view, ts, ExecKind::Ack));
                self.take(seq, None, ts, out);
                self.close_unfilled(seq, ts, "book exhausted", out);
            }
            OrderKind::StopMarket { trigger } => {
                let passed = market.last.filter(|last| at_or_better(req.side.opposite(), trigger, *last));
                if self.protecting.contains(&seq) {
                    self.rest(seq, ts, None, out);
                    if let Some(last) = passed {
                        self.fire_protection(seq, last, ts, out);
                    }
                    return;
                }
                if passed.is_some() {
                    out.push(self.finish(seq, OrderStatus::Rejected, ts, ExecKind::Reject { reason: "stop would trigger immediately".into() }));
                    return;
                }
                self.rest(seq, ts, None, out);
            }
            OrderKind::StopLimit { trigger, .. } if !self.orders[&seq].view.triggered => {
                // A restored one was accepted before: it goes on waiting for a print.
                if !at_venue && market.last.is_some_and(|last| at_or_better(req.side.opposite(), trigger, last)) {
                    out.push(self.finish(seq, OrderStatus::Rejected, ts, ExecKind::Reject { reason: "stop would trigger immediately".into() }));
                    return;
                }
                self.rest(seq, ts, None, out);
            }
            OrderKind::Limit { price } | OrderKind::StopLimit { price, .. } => {
                self.work_limit(seq, price, true, ts, out);
            }
        }
    }

    /// A limit order, or a stop-limit order that was triggered, meets the book.
    /// `ack`: it has just reached the venue, so the acknowledgement is due.
    fn work_limit(&mut self, seq: u64, price: Decimal, ack: bool, ts: DateTime<Utc>, out: &mut Vec<ExecEvent>) {
        let (id, side, tif) = {
            let req = &self.orders[&seq].view.req;
            (req.instrument.clone(), req.side, req.tif)
        };
        let levels = |side: Side| self.markets.get(&id).map_or(&[][..], |m| m.side(side));
        let crosses = levels(side.opposite()).first().is_some_and(|b| at_or_better(side, price, b.price));
        if crosses && tif == Tif::PostOnly {
            out.push(self.finish(seq, OrderStatus::Rejected, ts, ExecKind::Reject { reason: "post-only would cross".into() }));
            return;
        }
        if ack {
            out.push(Self::ev(&self.orders[&seq].view, ts, ExecKind::Ack));
        }
        match tif {
            Tif::Ioc if !crosses => self.close_unfilled(seq, ts, "ioc not marketable", out),
            Tif::Ioc => {
                self.take(seq, Some(price), ts, out);
                self.close_unfilled(seq, ts, "ioc remainder", out);
            }
            Tif::Fok => {
                let within = levels(side.opposite()).iter().filter(|l| at_or_better(side, price, l.price));
                if within.map(|l| l.size).sum::<Decimal>() < self.fillable(&self.orders[&seq]) {
                    self.close_unfilled(seq, ts, "fok: not enough size within the price", out);
                    return;
                }
                self.take(seq, Some(price), ts, out);
                self.close_unfilled(seq, ts, "fok: nothing left to reduce", out);
            }
            Tif::Gtc | Tif::PostOnly => {
                let ahead = if crosses {
                    self.take(seq, Some(price), ts, out);
                    if self.orders[&seq].view.status.is_terminal() {
                        return;
                    }
                    // Everything at or better than our price is gone: we are first.
                    Decimal::ZERO
                } else if self.queue == QueueModel::Front {
                    Decimal::ZERO
                } else {
                    levels(side).iter().find(|l| l.price == price).map_or(Decimal::ZERO, |l| l.size)
                };
                self.rest(seq, ts, Some(ahead), &mut Vec::new());
            }
        }
    }

    fn rest(&mut self, seq: u64, ts: DateTime<Utc>, queue_ahead: Option<Decimal>, out: &mut Vec<ExecEvent>) {
        let o = self.orders.get_mut(&seq).expect("order exists");
        if o.view.status == OrderStatus::Pending {
            o.view.status = OrderStatus::Open;
        }
        o.view.queue_ahead = queue_ahead;
        o.shown = queue_ahead;
        o.view.updated_at = ts;
        out.push(Self::ev(&o.view, ts, ExecKind::Ack));
    }

    /// Sends a cancel unless one is already on its way.
    fn request_cancel(&mut self, seq: u64, now: DateTime<Utc>) {
        let at = now + self.cancel_delay(&self.orders[&seq].view.req.instrument.venue);
        self.orders.get_mut(&seq).expect("order exists").cancel_at.get_or_insert(at);
    }

    /// Cancels the unfilled rest of a taker order, if any.
    fn close_unfilled(&mut self, seq: u64, ts: DateTime<Utc>, reason: &str, out: &mut Vec<ExecEvent>) {
        if !self.orders[&seq].view.status.is_terminal() {
            out.push(self.finish(seq, OrderStatus::Cancelled, ts, ExecKind::Cancelled { reason: reason.into() }));
        }
    }

    fn on_book(&mut self, id: &InstrumentId) {
        let Some(m) = self.markets.get(id) else { return };
        let pro_rata = self.queue == QueueModel::ProRata;
        let front = self.queue == QueueModel::Front;
        for seq in &self.open {
            let o = self.orders.get_mut(seq).expect("open order exists");
            if o.view.req.instrument != *id || !matches!(o.view.status, OrderStatus::Open | OrderStatus::PartiallyFilled) {
                continue;
            }
            let (Some(price), Some(ahead)) = (o.view.limit_price(), o.view.queue_ahead) else { continue };
            let book = m.side(o.view.req.side);
            let shown = book.iter().find(|l| l.price == price).map(|l| l.size);
            let better_than_best = book.first().is_none_or(|b| at_or_better(o.view.req.side, price, b.price) && b.price != price);
            let new_ahead = match shown {
                _ if front => Decimal::ZERO,
                Some(s) if pro_rata => {
                    let before = o.shown.unwrap_or(s);
                    o.shown = Some(s);
                    let cancelled = before - s;
                    let moved = if cancelled > Decimal::ZERO && before > Decimal::ZERO { cancelled * ahead / before } else { Decimal::ZERO };
                    (ahead - moved).min(s).max(Decimal::ZERO)
                }
                Some(s) => ahead.min(s),
                None if better_than_best => Decimal::ZERO,
                None => ahead, // deeper than the snapshot: unknown, keep
            };
            o.view.queue_ahead = Some(new_ahead);
        }
    }

    /// Cross fills (SIM-01, [`Self::with_cross_fill`]): resting limit orders
    /// that the recorded opposite side reaches, in submission order, each
    /// capped by the opposite size at or through its price that it has not
    /// used yet. That size is shared: an earlier order uses it first.
    fn on_cross(&mut self, id: &InstrumentId, ts: DateTime<Utc>) -> Vec<ExecEvent> {
        let mut out = Vec::new();
        let Some(m) = self.markets.get(id) else { return out };
        let (bids, asks, mut used) = (m.bids.clone(), m.asks.clone(), m.cross_used);
        let crossing = |side: Side, price: Decimal| -> Decimal {
            let opposite = if side == Side::Buy { &asks } else { &bids };
            opposite.iter().filter(|l| at_or_better(side, price, l.price)).map(|l| l.size).sum()
        };
        let resting: Vec<(u64, Side, Decimal)> = self
            .open_iter()
            .filter(|(_, o)| o.view.req.instrument == *id && matches!(o.view.status, OrderStatus::Open | OrderStatus::PartiallyFilled))
            .filter_map(|(s, o)| o.view.limit_price().map(|price| (s, o.view.req.side, price)))
            .collect();
        for (slot, side) in [(0, Side::Buy), (1, Side::Sell)] {
            if resting.iter().all(|&(_, sd, px)| sd != side || crossing(side, px).is_zero()) {
                used[slot] = Decimal::ZERO;
            }
        }
        for (seq, side, price) in resting {
            let slot = usize::from(side == Side::Sell);
            let avail = (crossing(side, price) - used[slot]).max(Decimal::ZERO);
            let q = self.fillable(&self.orders[&seq]).min(avail);
            if q > Decimal::ZERO {
                used[slot] += q;
                out.push(self.apply_fill(seq, price, q, Role::Maker, ts));
            }
        }
        if let Some(m) = self.markets.get_mut(id) {
            m.cross_used = used;
        }
        out.extend(self.sweep_reduce_only(id, ts));
        out
    }

    fn on_trade(&mut self, id: &InstrumentId, price: Decimal, qty: Decimal, aggressor: Side, ts: DateTime<Utc>) -> Vec<ExecEvent> {
        let mut out = Vec::new();
        let seqs: Vec<u64> = self
            .open_iter()
            .filter(|(_, o)| o.view.req.instrument == *id && matches!(o.view.status, OrderStatus::Open | OrderStatus::PartiallyFilled))
            .map(|(s, _)| s)
            .collect();
        let mut print_left = qty;
        for seq in seqs {
            let (kind, side) = (self.orders[&seq].view.req.kind, self.orders[&seq].view.req.side);
            match kind {
                OrderKind::StopMarket { trigger } => {
                    if !at_or_better(side.opposite(), trigger, price) {
                        continue;
                    }
                    if self.protecting.contains(&seq) {
                        self.fire_protection(seq, price, ts, &mut out);
                    } else {
                        let o = self.orders.get_mut(&seq).expect("order exists");
                        o.view.updated_at = ts;
                        out.push(Self::ev(&o.view, ts, ExecKind::Triggered { price }));
                        self.take(seq, None, ts, &mut out);
                        self.close_unfilled(seq, ts, "book exhausted", &mut out);
                    }
                }
                OrderKind::StopLimit { trigger, price: px } if !self.orders[&seq].view.triggered => {
                    if !at_or_better(side.opposite(), trigger, price) {
                        continue;
                    }
                    // The print that triggers it came before the order was in
                    // the book, so it does not fill it.
                    let o = self.orders.get_mut(&seq).expect("order exists");
                    o.view.triggered = true;
                    o.view.updated_at = ts;
                    out.push(Self::ev(&o.view, ts, ExecKind::Triggered { price }));
                    self.work_limit(seq, px, false, ts, &mut out);
                }
                OrderKind::Limit { price: px } | OrderKind::StopLimit { price: px, .. } => {
                    if print_left.is_zero() {
                        continue;
                    }
                    let through = at_or_better(side, px, price) && px != price;
                    let at_px = px == price && aggressor == side.opposite() && self.queue != QueueModel::ThroughOnly;
                    let avail = if through {
                        print_left
                    } else if at_px {
                        let o = self.orders.get_mut(&seq).expect("order exists");
                        // The whole print left the displayed size: it was no cancel.
                        o.shown = o.shown.map(|s| (s - qty).max(Decimal::ZERO));
                        let ahead = o.view.queue_ahead.unwrap_or_default();
                        let eaten = ahead.min(print_left);
                        o.view.queue_ahead = Some(ahead - eaten);
                        print_left -= eaten;
                        print_left
                    } else {
                        continue;
                    };
                    let q = self.fillable(&self.orders[&seq]).min(avail);
                    if q > Decimal::ZERO {
                        print_left -= q;
                        out.push(self.apply_fill(seq, px, q, Role::Maker, ts));
                    }
                }
                OrderKind::Market => {}
            }
        }
        out.extend(self.sweep_reduce_only(id, ts));
        out
    }

    /// Cancels reduce-only orders left with nothing to reduce.
    fn sweep_reduce_only(&mut self, id: &InstrumentId, ts: DateTime<Utc>) -> Vec<ExecEvent> {
        let stale: Vec<u64> = self
            .open_iter()
            .filter(|(_, o)| {
                o.view.req.instrument == *id
                    && o.view.req.reduce_only
                    && matches!(o.view.status, OrderStatus::Open | OrderStatus::PartiallyFilled)
                    && self.reduce_capacity(id, o.view.req.side).is_zero()
            })
            .map(|(s, _)| s)
            .collect();
        stale
            .into_iter()
            .map(|s| self.finish(s, OrderStatus::Cancelled, ts, ExecKind::Cancelled { reason: "reduce-only: position closed".into() }))
            .collect()
    }

    /// Orders that are not terminal, in submission order.
    fn open_iter(&self) -> impl Iterator<Item = (u64, &Order)> {
        self.open.iter().map(|s| (*s, &self.orders[s]))
    }

    /// Takes a new order: rejected at once by `refuse` or a failed check, else
    /// on its way to the venue.
    fn enter(&mut self, req: OrderRequest, now: DateTime<Utc>, replaces: Option<Replace>, refuse: Option<String>) -> Vec<ExecEvent> {
        if !self.seen.insert(req.client_id.clone()) {
            return Vec::new();
        }
        self.seq += 1;
        let seq = self.seq;
        let check = refuse.map_or_else(|| self.validate(&req), Err);
        let view = OrderView {
            req,
            status: OrderStatus::Pending,
            filled_qty: Decimal::ZERO,
            avg_price: None,
            queue_ahead: None,
            triggered: false,
            created_at: now,
            updated_at: now,
        };
        self.by_client.insert(view.req.client_id.clone(), seq);
        let activate_at = Some(now + self.order_delay(&view.req.instrument.venue));
        self.orders.insert(
            seq,
            Order { view, activate_at, cancel_at: None, at_venue: false, notional: Decimal::ZERO, replaces, shown: None, fired: false },
        );
        self.open.insert(seq);
        if let Err(reason) = check {
            let replacing = self.orders[&seq].replaces.is_some();
            if replacing {
                // The request still reaches the venue: its cancel goes on.
                self.hand_on_replace(seq, now);
            }
            self.orders.get_mut(&seq).expect("inserted").activate_at = None;
            let mut out = vec![self.finish(seq, OrderStatus::Rejected, now, ExecKind::Reject { reason })];
            if replacing {
                out.extend(self.advance(now));
                self.prune();
            }
            return out;
        }
        let instrument = self.orders[&seq].view.req.instrument.clone();
        let mut out = self.advance(now);
        out.extend(self.sweep_reduce_only(&instrument, now));
        self.prune();
        out
    }

    /// Cancels `cancel_client_id` and places `req` in one request (see the
    /// module docs). The new order counts as one order; the cancel lands when
    /// the new order reaches the venue.
    pub fn cancel_replace(&mut self, cancel_client_id: &str, req: OrderRequest, mode: ReplaceMode, now: DateTime<Utc>) -> Vec<ExecEvent> {
        if self.seen.contains(&req.client_id) {
            return Vec::new();
        }
        let other = self.by_client.get(cancel_client_id).is_some_and(|s| self.orders[s].view.req.instrument != req.instrument);
        if other {
            let reason = format!("cancel-replace: order {cancel_client_id} is not on {}", req.instrument);
            return self.enter(req, now, None, Some(reason));
        }
        self.enter(req, now, Some(Replace { client_id: cancel_client_id.to_owned(), mode }), None)
    }

    /// The cancel of a cancel-replace that reached the venue. `Some(reason)`:
    /// it failed and the new order must not be placed.
    fn replace_cancel(&mut self, seq: u64, at: DateTime<Utc>, out: &mut Vec<ExecEvent>) -> Option<String> {
        let r = self.orders.get_mut(&seq).expect("order exists").replaces.take()?;
        let failed = match self.by_client.get(&r.client_id).copied() {
            Some(old) if self.orders[&old].fired && self.open.contains(&old) => {
                return Some(format!("stop {} has fired and is closing the position", r.client_id));
            }
            Some(old) if self.open.contains(&old) => {
                out.push(self.finish(old, OrderStatus::Cancelled, at, ExecKind::Cancelled { reason: "cancel-replace".into() }));
                return None;
            }
            Some(old) => format!("order {} is already {:?}", r.client_id, self.orders[&old].view.status),
            None => format!("unknown order {}", r.client_id),
        };
        (r.mode == ReplaceMode::StopOnFailure).then(|| format!("cancel-replace: cancel failed: {failed}"))
    }

    /// The new order of a cancel-replace ends before it reaches the venue: the
    /// cancel of the old order still arrives when the request would have.
    fn hand_on_replace(&mut self, seq: u64, now: DateTime<Utc>) {
        let o = self.orders.get_mut(&seq).expect("order exists");
        let Some(r) = o.replaces.take() else { return };
        let arrival = o.activate_at.unwrap_or(now);
        if let Some(old) = self.by_client.get(&r.client_id).copied().filter(|s| self.open.contains(s)) {
            self.orders.get_mut(&old).expect("open order exists").cancel_at.get_or_insert(arrival);
        }
    }

    /// Forgets the terminal orders that ended first above the retention limit.
    fn prune(&mut self) {
        while self.closed.len() > self.cfg.retain_terminal {
            let Some(seq) = self.closed.pop_front() else { return };
            if let Some(o) = self.orders.remove(&seq) {
                self.by_client.remove(&o.view.req.client_id);
            }
        }
    }
}

impl Execution for PaperExecution {
    fn submit(&mut self, req: OrderRequest, now: DateTime<Utc>) -> Vec<ExecEvent> {
        self.enter(req, now, None, None)
    }

    fn cancel(&mut self, client_id: &str, now: DateTime<Utc>) -> Vec<ExecEvent> {
        let Some(&seq) = self.by_client.get(client_id) else { return Vec::new() };
        if !self.open.contains(&seq) {
            return Vec::new();
        }
        self.request_cancel(seq, now);
        self.advance(now)
    }

    fn cancel_all(&mut self, instrument: Option<&InstrumentId>, now: DateTime<Utc>) -> Vec<ExecEvent> {
        let seqs: Vec<u64> =
            self.open_iter().filter(|(_, o)| instrument.is_none_or(|i| *i == o.view.req.instrument)).map(|(s, _)| s).collect();
        for seq in seqs {
            self.request_cancel(seq, now);
        }
        self.advance(now)
    }

    fn on_market(&mut self, ev: &MdEvent) -> Vec<ExecEvent> {
        let mut out = self.advance(ev.ts_local);
        let id = &ev.instrument;
        match &ev.payload {
            MdPayload::Book(b) => {
                let m = self.markets.entry(id.clone()).or_default();
                if let Some(t) = &m.touch {
                    (m.bids, m.asks) = with_touch(&b.bids, &b.asks, t);
                } else {
                    m.bids.clone_from(&b.bids);
                    m.asks.clone_from(&b.asks);
                }
                m.has_depth = true;
                self.on_book(id);
                if self.cross_fill {
                    out.extend(self.on_cross(id, ev.ts_local));
                }
                out.extend(self.work_protection(id, ev.ts_local));
            }
            MdPayload::Bbo(b) => {
                let m = self.markets.entry(id.clone()).or_default();
                m.touch = Some(*b);
                if m.has_depth {
                    (m.bids, m.asks) = with_touch(&m.bids, &m.asks, b);
                } else {
                    m.bids = vec![Level::new(b.bid, b.bid_size)];
                    m.asks = vec![Level::new(b.ask, b.ask_size)];
                }
                self.on_book(id);
                if self.cross_fill {
                    out.extend(self.on_cross(id, ev.ts_local));
                }
                out.extend(self.work_protection(id, ev.ts_local));
            }
            MdPayload::Trade(t) => {
                self.markets.entry(id.clone()).or_default().last = Some(t.price);
                out.extend(self.on_trade(id, t.price, t.qty, t.aggressor, ev.ts_local));
            }
            MdPayload::Mark(m) => self.markets.entry(id.clone()).or_default().mark = Some(m.mark),
            // A touch from before a gap may be newer than the depth after it.
            MdPayload::Gap(_) => {
                if let Some(m) = self.markets.get_mut(id) {
                    m.touch = None;
                }
            }
            MdPayload::Funding(_) | MdPayload::OpenInterest(_) | MdPayload::Liquidation(_) => {}
        }
        self.prune();
        out
    }

    fn advance(&mut self, now: DateTime<Utc>) -> Vec<ExecEvent> {
        let mut out = Vec::new();
        // By time, then submission order. Both timers of one order may be due.
        let mut due: Vec<(DateTime<Utc>, u64)> = self
            .open_iter()
            .flat_map(|(seq, o)| o.activate_at.into_iter().chain(o.cancel_at).map(move |at| (at, seq)))
            .filter(|(at, _)| *at <= now)
            .collect();
        due.sort_unstable();
        for (at, seq) in due {
            if !self.open.contains(&seq) {
                continue;
            }
            // At the same time the cancel wins: the order never rests.
            if self.orders[&seq].cancel_at.is_some_and(|c| c <= at) {
                self.hand_on_replace(seq, at);
                out.push(self.finish(seq, OrderStatus::Cancelled, at, ExecKind::Cancelled { reason: "cancelled".into() }));
            } else if let Some(reason) = self.replace_cancel(seq, at, &mut out) {
                out.push(self.finish(seq, OrderStatus::Rejected, at, ExecKind::Reject { reason }));
            } else {
                self.activate(seq, at, &mut out);
            }
        }
        out
    }

    fn open_orders(&self) -> Vec<OrderView> {
        self.open_iter().map(|(_, o)| o.view.clone()).collect()
    }

    fn order(&self, client_id: &str) -> Option<OrderView> {
        self.by_client.get(client_id).map(|s| self.orders[s].view.clone())
    }

    fn positions(&self) -> Vec<Position> {
        self.positions.values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::market::{BookSnapshot, Kind, Mark, TradePrint, VenueId};

    fn t(ms: i64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(1_800_000_000_000 + ms).unwrap()
    }

    fn btc() -> InstrumentId {
        InstrumentId::new(VenueId::new("binance_usdm").unwrap(), "BTCUSDT", Kind::Perp).unwrap()
    }

    fn engine(latency_ms: i64) -> PaperExecution {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees");
        let fees = FeeBook::new(crate::platform::fees::load_dir(&dir).unwrap(), "retail".into());
        let cfg = PaperConfig {
            order_latency: Duration::milliseconds(latency_ms),
            cancel_latency: Duration::milliseconds(latency_ms),
            retain_terminal: 100,
        };
        let mut e = PaperExecution::new(cfg, fees);
        e.register(Instrument {
            id: btc(),
            base: "BTC".into(),
            quote: "USDT".into(),
            settle: "USDT".into(),
            tick_size: dec!(0.1),
            lot_size: dec!(0.001),
            min_notional: Some(dec!(5)),
            contract_size: dec!(1),
            funding_interval_h: Some(8),
            status: InstrumentStatus::Trading,
            listed_at: None,
        });
        e
    }

    fn md(ms: i64, payload: MdPayload) -> MdEvent {
        MdEvent { instrument: btc(), ts_exchange: t(ms), ts_local: t(ms), payload }
    }

    fn book(ms: i64, bids: &[(Decimal, Decimal)], asks: &[(Decimal, Decimal)]) -> MdEvent {
        md(
            ms,
            MdPayload::Book(BookSnapshot {
                bids: bids.iter().map(|(p, s)| Level::new(*p, *s)).collect(),
                asks: asks.iter().map(|(p, s)| Level::new(*p, *s)).collect(),
                sequence: None,
            }),
        )
    }

    fn trade(ms: i64, price: Decimal, qty: Decimal, aggressor: Side) -> MdEvent {
        md(ms, MdPayload::Trade(TradePrint { price, qty, aggressor, trade_id: ms.to_string() }))
    }

    fn req(id: &str, side: Side, qty: Decimal, kind: OrderKind) -> OrderRequest {
        OrderRequest { client_id: id.into(), instrument: btc(), side, qty, kind, tif: Tif::Gtc, reduce_only: false }
    }

    fn fills(evs: &[ExecEvent]) -> Vec<FillInfo> {
        evs.iter().filter_map(|e| if let ExecKind::Fill(f) = e.kind { Some(f) } else { None }).collect()
    }

    fn std_book(e: &mut PaperExecution) {
        e.on_market(&book(0, &[(dec!(100.0), dec!(2)), (dec!(99.9), dec!(5))], &[(dec!(100.1), dec!(1)), (dec!(100.2), dec!(3))]));
    }

    #[test]
    fn should_fill_resting_limit_only_after_the_queue_ahead_is_eaten() {
        let mut e = engine(0);
        std_book(&mut e);
        e.submit(req("b", Side::Buy, dec!(1), OrderKind::Limit { price: dec!(100.0) }), t(1));
        assert_eq!(e.order("b").unwrap().queue_ahead, Some(dec!(2)));
        let evs = e.on_market(&trade(2, dec!(100.0), dec!(1.5), Side::Sell));
        assert!(fills(&evs).is_empty());
        assert_eq!(e.order("b").unwrap().queue_ahead, Some(dec!(0.5)));
        let evs = e.on_market(&trade(3, dec!(100.0), dec!(0.8), Side::Sell));
        let f = fills(&evs);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].qty, dec!(0.3));
        assert_eq!(f[0].role, Role::Maker);
        assert_eq!(e.order("b").unwrap().status, OrderStatus::PartiallyFilled);
    }

    #[test]
    fn should_be_untouched_only_before_the_first_order_or_position() {
        let mut e = engine(0);
        std_book(&mut e);
        assert!(e.is_untouched(), "market data alone does not count");
        e.submit(req("bad", Side::Buy, dec!(0.0001), OrderKind::Market), t(1));
        assert!(e.open_orders().is_empty() && e.positions().is_empty());
        assert!(!e.is_untouched(), "a rejected order left no other trace");

        let mut e = engine(0);
        e.restore_position(Position::flat(btc(), dec!(1)));
        assert!(!e.is_untouched());
    }

    #[test]
    fn should_move_up_when_displayed_size_shrinks() {
        let mut e = engine(0);
        std_book(&mut e);
        e.submit(req("b", Side::Buy, dec!(1), OrderKind::Limit { price: dec!(100.0) }), t(1));
        e.on_market(&book(2, &[(dec!(100.0), dec!(0.4))], &[(dec!(100.1), dec!(1))]));
        assert_eq!(e.order("b").unwrap().queue_ahead, Some(dec!(0.4)));
    }

    #[test]
    fn should_fill_on_trade_through_capped_by_print_size() {
        let mut e = engine(0);
        std_book(&mut e);
        e.submit(req("b", Side::Buy, dec!(1), OrderKind::Limit { price: dec!(99.9) }), t(1));
        let f = fills(&e.on_market(&trade(2, dec!(99.8), dec!(0.25), Side::Sell)));
        assert_eq!(f[0].qty, dec!(0.25));
        assert_eq!(f[0].price, dec!(99.9));
        let f = fills(&e.on_market(&trade(3, dec!(99.8), dec!(5), Side::Sell)));
        assert_eq!(f[0].qty, dec!(0.75));
        assert_eq!(e.order("b").unwrap().status, OrderStatus::Filled);
    }

    #[test]
    fn should_not_fill_on_a_print_at_our_price_from_the_same_side() {
        let mut e = engine(0);
        std_book(&mut e);
        e.submit(req("b", Side::Buy, dec!(1), OrderKind::Limit { price: dec!(100.0) }), t(1));
        assert!(fills(&e.on_market(&trade(2, dec!(100.0), dec!(9), Side::Buy))).is_empty());
    }

    #[test]
    fn should_reject_post_only_that_crosses() {
        let mut e = engine(0);
        std_book(&mut e);
        let mut r = req("p", Side::Buy, dec!(1), OrderKind::Limit { price: dec!(100.1) });
        r.tif = Tif::PostOnly;
        let evs = e.submit(r, t(1));
        assert!(matches!(&evs[0].kind, ExecKind::Reject { reason } if reason.contains("post-only")));
        assert_eq!(e.order("p").unwrap().status, OrderStatus::Rejected);
    }

    #[test]
    fn should_walk_the_book_and_cancel_the_rest_of_a_market_order() {
        let mut e = engine(0);
        std_book(&mut e);
        let evs = e.submit(req("m", Side::Buy, dec!(5), OrderKind::Market), t(1));
        let f = fills(&evs);
        assert_eq!(f.len(), 2);
        assert_eq!((f[0].price, f[0].qty), (dec!(100.1), dec!(1)));
        assert_eq!((f[1].price, f[1].qty), (dec!(100.2), dec!(3)));
        assert!(matches!(evs.last().unwrap().kind, ExecKind::Cancelled { .. }));
        assert_eq!(e.order("m").unwrap().avg_price, Some(dec!(100.175)));
        assert_eq!(e.position(&btc()).qty, dec!(4));
        // the liquidity we took is gone until the next snapshot
        assert!(fills(&e.submit(req("m2", Side::Buy, dec!(1), OrderKind::Market), t(2))).is_empty());
    }

    #[test]
    fn should_rest_the_remainder_of_a_crossing_gtc_limit_at_the_front() {
        let mut e = engine(0);
        std_book(&mut e);
        let evs = e.submit(req("x", Side::Buy, dec!(2), OrderKind::Limit { price: dec!(100.1) }), t(1));
        assert_eq!(fills(&evs)[0].qty, dec!(1));
        let o = e.order("x").unwrap();
        assert_eq!(o.status, OrderStatus::PartiallyFilled);
        assert_eq!(o.queue_ahead, Some(dec!(0)));
        let mut ioc = req("i", Side::Sell, dec!(5), OrderKind::Limit { price: dec!(99.9) });
        ioc.tif = Tif::Ioc;
        let evs = e.submit(ioc, t(2));
        assert_eq!(fills(&evs).iter().map(|f| f.qty).sum::<Decimal>(), dec!(5));
    }

    #[test]
    fn should_trigger_stop_on_last_trade_and_execute_as_market() {
        let mut e = engine(0);
        std_book(&mut e);
        e.on_market(&trade(1, dec!(100.0), dec!(0.1), Side::Sell));
        let evs = e.submit(req("s", Side::Sell, dec!(1), OrderKind::StopMarket { trigger: dec!(100.0) }), t(2));
        assert!(matches!(&evs[0].kind, ExecKind::Reject { reason } if reason.contains("immediately")));
        e.submit(req("s2", Side::Sell, dec!(1), OrderKind::StopMarket { trigger: dec!(99.9) }), t(3));
        assert!(fills(&e.on_market(&trade(4, dec!(99.95), dec!(1), Side::Sell))).is_empty());
        let evs = e.on_market(&trade(5, dec!(99.9), dec!(1), Side::Sell));
        assert!(matches!(evs[0].kind, ExecKind::Triggered { .. }));
        let f = fills(&evs);
        assert_eq!((f[0].price, f[0].qty, f[0].role), (dec!(100.0), dec!(1), Role::Taker));
    }

    #[test]
    fn should_clamp_reduce_only_to_the_position() {
        let mut e = engine(0);
        std_book(&mut e);
        let evs = e.submit(OrderRequest { reduce_only: true, ..req("r0", Side::Sell, dec!(1), OrderKind::Market) }, t(1));
        assert!(matches!(&evs[0].kind, ExecKind::Reject { reason } if reason.contains("reduce")));
        e.submit(req("open", Side::Buy, dec!(0.5), OrderKind::Market), t(2));
        let evs = e.submit(OrderRequest { reduce_only: true, ..req("r1", Side::Sell, dec!(2), OrderKind::Market) }, t(3));
        assert_eq!(fills(&evs).iter().map(|f| f.qty).sum::<Decimal>(), dec!(0.5));
        assert!(e.position(&btc()).qty.is_zero());
    }

    #[test]
    fn should_cancel_resting_reduce_only_when_position_is_gone() {
        let mut e = engine(0);
        std_book(&mut e);
        e.submit(req("open", Side::Buy, dec!(0.5), OrderKind::Market), t(1));
        e.submit(OrderRequest { reduce_only: true, ..req("tp", Side::Sell, dec!(0.5), OrderKind::Limit { price: dec!(101.0) }) }, t(2));
        e.on_market(&book(3, &[(dec!(100.0), dec!(2))], &[(dec!(100.1), dec!(9))]));
        let evs = e.submit(req("close", Side::Sell, dec!(0.5), OrderKind::Market), t(4));
        assert!(evs.iter().any(|x| x.client_id == "tp" && matches!(x.kind, ExecKind::Cancelled { .. })));
        assert!(e.open_orders().is_empty());
    }

    #[test]
    fn should_charge_taker_and_maker_fees_with_retail_rates() {
        let mut e = engine(0);
        std_book(&mut e);
        let f = fills(&e.submit(req("m", Side::Buy, dec!(1), OrderKind::Market), t(1)));
        // 100.1 * 1 * 5.0 bps
        assert_eq!(f[0].fee, dec!(0.05005));
        e.submit(req("l", Side::Sell, dec!(1), OrderKind::Limit { price: dec!(100.2) }), t(2));
        let f = fills(&e.on_market(&trade(3, dec!(100.3), dec!(1), Side::Buy)));
        // maker 2.0 bps of 100.2
        assert_eq!(f[0].fee, dec!(0.02004));
        let p = e.position(&btc());
        assert_eq!(p.realized, dec!(0.1));
        assert_eq!(p.fees, dec!(0.07009));
    }

    #[test]
    fn should_apply_latency_and_honour_cancel_before_activation() {
        let mut e = engine(50);
        std_book(&mut e);
        let evs = e.submit(req("m", Side::Buy, dec!(1), OrderKind::Market), t(0));
        assert!(evs.is_empty());
        assert_eq!(e.order("m").unwrap().status, OrderStatus::Pending);
        assert_eq!(fills(&e.advance(t(50))).len(), 1);
        e.submit(req("l", Side::Buy, dec!(1), OrderKind::Limit { price: dec!(99.0) }), t(100));
        e.cancel("l", t(120));
        let evs = e.advance(t(200));
        // activates at 150, cancel lands at 170
        assert!(matches!(evs.last().unwrap().kind, ExecKind::Cancelled { .. }));
        assert_eq!(evs.last().unwrap().ts, t(170));
    }

    #[test]
    fn should_be_idempotent_and_validate_grid_and_minimum() {
        let mut e = engine(0);
        std_book(&mut e);
        assert_eq!(e.submit(req("a", Side::Buy, dec!(1), OrderKind::Limit { price: dec!(99.0) }), t(1)).len(), 1);
        assert!(e.submit(req("a", Side::Buy, dec!(1), OrderKind::Limit { price: dec!(99.0) }), t(2)).is_empty());
        assert_eq!(e.open_orders().len(), 1);
        for (id, q, p) in [("t", dec!(1), dec!(99.05)), ("l", dec!(0.0015), dec!(99.0)), ("n", dec!(0.001), dec!(99.0))] {
            let evs = e.submit(req(id, Side::Buy, q, OrderKind::Limit { price: p }), t(3));
            assert!(matches!(evs[0].kind, ExecKind::Reject { .. }), "{id}");
        }
        let evs = e.cancel_all(None, t(4));
        assert_eq!(evs.len(), 1);
        assert!(e.open_orders().is_empty());
    }

    #[test]
    fn should_value_positions_at_mark() {
        let mut e = engine(0);
        std_book(&mut e);
        e.submit(req("m", Side::Buy, dec!(1), OrderKind::Market), t(1));
        e.on_market(&md(2, MdPayload::Mark(Mark { mark: dec!(101.1), index: None })));
        let p = e.position(&btc());
        assert_eq!(p.unrealized(e.reference_price(&btc()).unwrap()), dec!(1.0));
        assert_eq!(e.accrue_funding(&btc(), dec!(0.0001), dec!(101.1)), dec!(-0.01011));
    }

    /// F3-35: an order resting while more than `retain_terminal` younger ones
    /// end must still be readable after its last fill closes it.
    #[test]
    fn should_keep_the_order_its_last_fill_just_closed_when_younger_ones_ended_first() {
        let mut e = engine(0);
        std_book(&mut e);
        e.submit(req("a", Side::Buy, dec!(1), OrderKind::Limit { price: dec!(99.9) }), t(1));
        for i in 0..=e.cfg.retain_terminal {
            let id = format!("x{i}");
            e.submit(req(&id, Side::Buy, dec!(0.1), OrderKind::Limit { price: dec!(99.0) }), t(2));
            e.cancel(&id, t(2));
        }
        let f = fills(&e.on_market(&trade(3, dec!(99.8), dec!(1), Side::Sell)));
        assert_eq!(f.len(), 1);
        let a = e.order("a").expect("the order just closed is still kept");
        assert_eq!(a.status, OrderStatus::Filled);
        assert_eq!(a.filled_qty, dec!(1));
        assert!(e.order("x0").is_none(), "the earliest closed order is retired first");
        assert!(e.order(&format!("x{}", e.cfg.retain_terminal)).is_some());
    }
}
