//! OF-5 / H03: fade of an absorption cell at a wick end (owner setup `archive.md` D7, market entry).
//!
//! The Rust twin of the lab's event hypothesis H03 (`research/lab/hypotheses/H03.yaml`, `setups/h03.py`) for engine
//! parity (F4-13f): the same definitions as `research/lab/features/{footprint,absorption}.py`, so that a replay of
//! this plug-in and the Python event engine can be compared trade by trade (`research/lab/parity/compare_h03.py`).
//!
//! Long side (sellers absorbed at a lower wick); the short side is its mirror image:
//! 1. Prints (exchange time; a late print stays in the bar it arrived in) build epoch-aligned `bar_min` bars with a
//!    footprint of `bucket_bps` cells of the bar open (cells keep the order of their first print).
//! 2. A bar closes with the first print of the next slot. It is active when the data reaches back `volume_bars`
//!    slots and its volume >= `activity_x` x the average volume of those slots (an empty slot counts 0).
//! 3. A cell of the bar is an absorption when its volume >= `cluster_share` x the bar volume, `|(ask - bid) / volume|`
//!    at least `imbalance_min`, it is at most one and a half cells from the bar's low (high), its top is at or below the
//!    body's bottom (its bottom is above the body's top), the aggressors are the sellers (buyers), and no print after
//!    the cell's last print went beyond its outer edge. Of several cells the one with the most volume (the first on a
//!    tie) is taken; one signal per bar.
//! 4. Trade plan from the bar close `c` (the entry is a market order at the action print): stop = the cell's outer edge
//!    moved `stop_beyond_bps` out, risk = the distance of the stop from `c` as a fraction of `c` (zero when the stop is
//!    on the wrong side of `c`), at least `min_risk_bps`; a risk above `max_risk_bps` is no trade. Target = `c` +
//!    `target_r` risks. Size: `risk_usd` / risk, notional capped at `max_notional_usd`.
//! 5. Sell/buy at market at once; after the entry: a reduce-only stop-market at the stop and a reduce-only limit at the
//!    target, both for the filled size; after `time_exit_min` the rest is closed at market.
//!
//! Lost prints (a gap of the trades stream) drop the bars: they start anew. The limit entry variant of H03 is not
//! ported: parity covers the market entry sets only.

use std::collections::VecDeque;

use chrono::Duration;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_core::market::{
    ExecEvent, ExecKind, Instrument, InstrumentId, MdEvent, MdPayload, OrderKind, Stream, Subscription, Tif,
};
use shared_core::types::Side;

use crate::platform::indicators::{bucket, Print};
use crate::platform::runtime::{
    Category, Ctx, Event, FieldError, InstanceCfg, NewOrder, ParamKind, ParamSpec, Params, Strategy, StrategyMeta, TimerId,
};

/// Closes the trade at market.
const TIME_EXIT: TimerId = 1;
/// Looks again at orders that were refused.
const RETRY: TimerId = 2;
const RETRY_SECS: i64 = 1;
const BPS: Decimal = dec!(10000);
const MINUTE_MS: i64 = 60_000;
/// Slack of the "cell is above the body" test (the lab compares floats).
const BODY_SLACK: Decimal = dec!(0.000000000001);

/// Static description.
#[must_use]
pub fn meta() -> StrategyMeta {
    let dec = |name, min, max, default: &str, description| ParamSpec {
        name,
        kind: ParamKind::Decimal { min, max },
        default: Some(json!(default)),
        description,
    };
    let int = |name, min, max, default: i64, description| ParamSpec {
        name,
        kind: ParamKind::Int { min, max },
        default: Some(json!(default)),
        description,
    };
    StrategyMeta {
        name: "absorb",
        category: Category::OrderFlow,
        version: 1,
        description: "Fade of an absorption cell at a wick end, market entry (H03, engine parity).",
        params: vec![
            int("bar_min", 1, 240, 5, "Signal bar, minutes (epoch aligned)."),
            dec("bucket_bps", dec!(0.01), dec!(100), "2", "Footprint cell, bps of the bar open."),
            dec("cluster_share", dec!(0), dec!(1), "0.1", "The cell's volume / the bar's, at least."),
            dec("imbalance_min", dec!(0), dec!(1), "0.6", "The cell's |ask - bid| / volume, at least."),
            int("volume_bars", 1, 500, 12, "Bar slots of the activity average before the signal bar."),
            dec("activity_x", dec!(0), dec!(100), "1", "Bar volume / that average, at least."),
            dec("stop_beyond_bps", dec!(0), dec!(100), "2", "Stop beyond the cell's outer edge."),
            dec("min_risk_bps", dec!(0.1), dec!(1000), "10", "A nearer stop is moved out to this distance."),
            dec("max_risk_bps", dec!(0.1), dec!(1000), "50", "No trade when the stop is further away."),
            dec("target_r", dec!(0.1), dec!(100), "2", "Target distance in risks."),
            int("time_exit_min", 1, 10_000, 30, "The rest is closed at market this long after the entry."),
            dec("risk_usd", dec!(1), dec!(1000000), "160", "Loss at the stop, quote units; sets the size."),
            dec("max_notional_usd", dec!(1), dec!(10000000), "80000", "Position notional cap, quote units."),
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
        return Err(FieldError::new("instruments", "absorb trades exactly one"));
    };
    let rules = Rules::new(params)?;
    let fail = |name: &str, message: &str| Err(FieldError::new(format!("params.{name}"), message));
    if rules.min_risk > rules.max_risk {
        return fail("min_risk_bps", "must not be above max_risk_bps");
    }
    if rules.max_notional > cfg.limits.max_order_usd.min(cfg.limits.max_position_usd) {
        return fail("max_notional_usd", "must fit in limits.max_order_usd and limits.max_position_usd");
    }
    if rules.target_r * rules.max_risk > cfg.limits.collar_bps / BPS {
        return fail("max_risk_bps", "the target, target_r * max_risk_bps, must fit in limits.collar_bps");
    }
    Ok(Box::new(Absorb { instrument: instrument.clone(), flow: Flow::new(&rules), rules, trade: None }))
}

/// Parameters; everything given in bps is a fraction here, minutes are ms.
#[derive(Debug, Clone)]
struct Rules {
    bar_ms: i64,
    cell: Decimal,
    share: Decimal,
    imbalance: Decimal,
    volume_bars: i64,
    activity_x: Decimal,
    stop_beyond: Decimal,
    min_risk: Decimal,
    max_risk: Decimal,
    target_r: Decimal,
    time_exit_ms: i64,
    risk_usd: Decimal,
    max_notional: Decimal,
}

impl Rules {
    fn new(p: &Params) -> Result<Self, FieldError> {
        let bps = |name| p.decimal(name).map(|v| v / BPS);
        Ok(Self {
            bar_ms: p.int("bar_min")? * MINUTE_MS,
            cell: bps("bucket_bps")?,
            share: p.decimal("cluster_share")?,
            imbalance: p.decimal("imbalance_min")?,
            volume_bars: p.int("volume_bars")?,
            activity_x: p.decimal("activity_x")?,
            stop_beyond: bps("stop_beyond_bps")?,
            min_risk: bps("min_risk_bps")?,
            max_risk: bps("max_risk_bps")?,
            target_r: p.decimal("target_r")?,
            time_exit_ms: p.int("time_exit_min")? * MINUTE_MS,
            risk_usd: p.decimal("risk_usd")?,
            max_notional: p.decimal("max_notional_usd")?,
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

/// On the tick grid, rounded towards the loss of a `side` position.
fn toward_loss(meta: &Instrument, side: Side, price: Decimal) -> Decimal {
    match side {
        Side::Buy => meta.floor_price(price),
        Side::Sell => meta.ceil_price(price),
    }
}

// --- bars ------------------------------------------------------------------------

/// One footprint cell: its floor price, the volume of the sell aggressors (`bid`) and of the buy aggressors (`ask`),
/// and the index of its last print in the bar.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Cell {
    price: Decimal,
    bid: Decimal,
    ask: Decimal,
    last: usize,
}

impl Cell {
    fn volume(&self) -> Decimal {
        self.bid + self.ask
    }
}

/// A signal bar with its footprint (cells in the order of their first print) and its print prices.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Bar {
    open_ms: i64,
    open: Decimal,
    high: Decimal,
    low: Decimal,
    close: Decimal,
    step: Decimal,
    volume: Decimal,
    cells: Vec<Cell>,
    prices: Vec<Decimal>,
}

impl Bar {
    fn start(open_ms: i64, price: Decimal, cell: Decimal) -> Self {
        Self {
            open_ms,
            open: price,
            high: price,
            low: price,
            close: price,
            step: price * cell,
            volume: Decimal::ZERO,
            cells: Vec::new(),
            prices: Vec::new(),
        }
    }

    fn add(&mut self, price: Decimal, qty: Decimal, buy: bool) {
        self.high = self.high.max(price);
        self.low = self.low.min(price);
        self.close = price;
        self.volume += qty;
        let key = bucket(price, self.step);
        let at = self.cells.iter().position(|c| c.price == key).unwrap_or_else(|| {
            self.cells.push(Cell { price: key, bid: Decimal::ZERO, ask: Decimal::ZERO, last: 0 });
            self.cells.len() - 1
        });
        let c = &mut self.cells[at];
        if buy {
            c.ask += qty;
        } else {
            c.bid += qty;
        }
        c.last = self.prices.len();
        self.prices.push(price);
    }

    /// No print after the cell's last one went beyond its outer edge.
    fn held(&self, c: &Cell, low_wick: bool) -> bool {
        let later = &self.prices[c.last + 1..];
        if low_wick {
            later.iter().all(|&p| p >= c.price)
        } else {
            later.iter().all(|&p| p < c.price + self.step)
        }
    }

    /// The absorption of the bar, if any: (side, cell price) of the qualifying cell with the most volume.
    fn absorption(&self, rules: &Rules) -> Option<(Side, Decimal)> {
        let (lo_b, hi_b) = (bucket(self.low, self.step), bucket(self.high, self.step));
        let (body_lo, body_hi) = (self.open.min(self.close), self.open.max(self.close));
        let mut best: Option<(Side, &Cell)> = None;
        for c in &self.cells {
            let volume = c.volume();
            if volume < rules.share * self.volume {
                continue;
            }
            let imbalance = (c.ask - c.bid) / volume;
            if imbalance.abs() < rules.imbalance {
                continue;
            }
            let near_low = (c.price - lo_b).abs() < self.step * dec!(1.5) && c.price + self.step <= body_lo * (Decimal::ONE + BODY_SLACK);
            let near_high = (c.price - hi_b).abs() < self.step * dec!(1.5) && c.price > body_hi;
            let side = if near_low && imbalance < Decimal::ZERO {
                Side::Buy
            } else if near_high && imbalance > Decimal::ZERO {
                Side::Sell
            } else {
                continue;
            };
            if !self.held(c, side == Side::Buy) {
                continue;
            }
            if best.is_none_or(|(_, b)| volume > b.volume()) {
                best = Some((side, c));
            }
        }
        best.map(|(side, c)| (side, c.price))
    }
}

/// What to trade, decided on a closed signal bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Plan {
    side: Side,
    /// The absorption cell's floor price.
    level: Decimal,
    /// The bar close the plan is made from.
    reference: Decimal,
    stop: Decimal,
    target: Decimal,
    /// Base units.
    qty: Decimal,
}

/// Everything derived from prints.
#[derive(Debug, Clone)]
struct Flow {
    bar_ms: i64,
    cell: Decimal,
    /// Latest exchange time seen; a late print is stamped with it.
    last_ms: i64,
    bar: Option<Bar>,
    /// Open of the first signal bar since the start or the last gap.
    first_open: Option<i64>,
    /// (open, volume) of the closed signal bars still inside the volume window.
    past: VecDeque<(i64, Decimal)>,
}

impl Flow {
    fn new(rules: &Rules) -> Self {
        Self {
            bar_ms: rules.bar_ms,
            cell: rules.cell,
            last_ms: i64::MIN,
            bar: None,
            first_open: None,
            past: VecDeque::new(),
        }
    }

    /// Returns the plan of a signal bar that closed with this print.
    fn on_print(&mut self, p: &Print, rules: &Rules) -> Option<Plan> {
        self.last_ms = self.last_ms.max(p.ts);
        let open = self.last_ms.div_euclid(self.bar_ms) * self.bar_ms;
        let mut plan = None;
        if self.bar.as_ref().is_none_or(|b| b.open_ms != open) {
            if let Some(done) = self.bar.replace(Bar::start(open, p.price, self.cell)) {
                plan = self.on_bar(&done, rules);
                self.past.push_back((done.open_ms, done.volume));
            }
            self.first_open.get_or_insert(open);
            let start = open - rules.volume_bars * self.bar_ms;
            while self.past.front().is_some_and(|&(o, _)| o < start) {
                self.past.pop_front();
            }
        }
        if let Some(b) = self.bar.as_mut() {
            b.add(p.price, p.qty, p.buy);
        }
        plan
    }

    /// Average volume of the `volume_bars` slots before `bar`; `None` while the data does not reach back so far.
    fn average(&self, bar: &Bar, rules: &Rules) -> Option<Decimal> {
        let start = bar.open_ms - rules.volume_bars * self.bar_ms;
        if self.first_open.is_none_or(|f| f > start) {
            return None;
        }
        let sum: Decimal = self.past.iter().filter(|&&(o, _)| o >= start && o < bar.open_ms).map(|&(_, v)| v).sum();
        Some(sum / Decimal::from(rules.volume_bars))
    }

    fn on_bar(&self, bar: &Bar, rules: &Rules) -> Option<Plan> {
        let avg = self.average(bar, rules)?;
        if bar.volume <= Decimal::ZERO || bar.volume < rules.activity_x * avg {
            return None;
        }
        let (side, cell) = bar.absorption(rules)?;
        plan(side, cell, bar, rules)
    }
}

/// The trade of an absorption at `cell`, or `None` when its stop rule says no.
fn plan(side: Side, cell: Decimal, bar: &Bar, rules: &Rules) -> Option<Plan> {
    let d = sign(side);
    let c = bar.close;
    let outer = if side == Side::Buy { cell } else { cell + bar.step };
    let stop0 = outer * (Decimal::ONE - d * rules.stop_beyond);
    let raw = if (c - stop0) * d <= Decimal::ZERO { Decimal::ZERO } else { (c - stop0).abs() / c };
    let risk = raw.max(rules.min_risk);
    if risk > rules.max_risk {
        return None;
    }
    let notional = (rules.risk_usd / risk).min(rules.max_notional);
    Some(Plan {
        side,
        level: cell,
        reference: c,
        stop: c * (Decimal::ONE - d * risk),
        target: c + d * rules.target_r * risk * c,
        qty: notional / c,
    })
}

// --- trade -----------------------------------------------------------------------

/// One trade, from the entry order until the position is flat. The ids are those of unfinished orders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Trade {
    plan: Plan,
    entry: Option<String>,
    filled: Decimal,
    stop: Option<String>,
    target: Option<String>,
    exit: Option<String>,
    /// Give up: be flat as soon as possible.
    closing: bool,
}

impl Trade {
    const fn new(plan: Plan, entry: Option<String>) -> Self {
        Self { plan, entry, filled: Decimal::ZERO, stop: None, target: None, exit: None, closing: false }
    }

    /// Drops the id of a finished order that is not the entry.
    fn forget(&mut self, id: &str) {
        for slot in [&mut self.stop, &mut self.target, &mut self.exit] {
            if slot.as_deref() == Some(id) {
                *slot = None;
            }
        }
    }
}

struct Absorb {
    instrument: InstrumentId,
    rules: Rules,
    flow: Flow,
    trade: Option<Trade>,
}

impl Absorb {
    fn order(&self, side: Side, qty: Decimal, kind: OrderKind, tif: Tif) -> NewOrder {
        NewOrder { instrument: self.instrument.clone(), side, qty, kind, tif, reduce_only: true }
    }

    fn enter(&mut self, plan: Plan, ctx: &mut Ctx<'_>) {
        let busy = self.trade.is_some() || !ctx.position_qty(&self.instrument).is_zero() || ctx.open_orders().next().is_some();
        if busy || ctx.locked() {
            ctx.log("skipped: busy");
            return;
        }
        let (Some(meta), Some(_)) = (ctx.instrument(&self.instrument), ctx.book(&self.instrument)) else {
            ctx.log("skipped: no book");
            return;
        };
        let qty = meta.floor_qty(plan.qty / meta.contract_size);
        if qty.is_zero() || meta.min_notional.is_some_and(|m| meta.notional(qty, plan.reference) < m) {
            ctx.log("skipped: below one lot");
            return;
        }
        let order = NewOrder { reduce_only: false, ..self.order(plan.side, qty, OrderKind::Market, Tif::Ioc) };
        self.trade = Some(Trade::new(plan, Some(ctx.submit(order))));
    }

    /// Sends whatever the trade misses: the stop, the target, or the closing
    /// order. Ends the trade once the position is flat.
    fn manage(&mut self, ctx: &mut Ctx<'_>) {
        let held = ctx.position_qty(&self.instrument);
        if held.is_zero() {
            if self.trade.as_ref().is_some_and(|t| t.entry.is_none()) {
                self.trade = None;
                ctx.cancel_all(Some(self.instrument.clone()));
                ctx.cancel_timer(TIME_EXIT);
            }
            return;
        }
        let Some(meta) = ctx.instrument(&self.instrument) else { return };
        let mut t = self.trade.take().unwrap_or_else(|| {
            // A position nobody knows about, e.g. after a restart without a snapshot.
            let side = if held > Decimal::ZERO { Side::Buy } else { Side::Sell };
            let plan = Plan { side, level: Decimal::ZERO, reference: Decimal::ZERO, stop: Decimal::ZERO, target: Decimal::ZERO, qty: held.abs() };
            Trade { closing: true, ..Trade::new(plan, None) }
        });
        let out = t.plan.side.opposite();
        if t.closing {
            for id in [t.stop.take(), t.target.take()].into_iter().flatten() {
                ctx.cancel(id);
            }
            if t.exit.is_none() {
                t.exit = Some(ctx.submit(self.order(out, held.abs(), OrderKind::Market, Tif::Ioc)));
            }
        } else if t.entry.is_none() {
            if t.stop.is_none() {
                let trigger = toward_loss(meta, t.plan.side, t.plan.stop);
                t.stop = Some(ctx.submit(self.order(out, held.abs(), OrderKind::StopMarket { trigger }, Tif::Gtc)));
            }
            if t.target.is_none() && ctx.book(&self.instrument).is_some() {
                let price = toward_loss(meta, t.plan.side, t.plan.target);
                t.target = Some(ctx.submit(self.order(out, held.abs(), OrderKind::Limit { price }, Tif::Gtc)));
            }
        }
        self.trade = Some(t);
    }

    fn on_market(&mut self, ev: &MdEvent, ctx: &mut Ctx<'_>) {
        match &ev.payload {
            MdPayload::Trade(print) => {
                let p = Print {
                    ts: ev.ts_exchange.timestamp_millis(),
                    price: print.price,
                    qty: print.qty,
                    buy: print.aggressor == Side::Buy,
                };
                if let Some(plan) = self.flow.on_print(&p, &self.rules) {
                    ctx.log(format!(
                        "absorption: {:?} cell {} close {} stop {} target {}",
                        plan.side, plan.level, plan.reference, plan.stop, plan.target
                    ));
                    self.enter(plan, ctx);
                }
            }
            MdPayload::Gap(gap) if gap.stream == Stream::Trades => self.flow = Flow::new(&self.rules),
            _ => {}
        }
    }

    fn on_exec(&mut self, ev: &ExecEvent, ctx: &mut Ctx<'_>) {
        let Some(t) = self.trade.as_mut() else { return };
        let id = ev.client_id.as_str();
        let done = match &ev.kind {
            ExecKind::Fill(f) => f.remaining.is_zero(),
            ExecKind::Cancelled { .. } | ExecKind::Reject { .. } => true,
            ExecKind::Ack | ExecKind::Triggered { .. } => false,
        };
        if t.entry.as_deref() == Some(id) {
            if let ExecKind::Fill(f) = &ev.kind {
                if t.filled.is_zero() {
                    ctx.set_timer(TIME_EXIT, ev.ts + Duration::milliseconds(self.rules.time_exit_ms));
                }
                t.filled += f.qty;
            }
            if done {
                t.entry = None;
                if t.filled.is_zero() {
                    self.trade = None;
                    return;
                }
            }
        } else {
            let exit_order = t.stop.as_deref() == Some(id) || t.target.as_deref() == Some(id);
            if exit_order && matches!(ev.kind, ExecKind::Reject { .. }) {
                t.closing = true; // e.g. the stop is already passed
            }
            if done {
                t.forget(id);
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

    /// The runtime is cancelling every order sent before this moment.
    fn on_stale(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(t) = self.trade.as_mut() {
            for o in ctx.open_orders().filter(|o| o.created_at < ctx.now()) {
                t.forget(&o.req.client_id);
            }
        }
        self.manage(ctx);
    }
}

impl Strategy for Absorb {
    fn meta(&self) -> StrategyMeta {
        meta()
    }

    fn subscriptions(&self) -> Vec<Subscription> {
        vec![Subscription { instruments: vec![self.instrument.clone()], streams: vec![Stream::Book, Stream::Trades] }]
    }

    fn on_start(&mut self, ctx: &mut Ctx<'_>) {
        // A restored trade: forget the orders that did not survive the restart.
        if let Some(t) = self.trade.as_mut() {
            if t.entry.take().is_some() {
                t.closing = true; // its fills are unknown
            }
            let ids: Vec<String> = [&t.stop, &t.target, &t.exit].into_iter().flatten().cloned().collect();
            for id in ids.into_iter().filter(|id| !ctx.open_orders().any(|o| o.req.client_id == *id)) {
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
            Event::Timer(TIME_EXIT) => {
                if let Some(t) = self.trade.as_mut().filter(|t| t.entry.is_none()) {
                    t.closing = true;
                }
                self.manage(ctx);
            }
            Event::Timer(RETRY) | Event::Fresh(_) => self.manage(ctx),
            Event::Stale(_) => self.on_stale(ctx),
            _ => {}
        }
    }

    fn on_stop(&mut self, _ctx: &mut Ctx<'_>) {}

    fn snapshot(&self) -> Value {
        json!({ "trade": self.trade, "bars_seen": self.flow.past.len() })
    }

    /// Takes the trade only. Prints were missed since the snapshot, so bars start anew.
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
    use crate::platform::runtime::core::{build_account, Input, InputKind, InstanceCore, StepOut};
    use crate::platform::runtime::testkit::{self, book, btc, drive, input, trade};
    use crate::platform::strategies::registry;
    use shared_core::market::{Execution, OrderRequest, StreamGap};

    const MIN5: i64 = 300_000;

    fn rules(params: &[(&str, &str)]) -> Rules {
        let mut c = cfg(params);
        c.limits.max_order_usd = dec!(1000000);
        Rules::new(&Params::validate(&meta().params, &c.params).unwrap()).unwrap()
    }

    fn cfg(params: &[(&str, &str)]) -> InstanceCfg {
        let mut c = testkit::cfg(0);
        c.strategy = "absorb".into();
        c.limits.max_order_usd = dec!(100000);
        c.limits.max_position_usd = dec!(100000);
        c.limits.collar_bps = dec!(2000);
        c.limits.daily_loss_pct = dec!(0.9);
        c.limits.max_drawdown_pct = dec!(0.9);
        c.deposit = dec!(1000000);
        c.params.insert("max_notional_usd".into(), json!("50000"));
        c.params.extend(params.iter().map(|(k, v)| ((*k).to_owned(), v.parse::<i64>().map_or_else(|_| json!(v), |n| json!(n)))));
        c
    }

    fn started(params: &[(&str, &str)]) -> InstanceCore {
        let config = cfg(params);
        let account = build_account(&config, &[testkit::instrument()], testkit::schedules(), testkit::t(0)).unwrap();
        let mut c = InstanceCore::new(&config, account, registry::build(&config).unwrap(), 1, testkit::t(0)).unwrap();
        drive(&mut c, input(0, InputKind::Start { warmup: false }));
        c
    }

    /// A scripted tape around 10000 (cell step 2 at an open of 10000); `mirrored` turns prices around 20000 and swaps
    /// the aggressors.
    struct Tape {
        mirrored: bool,
        prints: Vec<(i64, Decimal, Decimal, bool)>,
    }

    impl Tape {
        /// Thirteen quiet slots (one buy print of 5 at 10000 each).
        fn new(mirrored: bool) -> Self {
            let mut t = Self { mirrored, prints: Vec::new() };
            for slot in 0..13 {
                t.at(slot * MIN5 + 10_000, dec!(10000), dec!(5), true);
            }
            t
        }

        fn at(&mut self, ms: i64, price: Decimal, qty: Decimal, buy: bool) -> &mut Self {
            let (price, buy) = if self.mirrored { (dec!(20000) - price, !buy) } else { (price, buy) };
            self.prints.push((ms, price, qty, buy));
            self
        }

        /// The signal bar in slot 13, volume 10 (twice the average of 5): opens at 10000, `sold` of sell aggressors at
        /// 9990 (the low), then 10010 and the close `close`; one print of slot 14 closes it.
        fn wick(&mut self, sold: Decimal, close: Decimal) -> &mut Self {
            let base = 13 * MIN5;
            self.at(base + 10_000, dec!(10000), dec!(1), true);
            self.at(base + 60_000, dec!(9990), sold, false);
            self.at(base + 120_000, dec!(10010), dec!(1), true);
            self.at(base + 250_000, close, dec!(1), true);
            self.at(base + MIN5 + 10_000, close, dec!(1), true)
        }

        fn default_wick(&mut self) -> &mut Self {
            self.wick(dec!(7), dec!(10012))
        }

        fn plans(&self, r: &Rules) -> Vec<Plan> {
            let mut f = Flow::new(r);
            self.prints.iter().filter_map(|&(ts, price, qty, buy)| f.on_print(&Print { ts, price, qty, buy }, r)).collect()
        }

        /// Book (0.1 around the print, 50 each side) and print for every point.
        fn inputs(&self) -> Vec<Input> {
            let mut out = Vec::new();
            for &(ms, price, qty, buy) in &self.prints {
                out.push(book(ms, price - dec!(0.1), price + dec!(0.1)));
                out.push(trade(ms, price, qty, if buy { Side::Buy } else { Side::Sell }));
            }
            out
        }
    }

    fn intents(outs: &[StepOut]) -> Vec<OrderRequest> {
        outs.iter().flat_map(|o| o.intents.clone()).collect()
    }

    fn feed(c: &mut InstanceCore, inputs: Vec<Input>) -> Vec<StepOut> {
        inputs.into_iter().map(|i| drive(c, i)).collect()
    }

    fn position(c: &InstanceCore) -> Decimal {
        c.account().exec().position(&btc()).qty
    }

    #[test]
    fn should_plan_a_long_on_sellers_absorbed_at_a_lower_wick_and_its_mirror_short() {
        for mirrored in [false, true] {
            let plans = Tape::new(mirrored).default_wick().plans(&rules(&[("max_notional_usd", "1000000")]));
            let [p] = plans.as_slice() else { panic!("{mirrored}: {plans:?}") };
            // Long: cell 9990, stop 2 bps under it = 9988.002 (risk 23.998 of 10012), target 2 risks above the close.
            // Short: cell 10010 (top 10012), stop 10014.0024, close 9988.
            let (side, level, reference, stop, target) = if mirrored {
                (Side::Sell, dec!(10010), dec!(9988), dec!(10014.0024), dec!(9988) - dec!(2) * (dec!(10014.0024) - dec!(9988)))
            } else {
                (Side::Buy, dec!(9990), dec!(10012), dec!(9988.002), dec!(10012) + dec!(2) * (dec!(10012) - dec!(9988.002)))
            };
            assert_eq!((p.side, p.level, p.reference), (side, level, reference), "{mirrored}");
            assert!((p.stop - stop).abs() < dec!(0.000000001), "{mirrored}: {}", p.stop);
            assert!((p.target - target).abs() < dec!(0.000000001), "{mirrored}: {}", p.target);
            let loss = p.qty * (p.stop - p.reference).abs();
            assert!((loss - dec!(160)).abs() < dec!(0.000001), "{mirrored}: {loss}");
        }
    }

    /// (offset ms in the slot, price, qty, buy).
    type RawPrint = (i64, i64, i64, bool);

    /// The signal bar in slot 13 from explicit (offset ms, price, qty, buy) prints, closed by one print of slot 14.
    fn bar(prints: &[RawPrint], close: Decimal) -> Tape {
        let mut t = Tape::new(false);
        for &(off, price, qty, buy) in prints {
            t.at(13 * MIN5 + off, Decimal::from(price), Decimal::from(qty), buy);
        }
        t.at(14 * MIN5 + 10_000, close, dec!(1), true);
        t
    }

    #[test]
    fn should_not_plan_without_each_condition() {
        let r = rules(&[]);
        let cases: [(&str, Vec<RawPrint>, Decimal); 5] = [
            ("bar volume 4 under the average 5", vec![(10_000, 10000, 1, true), (60_000, 9990, 2, false), (250_000, 10012, 1, true)], dec!(10012)),
            ("cell under 10 % of the bar", vec![(10_000, 10000, 1, true), (60_000, 9990, 2, false), (120_000, 10010, 20, true), (250_000, 10012, 1, true)], dec!(10012)),
            ("cell not one-sided", vec![(10_000, 10000, 1, true), (60_000, 9990, 5, false), (70_000, 9990, 4, true), (120_000, 10010, 1, true), (250_000, 10012, 1, true)], dec!(10012)),
            ("a print went under the cell after its last", vec![(10_000, 10000, 1, true), (60_000, 9990, 7, false), (90_000, 9989, 1, true), (120_000, 10010, 1, true), (250_000, 10012, 1, true)], dec!(10012)),
            ("sellers at the top of the bar", vec![(10_000, 10000, 1, true), (60_000, 10010, 7, false), (120_000, 9990, 1, true), (250_000, 9988, 1, true)], dec!(9988)),
        ];
        for (name, prints, close) in cases {
            assert_eq!(bar(&prints, close).plans(&r), [], "{name}");
        }
        assert_eq!(Tape::new(false).default_wick().plans(&rules(&[("max_risk_bps", "20")])), [], "risk 24 bps");
    }

    #[test]
    fn should_move_a_near_stop_out_to_the_minimum_risk() {
        let prints = [(10_000, 10000, 1, true), (60_000, 9990, 7, false), (120_000, 10010, 1, true), (250_000, 9993, 1, true)];
        let plans = bar(&prints, dec!(9993)).plans(&rules(&[]));
        let [p] = plans.as_slice() else { panic!("{plans:?}") };
        assert_eq!((p.reference, p.stop), (dec!(9993), dec!(9993) * dec!(0.999)), "10 bps of the close, not 5");
    }

    #[test]
    fn should_need_the_volume_history() {
        assert_eq!(Tape::new(false).default_wick().plans(&rules(&[("volume_bars", "14")])), [], "14 slots before slot 13");
        assert_eq!(Tape::new(false).default_wick().plans(&rules(&[("volume_bars", "13")])).len(), 1);
    }

    #[test]
    fn should_take_the_cell_with_most_volume_and_the_first_on_a_tie() {
        // Cells 9990 (7) and 9992 (7) both qualify as sellers at the low; 9990 is the first to print.
        let prints = [(10_000, 10000, 1, true), (60_000, 9990, 7, false), (70_000, 9992, 7, false), (120_000, 10010, 1, true), (250_000, 10012, 1, true)];
        let first = bar(&prints, dec!(10012)).plans(&rules(&[]));
        assert_eq!(first.iter().map(|p| p.level).collect::<Vec<_>>(), [dec!(9990)]);
        let heavier = [(10_000, 10000, 1, true), (60_000, 9990, 7, false), (70_000, 9992, 8, false), (120_000, 10010, 1, true), (250_000, 10012, 1, true)];
        assert_eq!(bar(&heavier, dec!(10012)).plans(&rules(&[])).iter().map(|p| p.level).collect::<Vec<_>>(), [dec!(9992)]);
    }

    #[test]
    fn should_start_anew_after_lost_prints() {
        let mut c = started(&[]);
        let mut inputs = Tape::new(false).default_wick().inputs();
        let gap = testkit::market(13 * MIN5 - 1_000, MdPayload::Gap(StreamGap { stream: Stream::Trades, reason: "test".into() }));
        inputs.insert(inputs.len() - 10, gap);
        assert!(intents(&feed(&mut c, inputs)).is_empty(), "no volume history after the gap");
    }

    #[test]
    fn should_buy_at_market_then_hold_a_stop_and_a_target() {
        let mut c = started(&[]);
        let orders = intents(&feed(&mut c, Tape::new(false).default_wick().inputs()));
        let [entry, stop, target] = orders.as_slice() else { panic!("{orders:?}") };
        assert_eq!((entry.side, entry.kind, entry.reduce_only), (Side::Buy, OrderKind::Market, false));
        // min(160 / 0.0023971, 50000) / 10012 = 4.994 (lot 0.001).
        assert_eq!(entry.qty, dec!(4.994));
        assert_eq!((stop.side, stop.kind, stop.reduce_only), (Side::Sell, OrderKind::StopMarket { trigger: dec!(9988.0) }, true));
        assert_eq!((target.side, target.kind, target.reduce_only), (Side::Sell, OrderKind::Limit { price: dec!(10059.9) }, true));
        assert_eq!((stop.qty, target.qty, position(&c)), (dec!(4.994), dec!(4.994), dec!(4.994)));
    }

    #[test]
    fn should_close_at_market_after_the_time_limit() {
        let mut c = started(&[("time_exit_min", "10")]);
        feed(&mut c, Tape::new(false).default_wick().inputs());
        let last = 14 * MIN5 + 10_000;
        let mut later = Tape { mirrored: false, prints: Vec::new() };
        for ms in (1..=12).map(|m| last + m * 60_000) {
            later.at(ms, dec!(10020), dec!(1), true);
        }
        let outs = feed(&mut c, later.inputs());
        assert!(intents(&outs).iter().any(|o| o.kind == OrderKind::Market && o.reduce_only && o.side == Side::Sell));
        assert!(position(&c).is_zero());
        assert!(c.account().exec().open_orders().is_empty(), "stop and target are gone");
    }

    #[test]
    fn should_take_the_target_and_end_the_trade() {
        let mut c = started(&[]);
        feed(&mut c, Tape::new(false).default_wick().inputs());
        let mut later = Tape { mirrored: false, prints: Vec::new() };
        for (p, i) in [dec!(10030), dec!(10050), dec!(10061), dec!(10065), dec!(10065), dec!(10065)].into_iter().zip(1..) {
            later.at(14 * MIN5 + 10_000 + i * 1000, p, dec!(5), true);
        }
        feed(&mut c, later.inputs());
        assert!(position(&c).is_zero(), "the target filled on prints through it");
        assert!(c.account().exec().open_orders().is_empty(), "the stop is cancelled");
        assert_eq!(c.snapshot().unwrap()["trade"], Value::Null);
    }

    #[test]
    fn should_restore_the_trade() {
        let mut c = started(&[]);
        feed(&mut c, Tape::new(false).default_wick().inputs());
        let saved = c.snapshot().unwrap();
        assert_eq!(saved["trade"]["plan"]["side"], "BUY");
        let mut s = registry::build(&cfg(&[])).unwrap();
        s.restore(&saved).unwrap();
        assert_eq!(s.snapshot()["trade"], saved["trade"]);
    }

    #[test]
    fn should_refuse_bad_parameters() {
        let refuse = |params: &[(&str, &str)], field: &str| {
            let err = registry::build(&cfg(params)).err().expect("refused");
            assert_eq!(err.field, field, "{params:?}");
        };
        refuse(&[("min_risk_bps", "60"), ("max_risk_bps", "50")], "params.min_risk_bps");
        refuse(&[("max_notional_usd", "200000")], "params.max_notional_usd");
        refuse(&[("max_risk_bps", "1000"), ("target_r", "3")], "params.max_risk_bps");
        let mut two = cfg(&[]);
        two.instruments.push("binance_usdm:ETHUSDT:perp".parse().unwrap());
        assert_eq!(registry::build(&two).err().unwrap().field, "instruments");
    }
}
