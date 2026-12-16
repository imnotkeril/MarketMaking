//! OF-4 / H04: fade of a false breakout ("закол", owner setup `archive.md` D4).
//!
//! The Rust twin of the lab's event hypothesis H04 (`research/lab/hypotheses/H04.yaml`) for engine parity
//! (F4-13): the same definitions as `research/lab/features/{levels,footprint,false_breakout}.py`, so that a replay
//! of this plug-in and the Python event engine can be compared trade by trade (`research/lab/parity/compare.py`).
//!
//! Short side, the long side is its mirror image:
//! 1. Prints (exchange time; a late print stays in the bar it arrived in) build epoch-aligned level bars
//!    (`level_bar_min`, 15 min) and signal bars (`bar_min`) with a footprint of `bucket_bps` cells of the bar open.
//! 2. Levels, as `LevelMap.at` with `TimedLevels`: of the level bars closed at or before the signal bar's open, a
//!    swing high is a high strictly above the `swing_bars` highs before and after it (so it is known `swing_bars`
//!    bars later); the swings of the last `level_lookback_bars` bars are grouped by price (a group spans at most
//!    `level_tol_pct` % of its lowest member, ascending sweep). Resistance = the group's highest high, touches = its
//!    size; unbroken = no level-bar close above it since its first swing.
//! 3. Signal on a closed bar: its volume >= `volume_x` x the average volume of the `volume_bars` bar slots before it
//!    (an empty slot counts 0; no signal while the data does not reach back that far), its high >= the level x
//!    (1 + `stab_min_bps`), it closes below the level, and the middle of its busiest cell (point of control, the
//!    lowest price on a tie) lies above the level. Of several levels the highest is taken.
//! 4. Trade plan from the bar close `c`: stop = bar high + `stop_beyond_bps`, risk = stop - c, at least
//!    `min_risk_bps` of c; a risk above `max_risk_bps` is no trade. Target `r3` = c - `min_rr` risks; target
//!    `range` = the lowest swing low of the window below c when it is >= `min_rr` risks away, else no trade.
//!    Size: `risk_usd` / risk, notional capped at `max_notional_usd`.
//! 5. A level that gave a trade plan is used up, also when the plan could not be traded (busy, refused).
//!    The short side is looked at first; one plan per bar.
//! 6. Sell at market at once; after the entry: a reduce-only stop-market at the stop and a reduce-only limit at
//!    the target, both for the filled size; after `time_exit_min` the rest is closed at market.
//!
//! Lost prints (a gap of the trades stream) drop the bars and levels: they start anew.
//! Prices are planned from the bar close, not from the fill, so that the event engine can plan the same trade
//! from data before the signal time.

use std::collections::{BTreeMap, VecDeque};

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
/// Level bars kept; the window and the swings before it need `level_lookback_bars + 2 x swing_bars`.
const KEEP_EXTRA: usize = 8;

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
        name: "fbo",
        category: Category::OrderFlow,
        version: 1,
        description: "Fade of a false breakout of a swing level (H04, engine parity).",
        params: vec![
            int("bar_min", 1, 240, 5, "Signal bar, minutes (epoch aligned)."),
            int("level_bar_min", 1, 240, 15, "Bar of the level map, minutes (epoch aligned)."),
            int("swing_bars", 1, 10, 2, "A swing high is above this many bars on each side."),
            int("level_lookback_bars", 3, 500, 48, "Swings of the last this many level bars make levels."),
            dec("level_tol_pct", dec!(0), dec!(5), "0.15", "Swings within this % of a group's lowest are one level."),
            int("min_touches", 1, 10, 1, "Swings a level needs."),
            dec("stab_min_bps", dec!(0), dec!(500), "5", "The bar's extreme is at least this far beyond the level."),
            int("volume_bars", 1, 500, 12, "Bar slots of the volume average before the signal bar."),
            dec("volume_x", dec!(0), dec!(100), "1.5", "Bar volume / that average, at least."),
            dec("bucket_bps", dec!(0.01), dec!(100), "2", "Footprint cell, bps of the bar open."),
            dec("stop_beyond_bps", dec!(0), dec!(100), "2", "Stop beyond the bar's extreme."),
            dec("min_risk_bps", dec!(0.1), dec!(1000), "10", "A nearer stop is moved out to this distance."),
            dec("max_risk_bps", dec!(0.1), dec!(1000), "100", "No trade when the stop is further away."),
            dec("min_rr", dec!(0.1), dec!(100), "3", "Target distance in risks (r3), or the least for a range target."),
            ParamSpec {
                name: "target",
                kind: ParamKind::Text { choices: &["r3", "range"] },
                default: Some(json!("r3")),
                description: "r3: min_rr risks; range: far side of the window's swings, if >= min_rr risks away.",
            },
            int("time_exit_min", 1, 10_000, 240, "The rest is closed at market this long after the entry."),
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
        return Err(FieldError::new("instruments", "fbo trades exactly one"));
    };
    let rules = Rules::new(params)?;
    let fail = |name: &str, message: &str| Err(FieldError::new(format!("params.{name}"), message));
    if rules.min_risk > rules.max_risk {
        return fail("min_risk_bps", "must not be above max_risk_bps");
    }
    if rules.max_notional > cfg.limits.max_order_usd.min(cfg.limits.max_position_usd) {
        return fail("max_notional_usd", "must fit in limits.max_order_usd and limits.max_position_usd");
    }
    if rules.target == TargetKind::R3 && rules.min_rr * rules.max_risk > cfg.limits.collar_bps / BPS {
        return fail("max_risk_bps", "the target, min_rr * max_risk_bps, must fit in limits.collar_bps");
    }
    Ok(Box::new(Fbo { instrument: instrument.clone(), flow: Flow::new(&rules), rules, trade: None }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetKind {
    R3,
    Range,
}

/// Parameters; everything given in bps or % is a fraction here, minutes are ms.
#[derive(Debug, Clone)]
struct Rules {
    bar_ms: i64,
    level_bar_ms: i64,
    swing: usize,
    lookback: usize,
    tol: Decimal,
    min_touches: usize,
    stab: Decimal,
    volume_bars: i64,
    volume_x: Decimal,
    cell: Decimal,
    stop_beyond: Decimal,
    min_risk: Decimal,
    max_risk: Decimal,
    min_rr: Decimal,
    target: TargetKind,
    time_exit_ms: i64,
    risk_usd: Decimal,
    max_notional: Decimal,
}

impl Rules {
    fn new(p: &Params) -> Result<Self, FieldError> {
        let bps = |name| p.decimal(name).map(|v| v / BPS);
        let count = |name: &str| {
            p.int(name).and_then(|v| usize::try_from(v).map_err(|_| FieldError::new(format!("params.{name}"), "too large")))
        };
        Ok(Self {
            bar_ms: p.int("bar_min")? * MINUTE_MS,
            level_bar_ms: p.int("level_bar_min")? * MINUTE_MS,
            swing: count("swing_bars")?,
            lookback: count("level_lookback_bars")?,
            tol: p.decimal("level_tol_pct")? / dec!(100),
            min_touches: count("min_touches")?,
            stab: bps("stab_min_bps")?,
            volume_bars: p.int("volume_bars")?,
            volume_x: p.decimal("volume_x")?,
            cell: bps("bucket_bps")?,
            stop_beyond: bps("stop_beyond_bps")?,
            min_risk: bps("min_risk_bps")?,
            max_risk: bps("max_risk_bps")?,
            min_rr: p.decimal("min_rr")?,
            target: if p.text("target")? == "range" { TargetKind::Range } else { TargetKind::R3 },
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

// --- bars and levels -------------------------------------------------------------

/// A closed level bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Kline {
    open_ms: i64,
    high: Decimal,
    low: Decimal,
    close: Decimal,
}

/// A signal bar with its footprint (volume per cell, cells keyed by their floor price).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Bar {
    open_ms: i64,
    open: Decimal,
    high: Decimal,
    low: Decimal,
    close: Decimal,
    step: Decimal,
    volume: Decimal,
    cells: BTreeMap<Decimal, Decimal>,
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
            cells: BTreeMap::new(),
        }
    }

    fn add(&mut self, price: Decimal, qty: Decimal) {
        self.high = self.high.max(price);
        self.low = self.low.min(price);
        self.close = price;
        self.volume += qty;
        *self.cells.entry(bucket(price, self.step)).or_default() += qty;
    }

    /// Middle of the busiest cell; the lowest price on a tie.
    fn poc_mid(&self) -> Decimal {
        let mut best: Option<(Decimal, Decimal)> = None;
        for (&price, &volume) in &self.cells {
            if best.is_none_or(|(_, v)| volume > v) {
                best = Some((price, volume));
            }
        }
        best.map_or(self.close, |(price, _)| price) + self.step / dec!(2)
    }
}

/// One level known at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Level {
    price: Decimal,
    resistance: bool,
    touches: usize,
}

/// Swing flags of `k`: `(highs, lows)`; bar `i` needs `swing` bars on both sides inside `k`.
fn swings(k: &[Kline], swing: usize) -> (Vec<bool>, Vec<bool>) {
    let n = k.len();
    let (mut highs, mut lows) = (vec![false; n], vec![false; n]);
    for i in swing..n.saturating_sub(swing) {
        let around = || (i - swing..i).chain(i + 1..=i + swing);
        highs[i] = around().all(|j| k[i].high > k[j].high);
        lows[i] = around().all(|j| k[i].low < k[j].low);
    }
    (highs, lows)
}

/// The levels known after the close of the last bar of `k` (`LevelMap.at(len - 1)`).
fn levels(k: &[Kline], rules: &Rules) -> Vec<Level> {
    let Some(t) = k.len().checked_sub(1) else { return Vec::new() };
    let lo_bar = (t + 1).saturating_sub(rules.lookback);
    let Some(last_swing) = t.checked_sub(rules.swing) else { return Vec::new() };
    let (highs, lows) = swings(k, rules.swing);
    let mut out = Vec::new();
    for resistance in [true, false] {
        let (flags, px): (&[bool], fn(&Kline) -> Decimal) =
            if resistance { (&highs, |b| b.high) } else { (&lows, |b| b.low) };
        let mut idx: Vec<usize> = (lo_bar..=last_swing).filter(|&i| flags[i]).collect();
        idx.sort_by(|&a, &b| px(&k[a]).cmp(&px(&k[b])).then(a.cmp(&b)));
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for i in idx {
            match groups.last_mut() {
                Some(g) if px(&k[i]) <= px(&k[g[0]]) * (Decimal::ONE + rules.tol) => g.push(i),
                _ => groups.push(vec![i]),
            }
        }
        for g in groups.into_iter().filter(|g| g.len() >= rules.min_touches) {
            let prices = g.iter().map(|&i| px(&k[i]));
            let price = if resistance { prices.max() } else { prices.min() }.unwrap_or_default();
            let first = g.iter().copied().min().unwrap_or(t);
            let broken = k[first + 1..=t].iter().any(|b| if resistance { b.close > price } else { b.close < price });
            if !broken {
                out.push(Level { price, resistance, touches: g.len() });
            }
        }
    }
    out
}

/// Outermost swing of the window on the target side of `close`: the lowest swing low below it for a short, the
/// highest swing high above it for a long (broken or not).
fn far_side(k: &[Kline], side: Side, close: Decimal, rules: &Rules) -> Option<Decimal> {
    let t = k.len().checked_sub(1)?;
    let lo_bar = (t + 1).saturating_sub(rules.lookback);
    let last_swing = t.checked_sub(rules.swing)?;
    let (highs, lows) = swings(k, rules.swing);
    let range = lo_bar..=last_swing;
    match side {
        Side::Sell => range.filter(|&i| lows[i]).map(|i| k[i].low).filter(|&p| p < close).min(),
        Side::Buy => range.filter(|&i| highs[i]).map(|i| k[i].high).filter(|&p| p > close).max(),
    }
}

/// What to trade, decided on a closed signal bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Plan {
    side: Side,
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
    level_bar_ms: i64,
    cell: Decimal,
    keep: usize,
    /// Latest exchange time seen; a late print is stamped with it.
    last_ms: i64,
    kline: Option<Kline>,
    klines: VecDeque<Kline>,
    bar: Option<Bar>,
    /// Open of the first signal bar since the start or the last gap.
    first_open: Option<i64>,
    /// (open, volume) of the closed signal bars still inside the volume window.
    past: VecDeque<(i64, Decimal)>,
    /// Levels that gave a plan: (resistance, price).
    used: Vec<(bool, Decimal)>,
}

impl Flow {
    fn new(rules: &Rules) -> Self {
        Self {
            bar_ms: rules.bar_ms,
            level_bar_ms: rules.level_bar_ms,
            cell: rules.cell,
            keep: rules.lookback + 2 * rules.swing + KEEP_EXTRA,
            last_ms: i64::MIN,
            kline: None,
            klines: VecDeque::new(),
            bar: None,
            first_open: None,
            past: VecDeque::new(),
            used: Vec::new(),
        }
    }

    /// Returns the plan of a signal bar that closed with this print.
    fn on_print(&mut self, p: &Print, rules: &Rules) -> Option<Plan> {
        self.last_ms = self.last_ms.max(p.ts);
        let ts = self.last_ms;
        let k_open = ts.div_euclid(self.level_bar_ms) * self.level_bar_ms;
        match self.kline.as_mut() {
            Some(k) if k.open_ms == k_open => {
                k.high = k.high.max(p.price);
                k.low = k.low.min(p.price);
                k.close = p.price;
            }
            _ => {
                let next = Kline { open_ms: k_open, high: p.price, low: p.price, close: p.price };
                if let Some(done) = self.kline.replace(next) {
                    self.klines.push_back(done);
                    while self.klines.len() > self.keep {
                        self.klines.pop_front();
                    }
                }
            }
        }
        let open = ts.div_euclid(self.bar_ms) * self.bar_ms;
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
            b.add(p.price, p.qty);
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

    fn on_bar(&mut self, bar: &Bar, rules: &Rules) -> Option<Plan> {
        let avg = self.average(bar, rules).filter(|a| *a > Decimal::ZERO)?;
        if bar.volume < rules.volume_x * avg {
            return None;
        }
        // Level bars closed at or before the signal bar's open.
        let known: Vec<Kline> =
            self.klines.iter().copied().filter(|k| k.open_ms + self.level_bar_ms <= bar.open_ms).collect();
        let lv = levels(&known, rules);
        let poc = bar.poc_mid();
        let free = |l: &&Level| !self.used.contains(&(l.resistance, l.price));
        let res = lv
            .iter()
            .filter(free)
            .filter(|l| l.resistance && bar.high >= l.price * (Decimal::ONE + rules.stab) && bar.close < l.price && poc > l.price)
            .map(|l| l.price)
            .max();
        let sup = lv
            .iter()
            .filter(free)
            .filter(|l| !l.resistance && bar.low <= l.price * (Decimal::ONE - rules.stab) && bar.close > l.price && poc < l.price)
            .map(|l| l.price)
            .min();
        let short = res.and_then(|level| plan(Side::Sell, level, bar, &known, rules));
        let chosen = short.or_else(|| sup.and_then(|level| plan(Side::Buy, level, bar, &known, rules)))?;
        self.used.push((chosen.side == Side::Sell, chosen.level));
        Some(chosen)
    }
}

/// The trade of a signal against `level`, or `None` when its stop or target rule says no.
fn plan(side: Side, level: Decimal, bar: &Bar, known: &[Kline], rules: &Rules) -> Option<Plan> {
    let d = sign(side);
    let c = bar.close;
    let extreme = if side == Side::Sell { bar.high } else { bar.low };
    let beyond = extreme * (Decimal::ONE - d * rules.stop_beyond);
    let risk = ((c - beyond) * d).max(c * rules.min_risk);
    if risk > c * rules.max_risk || risk <= Decimal::ZERO {
        return None;
    }
    let target = match rules.target {
        TargetKind::R3 => c + d * rules.min_rr * risk,
        TargetKind::Range => far_side(known, side, c, rules).filter(|&p| (p - c) * d >= rules.min_rr * risk)?,
    };
    let notional = (rules.risk_usd * c / risk).min(rules.max_notional);
    Some(Plan { side, level, reference: c, stop: c - d * risk, target, qty: notional / c })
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

struct Fbo {
    instrument: InstrumentId,
    rules: Rules,
    flow: Flow,
    trade: Option<Trade>,
}

impl Fbo {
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
                        "false breakout: {:?} level {} close {} stop {} target {}",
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

impl Strategy for Fbo {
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
        json!({ "trade": self.trade, "levels_used": self.flow.used.len(), "level_bars": self.flow.klines.len() })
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
        c.strategy = "fbo".into();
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

    /// A scripted tape around 10000; `mirrored` turns prices around 20000 (10000 -> 10000) and swaps the sides.
    struct Tape {
        mirrored: bool,
        prints: Vec<(i64, Decimal, Decimal)>,
    }

    impl Tape {
        /// Six 15-minute bars with a swing high of 10050 at bar 2 (swing low of 9950 when mirrored), every
        /// 5-minute slot traded, closes at 10005.
        fn new(mirrored: bool) -> Self {
            let highs = [dec!(10010), dec!(10020), dec!(10050), dec!(10020), dec!(10010), dec!(10015)];
            let lows = [dec!(9990), dec!(9995), dec!(10000), dec!(9995), dec!(9990), dec!(9995)];
            let mut t = Self { mirrored, prints: Vec::new() };
            for (k, (&h, &l)) in highs.iter().zip(&lows).enumerate() {
                for s in 0..3 {
                    let base = (i64::try_from(k).unwrap() * 3 + s) * MIN5;
                    t.at(base + 10_000, dec!(10000), dec!(1));
                    if s == 1 {
                        t.at(base + 60_000, h, dec!(1));
                        t.at(base + 120_000, l, dec!(1));
                    }
                    t.at(base + 290_000, dec!(10005), dec!(1));
                }
            }
            t
        }

        fn at(&mut self, ms: i64, price: Decimal, qty: Decimal) -> &mut Self {
            let price = if self.mirrored { dec!(20000) - price } else { price };
            self.prints.push((ms, price, qty));
            self
        }

        /// The stab bar in slot `slot` (18 = the first after the map): up to `high`, `heavy` traded at `poc`,
        /// closing at `close`; one print of the next slot closes it.
        fn stab(&mut self, slot: i64, high: Decimal, poc: Decimal, heavy: Decimal, close: Decimal) -> &mut Self {
            let base = slot * MIN5;
            self.at(base + 10_000, dec!(10040), dec!(1));
            self.at(base + 60_000, poc, heavy);
            self.at(base + 70_000, high, dec!(1));
            self.at(base + 250_000, close, dec!(1));
            self.at(base + MIN5 + 10_000, close, dec!(1))
        }

        fn default_stab(&mut self) -> &mut Self {
            self.stab(18, dec!(10060), dec!(10058), dec!(10), dec!(10040))
        }

        fn plans(&self, r: &Rules) -> Vec<Plan> {
            let mut f = Flow::new(r);
            self.prints
                .iter()
                .filter_map(|&(ts, price, qty)| f.on_print(&Print { ts, price, qty, buy: true }, r))
                .collect()
        }

        /// Book (0.1 around the print, 50 each side) and print for every point.
        fn inputs(&self) -> Vec<Input> {
            let mut out = Vec::new();
            for &(ms, price, qty) in &self.prints {
                out.push(book(ms, price - dec!(0.1), price + dec!(0.1)));
                out.push(trade(ms, price, qty, Side::Buy));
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

    fn kline(open_ms: i64, high: i64, low: i64, close: i64) -> Kline {
        Kline { open_ms, high: high.into(), low: low.into(), close: close.into() }
    }

    #[test]
    fn should_find_an_unbroken_swing_level_known_two_bars_later() {
        let r = rules(&[]);
        let k = [kline(0, 10, 5, 8), kline(1, 11, 6, 9), kline(2, 15, 7, 9), kline(3, 12, 6, 9), kline(4, 11, 5, 9)];
        assert_eq!(levels(&k[..4], &r), [], "not confirmed one bar later");
        assert_eq!(levels(&k, &r), [Level { price: dec!(15), resistance: true, touches: 1 }]);
        let mut broken = k.to_vec();
        broken[4].close = dec!(16);
        assert_eq!(levels(&broken, &r), [], "a close above breaks it");
    }

    #[test]
    fn should_group_near_swings_into_one_level_with_its_highest_price() {
        let r = rules(&[("level_tol_pct", "0.15")]);
        let k: Vec<Kline> = [(1000, 990), (1001, 991), (2000, 992), (1001, 991), (1000, 990), (1001, 991), (2001, 992), (1000, 991), (999, 990)]
            .iter()
            .zip(0..)
            .map(|(&(h, l), i)| kline(i, h, l, 995))
            .collect();
        let tops = |r: &Rules| levels(&k, r).into_iter().filter(|l| l.resistance).collect::<Vec<_>>();
        assert_eq!(tops(&r), [Level { price: dec!(2001), resistance: true, touches: 2 }]);
        assert_eq!(tops(&rules(&[("min_touches", "3")])), []);
        assert_eq!(tops(&rules(&[("level_lookback_bars", "5")])), [Level { price: dec!(2001), resistance: true, touches: 1 }]);
    }

    #[test]
    fn should_take_the_lowest_price_of_the_busiest_cell() {
        let mut b = Bar::start(0, dec!(10000), dec!(0.0002));
        for (p, q) in [(dec!(10000.5), dec!(2)), (dec!(10004.1), dec!(2)), (dec!(10003), dec!(1))] {
            b.add(p, q);
        }
        assert_eq!(b.step, dec!(2));
        assert_eq!((b.volume, b.poc_mid()), (dec!(5), dec!(10001)), "cells 10000 and 10004 tie: the lower wins");
    }

    #[test]
    fn should_plan_a_short_on_a_stab_that_closes_back_and_its_mirror_long() {
        for mirrored in [false, true] {
            let mut t = Tape::new(mirrored);
            let plans = t.default_stab().plans(&rules(&[("max_notional_usd", "1000000")]));
            let [p] = plans.as_slice() else { panic!("{mirrored}: {plans:?}") };
            // Stop 2 bps over 10060 = 10062.012, risk 22.012, target 3 risks under the close 10040
            // (mirrored: 2 bps under 9940 = 9938.012, risk 21.988).
            let want = if mirrored {
                Plan { side: Side::Buy, level: dec!(9950), reference: dec!(9960), stop: dec!(9938.012), target: dec!(10025.964), qty: dec!(0) }
            } else {
                Plan { side: Side::Sell, level: dec!(10050), reference: dec!(10040), stop: dec!(10062.012), target: dec!(9973.964), qty: dec!(0) }
            };
            assert_eq!(Plan { qty: dec!(0), ..*p }, want, "{mirrored}");
            // 160 USD at the stop: notional 160 * 10040 / 22.012.
            let notional = p.qty * p.reference;
            assert!((notional * (p.stop - p.reference).abs() / p.reference - dec!(160)).abs() < dec!(0.000001), "{notional}");
        }
    }

    #[test]
    fn should_not_plan_without_each_condition() {
        let r = rules(&[]);
        let cases: [(&str, Decimal, Decimal, Decimal, Decimal); 4] = [
            ("volume below 1.5 x", dec!(10060), dec!(10058), dec!(0.5), dec!(10040)),
            ("stab under 5 bps", dec!(10054), dec!(10052), dec!(10), dec!(10040)),
            ("closes beyond the level", dec!(10060), dec!(10058), dec!(10), dec!(10051)),
            ("cluster inside the level", dec!(10060), dec!(10041), dec!(10), dec!(10040)),
        ];
        for (name, high, poc, heavy, close) in cases {
            assert_eq!(Tape::new(false).stab(18, high, poc, heavy, close).plans(&r), [], "{name}");
        }
    }

    #[test]
    fn should_need_the_volume_history() {
        let r = rules(&[("volume_bars", "19")]);
        assert_eq!(Tape::new(false).default_stab().plans(&r), [], "19 slots before slot 18 start before the data");
        assert_eq!(Tape::new(false).default_stab().plans(&rules(&[("volume_bars", "18")])).len(), 1);
    }

    #[test]
    fn should_use_a_level_once() {
        let mut t = Tape::new(false);
        t.default_stab().stab(20, dec!(10060), dec!(10058), dec!(30), dec!(10040));
        assert_eq!(t.plans(&rules(&[])).len(), 1);
    }

    #[test]
    fn should_refuse_a_far_stop() {
        assert_eq!(Tape::new(false).default_stab().plans(&rules(&[("max_risk_bps", "20")])), [], "risk 21.9 bps");
        let near = Tape::new(false).stab(18, dec!(10056), dec!(10055), dec!(10), dec!(10049)).plans(&rules(&[]));
        assert_eq!(near[0].stop, dec!(10059.049), "stop moved out to 10 bps of the close");
    }

    #[test]
    fn should_target_the_far_side_of_the_range_only_when_it_pays_three_risks() {
        let r = rules(&[("target", "range")]);
        assert_eq!(Tape::new(false).default_stab().plans(&r), [], "no swing low in the map");
        let mut t = Tape::new(false);
        // Bars 6..8 add a swing low of 9900 at bar 6, then the stab in slot 27.
        for (k, l) in [(6, 9900), (7, 9990), (8, 9995)] {
            t.at(k * 3 * MIN5 + 100_000, Decimal::from(l), dec!(1));
            for s in 0..3 {
                t.at((k * 3 + s) * MIN5 + 200_000, dec!(10005), dec!(1));
            }
        }
        let plans = t.stab(27, dec!(10060), dec!(10058), dec!(10), dec!(10040)).plans(&r);
        assert_eq!(plans.iter().map(|p| p.target).collect::<Vec<_>>(), [dec!(9900)]);
    }

    #[test]
    fn should_start_anew_after_lost_prints() {
        let mut c = started(&[]);
        let mut inputs = Tape::new(false).default_stab().inputs();
        let gap = testkit::market(5_390_000, MdPayload::Gap(StreamGap { stream: Stream::Trades, reason: "test".into() }));
        inputs.insert(inputs.len() - 10, gap);
        assert!(intents(&feed(&mut c, inputs)).is_empty(), "no volume history after the gap");
    }

    #[test]
    fn should_sell_at_market_then_hold_a_stop_and_a_target() {
        let mut c = started(&[]);
        let orders = intents(&feed(&mut c, Tape::new(false).default_stab().inputs()));
        let [entry, stop, target] = orders.as_slice() else { panic!("{orders:?}") };
        assert_eq!((entry.side, entry.kind, entry.reduce_only), (Side::Sell, OrderKind::Market, false));
        // min(160 * 10040 / 22.012, 50000) / 10040 = 4.98 -> lot 0.001.
        assert_eq!(entry.qty, dec!(4.980));
        assert_eq!((stop.side, stop.kind, stop.reduce_only), (Side::Buy, OrderKind::StopMarket { trigger: dec!(10062.1) }, true));
        assert_eq!((target.side, target.kind, target.reduce_only), (Side::Buy, OrderKind::Limit { price: dec!(9974.0) }, true));
        assert_eq!((stop.qty, target.qty, position(&c)), (dec!(4.980), dec!(4.980), dec!(-4.980)));
    }

    #[test]
    fn should_close_at_market_after_the_time_limit() {
        let mut c = started(&[("time_exit_min", "10")]);
        feed(&mut c, Tape::new(false).default_stab().inputs());
        let last = 19 * MIN5 + 10_000;
        let mut later = Tape { mirrored: false, prints: Vec::new() };
        for ms in (1..=12).map(|m| last + m * 60_000) {
            later.at(ms, dec!(10030), dec!(1));
        }
        let outs = feed(&mut c, later.inputs());
        assert!(intents(&outs).iter().any(|o| o.kind == OrderKind::Market && o.reduce_only && o.side == Side::Buy));
        assert!(position(&c).is_zero());
        assert!(c.account().exec().open_orders().is_empty(), "stop and target are gone");
    }

    #[test]
    fn should_take_the_target_and_stop_the_trade() {
        let mut c = started(&[]);
        feed(&mut c, Tape::new(false).default_stab().inputs());
        let mut later = Tape { mirrored: false, prints: Vec::new() };
        for (p, i) in [dec!(10000), dec!(9980), dec!(9973), dec!(9960), dec!(9960), dec!(9960)].into_iter().zip(1..) {
            later.at(19 * MIN5 + 10_000 + i * 1000, p, dec!(5));
        }
        feed(&mut c, later.inputs());
        assert!(position(&c).is_zero(), "the target filled on prints through it");
        assert!(c.account().exec().open_orders().is_empty(), "the stop is cancelled");
        assert_eq!(c.snapshot().unwrap()["trade"], Value::Null);
    }

    #[test]
    fn should_restore_the_trade() {
        let mut c = started(&[]);
        feed(&mut c, Tape::new(false).default_stab().inputs());
        let saved = c.snapshot().unwrap();
        assert_eq!(saved["trade"]["plan"]["side"], "SELL");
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
        refuse(&[("min_risk_bps", "200"), ("max_risk_bps", "100")], "params.min_risk_bps");
        refuse(&[("max_notional_usd", "200000")], "params.max_notional_usd");
        refuse(&[("max_risk_bps", "1000")], "params.max_risk_bps");
        refuse(&[("target", "moon")], "params.target");
        let mut two = cfg(&[]);
        two.instruments.push("binance_usdm:ETHUSDT:perp".parse().unwrap());
        assert_eq!(registry::build(&two).err().unwrap().field, "instruments");
    }
}
