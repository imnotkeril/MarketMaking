//! `mm_pro`: the quoting engine of `mm` with switchable parts on top (BIG-04).
//!
//! The base is the same [`QuotingCore`], built from the same parameters and
//! driven the same way as in `mm` (this file repeats the translation of
//! `strategies/mm/mod.rs`, which another session owns). With every part off
//! `mm_pro` sends exactly what `mm` sends. Each part changes the engine's
//! commands before they become orders, so it can be measured on its own:
//!
//! - **ladder**: deeper post-only levels behind each quote (`ladder_*`);
//! - **keep**: a resting order whose price is still wanted is not cancelled and
//!   sent again, so it keeps its queue place (`keep_*`);
//! - **imbalance**: quotes shifted toward the heavier book side and the
//!   microprice, sizes tilted toward it (`imb_*`);
//! - **toxic pull**: the side that one-sided print flow or a burst of own fills
//!   runs into is cancelled and kept out for a while (`tox_*`);
//! - **hedge**: the residual spot inventory is hedged on one perp listed in the
//!   instruments, taker or maker (`hedge_*`).
//! - **lead** (LEAD-01): the last instrument is a leading market that is not
//!   quoted; a leader move the follower has not made yet pulls the side it runs
//!   into and may skew both quotes (`lead_*`, see `lead.rs`).
//!
//! The fast path of `mm` (F3-31) works the same way here (BIG-04b): `touch`
//! requotes a venue on the BBO stream laid over the depth, `cancel_replace`
//! replaces a resting order with one request instead of a cancel and a new
//! order, `pace_from_budget` paces the cycle too. All off by default.
//!
//! The engine only knows its own quote per venue and side. Ladder orders are
//! invisible to it: their fills change the position but do not tell the engine
//! that its quote was hit. A pulled side is reported to the engine as a reject,
//! which is its own way of keeping a side out (exponential backoff).

mod lead;
mod overlay;
mod pro;
mod q01;
// The same parameter table as `mm` (its file, owned by the mm session): one source for both plug-ins.
// mm_pro does not use every function of it, hence `dead_code`.
#[allow(clippy::duplicate_mod, dead_code)]
#[path = "../mm/settings.rs"]
mod settings;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_core::market::{
    BookSnapshot, ExecEvent, ExecKind, InstrumentId, Kind, MdEvent, MdPayload, OrderKind, OrderView, Stream, Subscription, Tif, VenueId,
};
use shared_core::types::{OrderCmd, Orderbook, PlaceOrderCmd, Regime, RegimeState, RunMode, Side, SignalState, Trade, Venue};
use uuid::Uuid;

use crate::bus::PlaceReject;
use crate::config::RegimeMultipliers;
use crate::platform::account::RiskCfg;
use crate::platform::connectors::legacy_spot::venue_name;
use crate::platform::exec::ReplaceMode;
use crate::platform::runtime::{Category, Ctx, Event, FieldError, InstanceCfg, LimitsCfg, NewOrder, Params, Strategy, StrategyMeta, TimerId};
use crate::quoting::{QuoteAction, QuotingCore};
use crate::regime::debounce::RegimeDebouncer;
use crate::regime::features::SignalFeatures;
use crate::regime::{build_classifier, Classifier};
use crate::signals::SignalEngine;
use crate::supervisor::build_quoting_core;
use overlay::Pulls;
use pro::{HedgeMode, Pro};
use settings::Settings;

/// At the same instant the lower id fires first: regime, then cycle (as in the `bot`).
const REGIME: TimerId = 1;
const CYCLE: TimerId = 2;
const REGIME_INTERVAL_MS: i64 = 1_000;
const CUM_DELTA_NORMALIZATION: f64 = 10_000.0;
const PULL_REASON: &str = "toxic pull";
/// Engine slot of a perp that is quoted on its own (MM-P01).
const PERP_SLOT: Venue = Venue::Binance;
const FLIP_REASON: &str = "book flip";
const LEAD_REASON: &str = "lead pull";

/// Static description.
#[must_use]
pub fn meta() -> StrategyMeta {
    let mut params = settings::specs();
    params.extend(pro::specs());
    StrategyMeta {
        name: "mm_pro",
        category: Category::MarketMaking,
        version: 1,
        description: "Market making of mm with ladder, queue keep, imbalance skew, toxic pull and perp hedge (each switchable).",
        params,
    }
}

/// Builds the strategy from validated parameters.
///
/// # Errors
/// Instruments that are not one pair on distinct spot venues (plus one perp
/// when the hedge is on), or settings that contradict each other.
pub fn build(cfg: &InstanceCfg, params: &Params) -> Result<Box<dyn Strategy>, FieldError> {
    Ok(Box::new(MmPro::new(cfg, params)?))
}

/// Spot venues of the engine and the perp of the hedge.
type Markets = (Vec<(Venue, InstrumentId)>, Option<InstrumentId>);

fn markets(ids: &[InstrumentId], hedge: bool) -> Result<Markets, FieldError> {
    let fail = |message: String| Err(FieldError::new("instruments", message));
    let pair = |id: &InstrumentId| id.symbol.replace(['-', '/'], "");
    let base = |id: &InstrumentId| {
        let p = pair(id);
        p.strip_suffix("USDT").or_else(|| p.strip_suffix("USDC")).or_else(|| p.strip_suffix("SWAP").and_then(|s| s.strip_suffix("USDT"))).unwrap_or(&p).to_owned()
    };
    let mut out: Vec<(Venue, InstrumentId)> = Vec::new();
    let mut perp: Option<InstrumentId> = None;
    // MM-P01: a lone perp without the hedge is the quoted market itself. The engine keys its books by the three spot
    // venues, so the perp takes the first slot (`PERP_SLOT`); orders and positions stay on the perp's own instrument.
    if let [id] = ids {
        if id.kind == Kind::Perp && !hedge {
            return Ok((vec![(PERP_SLOT, id.clone())], None));
        }
        // MM-X01: the one MEXC spot book takes the same slot; its own instrument, fees and latency stay MEXC's.
        if id.kind != Kind::Perp && id.venue.to_string() == "mexc_spot" {
            return Ok((vec![(PERP_SLOT, id.clone())], None));
        }
    }
    for id in ids {
        if id.kind == Kind::Perp {
            if !hedge {
                return fail(format!("{id}: a perp is the hedge leg (set hedge_enabled) or the only instrument"));
            }
            if perp.is_some() {
                return fail(format!("{id}: one hedge perp"));
            }
            perp = Some(id.clone());
            continue;
        }
        let Some(venue) = Venue::ALL.into_iter().find(|v| id.venue.to_string() == venue_name(*v)) else {
            return fail(format!("{id}: mm_pro quotes binance_spot, coinbase_spot and kraken_spot (and hedges on one perp)"));
        };
        if out.iter().any(|(v, _)| *v == venue) {
            return fail(format!("{id}: one instrument per venue"));
        }
        if out.first().is_some_and(|(_, first)| pair(first) != pair(id)) {
            return fail(format!("{id}: all venues must quote the same pair"));
        }
        out.push((venue, id.clone()));
    }
    if let (Some(p), Some((_, first))) = (&perp, out.first()) {
        if base(p) != base(first) {
            return fail(format!("{p}: the hedge must be on the quoted coin"));
        }
    }
    if hedge && perp.is_none() {
        return fail("hedge_enabled needs one perp in the instruments".to_owned());
    }
    Ok((out, perp))
}

/// The signal and regime task of the `bot`.
struct Regimes {
    signals: SignalEngine,
    classifier: Box<dyn Classifier>,
    debouncer: RegimeDebouncer,
    latest: Option<SignalState>,
}

impl Regimes {
    fn new(s: &Settings) -> Self {
        let c = &s.signals;
        Self {
            signals: SignalEngine::new(
                c.cum_delta_window_secs,
                c.ofi_levels,
                c.momentum_window_trades,
                c.vol_window_size,
                c.vol_sample_interval_secs,
                c.large_print_threshold_eth,
                c.large_print_tail_window_secs,
                c.large_print_tail_threshold,
            ),
            classifier: build_classifier(&s.regime, None),
            debouncer: RegimeDebouncer::new(s.regime.confirm_ticks),
            latest: None,
        }
    }

    fn on_book(&mut self, book: &Orderbook, now: DateTime<Utc>) {
        self.signals.on_orderbook(book);
        self.latest = Some(self.signals.compute(book, now));
    }

    fn tick(&mut self, now: DateTime<Utc>) -> Option<RegimeState> {
        let features = SignalFeatures::from_signal_state(self.latest.as_ref()?, self.signals.realized_vol(), CUM_DELTA_NORMALIZATION);
        let (mut state, _) = self.debouncer.update(self.classifier.classify(&features));
        state.timestamp = now;
        Some(state)
    }
}

/// An order that was sent and neither finished nor cancelled by us.
struct Live {
    /// Id the engine knows it by; nil for ladder levels.
    place: Uuid,
    venue: Venue,
    side: Side,
    /// 0 = the engine's quote, 1.. = ladder level.
    level: u32,
    price: Decimal,
    left: Decimal,
}

/// Counters of the parts, in the snapshot and in the stop log.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Counters {
    /// Orders not sent again because the resting one was kept.
    kept: u64,
    /// Ladder orders sent.
    ladder: u64,
    /// Pulls started: buy side, sell side.
    pulls: [u64; 2],
    /// Engine quotes not sent because their side was pulled.
    pulled_quotes: u64,
    hedge_orders: u64,
    /// Ladder levels not sent because they would not fit the gates.
    #[serde(default)]
    ladder_skipped: u64,
    /// Quotes that MM-Q01 moved (skew, widening, asymmetry).
    #[serde(default)]
    q01_moved: u64,
    /// Side pulls started by `flip_cancel`.
    #[serde(default)]
    flips: u64,
    /// Engine quotes not sent because `flip_cancel` held their side.
    #[serde(default)]
    flip_quotes: u64,
    /// Pulls started by the leader: buy side, sell side.
    #[serde(default)]
    lead_pulls: [u64; 2],
    /// Engine quotes not sent because the leader held their side.
    #[serde(default)]
    lead_quotes: u64,
}

/// What the dashboard sees.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Shown {
    regime: Option<Regime>,
    /// Spot net position over all venues.
    net: Decimal,
    quotes: BTreeMap<String, (Decimal, Decimal)>,
    #[serde(default)]
    no_room: BTreeMap<String, Vec<Side>>,
    /// Perp position of the hedge, base units.
    #[serde(default)]
    hedge: Decimal,
    #[serde(default)]
    pulled: Vec<Side>,
    #[serde(default)]
    counters: Counters,
}

/// Order slot of the keep part: venue, buy side, level.
type Key = (String, bool, u32);

fn key(venue: Venue, side: Side, level: u32) -> Key {
    (venue.to_string(), side == Side::Buy, level)
}

/// A Place of the engine with what the parts made of it.
struct Want {
    cmd: PlaceOrderCmd,
    /// `(level, price, size)` of the ladder levels.
    ladder: Vec<(u32, Decimal, Decimal)>,
}

struct MmPro {
    markets: Vec<(Venue, InstrumentId)>,
    hedge_id: Option<InstrumentId>,
    pro: Pro,
    core: QuotingCore,
    regimes: Option<Regimes>,
    multipliers: RegimeMultipliers,
    cycle: Duration,
    next_cycle: DateTime<Utc>,
    next_regime: DateTime<Utc>,
    limits: LimitsCfg,
    venue_room: bool,
    instant_cancel: Vec<VenueId>,
    live: BTreeMap<String, Live>,
    /// Times of the orders sent, `true` for a ladder level: the ladder
    /// only uses the order-rate room the engine's quotes leave.
    sent: VecDeque<(DateTime<Utc>, bool)>,
    /// Ladder levels of this batch, sent after every engine quote.
    deferred: Vec<(Venue, Side, u32, Decimal, Decimal)>,
    /// Parameter `touch` (F3-31): requote on the BBO stream too.
    touch: bool,
    /// Parameter `cancel_replace` (F3-31).
    replace: bool,
    /// Resting orders of this batch that the next orders of their venue,
    /// side and level replace (cancel-replace); the rest is cancelled at the
    /// end of the batch.
    replaced: Vec<(String, Venue, Side, u32)>,
    out: Vec<QuoteAction>,
    pulls: Pulls,
    q01: q01::State,
    /// LEAD-01: the leading market (not quoted) and its state.
    lead_id: Option<InstrumentId>,
    lead: lead::Lead,
    hedge_order: Option<String>,
    shown: Shown,
}

/// Next point of the grid after `now`; missed points are skipped.
fn next_point(mut at: DateTime<Utc>, step: Duration, now: DateTime<Utc>) -> DateTime<Utc> {
    let missed = ((now - at).num_milliseconds().max(0) / step.num_milliseconds().max(1)).try_into().unwrap_or(i32::MAX);
    at += step * missed;
    while at <= now {
        at += step;
    }
    at
}

impl MmPro {
    fn new(cfg: &InstanceCfg, params: &Params) -> Result<Self, FieldError> {
        let s = Settings::new(cfg, params)?;
        let pro = Pro::new(params)?;
        let (quoted, lead_id) = match cfg.instruments.split_last() {
            Some((last, rest)) if pro.lead.enabled && !rest.is_empty() => (rest, Some(last.clone())),
            _ if pro.lead.enabled => return Err(FieldError::new("instruments", "lead_enabled needs the leader as the last instrument, after the quoted ones")),
            _ => (&cfg.instruments[..], None),
        };
        let (markets, hedge_id) = markets(quoted, pro.hedge.enabled)?;
        let mut id = 0_u128;
        let next_id = move || {
            id += 1;
            Uuid::from_u128(id)
        };
        Ok(Self {
            markets,
            hedge_id,
            pro,
            core: build_quoting_core(&s.inputs(), DateTime::UNIX_EPOCH, next_id).with_paced_cycle(s.fast.pace_from_budget),
            regimes: (!s.recorded_regime).then(|| Regimes::new(&s)),
            multipliers: s.regime.multipliers.clone(),
            cycle: Duration::milliseconds(i64::try_from(s.quoting.cycle_interval_ms).unwrap_or(i64::MAX)),
            next_cycle: DateTime::UNIX_EPOCH,
            next_regime: DateTime::UNIX_EPOCH,
            limits: cfg.limits.clone(),
            venue_room: s.venue_room,
            instant_cancel: cfg.latency.iter().filter(|(_, l)| l.cancel_ms + l.market_data_ms == 0).map(|(v, _)| v.clone()).collect(),
            live: BTreeMap::new(),
            sent: VecDeque::new(),
            deferred: Vec::new(),
            touch: s.fast.touch,
            replace: s.fast.cancel_replace,
            replaced: Vec::new(),
            out: Vec::new(),
            pulls: Pulls::new(pro.toxic),
            q01: q01::State::default(),
            lead_id,
            lead: lead::Lead::new(pro.lead),
            hedge_order: None,
            shown: Shown::default(),
        })
    }

    fn venue(&self, id: &InstrumentId) -> Option<Venue> {
        self.markets.iter().find(|(_, i)| i == id).map(|(v, _)| *v)
    }

    fn instrument(&self, venue: Venue) -> Option<InstrumentId> {
        self.markets.iter().find(|(v, _)| *v == venue).map(|(_, i)| i.clone())
    }

    fn mode(ctx: &Ctx<'_>) -> RunMode {
        if ctx.locked() { RunMode::Paused } else { RunMode::Running }
    }

    fn update_net(&mut self, ctx: &Ctx<'_>) {
        self.shown.net = self.markets.iter().map(|(_, id)| ctx.position_qty(id)).sum();
        self.shown.hedge = self.hedge_id.as_ref().and_then(|id| Some(ctx.position_qty(id) * ctx.instrument(id)?.contract_size)).unwrap_or_default();
        let skew_on = if self.pro.hedge.skew_on_residual { self.shown.net + self.shown.hedge } else { self.shown.net };
        self.core.on_position(skew_on);
    }

    fn set_regime(&mut self, state: RegimeState, ctx: &mut Ctx<'_>) {
        if self.shown.regime != Some(state.regime) {
            ctx.log(format!("regime {}", state.regime));
            self.shown.regime = Some(state.regime);
        }
        self.core.on_regime(state);
    }

    fn on_recorded_regime(&mut self, regime: Regime, confidence: f64, ctx: &mut Ctx<'_>) {
        if self.regimes.is_some() {
            return;
        }
        let m = match regime {
            Regime::Ranging => &self.multipliers.ranging,
            Regime::Trending => &self.multipliers.trending,
            Regime::Chaotic => &self.multipliers.chaotic,
        };
        let state = RegimeState { regime, confidence, spread_mult: m.spread_mult, size_mult: m.size_mult, timestamp: ctx.now() };
        self.set_regime(state, ctx);
    }

    /// Mid of the first quoted venue: the follower of the lead part.
    fn follower_mid(&self, ctx: &Ctx<'_>) -> Option<Decimal> {
        self.markets.first().and_then(|(_, id)| ctx.book(id)).and_then(BookSnapshot::mid)
    }

    /// A row of the leading market: its price, then a pull when the follower is behind.
    fn on_lead(&mut self, ev: &MdEvent, ctx: &mut Ctx<'_>) {
        let price = match &ev.payload {
            MdPayload::Trade(t) if self.lead.cfg.trades => Some(t.price),
            MdPayload::Bbo(b) if !self.lead.cfg.trades => Some((b.bid + b.ask) / Decimal::TWO),
            _ => None,
        };
        let Some(price) = price.filter(|p| *p > Decimal::ZERO) else { return };
        let follower = self.follower_mid(ctx);
        if let Some(side) = self.lead.on_leader(price, follower, ctx.now()) {
            self.lead_pull(side, ctx);
        }
    }

    fn lead_pull(&mut self, side: Side, ctx: &mut Ctx<'_>) {
        self.shown.counters.lead_pulls = self.lead.count;
        let now = ctx.now();
        let gone: Vec<String> = self.live.iter().filter(|(_, o)| o.side == side).map(|(k, _)| k.clone()).collect();
        for client_id in gone {
            ctx.cancel(client_id.clone());
            if let Some(o) = self.live.remove(&client_id) {
                if o.level == 0 {
                    self.reject(o.place, o.venue, o.side, LEAD_REASON, now);
                }
            }
        }
    }

    fn on_market(&mut self, ev: &MdEvent, ctx: &mut Ctx<'_>) {
        if self.lead_id.as_ref() == Some(&ev.instrument) {
            self.on_lead(ev, ctx);
            return;
        }
        let Some(venue) = self.venue(&ev.instrument) else { return };
        let now = ctx.now();
        match &ev.payload {
            MdPayload::Book(b) => {
                let book = Orderbook { venue, bids: b.bids.clone(), asks: b.asks.clone(), timestamp: now, sequence: b.sequence.unwrap_or(0) };
                if let Some(r) = &mut self.regimes {
                    r.on_book(&book, now);
                }
                // With the touch the runtime's book carries it on top (F3-31).
                let book = match ctx.book(&ev.instrument) {
                    Some(seen) if self.touch => Orderbook { bids: seen.bids.clone(), asks: seen.asks.clone(), ..book },
                    _ => book,
                };
                self.q01_book(venue, b, ctx);
                if self.lead.cfg.enabled && self.markets.first().is_some_and(|(v, _)| *v == venue) {
                    if let Some(side) = self.lead.check(b.mid(), now) {
                        self.lead_pull(side, ctx);
                    }
                }
                self.on_book(venue, book, ctx);
            }
            // The signals keep to the depth stream; the engine quotes on the
            // touch laid over it (F3-31).
            MdPayload::Bbo(_) if self.touch => {
                let Some(seen) = ctx.book(&ev.instrument) else { return };
                let sequence = seen.sequence.unwrap_or(0);
                let book = Orderbook { venue, bids: seen.bids.clone(), asks: seen.asks.clone(), timestamp: now, sequence };
                self.on_book(venue, book, ctx);
            }
            MdPayload::Trade(t) => {
                let trade = Trade {
                    trade_id: t.trade_id.clone(),
                    venue,
                    side: t.aggressor,
                    size: t.qty,
                    price: t.price,
                    timestamp: ev.ts_exchange,
                    is_our_fill: false,
                };
                if let Some(r) = &mut self.regimes {
                    r.signals.on_trade_at(&trade, now);
                }
                self.core.on_trade(&trade, now);
                if self.pro.q01.as_skew.enabled {
                    self.q01.on_print(&self.pro.q01.as_skew, t.aggressor, t.price * t.qty, now);
                }
                if self.pro.toxic.enabled {
                    if let Some(side) = self.pulls.on_print(t.aggressor, t.price * t.qty, now) {
                        self.pull(side, ctx);
                    }
                }
            }
            _ => {}
        }
    }

    /// MM-Q01 state from a new book of `venue`: the mid history, and the side the book leans against is pulled.
    fn q01_book(&mut self, venue: Venue, b: &BookSnapshot, ctx: &mut Ctx<'_>) {
        let (now, cfg) = (ctx.now(), self.pro.q01);
        if cfg.vol_widen.enabled {
            if let Some(mid) = b.mid() {
                self.q01.on_mid(&cfg.vol_widen, venue, mid, now);
            }
        }
        if let Some(side) = cfg.flip.enabled.then(|| q01::flip_side(&cfg.flip, b)).flatten() {
            if self.q01.hold(venue, side, cfg.flip.hold_ms, now) {
                self.shown.counters.flips = self.q01.flips;
                self.pull_venue(venue, side, ctx);
            }
        }
    }

    /// Takes `side` off one venue now (`flip_cancel`); the engine sees its quote rejected.
    fn pull_venue(&mut self, venue: Venue, side: Side, ctx: &mut Ctx<'_>) {
        let now = ctx.now();
        let gone: Vec<String> = self.live.iter().filter(|(_, o)| o.venue == venue && o.side == side).map(|(k, _)| k.clone()).collect();
        for client_id in gone {
            ctx.cancel(client_id.clone());
            if let Some(o) = self.live.remove(&client_id) {
                if o.level == 0 {
                    self.reject(o.place, o.venue, o.side, FLIP_REASON, now);
                }
            }
        }
    }

    /// A quote price after the MM-Q01 parts.
    fn q01_price(&mut self, venue: Venue, side: Side, price: Decimal, ctx: &Ctx<'_>) -> Decimal {
        let cfg = self.pro.q01;
        let now = ctx.now();
        let Some(book) = self.instrument(venue).and_then(|id| ctx.book(&id)) else { return price };
        let skew = if cfg.as_skew.enabled { q01::skew_bps(&cfg.as_skew, self.q01.flow(&cfg.as_skew, now), book) } else { Decimal::ZERO };
        let mut away = Decimal::ZERO;
        if cfg.vol_widen.enabled {
            away += q01::widen_bps(&cfg.vol_widen, self.q01.range_bps(venue));
        }
        if cfg.inv_asym.enabled {
            if let Some(mid) = book.mid() {
                away += q01::asym_bps(&cfg.inv_asym, side, self.shown.net * mid, self.limits.max_position_usd);
            }
        }
        if skew.is_zero() && away.is_zero() {
            return price;
        }
        self.shown.counters.q01_moved += 1;
        q01::place(book, side, price, skew, away)
    }

    /// A new book of `venue`: pulls, then the event requote.
    fn on_book(&mut self, venue: Venue, book: Orderbook, ctx: &mut Ctx<'_>) {
        let now = ctx.now();
        self.core.on_orderbook(book);
        let mode = Self::mode(ctx);
        if self.core.has_pulls() {
            self.update_rooms(ctx);
            self.core.flush_pulls(mode, now, &mut self.out);
        }
        if self.core.book_event_due(venue, now) {
            self.update_rooms(ctx);
        }
        self.core.on_book_event(venue, mode, now, &mut self.out);
        self.act(ctx);
    }

    fn on_exec(&mut self, e: &ExecEvent, ctx: &mut Ctx<'_>) {
        match &e.kind {
            ExecKind::Fill(f) => {
                let level = self.live.get(&e.client_id).map(|o| o.level);
                if f.remaining.is_zero() {
                    self.live.remove(&e.client_id);
                } else if let Some(o) = self.live.get_mut(&e.client_id) {
                    o.left = f.remaining;
                }
                if let Some(venue) = self.venue(&e.instrument) {
                    // A ladder fill is not a hit of the engine's quote.
                    if level.is_none_or(|l| l == 0) {
                        self.core.on_fill(venue, e.side, f.price, ctx.now());
                    }
                    if self.pro.toxic.enabled {
                        if let Some(side) = self.pulls.on_fill(e.side, ctx.now()) {
                            self.pull(side, ctx);
                        }
                    }
                }
                self.update_net(ctx);
            }
            ExecKind::Reject { reason } | ExecKind::Cancelled { reason } => self.gone(&e.client_id, reason, ctx.now()),
            ExecKind::Ack | ExecKind::Triggered { .. } => {}
        }
    }

    /// An order ended without our cancel: an engine quote backs off and is re-posted.
    fn gone(&mut self, client_id: &str, reason: &str, now: DateTime<Utc>) {
        if self.hedge_order.as_deref() == Some(client_id) {
            self.hedge_order = None;
        }
        if let Some(o) = self.live.remove(client_id) {
            if o.level == 0 {
                self.reject(o.place, o.venue, o.side, reason, now);
            }
        }
    }

    fn reject(&mut self, place: Uuid, venue: Venue, side: Side, reason: &str, now: DateTime<Utc>) {
        self.core.on_place_reject_at(&PlaceReject { venue, side, client_order_id: place, reason: reason.to_owned() }, now);
    }

    /// Takes `side` off every venue now; the engine sees its quotes rejected.
    fn pull(&mut self, side: Side, ctx: &mut Ctx<'_>) {
        self.shown.counters.pulls = self.pulls.count;
        let now = ctx.now();
        let gone: Vec<String> = self.live.iter().filter(|(_, o)| o.side == side).map(|(k, _)| k.clone()).collect();
        for client_id in gone {
            ctx.cancel(client_id.clone());
            if let Some(o) = self.live.remove(&client_id) {
                if o.level == 0 {
                    self.reject(o.place, o.venue, o.side, PULL_REASON, now);
                }
            }
        }
    }

    /// The engine's Places of this batch after the imbalance and ladder parts.
    fn wants(&mut self, actions: &[QuoteAction], ctx: &Ctx<'_>) -> Vec<Option<Want>> {
        actions
            .iter()
            .map(|a| {
                let QuoteAction::Order(OrderCmd::Place(p)) = a else { return None };
                let mut cmd = p.clone();
                if self.pro.imbalance.enabled {
                    if let Some(book) = self.instrument(p.venue).and_then(|id| ctx.book(&id)) {
                        (cmd.price, cmd.size) = overlay::shift_and_tilt(&self.pro.imbalance, book, p.side, p.price, p.size);
                    }
                }
                if self.pro.q01.any() {
                    cmd.price = self.q01_price(p.venue, p.side, cmd.price, ctx);
                }
                if self.lead.cfg.enabled {
                    let skew = self.lead.skew_bps(self.follower_mid(ctx), ctx.now());
                    if let (false, Some(book)) = (skew.is_zero(), self.instrument(p.venue).and_then(|id| ctx.book(&id))) {
                        cmd.price = q01::place(book, p.side, cmd.price, skew, Decimal::ZERO);
                    }
                }
                let size = cmd.size * self.pro.ladder.size_mult;
                let ladder = overlay::ladder_prices(&self.pro.ladder, p.side, cmd.price).into_iter().zip(1..).map(|(price, level)| (level, price, size)).collect();
                Some(Want { cmd, ladder })
            })
            .collect()
    }

    /// Live orders that serve a wanted order of this batch (keep part): wanted
    /// `(venue, side, level, price, qty)` -> client id.
    fn kept(&self, wants: &[Option<Want>], ctx: &Ctx<'_>) -> BTreeMap<Key, String> {
        let mut kept = BTreeMap::new();
        if !self.pro.keep.enabled {
            return kept;
        }
        let mut taken = BTreeSet::new();
        for w in wants.iter().flatten() {
            let Some(meta) = self.instrument(w.cmd.venue).and_then(|id| ctx.instrument(&id)) else { continue };
            let round = |side: Side, price: Decimal| if side == Side::Buy { meta.floor_price(price) } else { meta.ceil_price(price) };
            let targets = std::iter::once((0, w.cmd.price, w.cmd.size)).chain(w.ladder.iter().copied());
            for (level, price, size) in targets {
                let (price, qty) = (round(w.cmd.side, price), meta.floor_qty(size));
                let found = self.live.iter().find(|(k, o)| {
                    !taken.contains(*k)
                        && o.venue == w.cmd.venue
                        && o.side == w.cmd.side
                        && o.level == level
                        && o.left == qty
                        && overlay::within_band(o.price, price, self.pro.keep.band_bps)
                });
                if let Some((k, _)) = found {
                    taken.insert(k.clone());
                    kept.insert(key(w.cmd.venue, w.cmd.side, level), k.clone());
                }
            }
        }
        kept
    }

    /// Carries out what the engine asked for, in order, through the parts.
    fn act(&mut self, ctx: &mut Ctx<'_>) {
        let actions = std::mem::take(&mut self.out);
        let wants = if self.pro.any_overlay() { self.wants(&actions, ctx) } else { Vec::new() };
        let kept = self.kept(&wants, ctx);
        // Venues whose cancel is followed by new orders of theirs (F3-31).
        let followed: Vec<bool> = (0..actions.len())
            .map(|i| match actions[i] {
                QuoteAction::Order(OrderCmd::CancelAllVenue(venue)) => {
                    matches!(actions.get(i + 1), Some(QuoteAction::Order(OrderCmd::Place(p))) if p.venue == venue)
                }
                _ => false,
            })
            .collect();
        for (i, action) in actions.into_iter().enumerate() {
            match action {
                QuoteAction::Order(OrderCmd::CancelAllVenue(venue)) if self.replace && followed[i] => self.replace(venue, &kept, ctx),
                QuoteAction::Order(OrderCmd::CancelAllVenue(venue)) => self.cancel(venue, &kept, ctx),
                QuoteAction::Order(OrderCmd::Place(p)) => {
                    let want = wants.get(i).and_then(Option::as_ref);
                    self.place_want(&p, want, &kept, ctx);
                }
                QuoteAction::Order(OrderCmd::Cancel(_)) => {}
                QuoteAction::Quote(q) => {
                    self.shown.quotes.insert(q.venue.to_string(), (q.bid, q.ask));
                }
                QuoteAction::Alert(a) => ctx.log(a.message),
            }
        }
        for (venue, side, level, price, size) in std::mem::take(&mut self.deferred) {
            if self.ladder_fits(venue, side, size, ctx) && self.place(venue, side, (price, size), (Uuid::nil(), level), ctx).is_ok() {
                self.shown.counters.ladder += 1;
            } else {
                self.shown.counters.ladder_skipped += 1;
            }
        }
        // What has no successor is cancelled alone.
        for (old, ..) in std::mem::take(&mut self.replaced) {
            ctx.cancel(old);
        }
        let now = ctx.now();
        self.shown.pulled = [Side::Buy, Side::Sell].into_iter().filter(|s| self.pulls.pulled(*s, now)).collect();
    }

    fn place_want(&mut self, p: &PlaceOrderCmd, want: Option<&Want>, kept: &BTreeMap<Key, String>, ctx: &mut Ctx<'_>) {
        if self.pro.toxic.enabled && self.pulls.pulled(p.side, ctx.now()) {
            self.shown.counters.pulled_quotes += 1;
            self.reject(p.client_order_id, p.venue, p.side, PULL_REASON, ctx.now());
            return;
        }
        if self.lead.cfg.enabled && self.lead.pulled(p.side, ctx.now()) {
            self.shown.counters.lead_quotes += 1;
            self.reject(p.client_order_id, p.venue, p.side, LEAD_REASON, ctx.now());
            return;
        }
        if self.pro.q01.flip.enabled && self.q01.held(p.venue, p.side, ctx.now()) {
            self.shown.counters.flip_quotes += 1;
            self.reject(p.client_order_id, p.venue, p.side, FLIP_REASON, ctx.now());
            return;
        }
        let cmd = want.map_or(p, |w| &w.cmd);
        if let Some(k) = kept.get(&key(p.venue, p.side, 0)) {
            // The engine's new id now names the kept order.
            if let Some(o) = self.live.get_mut(k) {
                o.place = p.client_order_id;
            }
            self.shown.counters.kept += 1;
        } else if let Err(reason) = self.place(p.venue, p.side, (cmd.price, cmd.size), (p.client_order_id, 0), ctx) {
            ctx.log(format!("{} {:?} not sent: {reason}", p.venue, p.side));
            self.reject(p.client_order_id, p.venue, p.side, &reason, ctx.now());
            return;
        }
        for &(level, price, size) in want.map_or(&[][..], |w| &w.ladder) {
            if kept.contains_key(&key(p.venue, p.side, level)) {
                self.shown.counters.kept += 1;
            } else {
                self.deferred.push((p.venue, p.side, level, price, size));
            }
        }
    }

    /// Cancels a venue's orders except the kept ones. Without a kept order the
    /// same as `mm`: one cancel of the instrument, only when something may rest.
    fn cancel(&mut self, venue: Venue, kept: &BTreeMap<Key, String>, ctx: &mut Ctx<'_>) {
        let Some(id) = self.instrument(venue) else { return };
        self.shown.quotes.remove(venue.as_str());
        let keep: BTreeSet<&String> = kept.iter().filter(|((v, ..), _)| *v == venue.to_string()).map(|(_, k)| k).collect();
        if keep.is_empty() {
            let before = self.live.len();
            self.live.retain(|_, o| o.venue != venue);
            if self.live.len() < before || ctx.open_orders().any(|o| o.req.instrument == id) {
                ctx.cancel_all(Some(id));
            }
            return;
        }
        let gone: Vec<String> = self.live.iter().filter(|(k, o)| o.venue == venue && !keep.contains(k)).map(|(k, _)| k.clone()).collect();
        for k in gone {
            self.live.remove(&k);
            ctx.cancel(k);
        }
    }

    /// The venue's orders that are not kept are replaced by the new orders of
    /// this batch (F3-31): each new order of a side and level replaces a
    /// resting one of the same side and level in one request, which costs one
    /// order of the budget like a new order and spares the separate cancel.
    /// Orders of the instrument the plug-in does not know take the plain way.
    fn replace(&mut self, venue: Venue, kept: &BTreeMap<Key, String>, ctx: &mut Ctx<'_>) {
        let Some(id) = self.instrument(venue) else { return };
        if ctx.open_orders().any(|o| o.req.instrument == id && !self.live.contains_key(&o.req.client_id)) {
            self.cancel(venue, kept, ctx);
            return;
        }
        self.shown.quotes.remove(venue.as_str());
        let keep: BTreeSet<&String> = kept.values().collect();
        let gone: Vec<String> = self.live.iter().filter(|(k, o)| o.venue == venue && !keep.contains(k)).map(|(k, _)| k.clone()).collect();
        for k in gone {
            if let Some(o) = self.live.remove(&k) {
                self.replaced.push((k, o.venue, o.side, o.level));
            }
        }
    }

    fn place(&mut self, venue: Venue, side: Side, (price, size): (Decimal, Decimal), (place, level): (Uuid, u32), ctx: &mut Ctx<'_>) -> Result<(), String> {
        let id = self.instrument(venue).ok_or("no instrument on this venue")?;
        let meta = ctx.instrument(&id).ok_or("unknown instrument")?;
        // Quantities here are base units: a perp quoted on its own needs one contract = one unit (MM-P01).
        if id.kind == Kind::Perp && meta.contract_size != Decimal::ONE {
            return Err(format!("contract size {} is not supported when quoting a perp", meta.contract_size));
        }
        let price = match side {
            Side::Buy => meta.floor_price(price),
            Side::Sell => meta.ceil_price(price),
        };
        let qty = meta.floor_qty(size);
        if qty <= Decimal::ZERO {
            return Err("below one lot".to_owned());
        }
        let mid = ctx.book(&id).and_then(BookSnapshot::mid).filter(|m| *m > Decimal::ZERO).ok_or("no book")?;
        self.check_net(side, qty, mid)?;
        let order = NewOrder { instrument: id, side, qty, kind: OrderKind::Limit { price }, tif: Tif::PostOnly, reduce_only: false };
        let old = self.replaced.iter().position(|(_, v, s, l)| *v == venue && *s == side && *l == level).map(|i| self.replaced.remove(i).0);
        // The same as a cancel followed by a new order: when the old one has
        // filled before the request arrives, the new one is placed all the same.
        let client_id = match old {
            Some(old) => ctx.cancel_replace(old, order, ReplaceMode::AllowFailure),
            None => ctx.submit(order),
        };
        self.sent.push_back((ctx.now(), level > 0));
        self.live.insert(client_id, Live { place, venue, side, level, price, left: qty });
        Ok(())
    }

    fn update_rooms(&mut self, ctx: &Ctx<'_>) {
        if !self.venue_room {
            return;
        }
        for (venue, id) in &self.markets {
            if let (Some(buy), Some(sell)) = (self.room(id, Side::Buy, ctx), self.room(id, Side::Sell, ctx)) {
                self.core.on_venue_room(*venue, buy, sell);
                let none: Vec<Side> = [(Side::Buy, buy), (Side::Sell, sell)].into_iter().filter(|(_, room)| room.is_zero()).map(|(side, _)| side).collect();
                if none.is_empty() {
                    self.shown.no_room.remove(&venue.to_string());
                } else {
                    self.shown.no_room.insert(venue.to_string(), none);
                }
            }
        }
    }

    /// The largest order the risk gate lets through (as in `mm`).
    fn room(&self, id: &InstrumentId, side: Side, ctx: &Ctx<'_>) -> Option<Decimal> {
        let open: Decimal = if self.instant_cancel.contains(&id.venue) {
            Decimal::ZERO
        } else {
            ctx.open_orders().filter(|o| o.req.instrument == *id && o.req.side == side).map(OrderView::remaining).sum()
        };
        self.room_with(id, side, open, ctx)
    }

    /// Whether one more ladder level fits the gates the runtime checks: the
    /// position cap with every own resting order of that side counted (the
    /// ones sent in this batch too), and the order rate with room left for
    /// the engine's quotes (a quarter of their count in the window on top).
    fn ladder_fits(&mut self, venue: Venue, side: Side, size: Decimal, ctx: &Ctx<'_>) -> bool {
        let now = ctx.now();
        let span = self.limits.order_window.map_or(1, |w| w.secs.max(1));
        while self.sent.front().is_some_and(|(t, _)| *t <= now - Duration::seconds(i64::from(span))) {
            self.sent.pop_front();
        }
        if let Some(w) = self.limits.order_window {
            let base = self.sent.iter().filter(|(_, ladder)| !ladder).count();
            if 20 * (self.sent.len() + 1) + 5 * base > 19 * w.max_orders {
                return false;
            }
        }
        let last_sec = self.sent.iter().filter(|(t, _)| *t > now - Duration::seconds(1)).count();
        if 5 * (last_sec + 1) > 4 * self.limits.max_orders_per_sec {
            return false;
        }
        let Some(id) = self.instrument(venue) else { return false };
        let open: Decimal = self.live.values().filter(|o| o.venue == venue && o.side == side).map(|o| o.left).sum();
        let qty = ctx.instrument(&id).map_or(Decimal::ZERO, |m| m.floor_qty(size));
        self.room_with(&id, side, open, ctx).is_some_and(|room| qty > Decimal::ZERO && qty <= room)
    }

    /// The largest order the risk gate lets through with `open` resting.
    fn room_with(&self, id: &InstrumentId, side: Side, open: Decimal, ctx: &Ctx<'_>) -> Option<Decimal> {
        let meta = ctx.instrument(id)?;
        let mid = ctx.book(id).and_then(BookSnapshot::mid).filter(|m| *m > Decimal::ZERO)?;
        let unit = mid * meta.contract_size;
        let toward = ctx.position_qty(id) * Decimal::from(side.sign());
        let leverage = RiskCfg::default().leverage_cap(&id.symbol);
        let cap = self.limits.max_position_usd.min(ctx.equity().max(Decimal::ZERO) * leverage);
        let collar = self.limits.collar_bps / Decimal::from(10_000);
        let largest = self.limits.max_order_usd / (unit * (Decimal::ONE + collar));
        let adding = (cap / unit - toward.max(Decimal::ZERO) - open).min(largest);
        let reducing = (-toward).max(Decimal::ZERO) - open;
        let qty = meta.floor_qty(adding.max(reducing).max(Decimal::ZERO));
        let too_small = meta.min_notional.is_some_and(|least| qty * unit * (Decimal::ONE - collar) < least);
        Some(if too_small { Decimal::ZERO } else { qty })
    }

    /// Cap of the spot net position over all venues (as in `mm`).
    fn check_net(&self, side: Side, qty: Decimal, mid: Decimal) -> Result<(), String> {
        let open: Decimal = self.live.values().filter(|o| o.side == side).map(|o| o.left).sum();
        let net = self.shown.net;
        let after = net + (open + qty) * Decimal::from(side.sign());
        let reduces = after.abs() < net.abs() && (after.is_zero() || after.is_sign_positive() == net.is_sign_positive());
        if after.abs() * mid > self.limits.max_position_usd && !reduces {
            return Err(format!("net position would be {after} > max {} USD", self.limits.max_position_usd));
        }
        Ok(())
    }

    /// Hedge part, once a cycle: brings spot net + perp back to zero when it
    /// is above the band. One hedge order at a time; a maker order that is no
    /// longer at the touch is cancelled and sent again next cycle.
    fn hedge(&mut self, ctx: &mut Ctx<'_>) {
        let Some(id) = self.hedge_id.clone() else { return };
        if ctx.locked() {
            return;
        }
        let (Some(meta), Some(book)) = (ctx.instrument(&id), ctx.book(&id)) else { return };
        let (Some(bid), Some(ask), Some(mid)) = (book.bids.first().map(|l| l.price), book.asks.first().map(|l| l.price), book.mid()) else { return };
        if let Some(cid) = self.hedge_order.clone() {
            match ctx.open_orders().find(|o| o.req.client_id == cid) {
                Some(o) => {
                    let touch = if o.req.side == Side::Buy { bid } else { ask };
                    if matches!(o.req.kind, OrderKind::Limit { price } if price != touch) {
                        ctx.cancel(cid);
                        self.hedge_order = None;
                    }
                    return;
                }
                None => self.hedge_order = None,
            }
        }
        let residual = self.shown.net + ctx.position_qty(&id) * meta.contract_size;
        if residual.abs() * mid <= self.pro.hedge.band_usd || meta.contract_size <= Decimal::ZERO {
            return;
        }
        let side = if residual > Decimal::ZERO { Side::Sell } else { Side::Buy };
        let qty = meta.floor_qty(residual.abs() / meta.contract_size);
        if qty <= Decimal::ZERO {
            return;
        }
        let (kind, tif) = match self.pro.hedge.mode {
            HedgeMode::Taker => (OrderKind::Market, Tif::Ioc),
            HedgeMode::Maker => (OrderKind::Limit { price: if side == Side::Buy { bid } else { ask } }, Tif::PostOnly),
        };
        self.hedge_order = Some(ctx.submit(NewOrder { instrument: id, side, qty, kind, tif, reduce_only: false }));
        self.shown.counters.hedge_orders += 1;
    }
}

impl Strategy for MmPro {
    fn meta(&self) -> StrategyMeta {
        meta()
    }

    fn subscriptions(&self) -> Vec<Subscription> {
        let instruments = self.markets.iter().map(|(_, id)| id.clone()).collect();
        let streams = if self.touch { vec![Stream::Book, Stream::Bbo, Stream::Trades] } else { vec![Stream::Book, Stream::Trades] };
        let mut subs = vec![Subscription { instruments, streams }];
        if let Some(id) = &self.hedge_id {
            subs.push(Subscription { instruments: vec![id.clone()], streams: vec![Stream::Book] });
        }
        if let Some(id) = &self.lead_id {
            let stream = if self.lead.cfg.trades { Stream::Trades } else { Stream::Bbo };
            subs.push(Subscription { instruments: vec![id.clone()], streams: vec![stream] });
        }
        subs
    }

    fn on_start(&mut self, ctx: &mut Ctx<'_>) {
        self.update_net(ctx);
        (self.next_regime, self.next_cycle) = (ctx.now(), ctx.now());
        ctx.set_timer(REGIME, self.next_regime);
        ctx.set_timer(CYCLE, self.next_cycle);
    }

    fn on_event(&mut self, ev: &Event, ctx: &mut Ctx<'_>) {
        let now = ctx.now();
        match ev {
            Event::Market(e) => self.on_market(e, ctx),
            Event::Exec(e) => self.on_exec(e, ctx),
            Event::Refused { client_id, code, .. } if code == "warmup" => {
                if self.hedge_order.as_deref() == Some(client_id.as_str()) {
                    self.hedge_order = None;
                }
                self.live.remove(client_id);
                self.core.on_cycle(RunMode::Paused, now, &mut Vec::new());
            }
            Event::Refused { client_id, reason, .. } => self.gone(client_id, reason, now),
            Event::Timer(REGIME) => {
                self.next_regime = next_point(self.next_regime, Duration::milliseconds(REGIME_INTERVAL_MS), now);
                ctx.set_timer(REGIME, self.next_regime);
                if let Some(state) = self.regimes.as_mut().and_then(|r| r.tick(now)) {
                    self.set_regime(state, ctx);
                }
            }
            Event::Timer(CYCLE) => {
                self.next_cycle = next_point(self.next_cycle, self.cycle, now);
                ctx.set_timer(CYCLE, self.next_cycle);
                self.update_rooms(ctx);
                self.core.on_cycle(Self::mode(ctx), now, &mut self.out);
                self.act(ctx);
                self.hedge(ctx);
            }
            Event::Stale(id) if self.lead_id.as_ref() == Some(id) => self.lead.reset(),
            Event::Stale(id) => {
                if let Some(venue) = self.venue(id) {
                    self.core.on_orderbook(Orderbook { venue, bids: Vec::new(), asks: Vec::new(), timestamp: now, sequence: 0 });
                }
            }
            Event::Locked { .. } => {
                self.core.on_cycle(RunMode::Paused, now, &mut self.out);
                self.act(ctx);
            }
            Event::Regime { regime, confidence } => self.on_recorded_regime(*regime, *confidence, ctx),
            Event::Timer(_) | Event::Fresh(_) | Event::Unlocked => {}
        }
    }

    fn on_stop(&mut self, ctx: &mut Ctx<'_>) {
        if self.pro.any_overlay() || self.pro.hedge.enabled {
            ctx.log(format!("mm_pro counters {}", json!(self.shown.counters)));
        }
    }

    fn snapshot(&self) -> Value {
        json!(self.shown)
    }

    fn restore(&mut self, snapshot: &Value) -> Result<(), String> {
        Shown::deserialize(snapshot).map(|_| ()).map_err(|e| e.to_string())
    }
}
