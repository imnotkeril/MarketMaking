//! OF-1: fade of a second extreme on CVD divergence (owner setup, `archive.md` D8).
//!
//! Long side, the short side is its mirror image:
//! 1. Prints build range bars. A bar keeps the running CVD and volume at the
//!    last print on its low (and high).
//! 2. A bar low is a swing low once price bounced `bounce_bps` from it.
//! 3. Second approach: a later bar has its low within `touch_bps` of that swing
//!    low, and the print that closes the bar is above it (price turned; a bar
//!    that closes downwards is a level being broken, not tested).
//! 4. Divergence: between the two lows the CVD fell by at least
//!    `min_cvd_share` of the volume traded between them. This is a change
//!    between two points, never the level of the running total.
//! 5. Buy at market on the next event. The stop sits beyond the lower low, goes
//!    to break-even once the move pays both taker fees, and follows the price
//!    after both targets (a third at `tp1_bps`, a third at `tp2_r` risks).
//!
//! Only the latest swing on each side is a level, and it gives one signal.
//! Lost data drops bars and levels: a CVD change across a hole means nothing.

use chrono::Duration;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_core::market::{
    ExecEvent, ExecKind, Instrument, InstrumentId, MdEvent, MdPayload, OrderKind, Stream, Subscription, Tif,
};
use shared_core::types::Side;

use crate::platform::indicators::cvd::Cvd;
use crate::platform::indicators::{Indicator, Print};
use crate::platform::runtime::{
    Category, Ctx, Event, FieldError, InstanceCfg, NewOrder, ParamKind, ParamSpec, Params, Strategy, StrategyMeta, TimerId,
};

/// Looks again at orders that were refused.
const RETRY: TimerId = 1;
const RETRY_SECS: i64 = 1;

/// Static description.
#[must_use]
pub fn meta() -> StrategyMeta {
    let dec = |name, min, max, default: &str, description| ParamSpec {
        name,
        kind: ParamKind::Decimal { min, max },
        default: Some(json!(default)),
        description,
    };
    StrategyMeta {
        name: "cvd_div",
        category: Category::OrderFlow,
        version: 1,
        description: "Fade of a second extreme on CVD divergence.",
        params: vec![
            dec("range_bps", dec!(0.1), dec!(100), "5", "Height of a range bar, bps of its first price."),
            dec("bounce_bps", dec!(1), dec!(1000), "20", "Move away from an extreme that makes it a level."),
            dec("touch_bps", dec!(0), dec!(100), "3", "Furthest the second extreme may be from the level, either side."),
            dec("min_cvd_share", dec!(0.01), dec!(1), "0.1", "CVD change between the extremes / volume traded between them."),
            dec("stop_offset_bps", dec!(0), dec!(100), "2", "Stop beyond the extreme; also how far price must pass break-even."),
            dec("min_risk_bps", dec!(1), dec!(500), "10", "The stop is never closer to the entry than this."),
            dec("max_risk_bps", dec!(1), dec!(500), "20", "No entry when the stop would be further away."),
            dec("tp1_bps", dec!(1), dec!(1000), "30", "Target of the first third."),
            dec("tp2_r", dec!(0.1), dec!(50), "3", "Target of the second third, in risks (entry to first stop)."),
            dec("trail_r", dec!(0.1), dec!(50), "2", "Distance of the trailing stop of the rest, in risks."),
            dec("order_usd", dec!(1), dec!(1000000), "900", "Position notional, quote units."),
        ],
    }
}

/// Builds the strategy from validated parameters.
///
/// # Errors
/// More than one instrument, or parameters that contradict each other or the
/// limits of the instance.
pub fn build(cfg: &InstanceCfg, params: &Params) -> Result<Box<dyn Strategy>, FieldError> {
    let [instrument] = cfg.instruments.as_slice() else {
        return Err(FieldError::new("instruments", "cvd_div trades exactly one"));
    };
    let rules = Rules::new(params)?;
    let collar = cfg.limits.collar_bps / BPS;
    let fail = |name: &str, message: &str| Err(FieldError::new(format!("params.{name}"), message));
    if rules.bounce <= rules.range + rules.touch {
        return fail("bounce_bps", "must be above range_bps + touch_bps");
    }
    if rules.min_risk > rules.max_risk {
        return fail("min_risk_bps", "must not be above max_risk_bps");
    }
    // A target further from the market than the collar would be refused for ever.
    if (rules.tp2_r + Decimal::ONE) * rules.max_risk > collar {
        return fail("max_risk_bps", "stop to second target, (1 + tp2_r) * max_risk_bps, must fit in limits.collar_bps");
    }
    if rules.tp1 + rules.max_risk > collar {
        return fail("tp1_bps", "stop to first target, tp1_bps + max_risk_bps, must fit in limits.collar_bps");
    }
    if rules.order_usd > cfg.limits.max_order_usd.min(cfg.limits.max_position_usd) {
        return fail("order_usd", "must fit in limits.max_order_usd and limits.max_position_usd");
    }
    Ok(Box::new(CvdDiv { instrument: instrument.clone(), rules, flow: Flow::default(), pending: None, trade: None }))
}

const BPS: Decimal = dec!(10000);

/// Parameters; everything given in bps is a fraction here.
#[derive(Debug, Clone)]
struct Rules {
    range: Decimal,
    bounce: Decimal,
    touch: Decimal,
    min_share: Decimal,
    stop_offset: Decimal,
    min_risk: Decimal,
    max_risk: Decimal,
    tp1: Decimal,
    tp2_r: Decimal,
    trail_r: Decimal,
    order_usd: Decimal,
}

impl Rules {
    fn new(p: &Params) -> Result<Self, FieldError> {
        let bps = |name| p.decimal(name).map(|v| v / BPS);
        Ok(Self {
            range: bps("range_bps")?,
            bounce: bps("bounce_bps")?,
            touch: bps("touch_bps")?,
            min_share: p.decimal("min_cvd_share")?,
            stop_offset: bps("stop_offset_bps")?,
            min_risk: bps("min_risk_bps")?,
            max_risk: bps("max_risk_bps")?,
            tp1: bps("tp1_bps")?,
            tp2_r: p.decimal("tp2_r")?,
            trail_r: p.decimal("trail_r")?,
            order_usd: p.decimal("order_usd")?,
        })
    }
}

/// +1 for a long, -1 for a short.
const fn sign(side: Side) -> Decimal {
    match side {
        Side::Buy => Decimal::ONE,
        Side::Sell => Decimal::NEGATIVE_ONE,
    }
}

/// On the tick grid, rounded towards the profit of a `side` position.
fn toward_profit(meta: &Instrument, side: Side, price: Decimal) -> Decimal {
    match side {
        Side::Buy => meta.ceil_price(price),
        Side::Sell => meta.floor_price(price),
    }
}

/// On the tick grid, rounded towards the loss of a `side` position.
fn toward_loss(meta: &Instrument, side: Side, price: Decimal) -> Decimal {
    toward_profit(meta, side.opposite(), price)
}

// --- order flow: prints -> bars -> swings -> signal -----------------------------

/// A price with the running CVD and volume at that print.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Point {
    price: Decimal,
    cvd: Decimal,
    volume: Decimal,
}

impl Point {
    /// Turned upside down, so that a high is handled as a low.
    fn mirrored(self) -> Self {
        Self { price: -self.price, cvd: -self.cvd, volume: self.volume }
    }
}

/// A range bar; same closing rule as `BarSpec::Range` of the footprint, which
/// does not keep the CVD at the extremes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Bar {
    range: Decimal,
    low: Point,
    high: Point,
}

impl Bar {
    const fn start(at: Point, range: Decimal) -> Self {
        Self { range, low: at, high: at }
    }

    /// `false`: the print does not fit, the bar is closed.
    fn add(&mut self, at: Point) -> bool {
        if self.high.price.max(at.price) - self.low.price.min(at.price) > self.range {
            return false;
        }
        if at.price <= self.low.price {
            self.low = at;
        }
        if at.price >= self.high.price {
            self.high = at;
        }
        true
    }
}

/// Second extreme with divergence, as seen by [`Swings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Divergence {
    /// The lower of the two lows.
    extreme: Decimal,
    /// CVD change / volume between them, negative.
    share: Decimal,
}

/// Swing lows over closed bars (highs: feed mirrored points).
#[derive(Debug, Clone, Copy, Default)]
struct Swings {
    /// Lowest low since price fell from `top`, not yet confirmed by a bounce.
    candidate: Option<Point>,
    /// Highest high while there is no candidate.
    top: Option<Decimal>,
    /// Last confirmed swing low.
    level: Option<Point>,
}

impl Swings {
    /// Takes a closed bar and the price of the print that closed it.
    fn on_bar(&mut self, low: Point, high: Decimal, next: Decimal, rules: &Rules) -> Option<Divergence> {
        let signal = self.second_approach(low, next > high, rules);
        let bounce = low.price.abs() * rules.bounce;
        if let Some(old) = self.candidate {
            let lowest = if low.price <= old.price { low } else { old };
            if high - lowest.price >= bounce {
                *self = Self { candidate: None, top: Some(high), level: Some(lowest) };
            } else {
                self.candidate = Some(lowest);
            }
        } else {
            let top = self.top.map_or(high, |t| t.max(high));
            if top - low.price >= bounce {
                self.candidate = Some(low);
                self.top = None;
            } else {
                self.top = Some(top);
            }
        }
        signal
    }

    fn second_approach(&mut self, low: Point, turned: bool, rules: &Rules) -> Option<Divergence> {
        let level = self.level?;
        let touch = level.price.abs() * rules.touch;
        if low.price < level.price - touch {
            self.level = None; // broken
        }
        if (low.price - level.price).abs() > touch || !turned {
            return None;
        }
        let share = (low.cvd - level.cvd).checked_div(low.volume - level.volume)?;
        if share > -rules.min_share {
            return None;
        }
        self.level = None; // used
        Some(Divergence { extreme: low.price.min(level.price), share })
    }
}

/// What to trade, decided on a closed bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Signal {
    side: Side,
    extreme: Decimal,
    share: Decimal,
}

/// Everything derived from prints.
#[derive(Debug, Clone, Default)]
struct Flow {
    cvd: Cvd,
    volume: Decimal,
    bar: Option<Bar>,
    lows: Swings,
    highs: Swings,
}

impl Flow {
    /// Returns whether a bar closed, and its signal.
    fn on_print(&mut self, p: &Print, meta: &Instrument, rules: &Rules) -> (bool, Option<Signal>) {
        self.cvd.on_print(p);
        self.volume += p.qty;
        let at = Point { price: p.price, cvd: self.cvd.output(), volume: self.volume };
        if self.bar.as_mut().is_some_and(|b| b.add(at)) {
            return (false, None);
        }
        let range = meta.floor_price(p.price * rules.range).max(meta.tick_size);
        let Some(bar) = self.bar.replace(Bar::start(at, range)) else { return (false, None) };
        let long = self.lows.on_bar(bar.low, bar.high.price, p.price, rules);
        let short = self.highs.on_bar(bar.high.mirrored(), -bar.low.price, -p.price, rules);
        let long = long.map(|d| Signal { side: Side::Buy, extreme: d.extreme, share: d.share });
        let short = short.map(|d| Signal { side: Side::Sell, extreme: -d.extreme, share: -d.share });
        (true, long.or(short))
    }
}

// --- trade: entry, stop, targets ------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Stop {
    id: String,
    trigger: Decimal,
}

/// Limit order that takes a third off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Target {
    price: Decimal,
    /// Not filled yet.
    left: Decimal,
    id: Option<String>,
}

/// One trade, from the entry order until the position is flat. The ids are
/// those of unfinished orders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Trade {
    side: Side,
    entry: Option<String>,
    /// Size of the entry order; stops use it too, reduce-only clamps them.
    ordered: Decimal,
    /// Entry fills: quantity, value and fee.
    filled: Decimal,
    notional: Decimal,
    fee: Decimal,
    /// Where the stop belongs. Only ever moves towards the profit.
    level: Decimal,
    stop: Option<Stop>,
    /// Replacement of `stop`, not confirmed yet: both are live until it is.
    next: Option<Stop>,
    /// Entry to first stop, price units.
    risk: Decimal,
    /// Stop price that pays both taker fees.
    break_even: Decimal,
    /// Best print since the entry.
    best: Decimal,
    targets: Vec<Target>,
    /// Give up: be flat as soon as possible.
    closing: bool,
    exit: Option<String>,
}

impl Trade {
    const fn new(side: Side, entry: Option<String>, ordered: Decimal, level: Decimal) -> Self {
        Self {
            side,
            entry,
            ordered,
            filled: Decimal::ZERO,
            notional: Decimal::ZERO,
            fee: Decimal::ZERO,
            level,
            stop: None,
            next: None,
            risk: Decimal::ZERO,
            break_even: Decimal::ZERO,
            best: Decimal::ZERO,
            targets: Vec::new(),
            closing: false,
            exit: None,
        }
    }

    /// The entry order is finished with at least one fill.
    fn opened(&mut self, meta: &Instrument, rules: &Rules) {
        let d = sign(self.side);
        let price = self.notional / (self.filled * meta.contract_size);
        self.best = price;
        self.risk = (price - self.level) * d;
        if self.risk <= Decimal::ZERO {
            self.closing = true; // filled beyond its own stop
            return;
        }
        // The exit pays the same taker rate as the entry.
        let rate = (self.fee / self.notional).max(Decimal::ZERO) * d;
        self.break_even = toward_profit(meta, self.side, price * (Decimal::ONE + rate) / (Decimal::ONE - rate));
        let third = meta.floor_qty(self.filled / dec!(3));
        self.targets = [price * (Decimal::ONE + d * rules.tp1), price + d * self.risk * rules.tp2_r]
            .map(|p| Target { price: toward_profit(meta, self.side, p), left: third, id: None })
            .into();
    }

    fn tighten(&mut self, level: Decimal) {
        if (level - self.level) * sign(self.side) > Decimal::ZERO {
            self.level = level;
        }
    }

    /// Drops the id of a finished order that is not the entry.
    fn forget(&mut self, id: &str) {
        for slot in [&mut self.stop, &mut self.next] {
            if slot.as_ref().is_some_and(|s| s.id == id) {
                *slot = None;
            }
        }
        for slot in self.targets.iter_mut().map(|t| &mut t.id).chain([&mut self.exit]) {
            if slot.as_deref() == Some(id) {
                *slot = None;
            }
        }
    }
}

struct CvdDiv {
    instrument: InstrumentId,
    rules: Rules,
    flow: Flow,
    /// Signal of the last event, traded on the next one.
    pending: Option<Signal>,
    trade: Option<Trade>,
}

impl CvdDiv {
    fn order(&self, side: Side, qty: Decimal, kind: OrderKind, tif: Tif) -> NewOrder {
        NewOrder { instrument: self.instrument.clone(), side, qty, kind, tif, reduce_only: true }
    }

    fn enter(&mut self, signal: Signal, ctx: &mut Ctx<'_>) {
        let busy = self.trade.is_some() || !ctx.position_qty(&self.instrument).is_zero() || ctx.open_orders().next().is_some();
        if busy || ctx.locked() {
            return;
        }
        let Signal { side, extreme, .. } = signal;
        let (Some(meta), Some(book)) = (ctx.instrument(&self.instrument), ctx.book(&self.instrument)) else { return };
        let Some(price) = (if side == Side::Buy { book.asks.first() } else { book.bids.first() }).map(|l| l.price) else { return };
        let d = sign(side);
        let beyond = extreme * (Decimal::ONE - d * self.rules.stop_offset);
        let closest = price * (Decimal::ONE - d * self.rules.min_risk);
        let level = toward_loss(meta, side, if side == Side::Buy { beyond.min(closest) } else { beyond.max(closest) });
        if (price - level) * d > price * self.rules.max_risk {
            ctx.log(format!("no entry: stop {level} is too far from {price}"));
            return;
        }
        let lot_value = meta.notional(Decimal::ONE, price);
        let qty = self.rules.order_usd.checked_div(lot_value).map_or(Decimal::ZERO, |q| meta.floor_qty(q));
        if meta.floor_qty(qty / dec!(3)).is_zero() {
            ctx.log("no entry: order_usd is below three lots");
            return;
        }
        let order = NewOrder { reduce_only: false, ..self.order(side, qty, OrderKind::Market, Tif::Ioc) };
        self.trade = Some(Trade::new(side, Some(ctx.submit(order)), qty, level));
    }

    /// Follows the price with the stop.
    fn follow(&mut self, price: Decimal, bar_closed: bool, ctx: &mut Ctx<'_>) {
        let Some(meta) = ctx.instrument(&self.instrument) else { return };
        let Some(t) = self.trade.as_mut().filter(|t| t.entry.is_none() && !t.closing) else { return };
        let d = sign(t.side);
        if (price - t.best) * d > Decimal::ZERO {
            t.best = price;
        }
        let before = t.level;
        if (price - t.break_even * (Decimal::ONE + d * self.rules.stop_offset)) * d >= Decimal::ZERO {
            t.tighten(t.break_even);
        }
        if bar_closed && t.targets.iter().all(|x| x.left.is_zero()) {
            t.tighten(toward_loss(meta, t.side, t.best - d * t.risk * self.rules.trail_r));
        }
        if t.level != before {
            self.manage(ctx);
        }
    }

    /// Sends whatever the trade misses: the stop, its replacement, targets, or
    /// the closing order. Ends the trade once the position is flat.
    fn manage(&mut self, ctx: &mut Ctx<'_>) {
        let held = ctx.position_qty(&self.instrument);
        if held.is_zero() {
            if self.trade.as_ref().is_some_and(|t| t.entry.is_none()) {
                self.trade = None;
                ctx.cancel_all(Some(self.instrument.clone()));
            }
            return;
        }
        let mut t = self.trade.take().unwrap_or_else(|| {
            // A position nobody knows about, e.g. after a restart without a snapshot.
            let side = if held > Decimal::ZERO { Side::Buy } else { Side::Sell };
            Trade { closing: true, ..Trade::new(side, None, held.abs(), Decimal::ZERO) }
        });
        let out = t.side.opposite();
        if t.closing {
            if t.exit.is_none() {
                t.exit = Some(ctx.submit(self.order(out, held.abs(), OrderKind::Market, Tif::Ioc)));
            }
            self.trade = Some(t);
            return;
        }
        if t.stop.is_none() {
            t.stop = t.next.take();
        }
        if t.next.is_none() && t.stop.as_ref().is_none_or(|s| s.trigger != t.level) {
            let id = ctx.submit(self.order(out, t.ordered, OrderKind::StopMarket { trigger: t.level }, Tif::Gtc));
            let slot = if t.stop.is_none() { &mut t.stop } else { &mut t.next };
            *slot = Some(Stop { id, trigger: t.level });
        }
        if t.entry.is_none() && ctx.book(&self.instrument).is_some() {
            for x in t.targets.iter_mut().filter(|x| x.id.is_none() && !x.left.is_zero()) {
                x.id = Some(ctx.submit(self.order(out, x.left, OrderKind::Limit { price: x.price }, Tif::Gtc)));
            }
        }
        self.trade = Some(t);
    }

    fn on_market(&mut self, ev: &MdEvent, ctx: &mut Ctx<'_>) {
        if let Some(signal) = self.pending.take() {
            self.enter(signal, ctx);
        }
        match &ev.payload {
            MdPayload::Trade(print) => {
                let Some(meta) = ctx.instrument(&self.instrument) else { return };
                let p =
                    Print { ts: ev.ts_exchange.timestamp_millis(), price: print.price, qty: print.qty, buy: print.aggressor == Side::Buy };
                let (closed, signal) = self.flow.on_print(&p, meta, &self.rules);
                if let Some(s) = signal.filter(|_| self.trade.is_none()) {
                    ctx.log(format!("cvd divergence: {:?} at {}, cvd change {:.3} of volume", s.side, s.extreme, s.share));
                    self.pending = Some(s);
                }
                self.follow(p.price, closed, ctx);
            }
            MdPayload::Gap(gap) if gap.stream == Stream::Trades => self.drop_flow(),
            _ => {}
        }
    }

    fn drop_flow(&mut self) {
        self.flow = Flow::default();
        self.pending = None;
    }

    fn on_exec(&mut self, ev: &ExecEvent, ctx: &mut Ctx<'_>) {
        let (Some(t), Some(meta)) = (self.trade.as_mut(), ctx.instrument(&self.instrument)) else { return };
        let id = ev.client_id.as_str();
        let is = |s: &Option<Stop>| s.as_ref().is_some_and(|s| s.id == id);
        let done = match &ev.kind {
            ExecKind::Fill(f) => f.remaining.is_zero(),
            ExecKind::Cancelled { .. } | ExecKind::Reject { .. } => true,
            ExecKind::Ack | ExecKind::Triggered { .. } => false,
        };
        if t.entry.as_deref() == Some(id) {
            if let ExecKind::Fill(f) = &ev.kind {
                t.filled += f.qty;
                t.notional += meta.notional(f.qty, f.price);
                t.fee += f.fee;
            }
            if done {
                t.entry = None;
                if !t.filled.is_zero() {
                    t.opened(meta, &self.rules);
                }
            }
        } else if is(&t.stop) || is(&t.next) {
            match &ev.kind {
                // The replacement is armed: the old stop may go.
                ExecKind::Ack if is(&t.next) => {
                    if let Some(old) = std::mem::replace(&mut t.stop, t.next.take()) {
                        ctx.cancel(old.id);
                    }
                }
                // Rejected: the price is already beyond the stop.
                ExecKind::Triggered { .. } | ExecKind::Reject { .. } => t.closing = true,
                _ => {}
            }
            if done {
                t.forget(id);
            }
        } else {
            if let ExecKind::Fill(f) = &ev.kind {
                if let Some(x) = t.targets.iter_mut().find(|x| x.id.as_deref() == Some(id)) {
                    x.left = f.remaining;
                }
            }
            if done {
                t.forget(id);
            }
            if matches!(ev.kind, ExecKind::Reject { .. } | ExecKind::Cancelled { .. }) && !ctx.position_qty(&self.instrument).is_zero() {
                // Not at once: the reason may still hold.
                ctx.set_timer(RETRY, ctx.now() + Duration::seconds(RETRY_SECS));
                return;
            }
        }
        self.manage(ctx);
    }

    fn on_refused(&mut self, id: &str, ctx: &mut Ctx<'_>) {
        let Some(t) = self.trade.as_mut() else { return };
        if t.entry.as_deref() == Some(id) {
            self.trade = None;
            return;
        }
        t.forget(id);
        ctx.set_timer(RETRY, ctx.now() + Duration::seconds(RETRY_SECS));
    }

    /// The runtime is cancelling every order sent before this moment. New stops
    /// go out now, so that they are armed when the old ones are gone.
    fn on_stale(&mut self, ctx: &mut Ctx<'_>) {
        self.drop_flow();
        if let Some(t) = self.trade.as_mut() {
            for o in ctx.open_orders().filter(|o| o.created_at < ctx.now()) {
                for slot in [&mut t.stop, &mut t.next] {
                    if slot.as_ref().is_some_and(|s| s.id == o.req.client_id) {
                        *slot = None;
                    }
                }
            }
        }
        self.manage(ctx);
    }
}

impl Strategy for CvdDiv {
    fn meta(&self) -> StrategyMeta {
        meta()
    }

    fn subscriptions(&self) -> Vec<Subscription> {
        vec![Subscription { instruments: vec![self.instrument.clone()], streams: vec![Stream::Book, Stream::Trades] }]
    }

    fn on_start(&mut self, ctx: &mut Ctx<'_>) {
        // A restored trade: forget the orders that did not survive the restart.
        if let Some(t) = self.trade.as_mut() {
            let gone = |id: &str| !ctx.open_orders().any(|o| o.req.client_id == id);
            if t.entry.take().is_some() {
                t.closing = true; // its fills are unknown
            }
            let stops = [&t.stop, &t.next].into_iter().flatten().map(|s| s.id.clone());
            let others = t.targets.iter().filter_map(|x| x.id.clone()).chain(t.exit.clone());
            for id in stops.chain(others).filter(|id| gone(id)).collect::<Vec<_>>() {
                t.forget(&id);
            }
        }
        self.manage(ctx);
    }

    fn on_event(&mut self, ev: &Event, ctx: &mut Ctx<'_>) {
        match ev {
            Event::Market(e) if e.instrument == self.instrument => self.on_market(e, ctx),
            Event::Exec(e) => self.on_exec(e, ctx),
            Event::Refused { client_id, .. } => self.on_refused(client_id, ctx),
            Event::Timer(RETRY) | Event::Fresh(_) => self.manage(ctx),
            Event::Stale(_) => self.on_stale(ctx),
            _ => {}
        }
    }

    fn on_stop(&mut self, _ctx: &mut Ctx<'_>) {}

    fn snapshot(&self) -> Value {
        let price = |s: &Swings| s.level.map(|l| l.price);
        json!({
            "trade": self.trade,
            "cvd": self.flow.cvd.output(),
            "level_low": price(&self.flow.lows),
            "level_high": price(&self.flow.highs).map(|p| -p),
        })
    }

    /// Takes the trade only. Prints were missed since the snapshot, so bars and
    /// levels start anew.
    fn restore(&mut self, snapshot: &Value) -> Result<(), String> {
        #[derive(Deserialize)]
        struct Saved {
            trade: Option<Trade>,
        }
        self.trade = Saved::deserialize(snapshot).map_err(|e| e.to_string())?.trade;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::indicators::footprint::{BarSpec, Footprint, FootprintCfg};
    use crate::platform::runtime::core::{build_account, Input, InputKind, InstanceCore, State, StepOut};
    use crate::platform::runtime::testkit::{self, book, btc, drive, input, trade};
    use crate::platform::strategies::registry;
    use shared_core::market::{Execution, OrderRequest, OrderStatus, OrderView, StreamGap};

    /// Default parameters except for `params`, started at 0 ms.
    fn started_at(order_ms: u32, cancel_ms: u32, params: &[(&str, &str)]) -> InstanceCore {
        let mut config = cfg(order_ms, params);
        config.latency.values_mut().for_each(|l| l.cancel_ms = cancel_ms);
        let account = build_account(&config, &[testkit::instrument()], testkit::schedules(), testkit::t(0)).unwrap();
        let mut c = InstanceCore::new(&config, account, registry::build(&config).unwrap(), 1, testkit::t(0)).unwrap();
        drive(&mut c, input(0, InputKind::Start { warmup: false }));
        c
    }

    fn started_with(latency_ms: u32, params: &[(&str, &str)]) -> InstanceCore {
        started_at(latency_ms, latency_ms, params)
    }

    fn started(latency_ms: u32) -> InstanceCore {
        started_with(latency_ms, &[])
    }

    fn cfg(latency_ms: u32, params: &[(&str, &str)]) -> InstanceCfg {
        let mut c = testkit::cfg(latency_ms);
        c.strategy = "cvd_div".into();
        c.params.extend(params.iter().map(|(k, v)| ((*k).to_owned(), json!(v))));
        c
    }

    /// Prints one quote unit (1 bps) apart, 100 ms each; the book moves first.
    struct Tape {
        mirrored: bool,
        ms: i64,
        price: Decimal,
        inputs: Vec<Input>,
    }

    impl Tape {
        fn new(mirrored: bool, price: Decimal) -> Self {
            Self { mirrored, ms: 1_000, price, inputs: Vec::new() }
        }

        /// Walks to `price`: falling prints are sells, rising ones buys.
        fn to(mut self, price: Decimal, qty: Decimal) -> Self {
            while self.price != price {
                let up = price > self.price;
                self.price += if up { Decimal::ONE } else { Decimal::NEGATIVE_ONE };
                let (p, buy) = if self.mirrored { (dec!(20000) - self.price, !up) } else { (self.price, up) };
                self.ms += 100;
                self.inputs.push(book(self.ms, p - dec!(0.1), p + dec!(0.1)));
                self.inputs.push(trade(self.ms, p, qty, if buy { Side::Buy } else { Side::Sell }));
            }
            self
        }

        /// Feeds what was not fed yet and goes on from here.
        fn feed(&mut self, core: &mut InstanceCore) -> Vec<StepOut> {
            std::mem::take(&mut self.inputs).into_iter().map(|i| drive(core, i)).collect()
        }
    }

    /// Low at 10000, bounce to 10040, back to 10002 and up to 10009. `sold` is
    /// the size of each sell on the way back: 1 = as much as the bounce bought.
    fn setup(mirrored: bool, sold: Decimal) -> Tape {
        Tape::new(mirrored, dec!(10031)).to(dec!(10000), dec!(1)).to(dec!(10040), dec!(0.9)).to(dec!(10002), sold).to(dec!(10009), dec!(0.1))
    }

    fn intents(outs: &[StepOut]) -> Vec<OrderRequest> {
        outs.iter().flat_map(|o| o.intents.clone()).collect()
    }

    fn signals(outs: &[StepOut]) -> usize {
        outs.iter().flat_map(|o| &o.log).filter(|r| r.line.contains("cvd divergence")).count()
    }

    fn position(core: &InstanceCore) -> Decimal {
        core.account().exec().position(&btc()).qty
    }

    fn open_orders(core: &InstanceCore) -> Vec<OrderView> {
        core.account().exec().open_orders()
    }

    /// Triggers of the reduce-only stops that cover the position. A stop on its
    /// way to the venue covers nothing.
    fn stops(core: &InstanceCore) -> Vec<Decimal> {
        let held = position(core);
        let covers = |r: &OrderRequest| r.reduce_only && r.qty >= held.abs() && (r.side == Side::Sell) == (held > Decimal::ZERO);
        let trigger = |r: &OrderRequest| if let OrderKind::StopMarket { trigger } = r.kind { Some(trigger) } else { None };
        let armed = open_orders(core).into_iter().filter(|o| o.status != OrderStatus::Pending).map(|o| o.req);
        armed.filter(covers).filter_map(|r| trigger(&r)).collect()
    }

    #[test]
    fn should_buy_the_second_low_with_a_stop_and_two_targets() {
        let mut c = started(0);
        let orders = intents(&setup(false, dec!(2)).feed(&mut c));
        let [entry, stop, first, second] = orders.as_slice() else { panic!("{orders:?}") };
        assert_eq!((entry.side, entry.kind, entry.reduce_only), (Side::Buy, OrderKind::Market, false));
        // 900 / 10009.1 = 0.0899 -> 0.089; thirds 0.029 + 0.029 + 0.031.
        assert_eq!(entry.qty, dec!(0.089));
        // 2 bps under the lower low.
        assert_eq!((stop.side, stop.kind, stop.reduce_only), (Side::Sell, OrderKind::StopMarket { trigger: dec!(9998) }, true));
        // 10009.1 * 1.003 and 10009.1 + 3 * 11.1, rounded up to the tick.
        assert_eq!((first.side, first.kind, first.reduce_only), (Side::Sell, OrderKind::Limit { price: dec!(10039.2) }, true));
        assert_eq!((second.side, second.kind, second.reduce_only), (Side::Sell, OrderKind::Limit { price: dec!(10042.4) }, true));
        assert_eq!((first.qty, second.qty, position(&c)), (dec!(0.029), dec!(0.029), dec!(0.089)));
    }

    #[test]
    fn should_sell_the_mirrored_second_high() {
        let mut c = started(0);
        let orders = intents(&setup(true, dec!(2)).feed(&mut c));
        let [entry, stop, first, second] = orders.as_slice() else { panic!("{orders:?}") };
        assert_eq!((entry.side, entry.kind), (Side::Sell, OrderKind::Market));
        assert!(position(&c) < Decimal::ZERO);
        // 2 bps over the higher high.
        assert_eq!((stop.side, stop.kind), (Side::Buy, OrderKind::StopMarket { trigger: dec!(10002) }));
        let avg = c.account().exec().position(&btc()).avg_entry;
        for target in [first, second] {
            let OrderKind::Limit { price } = target.kind else { panic!("{target:?}") };
            assert!(target.side == Side::Buy && target.reduce_only && price < avg, "{target:?}");
        }
    }

    #[test]
    fn should_enter_on_the_event_after_the_signal() {
        let mut c = started(0);
        let mut tape = setup(false, dec!(2));
        let inputs = tape.inputs.clone();
        let outs = tape.feed(&mut c);
        let signal = outs.iter().position(|o| o.log.iter().any(|r| r.line.contains("cvd divergence"))).expect("signal");
        // The bar with the low at 10002 is closed by the print at 10008.
        assert!(matches!(&inputs[signal].kind, InputKind::Market(MdEvent { payload: MdPayload::Trade(t), .. }) if t.price == dec!(10008)));
        assert_eq!(outs.iter().position(|o| !o.intents.is_empty()), Some(signal + 1));
    }

    #[test]
    fn should_stay_out_without_divergence() {
        for mirrored in [false, true] {
            // 36 bought on the bounce, 38 sold on the way back: 3 % of the volume.
            let mut c = started(0);
            assert!(intents(&setup(mirrored, dec!(1)).to(dec!(10030), dec!(1)).feed(&mut c)).is_empty(), "{mirrored}");
        }
    }

    #[test]
    fn should_stay_out_when_the_level_breaks_or_was_no_level() {
        let start = || Tape::new(false, dec!(10031)).to(dec!(10000), dec!(1));
        // Straight through the old low, then up again.
        let broken = start().to(dec!(10040), dec!(0.9)).to(dec!(9985), dec!(2)).to(dec!(10015), dec!(0.1));
        // A bounce of 12 bps does not make a level.
        let shallow = start().to(dec!(10012), dec!(0.9)).to(dec!(10002), dec!(5)).to(dec!(10015), dec!(0.1));
        // Turns 5 bps above the old low.
        let early = start().to(dec!(10040), dec!(0.9)).to(dec!(10005), dec!(2)).to(dec!(10015), dec!(0.1));
        for (name, mut tape) in [("broken", broken), ("shallow", shallow), ("early", early)] {
            assert!(intents(&tape.feed(&mut started(0))).is_empty(), "{name}");
        }
    }

    #[test]
    fn should_give_one_signal_per_level() {
        // The stop is too far, so no trade hides a second signal.
        let mut tape = setup(false, dec!(2)).to(dec!(10002), dec!(2)).to(dec!(10009), dec!(0.1));
        assert_eq!(signals(&tape.feed(&mut started_with(0, &[("max_risk_bps", "11")]))), 1);
    }

    #[test]
    fn should_keep_the_stop_at_least_the_minimum_risk_away() {
        // 15 bps from the ask at 10009.1 and from the bid at 9991.9; the extremes are closer.
        // (Under 10000 a range bar is 4.9 high, so the short signal comes one print earlier.)
        for (mirrored, trigger) in [(false, dec!(9994.0)), (true, dec!(10006.9))] {
            let mut c = started_with(0, &[("min_risk_bps", "15")]);
            setup(mirrored, dec!(2)).feed(&mut c);
            assert_eq!(stops(&c), [trigger]);
        }
    }

    #[test]
    fn should_always_hold_a_stop_after_the_entry() {
        // Cancels may be faster than orders: the old stop must wait for the new one.
        for (order_ms, cancel_ms, mirrored) in [(0, 0, false), (50, 50, false), (50, 50, true), (250, 250, true), (250, 0, false)] {
            let name = format!("{order_ms} {cancel_ms} {mirrored}");
            let mut c = started_at(order_ms, cancel_ms, &[]);
            let (mut covered, mut from) = (0, None);
            for i in setup(mirrored, dec!(2)).to(dec!(10060), dec!(0.1)).to(dec!(10020), dec!(1)).inputs {
                drive(&mut c, i);
                // The venue takes no reduce-only stop before the fill, so the first one travels `order_ms`.
                if !position(&c).is_zero() && c.now() >= *from.get_or_insert(c.now() + Duration::milliseconds(order_ms.into())) {
                    covered += 1;
                    assert!(!stops(&c).is_empty(), "{name}: naked at {}", c.now());
                }
            }
            assert!(covered > 20, "{name}: {covered}");
            assert!(position(&c).is_zero() && open_orders(&c).is_empty(), "{name}");
            assert_eq!(*c.state(), State::Running);
        }
    }

    #[test]
    fn should_move_the_stop_to_break_even_after_fees_then_trail_the_rest() {
        let mut c = started(0);
        let mut tape = setup(false, dec!(2));
        tape.feed(&mut c);
        assert_eq!(stops(&c), [dec!(9998)]);
        // 10009.1 * 1.0005 / 0.9995 = 10019.2; the price must be 2 bps beyond it.
        tape = tape.to(dec!(10021), dec!(0.01));
        tape.feed(&mut c);
        assert_eq!(stops(&c), [dec!(9998)]);
        tape = tape.to(dec!(10022), dec!(0.01));
        tape.feed(&mut c);
        assert_eq!(stops(&c), [dec!(10019.2)]);
        // Both targets fill; then 2 R = 22.2 behind the best price, at each bar close.
        tape = tape.to(dec!(10080), dec!(0.5)).to(dec!(10070), dec!(0.5));
        tape.feed(&mut c);
        assert_eq!(position(&c), dec!(0.031), "two thirds are out");
        assert_eq!(stops(&c), [dec!(10057.8)]);
        // It stays there on the way back and closes the rest.
        tape = tape.to(dec!(10058), dec!(0.5));
        tape.feed(&mut c);
        assert_eq!(stops(&c), [dec!(10057.8)]);
        tape = tape.to(dec!(10050), dec!(0.5));
        tape.feed(&mut c);
        let p = c.account().exec().position(&btc());
        assert!(p.qty.is_zero() && p.realized > p.fees, "{p:?}");
        assert!(open_orders(&c).is_empty());
    }

    #[test]
    fn should_not_trail_before_both_targets_are_filled() {
        let mut c = started_with(0, &[("trail_r", "1"), ("tp2_r", "4")]);
        setup(false, dec!(2)).to(dec!(10050), dec!(0.5)).feed(&mut c);
        // The first target is done, the second waits at 10053.5. 1 R = 11.1 behind 10050 would be 10038.9.
        assert_eq!((position(&c), stops(&c)), (dec!(0.060), vec![dec!(10019.2)]));
    }

    #[test]
    fn should_lose_next_to_nothing_at_the_break_even_stop() {
        let mut c = started(0);
        setup(false, dec!(2)).to(dec!(10024), dec!(0.01)).to(dec!(10010), dec!(0.01)).feed(&mut c);
        let p = c.account().exec().position(&btc());
        assert!(p.qty.is_zero());
        // The stop is a market order: it fills a little under its trigger.
        assert!(p.realized - p.fees > dec!(-0.1), "{p:?}");
    }

    #[test]
    fn should_split_the_position_in_thirds_of_whole_lots() {
        for (usd, total, third) in [("900", dec!(0.089), dec!(0.029)), ("1000", dec!(0.099), dec!(0.033)), ("31", dec!(0.003), dec!(0.001))] {
            let mut c = started_with(0, &[("order_usd", usd)]);
            let mut tape = setup(false, dec!(2));
            let orders = intents(&tape.feed(&mut c));
            assert_eq!(orders.iter().map(|o| o.qty).collect::<Vec<_>>(), [total, total, third, third], "{usd}");
            tape.to(dec!(10050), dec!(1)).feed(&mut c);
            assert_eq!(position(&c), total - third - third, "{usd}: the rest is everything else");
        }
        let mut c = started_with(0, &[("order_usd", "25")]);
        assert!(intents(&setup(false, dec!(2)).feed(&mut c)).is_empty(), "two lots have no thirds");
    }

    #[test]
    fn should_keep_a_partly_filled_target_at_its_rest() {
        let mut c = started(0);
        setup(false, dec!(2)).to(dec!(10039), dec!(0.01)).to(dec!(10040), dec!(0.01)).feed(&mut c);
        assert_eq!(position(&c), dec!(0.079));
        assert_eq!(c.snapshot().unwrap()["trade"]["targets"][0]["left"], "0.019");
        assert_eq!(stops(&c).len(), 1);
    }

    #[test]
    fn should_replace_the_stop_the_runtime_cancels_on_stale_data() {
        for latency_ms in [0, 50] {
            let mut c = started(latency_ms);
            let mut tape = setup(false, dec!(2)).to(dec!(10012), dec!(0.01));
            tape.feed(&mut c);
            assert_eq!(stops(&c), [dec!(9998)]);
            for (ms, kind) in [
                (10, InputKind::Stale { instrument: btc(), reason: "test".into() }),
                (60, InputKind::Tick),
                (70, InputKind::Tick),
            ] {
                drive(&mut c, input(tape.ms + ms, kind));
                assert!(!stops(&c).is_empty(), "{latency_ms}: naked after {ms} ms");
            }
            assert_eq!(open_orders(&c).len(), 1, "{latency_ms}: targets wait for data");
            drive(&mut c, book(tape.ms + 1_200, dec!(10011.9), dec!(10012.1)));
            assert_eq!((stops(&c), open_orders(&c).len()), (vec![dec!(9998)], 3), "{latency_ms}");
        }
    }

    #[test]
    fn should_close_at_market_when_the_stop_is_already_passed() {
        let passed_before_the_fill = [dec!(10005), dec!(9997), dec!(9990), dec!(9985), dec!(9985)];
        let passed_while_the_stop_travels = [dec!(10005), dec!(10001), dec!(9999), dec!(9990), dec!(9985)];
        // The entry fills at 300 ms. Filled beyond the stop: out at once; else when
        // the venue refuses the stop because it would trigger immediately.
        for (prices, exit_ms) in [(passed_before_the_fill, 300), (passed_while_the_stop_travels, 600)] {
            let mut c = started(250);
            let mut tape = setup(false, dec!(2));
            tape.feed(&mut c);
            let mut exits = Vec::new();
            for (ms, p) in (100..).step_by(100).zip(prices.into_iter().chain([dec!(9985); 8])) {
                let at = tape.ms + ms;
                for i in [book(at, p - dec!(0.1), p + dec!(0.1)), trade(at, p, dec!(1), Side::Sell)] {
                    let sent = drive(&mut c, i).intents;
                    exits.extend(sent.iter().filter(|o| o.reduce_only && o.kind == OrderKind::Market).map(|_| ms));
                }
            }
            let p = c.account().exec().position(&btc());
            assert!(p.qty.is_zero() && p.fees > Decimal::ZERO, "{p:?}");
            assert!(open_orders(&c).is_empty());
            assert_eq!(exits, [exit_ms]);
        }
    }

    #[test]
    fn should_not_compare_extremes_across_a_gap() {
        let top = |i: &Input| matches!(&i.kind, InputKind::Market(MdEvent { payload: MdPayload::Trade(t), .. }) if t.price == dec!(10040));
        // Without a book the instrument is stale already and the runtime does not say so again.
        for with_book in [true, false] {
            let mut tape = setup(false, dec!(2));
            let after = tape.inputs.split_off(tape.inputs.iter().position(top).unwrap() + 1);
            tape.inputs.retain(|i| with_book || matches!(&i.kind, InputKind::Market(MdEvent { payload: MdPayload::Trade(_), .. })));
            let ms = (after[0].at - testkit::t(0)).num_milliseconds();
            for gap in [false, true] {
                let mut tape = Tape { inputs: tape.inputs.clone(), ..Tape::new(false, tape.price) };
                tape.inputs.extend(gap.then(|| testkit::market(ms, MdPayload::Gap(StreamGap { stream: Stream::Trades, reason: "test".into() }))));
                tape.inputs.extend(after.clone());
                assert_eq!(signals(&tape.feed(&mut started(0))), usize::from(!gap), "{with_book}");
            }
        }
    }

    #[test]
    fn should_not_enter_while_locked() {
        let mut c = started(0);
        drive(&mut c, input(1, InputKind::Kill { on: true, reason: "test".into() }));
        assert!(intents(&setup(false, dec!(2)).feed(&mut c)).is_empty());
    }

    #[test]
    fn should_not_enter_when_the_stop_would_be_too_far() {
        // 9998 is 11.1 bps under the ask at 10009.1.
        let mut c = started_with(0, &[("max_risk_bps", "11")]);
        assert!(intents(&setup(false, dec!(2)).feed(&mut c)).is_empty());
    }

    fn full() -> Tape {
        setup(false, dec!(2)).to(dec!(10080), dec!(0.5)).to(dec!(10000), dec!(1)).to(dec!(10050), dec!(0.5))
    }

    #[test]
    fn should_give_the_same_digest_twice() {
        let digest = || {
            let mut c = started(50);
            full().feed(&mut c);
            c.digest()
        };
        assert_eq!(digest(), digest());
    }

    #[test]
    fn should_not_change_past_decisions_when_the_future_is_cut() {
        let all = full().feed(&mut started(50));
        assert!(intents(&all).len() > 5);
        for cut in (1..all.len()).step_by(17) {
            let mut tape = full();
            tape.inputs.truncate(cut);
            assert_eq!(tape.feed(&mut started(50)), all[..cut], "{cut}");
        }
    }

    #[test]
    fn should_guard_a_restored_trade_and_close_an_unknown_position() {
        let mut c = started(0);
        let mut tape = setup(false, dec!(2));
        tape.feed(&mut c);
        let snapshot = c.snapshot().unwrap();
        let restart = |snapshot: Option<&Value>, held: bool| {
            let config = testkit::cfg(0);
            let mut account = build_account(&config, &[testkit::instrument()], testkit::schedules(), c.now()).unwrap();
            if held {
                account.exec_mut().restore_position(c.account().exec().position(&btc()));
            }
            let mut new = InstanceCore::new(&config, account, registry::build(&cfg(0, &[])).unwrap(), 2, c.now()).unwrap();
            if let Some(s) = snapshot {
                new.restore_strategy(s).unwrap();
                assert_eq!(new.snapshot().unwrap()["trade"], s["trade"]);
            }
            drive(&mut new, input(tape.ms + 10, InputKind::Start { warmup: false }));
            new
        };

        let mut kept = restart(Some(&snapshot), true);
        assert_eq!(stops(&kept), [dec!(9998)], "before any data");
        drive(&mut kept, book(tape.ms + 20, dec!(10008.9), dec!(10009.1)));
        assert_eq!(open_orders(&kept).len(), 3);

        let flat = restart(Some(&snapshot), false);
        assert!(flat.snapshot().unwrap()["trade"].is_null() && open_orders(&flat).is_empty());

        let mut unknown = restart(None, true);
        drive(&mut unknown, book(tape.ms + 20, dec!(10008.9), dec!(10009.1)));
        drive(&mut unknown, input(tape.ms + 1_100, InputKind::Tick));
        assert!(position(&unknown).is_zero());

        assert!(c.restore_strategy(&json!({"trade": 5})).is_err());
    }

    /// The entry was on its way when the host died: no fill of it will ever be
    /// told. Whatever it bought is closed, and then the strategy trades on.
    #[test]
    fn should_not_wait_for_an_entry_that_a_crash_lost() {
        let mut c = started(50);
        let mut tape = setup(false, dec!(2));
        let entered = |c: &InstanceCore| c.snapshot().unwrap()["trade"]["entry"].is_object() || c.snapshot().unwrap()["trade"]["entry"].is_string();
        for i in std::mem::take(&mut tape.inputs) {
            drive(&mut c, i);
            if entered(&c) {
                break;
            }
        }
        let snapshot = c.snapshot().unwrap();
        assert!(entered(&c), "{snapshot}");
        for held in [dec!(0), dec!(0.5)] {
            let config = testkit::cfg(50);
            let mut account = build_account(&config, &[testkit::instrument()], testkit::schedules(), c.now()).unwrap();
            let position = shared_core::market::Position { qty: held, avg_entry: dec!(10009), ..shared_core::market::Position::flat(btc(), Decimal::ONE) };
            account.exec_mut().restore_position(position);
            let mut new = InstanceCore::new(&config, account, registry::build(&cfg(50, &[])).unwrap(), 2, c.now()).unwrap();
            new.restore_strategy(&snapshot).unwrap();
            drive(&mut new, input(tape.ms + 10, InputKind::Start { warmup: false }));
            for ms in [20, 1_100, 2_200] {
                drive(&mut new, book(tape.ms + ms, dec!(10008.9), dec!(10009.1)));
            }
            assert!(new.account().exec().position(&btc()).qty.is_zero() && open_orders(&new).is_empty(), "held {held}");
            assert!(new.snapshot().unwrap()["trade"].is_null(), "held {held}: {}", new.snapshot().unwrap());
        }
    }

    #[test]
    fn should_build_the_same_bars_as_the_footprint() {
        let meta = testkit::instrument();
        let rules = Rules::new(&Params::validate(&super::meta().params, &serde_json::Map::new()).unwrap()).unwrap();
        // 5 bps of 10000..10019 is 5.0 everywhere.
        let mut footprint = Footprint::new(FootprintCfg::new(BarSpec::Range { range: dec!(5) }, dec!(1)));
        let (mut flow, mut ours) = (Flow::default(), Vec::new());
        for i in 0..500_i64 {
            let p = Print { ts: i, price: Decimal::from(10_000 + (i * i * 7 + i) % 20), qty: Decimal::from(i % 5 + 1), buy: i % 3 == 0 };
            let before = flow.bar;
            footprint.on_print(&p);
            if flow.on_print(&p, &meta, &rules).0 {
                ours.extend(before);
            }
        }
        let bars = footprint.into_bars();
        assert!(ours.len() > 50 && ours.len() + 1 == bars.len(), "{} {}", ours.len(), bars.len());
        for (a, b) in ours.iter().zip(&bars) {
            assert_eq!((a.low.price, a.high.price), (b.low, b.high));
        }
    }

    #[test]
    fn should_refuse_params_that_contradict_each_other() {
        for (name, value) in [("bounce_bps", "8"), ("min_risk_bps", "21"), ("max_risk_bps", "26"), ("tp1_bps", "81"), ("order_usd", "1001")] {
            let err = registry::build(&cfg(0, &[(name, value)])).err().expect("refused");
            assert_eq!(err.field, format!("params.{name}"));
        }
    }

    #[test]
    fn should_build_the_committed_instance() {
        let c = InstanceCfg::from_yaml(include_str!("../../../../../config/strategies/cvd-btc.yaml")).unwrap();
        assert_eq!((c.id.as_str(), c.instruments.as_slice()), ("cvd-btc", [btc()].as_slice()));
        assert!(registry::build(&c).is_ok());
    }
}
