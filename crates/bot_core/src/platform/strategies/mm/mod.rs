//! Multi-venue market making: the quoting engine of the `bot` as a plug-in.
//!
//! Inside: the same [`QuotingCore`], signal engine, regime classifier and
//! debouncer, built by the same functions from the same settings
//! ([`settings`]). This file only translates: market events to books and
//! prints, engine commands to orders, refusals to the engine's reject backoff.
//! One net position over all venues, as in the `bot`. Unlike the `bot` the
//! platform also caps the position on each venue; the engine is told the room
//! that is left there and quotes within it ([`Mm::update_rooms`], F3-34).

mod settings;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_core::market::{BookSnapshot, ExecEvent, ExecKind, InstrumentId, MdEvent, MdPayload, OrderKind, OrderView, Stream, Subscription, Tif, VenueId};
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
use settings::Settings;

/// At the same instant the lower id fires first: regime, then cycle (as in the `bot`).
const REGIME: TimerId = 1;
const CYCLE: TimerId = 2;
/// As in `main.rs` of the `bot`.
const REGIME_INTERVAL_MS: i64 = 1_000;
const CUM_DELTA_NORMALIZATION: f64 = 10_000.0;

/// Static description.
#[must_use]
pub fn meta() -> StrategyMeta {
    StrategyMeta {
        name: "mm",
        category: Category::MarketMaking,
        version: 1,
        description: "Multi-venue market making (port of the quoting engine).",
        params: settings::specs(),
    }
}

/// Builds the strategy from validated parameters.
///
/// # Errors
/// Instruments that are not one pair on distinct spot venues, or settings that
/// contradict each other.
pub fn build(cfg: &InstanceCfg, params: &Params) -> Result<Box<dyn Strategy>, FieldError> {
    Ok(Box::new(Mm::new(cfg, params)?))
}

/// The engine has one slot per venue and one net position: one pair, at most
/// one instrument per venue.
fn markets(ids: &[InstrumentId]) -> Result<Vec<(Venue, InstrumentId)>, FieldError> {
    let fail = |message: String| Err(FieldError::new("instruments", message));
    let pair = |id: &InstrumentId| id.symbol.replace(['-', '/'], "");
    let mut out: Vec<(Venue, InstrumentId)> = Vec::new();
    for id in ids {
        let Some(venue) = Venue::ALL.into_iter().find(|v| id.venue.to_string() == venue_name(*v)) else {
            return fail(format!("{id}: mm quotes binance_spot, coinbase_spot and kraken_spot"));
        };
        if out.iter().any(|(v, _)| *v == venue) {
            return fail(format!("{id}: one instrument per venue"));
        }
        if out.first().is_some_and(|(_, first)| pair(first) != pair(id)) {
            return fail(format!("{id}: all venues must quote the same pair"));
        }
        out.push((venue, id.clone()));
    }
    Ok(out)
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
            // No model file: a plug-in does no I/O.
            classifier: build_classifier(&s.regime, None),
            debouncer: RegimeDebouncer::new(s.regime.confirm_ticks),
            latest: None,
        }
    }

    fn on_book(&mut self, book: &Orderbook, now: DateTime<Utc>) {
        self.signals.on_orderbook(book);
        self.latest = Some(self.signals.compute(book, now));
    }

    /// `None` before the first book.
    fn tick(&mut self, now: DateTime<Utc>) -> Option<RegimeState> {
        let features = SignalFeatures::from_signal_state(self.latest.as_ref()?, self.signals.realized_vol(), CUM_DELTA_NORMALIZATION);
        let (mut state, _) = self.debouncer.update(self.classifier.classify(&features));
        state.timestamp = now; // the classifier stamps the wall clock
        Some(state)
    }
}

/// An order that was sent and neither finished nor cancelled by us.
struct Live {
    /// Id the engine knows it by.
    place: Uuid,
    venue: Venue,
    side: Side,
    left: Decimal,
}

/// What the dashboard sees.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Shown {
    regime: Option<Regime>,
    net: Decimal,
    /// Bid and ask by venue.
    quotes: BTreeMap<String, (Decimal, Decimal)>,
    /// Sides left out on a venue because the caps leave no room there (F3-34);
    /// a venue with room on both sides is not listed.
    #[serde(default)]
    no_room: BTreeMap<String, Vec<Side>>,
}

struct Mm {
    markets: Vec<(Venue, InstrumentId)>,
    core: QuotingCore,
    /// `None` when recorded regimes are fed.
    regimes: Option<Regimes>,
    /// A recorded regime has no multipliers: they come from the parameters.
    multipliers: RegimeMultipliers,
    cycle: Duration,
    next_cycle: DateTime<Utc>,
    next_regime: DateTime<Utc>,
    limits: LimitsCfg,
    /// Parameter `venue_room`.
    venue_room: bool,
    /// Venues where a cancel takes effect at once.
    instant_cancel: Vec<VenueId>,
    /// Parameter `touch` (F3-31): requote on the BBO stream too.
    touch: bool,
    /// Parameter `cancel_replace` (F3-31).
    replace: bool,
    live: BTreeMap<String, Live>,
    /// Actions of the engine, not carried out yet.
    out: Vec<QuoteAction>,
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

impl Mm {
    fn new(cfg: &InstanceCfg, params: &Params) -> Result<Self, FieldError> {
        let s = Settings::new(cfg, params)?;
        let mut id = 0_u128;
        let next_id = move || {
            id += 1;
            Uuid::from_u128(id)
        };
        Ok(Self {
            markets: markets(&cfg.instruments)?,
            core: build_quoting_core(&s.inputs(), DateTime::UNIX_EPOCH, next_id).with_paced_cycle(s.fast.pace_from_budget),
            regimes: (!s.recorded_regime).then(|| Regimes::new(&s)),
            multipliers: s.regime.multipliers.clone(),
            cycle: Duration::milliseconds(i64::try_from(s.quoting.cycle_interval_ms).unwrap_or(i64::MAX)),
            next_cycle: DateTime::UNIX_EPOCH,
            next_regime: DateTime::UNIX_EPOCH,
            limits: cfg.limits.clone(),
            venue_room: s.venue_room,
            touch: s.fast.touch,
            replace: s.fast.cancel_replace,
            instant_cancel: cfg.latency.iter().filter(|(_, l)| l.cancel_ms + l.market_data_ms == 0).map(|(v, _)| v.clone()).collect(),
            live: BTreeMap::new(),
            out: Vec::new(),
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
        self.core.on_position(self.shown.net);
    }

    fn set_regime(&mut self, state: RegimeState, ctx: &mut Ctx<'_>) {
        if self.shown.regime != Some(state.regime) {
            ctx.log(format!("regime {}", state.regime));
            self.shown.regime = Some(state.regime);
        }
        self.core.on_regime(state);
    }

    /// Ignored while the plugin computes its own.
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

    fn on_market(&mut self, ev: &MdEvent, ctx: &mut Ctx<'_>) {
        let Some(venue) = self.venue(&ev.instrument) else { return };
        let now = ctx.now();
        match &ev.payload {
            MdPayload::Book(b) => {
                // Age is measured on the runtime clock, so is the stamp.
                let book = Orderbook { venue, bids: b.bids.clone(), asks: b.asks.clone(), timestamp: now, sequence: b.sequence.unwrap_or(0) };
                if let Some(r) = &mut self.regimes {
                    r.on_book(&book, now);
                }
                // With the touch the runtime's book carries it on top (F3-31).
                let book = match ctx.book(&ev.instrument) {
                    Some(seen) if self.touch => Orderbook { bids: seen.bids.clone(), asks: seen.asks.clone(), ..book },
                    _ => book,
                };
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
            }
            _ => {}
        }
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
                if f.remaining.is_zero() {
                    self.live.remove(&e.client_id);
                } else if let Some(o) = self.live.get_mut(&e.client_id) {
                    o.left = f.remaining;
                }
                if let Some(venue) = self.venue(&e.instrument) {
                    self.core.on_fill(venue, e.side, f.price, ctx.now());
                }
                self.update_net(ctx);
            }
            ExecKind::Reject { reason } | ExecKind::Cancelled { reason } => self.gone(&e.client_id, reason, ctx.now()),
            ExecKind::Ack | ExecKind::Triggered { .. } => {}
        }
    }

    /// An order ended without our cancel: the side backs off and is re-posted.
    fn gone(&mut self, client_id: &str, reason: &str, now: DateTime<Utc>) {
        if let Some(o) = self.live.remove(client_id) {
            self.reject(o.place, o.venue, o.side, reason, now);
        }
    }

    fn reject(&mut self, place: Uuid, venue: Venue, side: Side, reason: &str, now: DateTime<Utc>) {
        self.core.on_place_reject_at(&PlaceReject { venue, side, client_order_id: place, reason: reason.to_owned() }, now);
    }

    /// Carries out what the engine asked for, in order.
    fn act(&mut self, ctx: &mut Ctx<'_>) {
        let mut actions = std::mem::take(&mut self.out).into_iter().peekable();
        while let Some(action) = actions.next() {
            match action {
                // A cancel of the venue and the new quotes that follow it (F3-31).
                QuoteAction::Order(OrderCmd::CancelAllVenue(venue)) if self.replace => {
                    let mut places = Vec::new();
                    while let Some(QuoteAction::Order(OrderCmd::Place(p))) =
                        actions.next_if(|a| matches!(a, QuoteAction::Order(OrderCmd::Place(p)) if p.venue == venue))
                    {
                        places.push(p);
                    }
                    self.replace(venue, &places, ctx);
                }
                QuoteAction::Order(OrderCmd::CancelAllVenue(venue)) => self.cancel(venue, ctx),
                QuoteAction::Order(OrderCmd::Place(p)) => self.send(&p, None, ctx),
                QuoteAction::Order(OrderCmd::Cancel(_)) => {} // the engine cancels whole venues only
                QuoteAction::Quote(q) => {
                    self.shown.quotes.insert(q.venue.to_string(), (q.bid, q.ask));
                }
                QuoteAction::Alert(a) => ctx.log(a.message),
            }
        }
    }

    /// The engine repeats the cancel every cycle while a venue is paused: sent
    /// only when something may still rest there.
    fn cancel(&mut self, venue: Venue, ctx: &mut Ctx<'_>) {
        let Some(id) = self.instrument(venue) else { return };
        let before = self.live.len();
        self.live.retain(|_, o| o.venue != venue);
        self.shown.quotes.remove(venue.as_str());
        if self.live.len() < before || ctx.open_orders().any(|o| o.req.instrument == id) {
            ctx.cancel_all(Some(id));
        }
    }

    /// Places `p`, as a cancel-replace of `old` when given; what cannot be sent
    /// backs the side off, and `old` is then cancelled alone.
    fn send(&mut self, p: &PlaceOrderCmd, old: Option<String>, ctx: &mut Ctx<'_>) {
        if let Err(reason) = self.place(p, old.clone(), ctx) {
            if let Some(old) = old {
                ctx.cancel(old);
            }
            ctx.log(format!("{} {:?} not sent: {reason}", p.venue, p.side));
            self.reject(p.client_order_id, p.venue, p.side, &reason, ctx.now());
        }
    }

    /// The venue's quotes replaced by `places` (F3-31): each new order replaces
    /// a resting one of its side in one request, which costs one order of the
    /// budget like a new order and spares the separate cancel; what has no
    /// successor is cancelled. Orders of the instrument the plug-in does not
    /// know, or no new order at all, take the plain way: cancel all, then place.
    fn replace(&mut self, venue: Venue, places: &[PlaceOrderCmd], ctx: &mut Ctx<'_>) {
        let Some(id) = self.instrument(venue) else { return };
        let unknown = ctx.open_orders().any(|o| o.req.instrument == id && !self.live.contains_key(&o.req.client_id));
        if unknown || places.is_empty() {
            self.cancel(venue, ctx);
            for p in places {
                self.send(p, None, ctx);
            }
            return;
        }
        let mut resting: Vec<(String, Side)> = self.live.iter().filter(|(_, o)| o.venue == venue).map(|(k, o)| (k.clone(), o.side)).collect();
        for (old, _) in &resting {
            self.live.remove(old);
        }
        self.shown.quotes.remove(venue.as_str());
        for p in places {
            let old = resting.iter().position(|(_, side)| *side == p.side).map(|i| resting.remove(i).0);
            self.send(p, old, ctx);
        }
        for (old, _) in resting {
            ctx.cancel(old);
        }
    }

    fn place(&mut self, p: &PlaceOrderCmd, old: Option<String>, ctx: &mut Ctx<'_>) -> Result<(), String> {
        let id = self.instrument(p.venue).ok_or("no instrument on this venue")?;
        let meta = ctx.instrument(&id).ok_or("unknown instrument")?;
        // The engine rounds to the steps it sees in the book; the catalog decides.
        let price = match p.side {
            Side::Buy => meta.floor_price(p.price),
            Side::Sell => meta.ceil_price(p.price),
        };
        let qty = meta.floor_qty(p.size);
        if qty <= Decimal::ZERO {
            return Err("below one lot".to_owned());
        }
        let mid = ctx.book(&id).and_then(BookSnapshot::mid).filter(|m| *m > Decimal::ZERO).ok_or("no book")?;
        self.check_net(p.side, qty, mid)?;
        let order = NewOrder { instrument: id, side: p.side, qty, kind: OrderKind::Limit { price }, tif: Tif::PostOnly, reduce_only: false };
        // The same as a cancel followed by a new order: when the old one has
        // filled before the request arrives, the new one is placed all the same.
        let client_id = match old {
            Some(old) => ctx.cancel_replace(old, order, ReplaceMode::AllowFailure),
            None => ctx.submit(order),
        };
        self.live.insert(client_id, Live { place: p.client_order_id, venue: p.venue, side: p.side, left: qty });
        Ok(())
    }

    fn update_rooms(&mut self, ctx: &Ctx<'_>) {
        if !self.venue_room {
            return;
        }
        for (venue, id) in &self.markets {
            // Without a book there is no quote either.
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

    /// The largest order the risk gate lets through (`RiskGate::check` with the
    /// worst-case position): what only reduces the position, or what fits
    /// under the caps. Zero below the smallest order of the venue.
    fn room(&self, id: &InstrumentId, side: Side, ctx: &Ctx<'_>) -> Option<Decimal> {
        let meta = ctx.instrument(id)?;
        let mid = ctx.book(id).and_then(BookSnapshot::mid).filter(|m| *m > Decimal::ZERO)?;
        let unit = mid * meta.contract_size;
        // A quote is replaced by a cancel and a new order: until the cancel has
        // arrived the old one can fill, and the gate counts both.
        let open: Decimal = if self.instant_cancel.contains(&id.venue) {
            Decimal::ZERO
        } else {
            ctx.open_orders().filter(|o| o.req.instrument == *id && o.req.side == side).map(OrderView::remaining).sum()
        };
        let toward = ctx.position_qty(id) * Decimal::from(side.sign());
        let leverage = RiskCfg::default().leverage_cap(&id.symbol);
        let cap = self.limits.max_position_usd.min(ctx.equity().max(Decimal::ZERO) * leverage);
        // The gate values an order at its price, which is inside the collar.
        let collar = self.limits.collar_bps / Decimal::from(10_000);
        let largest = self.limits.max_order_usd / (unit * (Decimal::ONE + collar));
        let adding = (cap / unit - toward.max(Decimal::ZERO) - open).min(largest);
        let reducing = (-toward).max(Decimal::ZERO) - open;
        let qty = meta.floor_qty(adding.max(reducing).max(Decimal::ZERO));
        let too_small = meta.min_notional.is_some_and(|least| qty * unit * (Decimal::ONE - collar) < least);
        Some(if too_small { Decimal::ZERO } else { qty })
    }

    /// Cap of the net position over all venues (`RiskLimits::check` of the
    /// `bot`); the gate of the platform only knows single instruments.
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
}

impl Strategy for Mm {
    fn meta(&self) -> StrategyMeta {
        meta()
    }

    fn subscriptions(&self) -> Vec<Subscription> {
        let instruments = self.markets.iter().map(|(_, id)| id.clone()).collect();
        let streams = if self.touch { vec![Stream::Book, Stream::Bbo, Stream::Trades] } else { vec![Stream::Book, Stream::Trades] };
        vec![Subscription { instruments, streams }]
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
                // Not a verdict on the order: forget the quotes without a
                // backoff, so that the first cycle after the warmup quotes.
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
            }
            Event::Stale(id) => {
                // An empty book pauses the venue in the engine until the next real
                // one. The runtime pulls the orders; they stay known until their
                // cancels arrive, because only those tell the engine that nothing
                // rests any more if the book is back before the next cycle.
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

    fn on_stop(&mut self, _ctx: &mut Ctx<'_>) {}

    fn snapshot(&self) -> Value {
        json!(self.shown)
    }

    /// Signals, regime and quotes are rebuilt from data, as after a restart of
    /// the `bot`; the position comes from the account.
    fn restore(&mut self, snapshot: &Value) -> Result<(), String> {
        Shown::deserialize(snapshot).map(|_| ()).map_err(|e| e.to_string())
    }
}
