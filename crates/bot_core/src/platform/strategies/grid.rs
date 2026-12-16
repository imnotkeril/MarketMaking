//! Grid on one perp: buys below the mid, sells above it (GR-1 uniform, GR-2 log).
//!
//! The space between two neighbouring levels is a *cell*. A cell below the
//! centre starts by buying at its lower level, one above it by selling at its
//! upper level; every fill moves the filled size, and only that, to the other
//! side of the same cell. So buy + sell of a cell is always one order size.
//!
//! - **Inventory cap**: position + everything that rests and may open more is
//!   never above `max_inventory_usd`, valued at the top of the range. Orders that
//!   only close are sent reduce-only, they need no room of their own.
//! - **Rebuild** around the current mid, keeping the position: the market left
//!   the range, no fill for a long time, or the volatility changed.
//! - **Trend stop**: the market moved `trend_stop_bps` against the average
//!   entry. Cancel, close at market, pause, start again.
//!
//! The logic is ported from `GridBot` `core/grid.py`. New here: partial fills,
//! cap, trend stop, restore.

use std::collections::{BTreeMap, VecDeque};

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_core::market::{
    BookSnapshot, ExecEvent, ExecKind, InstrumentId, Kind, MdPayload, OrderKind, Stream, Subscription, Tif,
};
use shared_core::types::Side;

use crate::platform::runtime::{
    Category, Ctx, Event, FieldError, InstanceCfg, NewOrder, ParamKind, ParamSpec, Params, Strategy, StrategyMeta, TimerId,
};

const WORK: TimerId = 1;
/// Heartbeat: spreads the orders over the rate limit and retries.
const WORK_SECS: i64 = 1;
/// Pause of a cell whose order was refused or rejected.
const RETRY_SECS: i64 = 5;
/// Distance of two mids of the volatility estimate.
const SAMPLE_SECS: i64 = 60;

/// Static description.
#[must_use]
pub fn meta() -> StrategyMeta {
    let int = |name, min, max, default: Option<i64>, description| ParamSpec {
        name,
        kind: ParamKind::Int { min, max },
        default: default.map(|d| json!(d)),
        description,
    };
    let dec = |name, min: Decimal, max: i64, default: Option<&str>, description| ParamSpec {
        name,
        kind: ParamKind::Decimal { min, max: Decimal::from(max) },
        default: default.map(|d| json!(d)),
        description,
    };
    let (zero, one) = (Decimal::ZERO, Decimal::ONE);
    StrategyMeta {
        name: "grid",
        category: Category::Grid,
        version: 1,
        description: "Grid around the mid with an inventory cap, rebuilds and a trend stop.",
        params: vec![
            int("levels", 1, 50, None, "Levels on each side of the centre."),
            ParamSpec {
                name: "spacing",
                kind: ParamKind::Text { choices: &["uniform", "log"] },
                default: Some(json!("uniform")),
                description: "Equal price steps, or equal ratios.",
            },
            dec("spacing_bps", Decimal::new(1, 1), 1_000, None, "Distance of two levels; must earn more than two maker fees."),
            dec("order_usd", one, 1_000_000, None, "Notional per level, quote units."),
            dec("max_inventory_usd", one, 10_000_000, None, "Largest position, resting opening orders included."),
            dec("maker_fee_bps", zero, 100, None, "Maker fee of the instance's tier; the spacing is checked against it."),
            dec("exit_bps", zero, 2_000, Some("50"), "Rebuild when the mid is this far outside the outer levels."),
            int("max_inactive_mins", 1, 10_080, Some(240), "Rebuild after this long without a fill."),
            int("vol_window_mins", 2, 1_440, Some(60), "One-minute returns in the volatility estimate."),
            dec("vol_change", Decimal::new(1, 1), 10, Some("0.5"), "Rebuild when the volatility changed by this fraction since the build."),
            dec("trend_stop_bps", one, 10_000, None, "Close everything this far against the average entry."),
            int("cooldown_mins", 0, 10_080, Some(60), "Pause after a trend stop."),
        ],
    }
}

/// Builds the strategy from validated parameters.
///
/// # Errors
/// A spacing that cannot pay its fees, or settings with which the risk gate
/// would refuse the grid's own orders.
pub fn build(cfg: &InstanceCfg, params: &Params) -> Result<Box<dyn Strategy>, FieldError> {
    let set = Settings::read(cfg, params)?;
    set.check(cfg)?;
    Ok(Box::new(Grid { set, mem: Memory::default(), restored: false, outrun: false, drained: false, sent: VecDeque::new() }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spacing {
    Uniform,
    Log,
}

/// Parameters in the units the code needs: fractions instead of bps.
#[derive(Debug, Clone)]
struct Settings {
    instrument: InstrumentId,
    levels: usize,
    spacing: Spacing,
    step: Decimal,
    order_usd: Decimal,
    max_inventory_usd: Decimal,
    maker_fee: Decimal,
    exit: Decimal,
    max_inactive: Duration,
    vol_window: usize,
    vol_change: Decimal,
    trend_stop: Decimal,
    cooldown: Duration,
    /// Levels further than this from the reference price wait.
    band: Decimal,
    orders_per_sec: usize,
    max_open_orders: usize,
}

impl Settings {
    fn read(cfg: &InstanceCfg, params: &Params) -> Result<Self, FieldError> {
        let [instrument] = cfg.instruments.as_slice() else {
            return Err(FieldError::new("instruments", "grid trades exactly one"));
        };
        if instrument.kind != Kind::Perp {
            return Err(FieldError::new("instruments", "grid sells short, it needs a perp"));
        }
        let bps = |v: Decimal| v / Decimal::from(10_000);
        Ok(Self {
            instrument: instrument.clone(),
            levels: params.int("levels")? as usize,
            spacing: if params.text("spacing")? == "log" { Spacing::Log } else { Spacing::Uniform },
            step: bps(params.decimal("spacing_bps")?),
            order_usd: params.decimal("order_usd")?,
            max_inventory_usd: params.decimal("max_inventory_usd")?,
            maker_fee: bps(params.decimal("maker_fee_bps")?),
            exit: bps(params.decimal("exit_bps")?),
            max_inactive: Duration::minutes(params.int("max_inactive_mins")?),
            vol_window: params.int("vol_window_mins")? as usize,
            vol_change: params.decimal("vol_change")?,
            trend_stop: bps(params.decimal("trend_stop_bps")?),
            cooldown: Duration::minutes(params.int("cooldown_mins")?),
            // A tenth less than the gate allows: its reference may have moved a little.
            band: bps(cfg.limits.collar_bps) * Decimal::new(9, 1),
            orders_per_sec: cfg.limits.max_orders_per_sec,
            max_open_orders: cfg.limits.max_open_orders,
        })
    }

    fn check(&self, cfg: &InstanceCfg) -> Result<(), FieldError> {
        let fail = |field: &str, message: String| Err(FieldError::new(field, message));
        let limits = &cfg.limits;
        if 2 * self.levels > limits.max_open_orders {
            return fail("params.levels", format!("needs {} open orders, max_open_orders is {}", 2 * self.levels, limits.max_open_orders));
        }
        let unit = ladder(Decimal::ONE, self.step, self.levels, self.spacing, Decimal::ZERO);
        if unit[0] <= Decimal::ZERO {
            return fail("params.levels", "the lowest level would be at or below zero".into());
        }
        if !self.pays_fees(&unit) {
            return fail("params.spacing_bps", "one round trip must earn more than two maker fees (maker_fee_bps)".into());
        }
        if self.step >= self.band {
            return fail("limits.collar_bps", "the nearest level is outside 90 % of it: no order would ever be sent".into());
        }
        // An order at the highest price the grid lives at.
        let largest = self.order_usd * self.reach(&unit);
        if largest > limits.max_order_usd {
            return fail("params.order_usd", format!("up to {largest:.2} at the top of the range, max_order_usd is {}", limits.max_order_usd));
        }
        if self.max_inventory_usd < largest {
            return fail("params.max_inventory_usd", format!("no room for one order ({largest:.2} at the top of the range)"));
        }
        if self.max_inventory_usd > limits.max_position_usd {
            return fail("params.max_inventory_usd", format!("above limits.max_position_usd {}", limits.max_position_usd));
        }
        if limits.max_orders_per_sec < 2 {
            return fail("limits.max_orders_per_sec", "at least 2: one is kept for closing".into());
        }
        Ok(())
    }

    /// Every cell earns more than the maker fees of its two fills.
    fn pays_fees(&self, levels: &[Decimal]) -> bool {
        levels.windows(2).all(|w| w[1] - w[0] > self.maker_fee * (w[0] + w[1]))
    }

    /// Highest price before the range-exit rebuild.
    fn reach(&self, levels: &[Decimal]) -> Decimal {
        levels.last().copied().unwrap_or_default() * (Decimal::ONE + self.exit)
    }
}

/// `2 * per_side + 1` ascending prices around `centre`, on the tick grid.
fn ladder(centre: Decimal, step: Decimal, per_side: usize, spacing: Spacing, tick: Decimal) -> Vec<Decimal> {
    let mut out = VecDeque::from([centre]);
    let mut ratio = Decimal::ONE;
    let mut offset = Decimal::ZERO;
    for _ in 0..per_side {
        ratio *= Decimal::ONE + step;
        offset += centre * step;
        let (down, up) = match spacing {
            Spacing::Uniform => (centre - offset, centre + offset),
            Spacing::Log => (centre / ratio, centre * ratio),
        };
        out.push_front(down);
        out.push_back(up);
    }
    out.into_iter().map(|p| if tick > Decimal::ZERO { (p / tick).round() * tick } else { p }).collect()
}

/// What the cell still wants to buy at its lower and sell at its upper level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Cell {
    buy: Decimal,
    sell: Decimal,
    /// No new order before this time.
    retry_at: Option<DateTime<Utc>>,
}

/// One grid, from its build to the next.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Ladder {
    levels: Vec<Decimal>,
    /// Cell `i` lies between levels `i` and `i + 1`.
    cells: Vec<Cell>,
    /// Order size, venue units.
    unit: Decimal,
    /// Inventory cap, venue units.
    cap: Decimal,
    /// Last fill, or the build.
    active_at: DateTime<Utc>,
    /// Variance of the one-minute returns at the build, or the first one after it.
    base_var: Option<Decimal>,
}

/// An order of the ladder that is not finished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Resting {
    cell: usize,
    side: Side,
    price: Decimal,
    left: Decimal,
    reduce_only: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Phase {
    /// No grid. Builds one at `until`, or as soon as there is a book.
    Waiting { until: Option<DateTime<Utc>> },
    Active,
    /// Waits for its orders to be gone, and with `flatten` for a flat position.
    Clearing { flatten: bool },
}

/// Everything that survives a restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Memory {
    phase: Phase,
    ladder: Option<Ladder>,
    orders: BTreeMap<String, Resting>,
    /// Market order that closes the position.
    closing: Option<String>,
    /// No further closing order before this time.
    close_at: Option<DateTime<Utc>>,
    /// Account position after the last execution, to notice missed fills.
    position: Decimal,
    mids: VecDeque<Decimal>,
    next_sample: Option<DateTime<Utc>>,
    /// Variance of the one-minute returns; `None` until the window is full.
    var: Option<Decimal>,
    /// Last message of [`Grid::say`].
    note: String,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            phase: Phase::Waiting { until: None },
            ladder: None,
            orders: BTreeMap::new(),
            closing: None,
            close_at: None,
            position: Decimal::ZERO,
            mids: VecDeque::new(),
            next_sample: None,
            var: None,
            note: String::new(),
        }
    }
}

/// An order a cell wants to have resting.
struct Want {
    cell: usize,
    side: Side,
    level: Decimal,
    qty: Decimal,
    /// The other side of the cell still works, so more will follow.
    growing: bool,
}

struct Grid {
    set: Settings,
    mem: Memory,
    /// [`Memory`] was loaded and not yet compared with the account.
    restored: bool,
    /// A fill is newer than the book: the market is not where the book says.
    outrun: bool,
    /// The last closing order emptied the book: another one needs a newer book.
    drained: bool,
    /// Orders of the last second, for the rate limit.
    sent: VecDeque<DateTime<Utc>>,
}

impl Grid {
    /// One pass: stop or rebuild if due, then send what is missing.
    fn work(&mut self, ctx: &mut Ctx<'_>) {
        if std::mem::take(&mut self.restored) {
            self.reconcile(ctx);
        }
        let mid = ctx.book(&self.set.instrument).and_then(BookSnapshot::mid);
        if let Some(mid) = mid {
            if self.trend_stop_hit(ctx, mid) {
                self.clear(ctx, true, &format!("trend stop at {mid}"));
            } else if let Some(why) = self.rebuild_reason(mid, ctx.now()) {
                self.clear(ctx, false, &format!("rebuild: {why}"));
            }
        }
        if let Phase::Clearing { flatten } = self.mem.phase {
            self.wind_down(ctx, flatten);
        }
        let Some(mid) = mid else { return };
        if matches!(self.mem.phase, Phase::Waiting { until } if until.is_none_or(|at| at <= ctx.now())) {
            self.start_ladder(ctx, mid);
        }
        if self.mem.phase == Phase::Active {
            self.send_missing(ctx, mid);
        }
    }

    /// Compares a loaded snapshot with the account. Orders that are gone were
    /// cancelled, their cells send them again; anything else that differs means
    /// that fills were missed, so the cells are wrong: start over.
    fn reconcile(&mut self, ctx: &mut Ctx<'_>) {
        let open: BTreeMap<_, _> = ctx.open_orders().map(|o| (o.req.client_id.clone(), o.remaining())).collect();
        let mem = &mut self.mem;
        mem.orders.retain(|id, _| open.contains_key(id));
        mem.closing = mem.closing.take().filter(|id| open.contains_key(id));
        let known = |id: &String| mem.orders.contains_key(id) || mem.closing.as_ref() == Some(id);
        let same = mem.position == ctx.position_qty(&self.set.instrument)
            && open.keys().all(known)
            && mem.orders.iter().all(|(id, o)| open[id] == o.left);
        if same {
            return;
        }
        if mem.phase == Phase::Active {
            self.clear(ctx, false, "restored state does not match the account");
        } else {
            ctx.cancel_all(Some(self.set.instrument.clone()));
        }
    }

    fn trend_stop_hit(&self, ctx: &Ctx<'_>, mid: Decimal) -> bool {
        if self.mem.phase == (Phase::Clearing { flatten: true }) {
            return false;
        }
        let Some(p) = ctx.position(&self.set.instrument) else { return false };
        (p.qty > Decimal::ZERO && mid <= p.avg_entry * (Decimal::ONE - self.set.trend_stop))
            || (p.qty < Decimal::ZERO && mid >= p.avg_entry * (Decimal::ONE + self.set.trend_stop))
    }

    fn rebuild_reason(&self, mid: Decimal, now: DateTime<Utc>) -> Option<String> {
        let l = self.mem.ladder.as_ref()?;
        if mid < l.levels[0] * (Decimal::ONE - self.set.exit) || mid > self.set.reach(&l.levels) {
            return Some(format!("{mid} left the range"));
        }
        if now - l.active_at >= self.set.max_inactive {
            return Some(format!("no fill for {} min", self.set.max_inactive.num_minutes()));
        }
        let (var, base) = (self.mem.var?, l.base_var?);
        // Compared as variances, which saves the square root.
        let up = Decimal::ONE + self.set.vol_change;
        let down = (Decimal::ONE - self.set.vol_change).max(Decimal::ZERO);
        (var > base * up * up || var < base * down * down).then(|| "volatility changed".into())
    }

    /// Gives the ladder up and cancels its orders.
    fn clear(&mut self, ctx: &mut Ctx<'_>, flatten: bool, why: &str) {
        self.say(ctx, why.to_owned());
        self.mem.ladder = None;
        self.mem.phase = Phase::Clearing { flatten };
        ctx.cancel_all(Some(self.set.instrument.clone()));
    }

    fn wind_down(&mut self, ctx: &mut Ctx<'_>, flatten: bool) {
        let now = ctx.now();
        let qty = ctx.position_qty(&self.set.instrument);
        if flatten && !qty.is_zero() {
            // At most once a second, and not into the book the last one emptied: that
            // fills nothing and makes the next book wait for the rest of the second.
            if self.mem.closing.is_none() && !self.drained && self.mem.close_at.is_none_or(|at| at <= now) {
                self.mem.close_at = Some(now + Duration::seconds(1));
                self.mem.closing = Some(ctx.submit(NewOrder {
                    instrument: self.set.instrument.clone(),
                    side: if qty > Decimal::ZERO { Side::Sell } else { Side::Buy },
                    qty: qty.abs(),
                    kind: OrderKind::Market,
                    tif: Tif::Ioc,
                    reduce_only: true,
                }));
                self.sent.push_back(now);
            }
        } else if self.mem.orders.is_empty() && self.mem.closing.is_none() {
            self.mem.phase = Phase::Waiting { until: flatten.then(|| now + self.set.cooldown) };
        }
    }

    fn start_ladder(&mut self, ctx: &mut Ctx<'_>, mid: Decimal) {
        let Some(meta) = ctx.instrument(&self.set.instrument) else { return };
        let levels = ladder(mid, self.set.step, self.set.levels, self.set.spacing, meta.tick_size);
        if levels[0] <= Decimal::ZERO || !self.set.pays_fees(&levels) {
            return self.say(ctx, format!("no grid: the spacing does not survive the tick size at {mid}"));
        }
        let unit = meta.floor_qty(self.set.order_usd / meta.notional(Decimal::ONE, mid));
        if unit.is_zero() || meta.min_notional.is_some_and(|min| meta.notional(unit, levels[0]) < min) {
            return self.say(ctx, format!("no grid: order_usd is below the venue minimum at {mid}"));
        }
        let cap = meta.floor_qty(self.set.max_inventory_usd / meta.notional(Decimal::ONE, self.set.reach(&levels)));
        let cell = |i: usize| {
            let (buy, sell) = if i < self.set.levels { (unit, Decimal::ZERO) } else { (Decimal::ZERO, unit) };
            Cell { buy, sell, retry_at: None }
        };
        let cells = (0..2 * self.set.levels).map(cell).collect();
        let centre = levels[self.set.levels];
        self.say(ctx, format!("new grid around {centre}: {unit} per level, cap {cap}"));
        ctx.metric("grid_centre", centre);
        self.mem.ladder = Some(Ladder { levels, cells, unit, cap, active_at: ctx.now(), base_var: nonzero(self.mem.var) });
        self.mem.phase = Phase::Active;
    }

    /// Sizes the cells want but have no order for, nearest to the mid first.
    fn wants(&self, mid: Decimal, now: DateTime<Utc>) -> Vec<Want> {
        let Some(l) = &self.mem.ladder else { return Vec::new() };
        let mut out = Vec::new();
        for (i, cell) in l.cells.iter().enumerate() {
            if cell.retry_at.is_some_and(|at| at > now) {
                continue;
            }
            for (side, want, other, level) in
                [(Side::Buy, cell.buy, cell.sell, l.levels[i]), (Side::Sell, cell.sell, cell.buy, l.levels[i + 1])]
            {
                let mine = self.mem.orders.values().filter(|o| o.cell == i && o.side == side);
                let (count, resting) = mine.fold((0, Decimal::ZERO), |(n, sum), o| (n + 1, sum + o.left));
                let qty = want - resting;
                if qty > Decimal::ZERO {
                    out.push(Want { cell: i, side, level, qty, growing: count > 0 && other > Decimal::ZERO });
                }
            }
        }
        out.sort_by_key(|w| (w.level - mid).abs());
        out
    }

    fn send_missing(&mut self, ctx: &mut Ctx<'_>, mid: Decimal) {
        let now = ctx.now();
        while self.sent.front().is_some_and(|at| *at <= now - Duration::seconds(1)) {
            self.sent.pop_front();
        }
        for want in self.wants(mid, now) {
            // One per second stays free for a closing order.
            if self.sent.len() + 1 >= self.set.orders_per_sec || self.mem.orders.len() >= self.set.max_open_orders {
                return;
            }
            let Some((price, qty, reduce_only)) = self.order_for(ctx, &want, mid) else { continue };
            let id = ctx.submit(NewOrder {
                instrument: self.set.instrument.clone(),
                side: want.side,
                qty,
                kind: OrderKind::Limit { price },
                tif: Tif::PostOnly,
                reduce_only,
            });
            self.sent.push_back(now);
            self.mem.orders.insert(id, Resting { cell: want.cell, side: want.side, price, left: qty, reduce_only });
        }
    }

    /// Price, size and reduce-only flag, or `None` while the order has to wait.
    fn order_for(&self, ctx: &Ctx<'_>, want: &Want, mid: Decimal) -> Option<(Decimal, Decimal, bool)> {
        let meta = ctx.instrument(&self.set.instrument)?;
        let book = ctx.book(&self.set.instrument)?;
        let (bid, ask) = (book.bids.first()?.price, book.asks.first()?.price);
        let l = self.mem.ladder.as_ref()?;
        let qty = meta.floor_qty(want.qty);
        // Collect the crumbs of a partly filled order instead of answering each.
        if qty.is_zero() || (want.growing && qty * Decimal::from(4) < l.unit) {
            return None;
        }

        let position = ctx.position_qty(&self.set.instrument);
        let toward = if want.side == Side::Buy { position } else { -position };
        let resting = |reduce_only: bool| -> Decimal {
            self.mem.orders.values().filter(|o| o.side == want.side && o.reduce_only == reduce_only).map(|o| o.left).sum()
        };
        let reduce_only = qty + resting(true) <= -toward;
        if !reduce_only {
            // The worst case: every opening order of this side fills, no other does.
            let room = l.cap - toward.max(Decimal::ZERO) - resting(false);
            if ctx.locked() || qty > room {
                return None;
            }
        }

        let (crosses, touch) = match want.side {
            Side::Buy => (want.level >= ask, bid),
            Side::Sell => (want.level <= bid, ask),
        };
        let price = match (crosses, reduce_only) {
            (false, _) => want.level,
            // The market is already beyond the exit: take the better price.
            (true, true) if !self.outrun => touch,
            // An entry the market ran past waits until it is back.
            (true, _) => return None,
        };
        let trades_with_itself = self.mem.orders.values().any(|o| match want.side {
            Side::Buy => o.side == Side::Sell && o.price <= price,
            Side::Sell => o.side == Side::Buy && o.price >= price,
        });
        let reference = ctx.mark(&self.set.instrument).map_or(mid, |m| m.mark);
        let too_far = (price - reference).abs() > reference * self.set.band;
        let too_small = !reduce_only && meta.min_notional.is_some_and(|min| meta.notional(qty, price) < min);
        (!trades_with_itself && !too_far && !too_small).then_some((price, qty, reduce_only))
    }

    fn on_exec(&mut self, e: &ExecEvent, ctx: &mut Ctx<'_>) {
        self.mem.position = ctx.position_qty(&self.set.instrument);
        let finished = match &e.kind {
            ExecKind::Fill(f) => f.remaining.is_zero(),
            ExecKind::Cancelled { .. } | ExecKind::Reject { .. } => true,
            ExecKind::Ack | ExecKind::Triggered { .. } => false,
        };
        if let Some(order) = self.mem.orders.get_mut(&e.client_id) {
            let (cell, side) = (order.cell, order.side);
            if let ExecKind::Fill(f) = &e.kind {
                order.left = f.remaining;
                self.outrun = true;
                ctx.metric("grid_position", self.mem.position);
                if let Some(l) = &mut self.mem.ladder {
                    l.active_at = ctx.now();
                    l.move_filled(cell, side, f.qty);
                }
            }
            if finished {
                self.mem.orders.remove(&e.client_id);
            }
            if matches!(e.kind, ExecKind::Reject { .. }) {
                self.pause(cell, ctx.now());
            }
        } else if self.mem.closing.as_ref() == Some(&e.client_id) {
            if let ExecKind::Fill(f) = &e.kind {
                self.drained = !f.remaining.is_zero();
            }
            if finished {
                self.mem.closing = None;
            }
        } else if matches!(e.kind, ExecKind::Fill(_)) && self.mem.phase == Phase::Active {
            // The host closed the position: the cells no longer describe it.
            self.clear(ctx, false, "a fill the grid did not order");
        }
    }

    fn on_refused(&mut self, client_id: &str, now: DateTime<Utc>) {
        if let Some(order) = self.mem.orders.remove(client_id) {
            self.pause(order.cell, now);
        } else if self.mem.closing.as_deref() == Some(client_id) {
            self.mem.closing = None;
        }
    }

    fn pause(&mut self, cell: usize, now: DateTime<Utc>) {
        if let Some(c) = self.mem.ladder.as_mut().and_then(|l| l.cells.get_mut(cell)) {
            c.retry_at = Some(now + Duration::seconds(RETRY_SECS));
        }
    }

    /// Takes a mid every [`SAMPLE_SECS`] and updates the variance.
    fn sample(&mut self, ctx: &Ctx<'_>) {
        let mem = &mut self.mem;
        if mem.next_sample.is_some_and(|at| at > ctx.now()) {
            return;
        }
        let Some(mid) = ctx.book(&self.set.instrument).and_then(BookSnapshot::mid) else { return };
        mem.next_sample = Some(ctx.now() + Duration::seconds(SAMPLE_SECS));
        mem.mids.push_back(mid);
        if mem.mids.len() <= self.set.vol_window {
            return;
        }
        while mem.mids.len() > self.set.vol_window + 1 {
            mem.mids.pop_front();
        }
        let squares = mem.mids.iter().zip(mem.mids.iter().skip(1)).map(|(a, b)| {
            let r = b / a - Decimal::ONE;
            r * r
        });
        mem.var = Some(squares.sum::<Decimal>() / Decimal::from(self.set.vol_window));
        if let Some(l) = &mut mem.ladder {
            l.base_var = l.base_var.or(nonzero(mem.var));
        }
    }

    fn forget_mids(&mut self) {
        self.mem.mids.clear();
        self.mem.var = None;
    }

    /// Logs a message unless it repeats the last one.
    fn say(&mut self, ctx: &mut Ctx<'_>, message: String) {
        if self.mem.note != message {
            ctx.log(message.clone());
            self.mem.note = message;
        }
    }
}

impl Ladder {
    /// A fill re-arms the opposite level of its cell with the filled size.
    fn move_filled(&mut self, cell: usize, side: Side, qty: Decimal) {
        let Some(c) = self.cells.get_mut(cell) else { return };
        let (from, to) = match side {
            Side::Buy => (&mut c.buy, &mut c.sell),
            Side::Sell => (&mut c.sell, &mut c.buy),
        };
        *from -= qty;
        *to += qty;
    }
}

/// A market that did not move is no base to compare with.
fn nonzero(var: Option<Decimal>) -> Option<Decimal> {
    var.filter(|v| !v.is_zero())
}

impl Strategy for Grid {
    fn meta(&self) -> StrategyMeta {
        meta()
    }

    fn subscriptions(&self) -> Vec<Subscription> {
        vec![Subscription {
            instruments: vec![self.set.instrument.clone()],
            streams: vec![Stream::Book, Stream::Trades, Stream::Funding, Stream::Mark],
        }]
    }

    fn on_start(&mut self, ctx: &mut Ctx<'_>) {
        // A sample was missed while nobody ran: like stale data.
        if self.mem.next_sample.is_some_and(|at| ctx.now() >= at + Duration::seconds(SAMPLE_SECS)) {
            self.forget_mids();
        }
        ctx.set_timer(WORK, ctx.now() + Duration::seconds(WORK_SECS));
    }

    fn on_event(&mut self, ev: &Event, ctx: &mut Ctx<'_>) {
        match ev {
            Event::Timer(WORK) => {
                ctx.set_timer(WORK, ctx.now() + Duration::seconds(WORK_SECS));
                self.sample(ctx);
                self.work(ctx);
            }
            Event::Market(e) if matches!(e.payload, MdPayload::Book(_)) => {
                self.outrun = false;
                self.drained = false;
                self.work(ctx);
            }
            Event::Exec(e) => {
                self.on_exec(e, ctx);
                self.work(ctx);
            }
            // Retried by the timer, never from here: that could loop.
            Event::Refused { client_id, .. } => self.on_refused(client_id, ctx.now()),
            // A return across the gap is not a one-minute return.
            Event::Stale(_) => {
                self.forget_mids();
                // No newer book may come: closing goes on once a second without it.
                self.drained = false;
            }
            _ => {}
        }
    }

    fn on_stop(&mut self, _ctx: &mut Ctx<'_>) {}

    fn snapshot(&self) -> Value {
        json!(self.mem)
    }

    fn restore(&mut self, snapshot: &Value) -> Result<(), String> {
        let mut mem = Memory::deserialize(snapshot).map_err(|e| e.to_string())?;
        if (mem.phase == Phase::Active) != mem.ladder.is_some() {
            return Err("phase and ladder do not match".into());
        }
        if mem.ladder.as_ref().is_some_and(|l| l.cells.is_empty() || l.levels.len() != l.cells.len() + 1) {
            return Err("levels and cells do not match".into());
        }
        // A warmup knows the prices up to now, the snapshot those before the stop.
        if self.mem.next_sample > mem.next_sample {
            (mem.mids, mem.var, mem.next_sample) = (std::mem::take(&mut self.mem.mids), self.mem.var, self.mem.next_sample);
        }
        self.mem = mem;
        self.restored = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::runtime::config::LimitsCfg;
    use crate::platform::runtime::core::{build_account, Input, InputKind, InstanceCore, StepOut};
    use crate::platform::runtime::testkit::{self, book, btc, drive, input, instrument, schedules, t, trade};
    use crate::platform::strategies::registry;
    use rust_decimal_macros::dec;
    use shared_core::market::Execution;

    const MIN: i64 = 60_000;

    /// At a mid of 100: levels 97..=103, 2 units per level, cap 6.7 units.
    fn cfg(latency_ms: u32, changes: &[(&str, &str)]) -> InstanceCfg {
        let mut c = testkit::cfg(latency_ms);
        c.id = "grid-t".into();
        c.strategy = "grid".into();
        c.limits = LimitsCfg { max_position_usd: dec!(2000), collar_bps: dec!(1000), ..LimitsCfg::default() };
        let base = [
            ("levels", "3"),
            ("spacing_bps", "100"),
            ("order_usd", "200"),
            ("max_inventory_usd", "700"),
            ("maker_fee_bps", "2"),
            ("exit_bps", "100"),
            ("trend_stop_bps", "400"),
            ("cooldown_mins", "60"),
        ];
        for (name, value) in base.iter().chain(changes) {
            let value = value.parse::<i64>().map_or_else(|_| json!(value), |v| json!(v));
            c.params.insert((*name).into(), value);
        }
        c
    }

    fn new_core(c: &InstanceCfg) -> InstanceCore {
        let account = build_account(c, &[instrument()], schedules(), t(0)).unwrap();
        InstanceCore::new(c, account, registry::build(c).unwrap(), 1, t(0)).unwrap()
    }

    /// Drives one input; no test of this file may hit a limit of the risk gate.
    fn feed(core: &mut InstanceCore, input: Input) -> StepOut {
        let out = drive(core, input);
        assert!(out.refused.is_empty(), "{:?}", out.refused);
        out
    }

    fn quote(core: &mut InstanceCore, ms: i64, mid: Decimal) -> StepOut {
        feed(core, book(ms, mid - dec!(0.1), mid + dec!(0.1)))
    }

    /// Started, one book around 100 at `t(0)`, every order resting at `t(500)`.
    fn started(c: &InstanceCfg) -> InstanceCore {
        let mut core = new_core(c);
        feed(&mut core, input(0, InputKind::Start { warmup: false }));
        quote(&mut core, 0, dec!(100));
        feed(&mut core, input(500, InputKind::Tick));
        core
    }

    /// (side, price, remaining, reduce-only) of the open limit orders by price.
    fn open(core: &InstanceCore) -> Vec<(Side, Decimal, Decimal, bool)> {
        let mut all: Vec<_> = core
            .account()
            .exec()
            .open_orders()
            .into_iter()
            .filter_map(|o| {
                let OrderKind::Limit { price } = o.req.kind else { return None };
                Some((o.req.side, price, o.remaining(), o.req.reduce_only))
            })
            .collect();
        all.sort_by_key(|o| o.1);
        all
    }

    fn prices(core: &InstanceCore) -> Vec<Decimal> {
        open(core).iter().map(|o| o.1).collect()
    }

    /// Reduce-only flags of the market orders on their way; [`open`] leaves them out.
    fn closing(core: &InstanceCore) -> Vec<bool> {
        let all = core.account().exec().open_orders();
        all.iter().filter(|o| o.req.kind == OrderKind::Market).map(|o| o.req.reduce_only).collect()
    }

    fn position(core: &InstanceCore) -> Decimal {
        core.account().exec().position(&btc()).qty
    }

    fn memory(core: &InstanceCore) -> Memory {
        Memory::deserialize(core.snapshot().unwrap()).unwrap()
    }

    fn logged(out: &StepOut, text: &str) -> bool {
        out.log.iter().any(|r| r.line.contains(text))
    }

    fn refused(c: &InstanceCfg) -> String {
        registry::build(c).err().expect("must be refused").field
    }

    #[test]
    fn should_compute_known_levels() {
        let hundredth = dec!(0.01);
        let uniform = ladder(dec!(100), dec!(0.01), 2, Spacing::Uniform, hundredth);
        assert_eq!(uniform, [dec!(98), dec!(99), dec!(100), dec!(101), dec!(102)]);
        // 100 / 1.0201 = 98.0296, 100 / 1.01 = 99.0099.
        let log = ladder(dec!(100), dec!(0.01), 2, Spacing::Log, hundredth);
        assert_eq!(log, [dec!(98.03), dec!(99.01), dec!(100), dec!(101), dec!(102.01)]);
        // The centre goes to the tick grid like every other level.
        let coarse = ladder(dec!(100.04), dec!(0.01), 1, Spacing::Uniform, dec!(0.1));
        assert_eq!(coarse, [dec!(99), dec!(100), dec!(101)]);
    }

    #[test]
    fn should_refuse_spacing_that_does_not_pay_two_maker_fees() {
        for spacing in ["uniform", "log"] {
            for (bps, ok) in [("3.9", false), ("4", false), ("4.1", true)] {
                let c = cfg(0, &[("spacing", spacing), ("spacing_bps", bps)]);
                assert_eq!(registry::build(&c).is_ok(), ok, "{spacing} {bps}");
                if !ok {
                    assert_eq!(refused(&c), "params.spacing_bps");
                }
            }
        }
        // A higher declared fee moves the border.
        assert_eq!(refused(&cfg(0, &[("spacing_bps", "9"), ("maker_fee_bps", "5")])), "params.spacing_bps");
    }

    #[test]
    fn should_refuse_settings_the_risk_gate_would_block() {
        for (name, value, field) in [
            ("levels", "26", "params.levels"),
            ("max_inventory_usd", "2001", "params.max_inventory_usd"),
            ("max_inventory_usd", "200", "params.max_inventory_usd"),
            ("order_usd", "999", "params.order_usd"),
        ] {
            assert_eq!(refused(&cfg(0, &[(name, value)])), field, "{name} {value}");
        }
        let mut c = cfg(0, &[]);
        c.limits.collar_bps = dec!(100);
        assert_eq!(refused(&c), "limits.collar_bps", "no level would ever be sent");
        let mut c = cfg(0, &[]);
        c.limits.max_orders_per_sec = 1;
        assert_eq!(refused(&c), "limits.max_orders_per_sec");
        let mut c = cfg(0, &[]);
        c.instruments = vec!["binance_usdm:BTCUSDT:spot".parse().unwrap()];
        assert_eq!(refused(&c), "instruments", "the upper half sells short");
    }

    #[test]
    fn should_place_one_post_only_order_per_level_around_the_mid() {
        let c = cfg(50, &[]);
        let mut core = new_core(&c);
        feed(&mut core, input(0, InputKind::Start { warmup: false }));
        let out = quote(&mut core, 0, dec!(100));
        assert!(out.intents.len() == 6 && out.intents.iter().all(|o| o.tif == Tif::PostOnly && !o.reduce_only));
        feed(&mut core, input(5_000, InputKind::Tick));
        let side = |s: Side, p: Decimal| (s, p, dec!(2), false);
        let want = [
            side(Side::Buy, dec!(97)),
            side(Side::Buy, dec!(98)),
            side(Side::Buy, dec!(99)),
            side(Side::Sell, dec!(101)),
            side(Side::Sell, dec!(102)),
            side(Side::Sell, dec!(103)),
        ];
        assert_eq!(open(&core), want);
    }

    #[test]
    fn should_re_arm_the_opposite_level_after_a_fill() {
        for latency in [0, 50] {
            let mut core = started(&cfg(latency, &[]));
            feed(&mut core, trade(1_000, dec!(98.9), dec!(2), Side::Sell));
            assert_eq!(position(&core), dec!(2));
            feed(&mut core, input(1_100, InputKind::Tick));
            assert_eq!(prices(&core), [dec!(97), dec!(98), dec!(100), dec!(101), dec!(102), dec!(103)]);
            assert_eq!(open(&core)[2], (Side::Sell, dec!(100), dec!(2), true), "the exit only reduces");
            feed(&mut core, trade(2_000, dec!(100.1), dec!(2), Side::Buy));
            feed(&mut core, input(2_100, InputKind::Tick));
            assert_eq!(prices(&core), [dec!(97), dec!(98), dec!(99), dec!(101), dec!(102), dec!(103)]);
            let p = core.account().exec().position(&btc());
            assert_eq!((p.qty, p.realized), (dec!(0), dec!(2)), "one spacing earned on 2 units");
        }
    }

    #[test]
    fn should_re_arm_only_the_filled_size_of_a_partial_fill() {
        for latency in [0, 50] {
            let mut core = started(&cfg(latency, &[]));
            feed(&mut core, trade(1_000, dec!(98.9), dec!(0.5), Side::Sell));
            feed(&mut core, input(1_100, InputKind::Tick));
            let near = |core: &InstanceCore| -> Vec<_> {
                open(core).into_iter().filter(|o| (dec!(99)..=dec!(100)).contains(&o.1)).collect()
            };
            assert_eq!(near(&core), [(Side::Buy, dec!(99), dec!(1.5), false), (Side::Sell, dec!(100), dec!(0.5), true)]);
            feed(&mut core, trade(2_000, dec!(98.9), dec!(1.5), Side::Sell));
            feed(&mut core, input(2_100, InputKind::Tick));
            let sells = near(&core);
            assert!(sells.iter().all(|o| (o.0, o.1, o.3) == (Side::Sell, dec!(100), true)), "{sells:?}");
            assert_eq!(sells.iter().map(|o| o.2).sum::<Decimal>(), dec!(2));
        }
    }

    #[test]
    fn should_not_answer_every_crumb_with_its_own_order() {
        let mut core = started(&cfg(0, &[]));
        for i in 0..20 {
            feed(&mut core, trade(1_000 + i * 1_000, dec!(98.9), dec!(0.1), Side::Sell));
        }
        let exits: Vec<_> = open(&core).into_iter().filter(|o| o.1 == dec!(100)).collect();
        assert_eq!(exits.iter().map(|o| o.2).sum::<Decimal>(), dec!(2), "all of it is covered in the end");
        assert!(exits.len() <= 6, "{exits:?}");
    }

    /// One-way market, one level per second; returns the largest position seen.
    fn trend(core: &mut InstanceCore, cap: Decimal, step: Decimal) -> Decimal {
        let mut largest = dec!(0);
        for i in 1..=60 {
            let mid = dec!(100) + step * Decimal::from(i);
            let ms = i * 2_000;
            quote(core, ms, mid);
            feed(core, trade(ms + 500, mid, dec!(50), if step < dec!(0) { Side::Sell } else { Side::Buy }));
            feed(core, input(ms + 1_000, InputKind::Tick));
            let pos = position(core);
            largest = largest.max(pos.abs());
            assert!(pos.abs() * mid <= cap, "{pos} at {mid}");
            // Not even if everything that may open a position fills now.
            let opening = |side| -> Decimal { open(core).iter().filter(|o| o.0 == side && !o.3).map(|o| o.2).sum() };
            assert!((pos.max(dec!(0)) + opening(Side::Buy)) * mid <= cap);
            assert!((-pos.min(dec!(0)) + opening(Side::Sell)) * mid <= cap);
        }
        largest
    }

    #[test]
    fn should_never_exceed_the_inventory_cap_in_a_trend() {
        for latency in [0, 50] {
            for step in [dec!(-0.5), dec!(0.5)] {
                // 4.8 units: the third level of each side must stay out.
                let mut core = started(&cfg(latency, &[("max_inventory_usd", "500")]));
                assert_eq!(trend(&mut core, dec!(500), step), dec!(4), "{latency} {step}");
            }
            // Also without the stop: the grid follows the market but cannot buy more.
            let mut core = started(&cfg(latency, &[("trend_stop_bps", "10000")]));
            let largest = trend(&mut core, dec!(700), dec!(-0.5));
            assert!(largest >= dec!(6));
            assert_eq!(position(&core), largest, "carried through every rebuild");
        }
    }

    /// Three buys filled (average 98), then the market at `mid`.
    fn long_six(latency: u32, mid: Decimal) -> InstanceCore {
        let mut core = started(&cfg(latency, &[]));
        feed(&mut core, trade(1_000, dec!(96.9), dec!(50), Side::Sell));
        assert_eq!(position(&core), dec!(6));
        feed(&mut core, input(2_000, InputKind::Tick));
        quote(&mut core, 3_000, mid);
        for ms in [3_100, 3_200, 3_300] {
            feed(&mut core, input(ms, InputKind::Tick));
        }
        core
    }

    #[test]
    fn should_flatten_when_the_trend_stop_is_hit_and_wait_before_a_new_grid() {
        for latency in [0, 50] {
            let mut core = long_six(latency, dec!(94));
            assert_eq!((position(&core), open(&core).len(), closing(&core).len()), (dec!(0), 0, 0));
            quote(&mut core, 59 * MIN, dec!(94));
            assert!(open(&core).is_empty(), "cooling down");
            quote(&mut core, 61 * MIN, dec!(94));
            assert_eq!(memory(&core).ladder.unwrap().levels[3], dec!(94));
            assert_eq!(open(&core).len(), 6);
        }
    }

    /// A book at 94, past the trend stop of [`long_six`], with only 2.5 units to sell into.
    fn thin(ms: i64) -> Input {
        let Input { at, kind } = book(ms, dec!(93.9), dec!(94.1));
        let InputKind::Market(mut e) = kind else { unreachable!() };
        let MdPayload::Book(b) = &mut e.payload else { unreachable!() };
        b.bids[0].size = dec!(2.5);
        Input { at, kind: InputKind::Market(e) }
    }

    #[test]
    fn should_keep_closing_until_flat_when_the_book_is_thin() {
        let mut core = long_six(0, dec!(95));
        let left: Vec<_> = (0..4)
            .map(|i| {
                feed(&mut core, thin(10_000 + i * 1_500));
                position(&core)
            })
            .collect();
        assert_eq!(left, [dec!(3.5), dec!(1), dec!(0), dec!(0)]);
    }

    #[test]
    fn should_not_close_into_an_emptied_book_unless_the_feed_is_dead() {
        let mut core = long_six(0, dec!(95));
        let mut sent = |input| feed(&mut core, input).intents.len();
        assert_eq!(sent(thin(10_000)), 1);
        assert_eq!(sent(input(11_500, InputKind::Tick)), 0, "nothing left to close against");
        assert_eq!(sent(thin(11_600)), 1, "the new book is used at once");
        assert_eq!(sent(thin(11_700)), 0, "still at most one per second");
        assert_eq!(sent(thin(12_700)), 1);
        assert_eq!(position(&core), dec!(0));

        let mut core = long_six(0, dec!(95));
        feed(&mut core, thin(10_000));
        feed(&mut core, input(12_000, InputKind::Stale { instrument: btc(), reason: "test".into() }));
        let out = feed(&mut core, input(13_100, InputKind::Tick));
        assert!(out.intents.len() == 1 && out.intents[0].reduce_only, "{:?}", out.intents);
    }

    #[test]
    fn should_rebuild_around_the_market_when_it_leaves_the_range_and_keep_the_position() {
        for latency in [0, 50] {
            // 96.03 is 1 % below the lowest level.
            let core = long_six(latency, dec!(96.1));
            assert_eq!(memory(&core).ladder.unwrap().levels[3], dec!(100));
            let core = long_six(latency, dec!(96));
            assert_eq!(memory(&core).ladder.unwrap().levels[3], dec!(96));
            assert_eq!(position(&core), dec!(6));
            // 96 * 1.01 = 96.96 and so on, to the tick; 200 / 96 = 2.083 each. Buys would
            // pass the cap. Two exits fit into the position, the third would flip it.
            let exits = [(dec!(97), true), (dec!(97.9), true), (dec!(98.9), false)];
            assert_eq!(open(&core), exits.map(|(p, reduce)| (Side::Sell, p, dec!(2.083), reduce)), "{latency}");
        }
    }

    #[test]
    fn should_rebuild_after_a_long_time_without_fills() {
        let mut core = started(&cfg(0, &[("max_inactive_mins", "30")]));
        feed(&mut core, trade(10 * MIN, dec!(98.9), dec!(2), Side::Sell));
        quote(&mut core, 39 * MIN, dec!(100.5));
        assert_eq!(memory(&core).ladder.unwrap().levels[3], dec!(100), "counted from the last fill");
        let out = quote(&mut core, 40 * MIN, dec!(100.5));
        assert!(logged(&out, "no fill"));
        assert_eq!(memory(&core).ladder.unwrap().levels[3], dec!(100.5));
    }

    #[test]
    fn should_rebuild_when_the_volatility_changes() {
        let mut core = started(&cfg(0, &[("vol_window_mins", "5"), ("vol_change", "0.5")]));
        let mut rebuilt_at = None;
        for i in 1..=40 {
            let swing = if i <= 20 { dec!(0.2) } else { dec!(0.4) };
            let mid = dec!(100) + if i % 2 == 0 { swing } else { dec!(0) };
            let mut out = quote(&mut core, i * MIN, mid);
            out.log.extend(feed(&mut core, input(i * MIN + 1_500, InputKind::Tick)).log);
            if logged(&out, "volatility") {
                rebuilt_at.get_or_insert(i);
            }
        }
        let at = rebuilt_at.expect("rebuilt");
        assert!((22..=26).contains(&at), "{at}: not in the calm half, soon after the change");
    }

    #[test]
    fn should_hold_levels_beyond_the_price_collar_back_until_they_are_near() {
        let mut c = cfg(0, &[]);
        c.limits.collar_bps = dec!(250);
        let mut core = started(&c);
        assert_eq!(prices(&core), [dec!(98), dec!(99), dec!(101), dec!(102)]);
        quote(&mut core, 2_000, dec!(99.2));
        assert_eq!(prices(&core), [dec!(97), dec!(98), dec!(99), dec!(101), dec!(102)]);
    }

    #[test]
    fn should_stay_below_the_order_rate_with_many_levels() {
        for latency in [0, 50] {
            let mut core = started(&cfg(latency, &[("levels", "20"), ("spacing_bps", "20"), ("order_usd", "30")]));
            for i in 1..=6 {
                quote(&mut core, i * 1_000, dec!(100));
            }
            feed(&mut core, input(7_000, InputKind::Tick));
            assert_eq!(open(&core).len(), 40);
        }
    }

    #[test]
    fn should_only_reduce_while_locked_and_fill_up_again_after() {
        let mut core = started(&cfg(0, &[]));
        feed(&mut core, trade(1_000, dec!(98.9), dec!(2), Side::Sell));
        feed(&mut core, input(2_000, InputKind::Kill { on: true, reason: "test".into() }));
        quote(&mut core, 4_000, dec!(99.5));
        assert_eq!(open(&core), [(Side::Sell, dec!(100), dec!(2), true)]);
        feed(&mut core, input(5_000, InputKind::Kill { on: false, reason: String::new() }));
        quote(&mut core, 6_000, dec!(99.5));
        assert_eq!(prices(&core), [dec!(97), dec!(98), dec!(100), dec!(101), dec!(102), dec!(103)]);
    }

    #[test]
    fn should_put_the_same_orders_back_after_stale_data() {
        let mut core = started(&cfg(50, &[]));
        feed(&mut core, trade(1_000, dec!(98.9), dec!(2), Side::Sell));
        feed(&mut core, input(1_100, InputKind::Tick));
        let before = open(&core);
        feed(&mut core, input(8_000, InputKind::Stale { instrument: btc(), reason: "test".into() }));
        feed(&mut core, input(9_000, InputKind::Tick));
        assert!(open(&core).is_empty());
        quote(&mut core, 10_000, dec!(99.5));
        assert_eq!(open(&core), before);
    }

    #[test]
    fn should_start_over_when_the_host_flattens() {
        let mut core = started(&cfg(0, &[]));
        feed(&mut core, trade(1_000, dec!(98.9), dec!(2), Side::Sell));
        quote(&mut core, 1_500, dec!(99));
        feed(&mut core, input(2_000, InputKind::Flatten));
        assert_eq!(position(&core), dec!(0));
        quote(&mut core, 4_000, dec!(99));
        let l = memory(&core).ladder.unwrap();
        assert_eq!((l.levels[3], open(&core).len()), (dec!(99), 6));
    }

    /// A new generation that gets `core`'s snapshot and, as asked, its
    /// position and open orders.
    fn restarted(core: &InstanceCore, with_position: bool, with_orders: bool) -> InstanceCore {
        let c = cfg(50, &[]);
        let mut account = build_account(&c, &[instrument()], schedules(), t(0)).unwrap();
        if with_position {
            account.exec_mut().restore_position(core.account().exec().position(&btc()));
        }
        if with_orders {
            for o in core.account().exec().open_orders() {
                account.exec_mut().restore_order(o, t(10_000));
            }
        }
        let mut fresh = InstanceCore::new(&c, account, registry::build(&c).unwrap(), 2, t(10_000)).unwrap();
        fresh.restore_strategy(&core.snapshot().unwrap()).unwrap();
        feed(&mut fresh, input(10_000, InputKind::Start { warmup: false }));
        quote(&mut fresh, 10_100, dec!(99.5));
        for ms in [10_200, 11_500, 12_500] {
            feed(&mut fresh, input(ms, InputKind::Tick));
        }
        fresh
    }

    #[test]
    fn should_not_duplicate_levels_after_a_restore() {
        let mut core = started(&cfg(50, &[]));
        feed(&mut core, trade(1_000, dec!(98.9), dec!(0.5), Side::Sell));
        quote(&mut core, 2_000, dec!(99.5));
        let before = open(&core);
        assert_eq!(before.len(), 7);
        let ids = |c: &InstanceCore| -> Vec<String> {
            c.account().exec().open_orders().into_iter().map(|o| o.req.client_id).collect()
        };
        let kept = restarted(&core, true, true);
        assert_eq!((open(&kept), ids(&kept)), (before.clone(), ids(&core)), "orders survived: nothing to add");
        let lost = restarted(&core, true, false);
        assert_eq!(open(&lost), before, "orders lost: each comes back once");
        assert!(ids(&lost).iter().all(|id| id.starts_with("grid-t-2-")));
    }

    #[test]
    fn should_start_over_when_the_restored_state_does_not_match_the_account() {
        let mut core = started(&cfg(50, &[]));
        feed(&mut core, trade(1_000, dec!(98.9), dec!(2), Side::Sell));
        quote(&mut core, 2_000, dec!(99.5));
        let fresh = restarted(&core, false, true);
        assert_eq!(memory(&fresh).ladder.unwrap().levels[3], dec!(99.5));
        assert_eq!(open(&fresh).len(), 6);
        assert!(open(&fresh).iter().all(|o| o.2 == dec!(2.010) && !o.3));
    }

    /// The warmup has seen the time the host was down, the snapshot has not.
    #[test]
    fn should_not_put_an_older_history_over_the_warmed_up_one() {
        let sampled = |next: i64, mids: [Decimal; 2], var| Memory {
            next_sample: Some(t(next)),
            mids: mids.into(),
            var: Some(var),
            note: format!("at {next}"),
            ..Memory::default()
        };
        let (old, new) = (sampled(MIN, [dec!(90), dec!(91)], dec!(0.5)), sampled(60 * MIN, [dec!(100), dec!(101)], dec!(0.1)));
        for (warmed, snapshot) in [(&new, &old), (&old, &new), (&Memory::default(), &new)] {
            let mut core = started(&cfg(0, &[]));
            core.restore_strategy(&json!(warmed)).unwrap();
            core.restore_strategy(&json!(snapshot)).unwrap();
            let got = memory(&core);
            assert_eq!((got.mids, got.var, got.next_sample), (new.mids.clone(), new.var, new.next_sample));
            assert_eq!(got.note, snapshot.note, "everything else is the snapshot's");
        }
    }

    /// Without a warmup: a return over the break is not a one-minute return.
    #[test]
    fn should_not_measure_a_return_across_the_break() {
        for (down_secs, kept) in [(1, true), (2 * SAMPLE_SECS, false)] {
            let c = cfg(0, &[]);
            let mem = Memory { next_sample: Some(t(MIN)), mids: [dec!(90), dec!(91)].into(), var: Some(dec!(0.5)), ..Memory::default() };
            let account = build_account(&c, &[instrument()], schedules(), t(0)).unwrap();
            let now = MIN + down_secs * 1_000;
            let mut core = InstanceCore::new(&c, account, registry::build(&c).unwrap(), 2, t(now)).unwrap();
            core.restore_strategy(&json!(mem)).unwrap();
            feed(&mut core, input(now, InputKind::Start { warmup: false }));
            let got = memory(&core);
            assert_eq!((got.mids.len(), got.var.is_some()), if kept { (2, true) } else { (0, false) }, "{down_secs} s");
        }
    }

    #[test]
    fn should_refuse_a_broken_snapshot() {
        let mut core = started(&cfg(0, &[]));
        let good = core.snapshot().unwrap();
        for (path, value) in [("/phase", json!(5)), ("/ladder", json!(null)), ("/ladder/levels", json!(["1", "2"]))] {
            let mut bad = good.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(core.restore_strategy(&bad).is_err(), "{path}");
        }
        core.restore_strategy(&good).unwrap();
        assert_eq!(core.snapshot().unwrap(), good);
    }

    /// A noisy market: 0.0..=0.3 up or down per second, prints on both sides.
    fn random_walk(seed: u64, steps: i64) -> Vec<Input> {
        let mut x = seed;
        let mut next = move |n: u64| {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (x >> 33) % n
        };
        let mut ticks: i64 = 1_000;
        let mut out = vec![input(0, InputKind::Start { warmup: false })];
        for i in 1..=steps {
            ticks = (ticks + next(7) as i64 - 3).max(100);
            let mid = Decimal::new(ticks, 1);
            let ms = i * 1_000;
            out.push(book(ms, mid - dec!(0.1), mid + dec!(0.1)));
            let side = if next(2) == 0 { Side::Buy } else { Side::Sell };
            let qty = Decimal::new(next(4_000) as i64 + 1, 3);
            out.push(trade(ms + 300, mid, qty, side));
            out.push(input(ms + 600, InputKind::Tick));
        }
        out
    }

    #[test]
    fn should_hold_its_invariants_in_a_noisy_market() {
        let (mut rebuilds, mut stops) = (0, 0);
        for seed in 1..=6 {
            let mut core = new_core(&cfg(50, &[("vol_window_mins", "5"), ("cooldown_mins", "5")]));
            for i in random_walk(seed, 1_500) {
                let out = feed(&mut core, i);
                rebuilds += usize::from(logged(&out, "new grid"));
                stops += usize::from(logged(&out, "trend stop"));
                let m = memory(&core);
                let orders = open(&core);
                let opening = |side| -> Decimal { orders.iter().filter(|o| o.0 == side && !o.3).map(|o| o.2).sum() };
                let pos = position(&core);
                assert_eq!(m.position, pos);
                let market = closing(&core);
                assert!(market.len() <= 1 && market.iter().all(|reduce_only| *reduce_only), "{market:?}");
                let Some(l) = m.ladder else { continue };
                assert!(l.cells.iter().all(|c| c.buy + c.sell == l.unit && c.buy >= dec!(0) && c.sell >= dec!(0)), "{l:?}");
                assert!(pos.max(dec!(0)) + opening(Side::Buy) <= l.cap.max(pos), "{pos} {orders:?}");
                assert!(-pos.min(dec!(0)) + opening(Side::Sell) <= l.cap.max(-pos), "{pos} {orders:?}");
                let best = |side| orders.iter().filter(move |o| o.0 == side).map(|o| o.1);
                if let (Some(b), Some(a)) = (best(Side::Buy).max(), best(Side::Sell).min()) {
                    assert!(b < a, "would trade with itself: {orders:?}");
                }
                for (i, cell) in l.cells.iter().enumerate() {
                    for (side, want) in [(Side::Buy, cell.buy), (Side::Sell, cell.sell)] {
                        let sent: Decimal = m.orders.values().filter(|o| o.cell == i && o.side == side).map(|o| o.left).sum();
                        assert!(sent <= want, "level {i} {side:?}: {sent} of {want}");
                    }
                }
            }
        }
        assert!(rebuilds > 12 && stops > 0, "rebuilds {rebuilds}, stops {stops}: too quiet to prove anything");
    }

    fn replay(inputs: &[Input]) -> (Vec<String>, String) {
        let mut core = new_core(&cfg(50, &[("vol_window_mins", "5")]));
        let lines = inputs.iter().flat_map(|i| feed(&mut core, i.clone()).log).map(|r| r.line).collect();
        (lines, core.digest())
    }

    #[test]
    fn should_give_the_same_digest_for_the_same_fixture() {
        let inputs = random_walk(7, 1_000);
        let (lines, digest) = replay(&inputs);
        assert_eq!(replay(&inputs).1, digest);
        assert!(lines.iter().filter(|l| l.contains("Intent")).count() > 50);
        assert_ne!(replay(&random_walk(8, 1_000)).1, digest);
    }

    #[test]
    fn should_not_change_past_decisions_when_the_future_is_cut() {
        let inputs = random_walk(7, 1_000);
        let (all, _) = replay(&inputs);
        for cut in [1, 500, 1_501, 2_750] {
            let (part, _) = replay(&inputs[..cut]);
            assert_eq!(part[..], all[..part.len()], "cut at {cut}");
        }
    }

    #[test]
    fn should_ship_configs_that_build_and_state_the_real_maker_fee() {
        let c = InstanceCfg::from_yaml(include_str!("../../../../../config/strategies/grid-sol.yaml")).unwrap();
        assert_eq!((c.id.as_str(), c.strategy.as_str()), ("grid-sol", "grid"));
        registry::build(&c).unwrap();
        for id in &c.instruments {
            let rates = schedules()[id.venue.as_str()].rates(&id.symbol, &c.fee_tier[&id.venue]).unwrap();
            assert_eq!(c.params["maker_fee_bps"].as_str().unwrap().parse(), Ok(rates.maker_bps));
        }
    }
}
