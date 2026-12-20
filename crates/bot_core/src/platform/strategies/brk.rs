//! OF-3 / H02: breakout of a 2-touch level after a consolidation, market entry on a tape that speeds up.
//!
//! The Rust twin of the lab's event hypothesis H02 (`research/lab/hypotheses/H02.yaml`, setup
//! `research/lab/setups/h02.py`) for engine parity (F4-13g): the same definitions as
//! `research/lab/features/{levels,consolidation}.py`, so that a replay of this plug-in and the Python event engine can
//! be compared trade by trade (`research/lab/parity/compare_h02.py`).
//!
//! Long side, the short side is its mirror image (a support, a print below it):
//! 1. Prints (exchange time, a late print stays in the bar it arrived in) build epoch-aligned 5-minute bars (the
//!    consolidation, the average volume, ATR) and 15-minute level bars (`level_bar_min`).
//! 2. Levels, as `TimedLevels` over the closed level bars: a swing high is a high strictly above the `swing_bars` highs
//!    before and after it; the swings of the last `level_lookback_bars` bars are grouped by price (a group spans at most
//!    `level_tol_pct` % of its lowest member), resistance = the group's highest swing, support = its lowest, touches =
//!    its size (>= `min_touches`); broken = a level-bar close beyond the level x (1 +/- `level_tol_pct` %) since its
//!    first swing. The levels change only when a level bar closes.
//! 3. Trigger: the first print beyond an unbroken level x (1 +/- `break_bps`); the level is used up by it, whatever the
//!    filters say. At that print (all five must hold):
//!    - the last `consolidation_h` hours of 5-minute bars are all there, none of their highs (lows) is above (below) the
//!      level x (1 +/- `level_tol_pct` %), their band (highest high - lowest low) is <= `band_pct` % of the last close;
//!    - the volume of the last `tape_s` seconds (this print included) is >= `tape_x` x the consolidation's average per
//!      that time, and the breakout side's aggressive share of it is > 0.5;
//!    - the last 5-minute close-to-close move is <= `approach_x` x ATR % (`atr_n` bars; no ATR yet = no filter).
//!
//!    The 24 h coin volume gate of the lab setup needs 24 h of klines and is not part of the twin (the replay has no
//!    klines); the parity run switches it off in the lab setup too.
//! 4. Plan from the trigger print `ref` (not from the fill): stop = ref -/+ `stop_pct` %, target = ref +/-
//!    `target_r` x that distance, size = `risk_usd` / the stop distance as a fraction, notional capped at
//!    `max_notional_usd`.
//! 5. Buy / sell at market at once; after the entry: a reduce-only stop-market at the stop and a reduce-only limit at
//!    the target; no impulse = the best print within `impulse_s` of the fill is not `impulse_x` stop distances in
//!    favour of the first print after the fill: closed at market at the first print after that time; after
//!    `time_exit_min` the rest is closed at market.
//!
//! Lost prints (a gap of the trades stream) drop the bars and levels: they start anew.

use std::collections::VecDeque;

use chrono::Duration;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_core::market::{
    ExecEvent, ExecKind, Instrument, InstrumentId, MdEvent, MdPayload, OrderKind, Stream, Subscription, Tif,
};
use shared_core::types::Side;

use crate::platform::indicators::Print;
use crate::platform::runtime::{
    Category, Ctx, Event, FieldError, InstanceCfg, NewOrder, ParamKind, ParamSpec, Params, Strategy, StrategyMeta, TimerId,
};

/// Closes the trade at market.
const TIME_EXIT: TimerId = 1;
/// Looks again at orders that were refused.
const RETRY: TimerId = 2;
const RETRY_SECS: i64 = 1;
const MINUTE_MS: i64 = 60_000;
const BAR_MS: i64 = 5 * MINUTE_MS;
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
        name: "brk",
        category: Category::OrderFlow,
        version: 1,
        description: "Breakout of a 2-touch level after a consolidation (H02, engine parity).",
        params: vec![
            int("level_bar_min", 1, 240, 15, "Bar of the level map, minutes (epoch aligned)."),
            int("swing_bars", 1, 10, 2, "A swing is beyond this many bars on each side."),
            int("level_lookback_bars", 3, 500, 48, "Swings of the last this many level bars make levels."),
            dec("level_tol_pct", dec!(0), dec!(5), "0.15", "Swings within this % are one level; also the touch tolerance."),
            int("min_touches", 1, 10, 2, "Swings a level needs."),
            int("consolidation_h", 1, 6, 2, "Hours of 5-minute bars inside the band before the break."),
            dec("band_pct", dec!(0.01), dec!(10), "1", "Widest consolidation band, % of the last close."),
            dec("break_bps", dec!(0), dec!(500), "2", "A print must be this far beyond the level."),
            int("tape_s", 1, 3600, 60, "Seconds of tape up to the trigger print."),
            dec("tape_x", dec!(0), dec!(100), "2", "Tape volume / the consolidation's average over the same time, at least."),
            int("atr_n", 2, 100, 14, "5-minute bars of the ATR % of the approach filter."),
            dec("approach_x", dec!(0), dec!(100), "3", "No entry when the last 5-minute move is above this x ATR %."),
            dec("stop_pct", dec!(0.01), dec!(10), "0.2", "Stop distance from the trigger print, %."),
            dec("target_r", dec!(0.1), dec!(100), "2", "Target distance in stop distances."),
            int("time_exit_min", 1, 10_000, 60, "The rest is closed at market this long after the entry."),
            int("impulse_s", 1, 3600, 120, "No impulse exit: the window after the fill, seconds."),
            dec("impulse_x", dec!(0), dec!(100), "0.5", "No impulse exit: stop distances the best print must gain."),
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
        return Err(FieldError::new("instruments", "brk trades exactly one"));
    };
    let rules = Rules::new(params)?;
    let fail = |name: &str, message: &str| Err(FieldError::new(format!("params.{name}"), message));
    if rules.max_notional > cfg.limits.max_order_usd.min(cfg.limits.max_position_usd) {
        return fail("max_notional_usd", "must fit in limits.max_order_usd and limits.max_position_usd");
    }
    if rules.stop_frac * rules.target_r > cfg.limits.collar_bps / dec!(10000) {
        return fail("target_r", "the target, target_r * stop_pct, must fit in limits.collar_bps");
    }
    Ok(Box::new(Brk { instrument: instrument.clone(), flow: Flow::new(&rules), rules, trade: None }))
}

/// Parameters; fractions where the yaml says % or bps, ms where it says minutes or seconds.
#[derive(Debug, Clone)]
struct Rules {
    level_bar_ms: i64,
    swing: usize,
    lookback: usize,
    tol: f64,
    min_touches: usize,
    /// Bars of the consolidation.
    cons_bars: usize,
    cons_ms: i64,
    band: f64,
    brk: f64,
    tape_ms: i64,
    tape_x: f64,
    atr_n: usize,
    approach_x: f64,
    stop_frac: Decimal,
    target_r: Decimal,
    time_exit_ms: i64,
    impulse_ms: i64,
    impulse_x: Decimal,
    risk_usd: Decimal,
    max_notional: Decimal,
}

impl Rules {
    fn new(p: &Params) -> Result<Self, FieldError> {
        let f = |name: &str| {
            p.decimal(name).and_then(|v| v.to_f64().ok_or_else(|| FieldError::new(format!("params.{name}"), "too large")))
        };
        let count = |name: &str| {
            p.int(name).and_then(|v| usize::try_from(v).map_err(|_| FieldError::new(format!("params.{name}"), "too large")))
        };
        let hours = p.int("consolidation_h")?;
        Ok(Self {
            level_bar_ms: p.int("level_bar_min")? * MINUTE_MS,
            swing: count("swing_bars")?,
            lookback: count("level_lookback_bars")?,
            tol: f("level_tol_pct")? / 100.0,
            min_touches: count("min_touches")?,
            cons_bars: count("consolidation_h")? * 12,
            cons_ms: hours * 3_600_000,
            band: f("band_pct")?,
            brk: f("break_bps")? / 10_000.0,
            tape_ms: p.int("tape_s")? * 1000,
            tape_x: f("tape_x")?,
            atr_n: count("atr_n")?,
            approach_x: f("approach_x")?,
            stop_frac: p.decimal("stop_pct")? / dec!(100),
            target_r: p.decimal("target_r")?,
            time_exit_ms: p.int("time_exit_min")? * MINUTE_MS,
            impulse_ms: p.int("impulse_s")? * 1000,
            impulse_x: p.decimal("impulse_x")?,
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
#[derive(Debug, Clone, Copy, PartialEq)]
struct Kline {
    open_ms: i64,
    high: f64,
    low: f64,
    close: f64,
}

/// A 5-minute bar.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Bar {
    open_ms: i64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
}

/// One level known at a time.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Level {
    price: f64,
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
        let (flags, px): (&[bool], fn(&Kline) -> f64) = if resistance { (&highs, |b| b.high) } else { (&lows, |b| b.low) };
        let mut idx: Vec<usize> = (lo_bar..=last_swing).filter(|&i| flags[i]).collect();
        idx.sort_by(|&a, &b| px(&k[a]).total_cmp(&px(&k[b])).then(a.cmp(&b)));
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for i in idx {
            match groups.last_mut() {
                Some(g) if px(&k[i]) <= px(&k[g[0]]) * (1.0 + rules.tol) => g.push(i),
                _ => groups.push(vec![i]),
            }
        }
        for g in groups.into_iter().filter(|g| g.len() >= rules.min_touches) {
            let prices = g.iter().map(|&i| px(&k[i]));
            let price = if resistance { prices.fold(f64::MIN, f64::max) } else { prices.fold(f64::MAX, f64::min) };
            let first = g.iter().copied().min().unwrap_or(t);
            let broken = k[first + 1..=t].iter().any(|b| {
                if resistance {
                    b.close > price * (1.0 + rules.tol)
                } else {
                    b.close < price * (1.0 - rules.tol)
                }
            });
            if !broken {
                out.push(Level { price, resistance, touches: g.len() });
            }
        }
    }
    out
}

/// What to trade, decided on the trigger print.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Plan {
    side: Side,
    level: Decimal,
    /// The trigger print the plan is made from.
    reference: Decimal,
    stop: Decimal,
    target: Decimal,
    /// Base units.
    qty: Decimal,
}

/// Everything derived from prints.
#[derive(Debug, Clone)]
struct Flow {
    level_bar_ms: i64,
    keep_klines: usize,
    keep_bars: usize,
    /// Latest exchange time seen; a late print is stamped with it.
    last_ms: i64,
    kline: Option<Kline>,
    klines: VecDeque<Kline>,
    /// Levels known after the last closed level bar.
    levels: Vec<Level>,
    bar: Option<Bar>,
    /// Closed 5-minute bars (the last `keep_bars`) and how many closed since the start or the last gap.
    bars: VecDeque<Bar>,
    closed_bars: usize,
    /// (ts, qty, buy) of the prints of the last `tape_ms`.
    tape: VecDeque<(i64, f64, bool)>,
    /// Levels used up: (resistance, price bits).
    used: Vec<(bool, u64)>,
}

impl Flow {
    fn new(rules: &Rules) -> Self {
        Self {
            level_bar_ms: rules.level_bar_ms,
            keep_klines: rules.lookback + 2 * rules.swing + KEEP_EXTRA,
            keep_bars: rules.cons_bars.max(rules.atr_n + 1).max(2),
            last_ms: i64::MIN,
            kline: None,
            klines: VecDeque::new(),
            levels: Vec::new(),
            bar: None,
            bars: VecDeque::new(),
            closed_bars: 0,
            tape: VecDeque::new(),
            used: Vec::new(),
        }
    }

    /// Returns the plan of a print that broke a level and passed every filter. Of several levels broken by one
    /// print the first in level order (resistances, then supports) is taken; all of them are used up.
    fn on_print(&mut self, p: &Print, rules: &Rules) -> Option<Plan> {
        self.last_ms = self.last_ms.max(p.ts);
        let ts = self.last_ms;
        let price = p.price.to_f64().unwrap_or(f64::NAN);
        let qty = p.qty.to_f64().unwrap_or(0.0);
        self.roll_klines(ts, price, rules);
        self.roll_bars(ts, price, qty);
        self.tape.push_back((ts, qty, p.buy));
        while self.tape.front().is_some_and(|&(t, ..)| t <= ts - rules.tape_ms) {
            self.tape.pop_front();
        }
        let mut plan = None;
        for lv in self.levels.clone() {
            let key = (lv.resistance, lv.price.to_bits());
            if self.used.contains(&key) {
                continue;
            }
            let hit = if lv.resistance { price >= lv.price * (1.0 + rules.brk) } else { price <= lv.price * (1.0 - rules.brk) };
            if !hit {
                continue;
            }
            self.used.push(key); // the first print beyond the level uses it up, whatever the filters say
            if plan.is_none() && self.filters(&lv, ts, rules) {
                plan = Some((lv, p.price));
            }
        }
        plan.map(|(lv, px)| make_plan(&lv, px, rules))
    }

    fn roll_klines(&mut self, ts: i64, price: f64, rules: &Rules) {
        let k_open = ts.div_euclid(self.level_bar_ms) * self.level_bar_ms;
        match self.kline.as_mut() {
            Some(k) if k.open_ms == k_open => {
                k.high = k.high.max(price);
                k.low = k.low.min(price);
                k.close = price;
            }
            _ => {
                let next = Kline { open_ms: k_open, high: price, low: price, close: price };
                if let Some(done) = self.kline.replace(next) {
                    self.klines.push_back(done);
                    while self.klines.len() > self.keep_klines {
                        self.klines.pop_front();
                    }
                    let known: Vec<Kline> = self.klines.iter().copied().collect();
                    self.levels = levels(&known, rules);
                }
            }
        }
    }

    fn roll_bars(&mut self, ts: i64, price: f64, qty: f64) {
        let open = ts.div_euclid(BAR_MS) * BAR_MS;
        match self.bar.as_mut() {
            Some(b) if b.open_ms == open => {
                b.high = b.high.max(price);
                b.low = b.low.min(price);
                b.close = price;
                b.volume += qty;
            }
            _ => {
                let next = Bar { open_ms: open, high: price, low: price, close: price, volume: qty };
                if let Some(done) = self.bar.replace(next) {
                    self.bars.push_back(done);
                    self.closed_bars += 1;
                    while self.bars.len() > self.keep_bars {
                        self.bars.pop_front();
                    }
                }
            }
        }
    }

    /// Consolidation, tape and approach filters of a break of `lv` at exchange time `now_ms`.
    fn filters(&self, lv: &Level, now_ms: i64, rules: &Rules) -> bool {
        let need = rules.cons_bars;
        let have = self.bars.len();
        if self.closed_bars < need.max(15) || have < need {
            return false;
        }
        let cons: Vec<Bar> = self.bars.iter().skip(have - need).copied().collect();
        // every 5-minute bar of the window is there: its first bar opens at most one bar before `now - consolidation`
        if cons[0].open_ms < now_ms - rules.cons_ms - BAR_MS {
            return false;
        }
        let high = cons.iter().fold(f64::MIN, |a, b| a.max(b.high));
        let low = cons.iter().fold(f64::MAX, |a, b| a.min(b.low));
        let last = cons[need - 1].close;
        let outside = if lv.resistance { high > lv.price * (1.0 + rules.tol) } else { low < lv.price * (1.0 - rules.tol) };
        if outside || (high - low) / last * 100.0 > rules.band {
            return false;
        }
        // tape of the last `tape_ms` against the consolidation's average over the same time
        let vol_w: f64 = self.tape.iter().map(|&(_, q, _)| q).sum();
        let buy_w: f64 = self.tape.iter().filter(|&&(_, _, b)| b).map(|&(_, q, _)| q).sum();
        let base = cons.iter().map(|b| b.volume).sum::<f64>() / (need as f64 * 5.0) * (rules.tape_ms as f64 / MINUTE_MS as f64);
        if base <= 0.0 || vol_w < rules.tape_x * base {
            return false;
        }
        let share = if lv.resistance { buy_w / vol_w } else { 1.0 - buy_w / vol_w };
        if share <= 0.5 {
            return false;
        }
        // approach filter: the last 5-minute close-to-close move against `approach_x` x ATR %
        if have > rules.atr_n {
            let atr = (have - rules.atr_n..have)
                .map(|i| {
                    let (b, prev) = (self.bars[i], self.bars[i - 1].close);
                    (b.high - b.low).max((b.high - prev).abs()).max((b.low - prev).abs())
                })
                .sum::<f64>()
                / rules.atr_n as f64
                / last
                * 100.0;
            let prev = self.bars[have - 2].close;
            if (last - prev).abs() / prev * 100.0 > rules.approach_x * atr {
                return false;
            }
        }
        true
    }
}

/// The trade of a break of `lv`: stop and target from the trigger print `px`.
fn make_plan(lv: &Level, px: Decimal, rules: &Rules) -> Plan {
    let side = if lv.resistance { Side::Buy } else { Side::Sell };
    let d = sign(side);
    let size = (rules.risk_usd / rules.stop_frac).min(rules.max_notional);
    Plan {
        side,
        level: Decimal::from_f64_retain(lv.price).unwrap_or_default(),
        reference: px,
        stop: px * (Decimal::ONE - d * rules.stop_frac),
        target: px * (Decimal::ONE + d * rules.target_r * rules.stop_frac),
        qty: size / px,
    }
}

// --- trade -----------------------------------------------------------------------

/// The no-impulse watch: from the fill until the first print after `deadline_ms`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Impulse {
    deadline_ms: i64,
    /// The first print after the fill, and the best one (in the trade's favour) up to the deadline.
    reference: Option<Decimal>,
    best: Option<Decimal>,
}

/// One trade, from the entry order until the position is flat. The ids are those of unfinished orders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Trade {
    plan: Plan,
    entry: Option<String>,
    filled: Decimal,
    stop: Option<String>,
    target: Option<String>,
    exit: Option<String>,
    impulse: Option<Impulse>,
    /// Give up: be flat as soon as possible.
    closing: bool,
}

impl Trade {
    const fn new(plan: Plan, entry: Option<String>) -> Self {
        Self { plan, entry, filled: Decimal::ZERO, stop: None, target: None, exit: None, impulse: None, closing: false }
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

struct Brk {
    instrument: InstrumentId,
    rules: Rules,
    flow: Flow,
    trade: Option<Trade>,
}

impl Brk {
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

    /// The no-impulse rule on a print: the best print up to the deadline against the first one after the fill; the
    /// first print after the deadline closes the trade when the gain is below `impulse_x` stop distances.
    fn watch_impulse(&mut self, price: Decimal, ctx: &mut Ctx<'_>) {
        let now = ctx.now().timestamp_millis();
        let Some(t) = self.trade.as_mut() else { return };
        let Some(imp) = t.impulse.as_mut() else { return };
        let d = sign(t.plan.side);
        let reference = *imp.reference.get_or_insert(price);
        if now <= imp.deadline_ms {
            let best = imp.best.get_or_insert(reference);
            *best = if d > Decimal::ZERO { (*best).max(price) } else { (*best).min(price) };
            return;
        }
        let best = imp.best.unwrap_or(reference);
        t.impulse = None;
        if (best - reference) * d < self.rules.impulse_x * self.rules.stop_frac * t.plan.reference && t.entry.is_none() {
            t.closing = true;
            ctx.log("no impulse: closing");
            self.manage(ctx);
        }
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
                self.watch_impulse(print.price, ctx);
                if let Some(plan) = self.flow.on_print(&p, &self.rules) {
                    ctx.log(format!(
                        "breakout: {:?} level {} ref {} stop {} target {}",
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
                    t.impulse = Some(Impulse {
                        deadline_ms: ev.ts.timestamp_millis() + self.rules.impulse_ms,
                        reference: None,
                        best: None,
                    });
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

impl Strategy for Brk {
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
    const MIN15: i64 = 900_000;

    type Case = (&'static str, Box<dyn Fn(&mut Tape)>);

    fn cfg(params: &[(&str, &str)]) -> InstanceCfg {
        let mut c = testkit::cfg(0);
        c.strategy = "brk".into();
        c.limits.max_order_usd = dec!(100000);
        c.limits.max_position_usd = dec!(100000);
        c.limits.collar_bps = dec!(2000);
        c.limits.daily_loss_pct = dec!(0.9);
        c.limits.max_drawdown_pct = dec!(0.9);
        c.deposit = dec!(1000000);
        c.params.insert("max_notional_usd".into(), json!("50000"));
        c.params.insert("consolidation_h".into(), json!(1));
        c.params.extend(params.iter().map(|(k, v)| ((*k).to_owned(), v.parse::<i64>().map_or_else(|_| json!(v), |n| json!(n)))));
        c
    }

    fn rules(params: &[(&str, &str)]) -> Rules {
        let c = cfg(params);
        Rules::new(&Params::validate(&meta().params, &c.params).unwrap()).unwrap()
    }

    fn started(params: &[(&str, &str)]) -> InstanceCore {
        let config = cfg(params);
        let account = build_account(&config, &[testkit::instrument()], testkit::schedules(), testkit::t(0)).unwrap();
        let mut c = InstanceCore::new(&config, account, registry::build(&config).unwrap(), 1, testkit::t(0)).unwrap();
        drive(&mut c, input(0, InputKind::Start { warmup: false }));
        c
    }

    /// A scripted tape around 10000 (x100 of the python tests' 100): the level bars 0..9 make two swing highs of 11000
    /// (bars 2 and 6; mirrored: swing lows of 9000), bars 9..12 are the one-hour consolidation (10460 - 10540), the
    /// trigger is in bar 13. `mirrored` turns prices around 20000 and swaps the sides of the prints.
    struct Tape {
        mirrored: bool,
        prints: Vec<(i64, Decimal, Decimal, bool)>,
    }

    impl Tape {
        fn new(mirrored: bool) -> Self {
            let h = |x: i64| Decimal::from(x);
            let highs = [10100, 10200, 11000, 10200, 10100, 10200, 11000, 10200, 10100, 10540, 10540, 10540, 10540];
            let lows = [9900, 9950, 10000, 9950, 9900, 9950, 10000, 9950, 9900, 10460, 10460, 10460, 10460];
            let mut t = Self { mirrored, prints: Vec::new() };
            for (k, (&hi, &lo)) in highs.iter().zip(&lows).enumerate() {
                let mid = (h(hi) + h(lo)) / dec!(2);
                for s in 0..3 {
                    let base = (i64::try_from(k).unwrap() * 3 + s) * MIN5;
                    t.at(base + 10_000, mid, dec!(1));
                    if s == 1 {
                        t.at(base + 60_000, h(hi), dec!(1));
                        t.at(base + 120_000, h(lo), dec!(1));
                    }
                    t.at(base + 290_000, mid, dec!(1));
                }
            }
            t
        }

        fn at(&mut self, ms: i64, price: Decimal, qty: Decimal) -> &mut Self {
            let (price, buy) = if self.mirrored { (dec!(20000) - price, false) } else { (price, true) };
            self.prints.push((ms, price, qty, buy));
            self
        }

        /// The break at the start of bar 13 (slot 39): `px` with `heavy` volume.
        fn brk(&mut self, px: Decimal, heavy: Decimal) -> &mut Self {
            self.at(39 * MIN5 + 10_000, px, heavy)
        }

        fn default_break(&mut self) -> &mut Self {
            self.brk(dec!(11010), dec!(2))
        }

        fn plans(&self, r: &Rules) -> Vec<Plan> {
            let mut f = Flow::new(r);
            self.prints
                .iter()
                .filter_map(|&(ts, price, qty, buy)| f.on_print(&Print { ts, price, qty, buy }, r))
                .collect()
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

    fn kline(open_ms: i64, high: f64, low: f64, close: f64) -> Kline {
        Kline { open_ms, high, low, close }
    }

    #[test]
    fn should_need_two_swings_in_a_group_and_a_close_through_breaks_the_level() {
        let r = rules(&[]);
        let hs = [100.0, 101.0, 110.0, 101.0, 100.0, 101.0, 110.0, 101.0, 100.0];
        let mk = |closes: &[f64]| -> Vec<Kline> {
            hs.iter().zip(closes).zip(0..).map(|((&h, &c), i)| kline(i * MIN15, h, h - 1.0, c)).collect()
        };
        let calm = [100.0; 9];
        assert_eq!(levels(&mk(&calm)[..8], &r).len(), 0, "the second swing is not confirmed one bar later");
        let lv: Vec<Level> = levels(&mk(&calm), &r).into_iter().filter(|l| l.resistance).collect();
        assert_eq!(lv, [Level { price: 110.0, resistance: true, touches: 2 }]);
        let mut near = calm;
        near[8] = 110.0 * 1.0014; // inside the touch tolerance
        assert_eq!(levels(&mk(&near), &r).iter().filter(|l| l.resistance).count(), 1);
        near[8] = 110.0 * 1.0016;
        assert_eq!(levels(&mk(&near), &r).iter().filter(|l| l.resistance).count(), 0, "a close beyond the tolerance breaks it");
        let single = &mk(&calm)[..5]; // one confirmed swing only
        assert_eq!(levels(single, &rules(&[("min_touches", "2")])).len(), 0);
        assert_eq!(levels(single, &rules(&[("min_touches", "1")])).len(), 1);
    }

    #[test]
    fn should_plan_a_long_on_a_break_and_its_mirror_short() {
        for mirrored in [false, true] {
            let plans = Tape::new(mirrored).default_break().plans(&rules(&[("max_notional_usd", "1000000")]));
            let [p] = plans.as_slice() else { panic!("{mirrored}: {plans:?}") };
            // Stop 0.2 % and target 2 x that from the trigger print (mirrored: 9 x 100 x 0.2 %).
            let want = if mirrored {
                Plan { side: Side::Sell, level: dec!(9000), reference: dec!(8990), stop: dec!(9007.98), target: dec!(8954.04), qty: dec!(0) }
            } else {
                Plan { side: Side::Buy, level: dec!(11000), reference: dec!(11010), stop: dec!(10987.98), target: dec!(11054.04), qty: dec!(0) }
            };
            assert_eq!(Plan { qty: dec!(0), level: p.level.round(), ..*p }, want, "{mirrored}");
            // 160 USD at the stop distance 0.2 %: notional 80000 (the cap 1,000,000 does not bind), in base units.
            assert!((p.qty * p.reference - dec!(80000)).abs() < dec!(0.000001), "{}", p.qty * p.reference);
        }
    }

    #[test]
    fn should_not_plan_without_each_condition() {
        let r = rules(&[]);
        let cases: [Case; 3] = [
            ("tape not twice the consolidation", Box::new(|t| {
                t.brk(dec!(11010), dec!(0.01));
            })),
            ("print not 2 bps beyond", Box::new(|t| {
                t.brk(dec!(11001), dec!(2));
            })),
            ("a high of the consolidation above the level + 0.15 %", Box::new(|t| {
                t.at(38 * MIN5 + 100_000, dec!(11020), dec!(0.1));
                t.brk(dec!(11010), dec!(2));
            })),
        ];
        for (name, f) in cases {
            let mut t = Tape::new(false);
            f(&mut t);
            assert_eq!(t.plans(&r), [], "{name}");
        }
        // sells instead of buys: the share in the break direction is below half
        let mut t = Tape::new(false);
        t.default_break();
        let last = t.prints.len() - 1;
        t.prints[last].3 = false;
        let prints = t.prints.clone();
        // the last 60 s hold the (buy) tail of bar 12 as well: make it sells, then the share is zero
        t.prints = prints.into_iter().map(|(ts, p, q, b)| if ts > 39 * MIN5 - 60_000 { (ts, p, q, false) } else { (ts, p, q, b) }).collect();
        assert_eq!(t.plans(&r), [], "aggressive share not above half");
    }

    #[test]
    fn should_refuse_a_wide_band_and_a_hole_in_the_consolidation() {
        let r = rules(&[]);
        assert_eq!(Tape::new(false).default_break().plans(&rules(&[("band_pct", "0.5")])), [], "band 0.76 % > 0.5 %");
        let mut t = Tape::new(false);
        t.default_break();
        // an empty 5-minute slot inside the hour: drop the prints of slot 36 (the third bar of kline 12)
        t.prints.retain(|&(ts, ..)| !(36 * MIN5..37 * MIN5).contains(&ts));
        assert_eq!(t.plans(&r), [], "a hole in the 5-minute bars");
    }

    #[test]
    fn should_use_a_level_once_and_then_need_the_history() {
        let mut t = Tape::new(false);
        t.default_break().at(39 * MIN5 + 20_000, dec!(11020), dec!(5)).at(39 * MIN5 + 30_000, dec!(11030), dec!(5));
        assert_eq!(t.plans(&rules(&[])).len(), 1, "the level is used up by the first print beyond it");
        // the whole first hour of bars is not there yet: two hours of consolidation need 24 bars
        assert_eq!(Tape::new(false).default_break().plans(&rules(&[("consolidation_h", "2")])), []);
    }

    #[test]
    fn should_start_anew_after_lost_prints() {
        let mut c = started(&[]);
        let mut inputs = Tape::new(false).default_break().inputs();
        let gap = testkit::market(39 * MIN5, MdPayload::Gap(StreamGap { stream: Stream::Trades, reason: "test".into() }));
        inputs.insert(inputs.len() - 2, gap);
        assert!(intents(&feed(&mut c, inputs)).is_empty(), "no bars and levels after the gap");
    }

    #[test]
    fn should_buy_at_market_then_hold_a_stop_and_a_target() {
        let mut c = started(&[]);
        let orders = intents(&feed(&mut c, Tape::new(false).default_break().inputs()));
        let [entry, stop, target] = orders.as_slice() else { panic!("{orders:?}") };
        assert_eq!((entry.side, entry.kind, entry.reduce_only), (Side::Buy, OrderKind::Market, false));
        // min(160 / 0.002, 50000) / 11010 = 4.54 -> lot 0.001.
        assert_eq!(entry.qty, dec!(4.541));
        assert_eq!((stop.side, stop.reduce_only), (Side::Sell, true));
        assert_eq!(stop.kind, OrderKind::StopMarket { trigger: dec!(10987.9) });
        assert_eq!((target.side, target.kind, target.reduce_only), (Side::Sell, OrderKind::Limit { price: dec!(11054.0) }, true));
        assert_eq!((stop.qty, target.qty, position(&c)), (dec!(4.541), dec!(4.541), dec!(4.541)));
    }

    #[test]
    fn should_close_at_market_when_there_is_no_impulse() {
        let mut c = started(&[]);
        feed(&mut c, Tape::new(false).default_break().inputs());
        // after the fill the tape sits at the entry: 3 minutes of prints without any gain
        let mut later = Tape { mirrored: false, prints: Vec::new() };
        for s in (1..=18).map(|i| i * 10) {
            later.at(39 * MIN5 + 10_000 + s * 1000, dec!(11010), dec!(1));
        }
        let outs = feed(&mut c, later.inputs());
        assert!(intents(&outs).iter().any(|o| o.kind == OrderKind::Market && o.reduce_only && o.side == Side::Sell));
        assert!(position(&c).is_zero());
        assert!(c.account().exec().open_orders().is_empty(), "stop and target are gone");
    }

    #[test]
    fn should_stay_in_when_the_price_moves_our_way_in_two_minutes() {
        let mut c = started(&[]);
        feed(&mut c, Tape::new(false).default_break().inputs());
        // 0.5 x the stop distance is 11.01: a print at +25 within 120 s is an impulse
        let mut later = Tape { mirrored: false, prints: Vec::new() };
        for (s, p) in [(10, dec!(11012)), (30, dec!(11035)), (100, dec!(11011)), (130, dec!(11010)), (200, dec!(11010))] {
            later.at(39 * MIN5 + 10_000 + s * 1000, p, dec!(1));
        }
        feed(&mut c, later.inputs());
        assert_eq!(position(&c), dec!(4.541), "still long");
        assert_eq!(c.account().exec().open_orders().len(), 2, "stop and target rest");
    }

    #[test]
    fn should_close_at_market_after_the_time_limit() {
        let mut c = started(&[("time_exit_min", "10"), ("impulse_x", "0")]);
        feed(&mut c, Tape::new(false).default_break().inputs());
        let last = 39 * MIN5 + 10_000;
        let mut later = Tape { mirrored: false, prints: Vec::new() };
        for ms in (1..=12).map(|m| last + m * 60_000) {
            later.at(ms, dec!(11020), dec!(1));
        }
        let outs = feed(&mut c, later.inputs());
        assert!(intents(&outs).iter().any(|o| o.kind == OrderKind::Market && o.reduce_only && o.side == Side::Sell));
        assert!(position(&c).is_zero());
    }

    #[test]
    fn should_restore_the_trade() {
        let mut c = started(&[]);
        feed(&mut c, Tape::new(false).default_break().inputs());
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
        refuse(&[("max_notional_usd", "200000")], "params.max_notional_usd");
        refuse(&[("stop_pct", "9"), ("target_r", "50")], "params.target_r");
        let mut two = cfg(&[]);
        two.instruments.push("binance_usdm:ETHUSDT:perp".parse().unwrap());
        assert_eq!(registry::build(&two).err().unwrap().field, "instruments");
    }
}
