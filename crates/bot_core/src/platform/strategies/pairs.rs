//! Two-leg mean reversion with a static hedge ratio (catalog SA-1).
//!
//! The close of a minute is the last trade of each perp before the minute ended
//! on the runtime clock. The [`Model`] is fitted on the trailing window that
//! ends one bar **before** the bar it judges:
//! `ln a = alpha + beta * ln b + sigma * z`, where `a` is the first instrument
//! of the config and `b` the hedge.
//!
//! Entry at `entry_z`, only if the expected edge pays for both round trips and
//! the funding. An open trade keeps the model it was opened with, so its `z` is
//! its own P&L: exit at `exit_z`, stop at `stop_z`, time stop after some
//! half-lives. After any exit the next entry waits until `z` was back inside
//! `exit_z`, so neither the exit nor the stop level can flap.
//!
//! Both legs go out together at market. If one is refused, rejected or only
//! partly filled, or the timeout passes, everything is closed at market.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use chrono::{DateTime, Duration, Utc};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_core::market::{ExecKind, InstrumentId, Kind, MdEvent, MdPayload, OrderKind, Stream, Subscription, Tif};
use shared_core::types::Side;

use crate::platform::runtime::{
    Category, Ctx, Event, FieldError, InstanceCfg, NewOrder, ParamKind, ParamSpec, Params, Strategy, StrategyMeta, TimerId,
};

const MINUTE: TimerId = 1;
const LEG_TIMEOUT: TimerId = 2;
const RETRY: TimerId = 3;

/// Pause between two attempts to close what is left of a leg.
const RETRY_SECS: i64 = 1;

/// Share of the window that must have closes, percent.
const MIN_COVERAGE_PCT: usize = 90;

/// A hedge ratio outside `1 / MAX_BETA ..= MAX_BETA` leaves one leg nearly
/// unhedged.
const MAX_BETA: Decimal = dec!(5);

const BPS: Decimal = dec!(10000);

/// Static description.
#[must_use]
pub fn meta() -> StrategyMeta {
    let int = |name, (min, max), default: i64, description| ParamSpec {
        name,
        kind: ParamKind::Int { min, max },
        default: Some(json!(default)),
        description,
    };
    let decimal = |name, (min, max): (Decimal, i64), default: Option<&str>, description| ParamSpec {
        name,
        kind: ParamKind::Decimal { min, max: Decimal::from(max) },
        default: default.map(|d| json!(d)),
        description,
    };
    let tenth = Decimal::new(1, 1);
    StrategyMeta {
        name: "pairs",
        category: Category::StatArb,
        version: 1,
        description: "Two-leg mean reversion with a static hedge ratio.",
        params: vec![
            int("window_mins", (30, 1_440), 480, "Trailing window of the hedge ratio, spread deviation and half-life."),
            decimal("entry_z", (tenth, 20), Some("2"), "Open when the spread is this many deviations away."),
            decimal("exit_z", (Decimal::ZERO, 20), Some("0.5"), "Close when it is back inside; below entry_z."),
            decimal("stop_z", (tenth, 50), Some("4"), "Give up when it moves this far; above entry_z."),
            int("min_half_life_mins", (1, 1_440), 5, "A faster spread is noise of the prints."),
            int("max_half_life_mins", (1, 1_440), 120, "A slower spread does not revert within the window."),
            decimal("time_stop_half_lives", (tenth, 100), Some("3"), "Close after this many half-lives."),
            decimal("gross_usd", (Decimal::TEN, 1_000_000), Some("2000"), "Both legs together, quote units."),
            decimal("taker_fee_bps", (Decimal::ZERO, 100), None, "Taker fee of the instance's fee tier."),
            decimal("slippage_bps", (Decimal::ZERO, 100), Some("1"), "Assumed half spread and impact of one order."),
            int("leg_timeout_ms", (100, 30_000), 3_000, "Both legs must be filled by then, else the trade is closed."),
        ],
    }
}

/// Validated parameters.
#[derive(Debug, Clone)]
struct Cfg {
    window_mins: i64,
    entry_z: Decimal,
    exit_z: Decimal,
    stop_z: Decimal,
    min_half_life: Decimal,
    max_half_life: Decimal,
    time_stop_half_lives: Decimal,
    gross_usd: Decimal,
    /// Fee and slippage of one order.
    order_cost_bps: Decimal,
    leg_timeout: Duration,
}

/// Builds the strategy from validated parameters.
///
/// # Errors
/// Anything but two perps, or levels that are not `exit < entry < stop`.
pub fn build(cfg: &InstanceCfg, params: &Params) -> Result<Box<dyn Strategy>, FieldError> {
    Ok(Box::new(Pairs::new(cfg, params)?))
}

/// Closes of both legs at the end of one minute (minutes since the epoch).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Bar {
    minute: i64,
    close: [Decimal; 2],
}

/// Least-squares line `y = intercept + slope * x`.
#[derive(Debug, Clone, Copy)]
struct Line {
    intercept: f64,
    slope: f64,
    /// Sum of squared residuals.
    sse: f64,
}

/// `None` for fewer than 3 points or a constant `x`.
fn ols(points: &[(f64, f64)]) -> Option<Line> {
    if points.len() < 3 {
        return None;
    }
    let n = points.len() as f64;
    let (mx, my) = points.iter().fold((0.0, 0.0), |(x, y), p| (x + p.0 / n, y + p.1 / n));
    let (sxx, sxy) = points.iter().fold((0.0, 0.0), |(xx, xy), (x, y)| (xx + (x - mx) * (x - mx), xy + (x - mx) * (y - my)));
    let slope = sxy / sxx;
    let intercept = my - slope * mx;
    let sse = points.iter().map(|(x, y)| (y - intercept - slope * x).powi(2)).sum();
    slope.is_finite().then_some(Line { intercept, slope, sse })
}

/// Half-life in bars of `s[t] = c + phi * s[t - 1] + noise`; `None` when the
/// series does not revert. `spread` is (minute, value) in time order; a step
/// over a hole is not one step of the process and is left out.
fn half_life(spread: &[(i64, f64)]) -> Option<f64> {
    let steps: Vec<(f64, f64)> =
        spread.windows(2).filter(|w| w[1].0 == w[0].0 + 1).map(|w| (w[0].1, w[1].1)).collect();
    let phi = ols(&steps)?.slope;
    (phi > 0.0 && phi < 1.0).then(|| -std::f64::consts::LN_2 / phi.ln())
}

/// Rounded, so that a stored model is exactly the one in memory.
fn decimal(x: f64, dp: u32) -> Option<Decimal> {
    Decimal::from_f64_retain(x).map(|d| d.round_dp(dp))
}

fn float(x: Decimal) -> f64 {
    x.to_f64().unwrap_or(f64::NAN)
}

/// Relation of the two legs, see the module docs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Model {
    alpha: Decimal,
    /// Hedge notional per unit of notional of the first leg.
    beta: Decimal,
    /// Deviation of the spread, as a fraction of the first leg's notional.
    sigma: Decimal,
    half_life_mins: Decimal,
}

impl Model {
    /// `None` when the closes do not describe a mean-reverting spread.
    fn fit<'a>(bars: impl Iterator<Item = &'a Bar>) -> Option<Self> {
        let logs: Vec<(i64, (f64, f64))> =
            bars.map(|b| (b.minute, (float(b.close[1]).ln(), float(b.close[0]).ln()))).collect();
        let points: Vec<(f64, f64)> = logs.iter().map(|(_, p)| *p).collect();
        let line = ols(&points)?;
        let sigma = (line.sse / (points.len() as f64 - 2.0)).sqrt();
        let spread: Vec<(i64, f64)> =
            logs.iter().map(|(minute, (x, y))| (*minute, y - line.intercept - line.slope * x)).collect();
        let model = Self {
            alpha: decimal(line.intercept, 12)?,
            beta: decimal(line.slope, 12)?,
            sigma: decimal(sigma, 12)?,
            half_life_mins: decimal(half_life(&spread)?, 4)?,
        };
        (model.sigma > Decimal::ZERO).then_some(model)
    }

    /// Deviation of `bar` from the relation, in sigmas.
    fn z(&self, bar: &Bar) -> Option<Decimal> {
        let spread = float(bar.close[0]).ln() - float(self.alpha) - float(self.beta) * float(bar.close[1]).ln();
        decimal(spread / float(self.sigma), 6)
    }

    /// Mean notional of the two legs per unit of notional of the first one.
    fn mean_leg(&self) -> Decimal {
        (Decimal::ONE + self.beta) / Decimal::TWO
    }
}

/// An open or opening trade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Trade {
    /// Frozen at entry.
    model: Model,
    /// Signed quantity of each leg, venue units.
    target: [Decimal; 2],
    time_stop: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Phase {
    #[default]
    Idle,
    /// Entry orders are out.
    Opening(Trade),
    Holding(Trade),
    /// Getting flat, whatever it takes.
    Closing,
}

/// Everything that survives a restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct State {
    bars: VecDeque<Bar>,
    phase: Phase,
    /// Unfinished order of each leg.
    live: [Option<String>; 2],
    /// `false` after a trade, until the spread was back inside `exit_z`.
    armed: bool,
}

struct Pairs {
    legs: [InstrumentId; 2],
    cfg: Cfg,
    /// The minute that ends at the next [`MINUTE`] timer.
    minute: i64,
    /// Last trade price; `None` once prints may have been missed.
    last: [Option<Decimal>; 2],
    /// Predicted funding rate per interval.
    rate: [Option<Decimal>; 2],
    state: State,
}

fn minute_of(ts: DateTime<Utc>) -> i64 {
    ts.timestamp().div_euclid(60)
}

/// Market order for a signed quantity.
fn market(ctx: &mut Ctx<'_>, instrument: &InstrumentId, qty: Decimal, reduce_only: bool) -> String {
    ctx.submit(NewOrder {
        instrument: instrument.clone(),
        side: if qty > Decimal::ZERO { Side::Buy } else { Side::Sell },
        qty: qty.abs(),
        kind: OrderKind::Market,
        tif: Tif::Ioc,
        reduce_only,
    })
}

impl Pairs {
    fn new(cfg: &InstanceCfg, params: &Params) -> Result<Self, FieldError> {
        let legs: [InstrumentId; 2] =
            cfg.instruments.clone().try_into().map_err(|_| FieldError::new("instruments", "pairs trades exactly two"))?;
        if legs.iter().any(|l| l.kind != Kind::Perp) {
            return Err(FieldError::new("instruments", "both legs must be perps: either one can be the short leg"));
        }
        let p = Cfg {
            window_mins: params.int("window_mins")?,
            entry_z: params.decimal("entry_z")?,
            exit_z: params.decimal("exit_z")?,
            stop_z: params.decimal("stop_z")?,
            min_half_life: params.int("min_half_life_mins")?.into(),
            max_half_life: params.int("max_half_life_mins")?.into(),
            time_stop_half_lives: params.decimal("time_stop_half_lives")?,
            gross_usd: params.decimal("gross_usd")?,
            order_cost_bps: params.decimal("taker_fee_bps")? + params.decimal("slippage_bps")?,
            leg_timeout: Duration::milliseconds(params.int("leg_timeout_ms")?),
        };
        if p.exit_z >= p.entry_z {
            return Err(FieldError::new("params.exit_z", "must be below entry_z"));
        }
        if p.stop_z <= p.entry_z {
            return Err(FieldError::new("params.stop_z", "must be above entry_z"));
        }
        if p.min_half_life > p.max_half_life {
            return Err(FieldError::new("params.min_half_life_mins", "must not be above max_half_life_mins"));
        }
        Ok(Self {
            legs,
            cfg: p,
            minute: 0,
            last: [None; 2],
            rate: [None; 2],
            state: State { bars: VecDeque::new(), phase: Phase::Idle, live: [None, None], armed: true },
        })
    }

    fn held(&self, ctx: &Ctx<'_>) -> [Decimal; 2] {
        [ctx.position_qty(&self.legs[0]), ctx.position_qty(&self.legs[1])]
    }

    fn both_fresh(&self, ctx: &Ctx<'_>) -> bool {
        self.legs.iter().all(|l| ctx.book(l).is_some())
    }

    fn schedule_minute(&mut self, ctx: &mut Ctx<'_>) {
        self.minute = minute_of(ctx.now());
        ctx.set_timer(MINUTE, DateTime::UNIX_EPOCH + Duration::minutes(self.minute + 1));
    }

    fn on_market(&mut self, ev: &MdEvent) {
        let Some(leg) = self.legs.iter().position(|l| *l == ev.instrument) else { return };
        match &ev.payload {
            MdPayload::Trade(t) => self.last[leg] = Some(t.price),
            MdPayload::Funding(f) if f.predicted => self.rate[leg] = Some(f.rate),
            MdPayload::Gap(g) if g.stream == Stream::Trades => self.last[leg] = None,
            _ => {}
        }
    }

    /// The running minute is over: judge its close by the bars before it, then
    /// add it to them.
    fn on_minute(&mut self, ctx: &mut Ctx<'_>) {
        let minute = self.minute;
        self.schedule_minute(ctx);
        let bar = match self.last {
            [Some(a), Some(b)] => Some(Bar { minute, close: [a, b] }),
            _ => None,
        };
        self.state.bars.retain(|b| b.minute >= minute - self.cfg.window_mins);
        // After a hole in the clock this close is old news.
        let current = bar.filter(|_| self.minute == minute + 1);
        match &self.state.phase {
            Phase::Idle => {
                if let Some(bar) = current {
                    self.look_for_entry(&bar, ctx);
                }
            }
            Phase::Holding(trade) => {
                if let Some(why) = self.exit_reason(trade, current.as_ref(), ctx).filter(|_| self.both_fresh(ctx)) {
                    self.close(&why, ctx);
                }
            }
            Phase::Opening(_) | Phase::Closing => {}
        }
        if let Some(bar) = bar.filter(|b| self.state.bars.back().is_none_or(|last| last.minute < b.minute)) {
            self.state.bars.push_back(bar);
        }
    }

    /// Fit on the stored bars; `None` while too many are missing.
    fn model(&self) -> Option<Model> {
        let enough = self.state.bars.len() * 100 >= usize::try_from(self.cfg.window_mins).ok()? * MIN_COVERAGE_PCT;
        enough.then(|| Model::fit(self.state.bars.iter())).flatten()
    }

    fn look_for_entry(&mut self, bar: &Bar, ctx: &mut Ctx<'_>) {
        let Some(model) = self.model() else { return };
        let Some(z) = model.z(bar) else { return };
        ctx.metric("z", z);
        ctx.metric("beta", model.beta);
        ctx.metric("half_life_mins", model.half_life_mins);
        if z.abs() <= self.cfg.exit_z {
            self.state.armed = true;
        }
        let signal = self.state.armed
            && (self.cfg.entry_z..self.cfg.stop_z).contains(&z.abs())
            && (self.cfg.min_half_life..=self.cfg.max_half_life).contains(&model.half_life_mins)
            && (Decimal::ONE / MAX_BETA..=MAX_BETA).contains(&model.beta);
        if !signal || ctx.locked() || !self.both_fresh(ctx) {
            return;
        }
        // A cheap first leg is bought, a dear one sold.
        let long = z < Decimal::ZERO;
        let Some(funding) = self.funding_bps(&model, long, ctx) else {
            ctx.log(format!("signal z {z} skipped: funding rate not known"));
            return;
        };
        let edge = (z.abs() - self.cfg.exit_z) * model.sigma * BPS / model.mean_leg();
        let cost = Decimal::from(4) * self.cfg.order_cost_bps + funding;
        if edge <= cost {
            ctx.log(format!("signal z {z} skipped: edge {edge:.2} bps, cost {cost:.2} bps"));
            return;
        }
        let Some(target) = self.size(&model, long, ctx) else {
            ctx.log(format!("signal z {z} skipped: gross_usd is too small for the lots"));
            return;
        };
        ctx.log(format!(
            "open z {z} beta {:.4} half-life {} min, edge {edge:.2} bps, cost {cost:.2} bps",
            model.beta, model.half_life_mins
        ));
        let hold = (model.half_life_mins * self.cfg.time_stop_half_lives * Decimal::from(60_000)).to_i64().unwrap_or(0);
        let time_stop = ctx.now() + Duration::milliseconds(hold);
        for (leg, qty) in target.into_iter().enumerate() {
            self.state.live[leg] = Some(market(ctx, &self.legs[leg], qty, false));
        }
        ctx.set_timer(LEG_TIMEOUT, ctx.now() + self.cfg.leg_timeout);
        self.state.phase = Phase::Opening(Trade { model, target, time_stop });
    }

    /// Funding both legs are expected to pay over one half-life, bps of the mean
    /// leg. Income counts as 0. `None` without a rate or interval for each leg.
    fn funding_bps(&self, model: &Model, long: bool, ctx: &Ctx<'_>) -> Option<Decimal> {
        let direction = if long { Decimal::ONE } else { Decimal::NEGATIVE_ONE };
        let mut per_hour = Decimal::ZERO;
        for (leg, weight) in [direction, -direction * model.beta].into_iter().enumerate() {
            let hours = ctx.instrument(&self.legs[leg])?.funding_interval_h.filter(|h| *h > 0)?;
            per_hour += self.rate[leg]? * weight / Decimal::from(hours);
        }
        let paid = per_hour * model.half_life_mins / Decimal::from(60);
        Some(paid.max(Decimal::ZERO) * BPS / model.mean_leg())
    }

    /// Signed quantities. The leg with the coarser lot is rounded first and the
    /// other one hedges what is left of it.
    fn size(&self, model: &Model, long: bool, ctx: &Ctx<'_>) -> Option<[Decimal; 2]> {
        let mut unit = [Decimal::ZERO; 2];
        let mut metas = Vec::with_capacity(2);
        for (leg, id) in self.legs.iter().enumerate() {
            let meta = ctx.instrument(id)?;
            unit[leg] = meta.notional(Decimal::ONE, ctx.book(id)?.mid()?);
            metas.push(meta);
        }
        if unit.iter().any(|u| *u <= Decimal::ZERO) {
            return None;
        }
        let first_usd = self.cfg.gross_usd / (Decimal::ONE + model.beta);
        let mut qty = [Decimal::ZERO; 2];
        if metas[0].lot_size * unit[0] >= metas[1].lot_size * unit[1] {
            qty[0] = metas[0].floor_qty(first_usd / unit[0]);
            qty[1] = metas[1].floor_qty(qty[0] * unit[0] * model.beta / unit[1]);
        } else {
            qty[1] = metas[1].floor_qty(first_usd * model.beta / unit[1]);
            qty[0] = metas[0].floor_qty(qty[1] * unit[1] / model.beta / unit[0]);
        }
        let tradable =
            (0..2).all(|i| qty[i] > Decimal::ZERO && qty[i] * unit[i] >= metas[i].min_notional.unwrap_or_default());
        tradable.then(|| if long { [qty[0], -qty[1]] } else { [-qty[0], qty[1]] })
    }

    /// Why an open trade should be closed now. Without a current bar only the
    /// time stop is checked.
    fn exit_reason(&self, trade: &Trade, bar: Option<&Bar>, ctx: &mut Ctx<'_>) -> Option<String> {
        if let Some(z) = bar.and_then(|b| trade.model.z(b)) {
            ctx.metric("trade_z", z);
            // Long trades start below the mean; mirror the short ones.
            let side = if trade.target[0] > Decimal::ZERO { z } else { -z };
            if side >= -self.cfg.exit_z {
                return Some(format!("target, z {z}"));
            }
            if side <= -self.cfg.stop_z {
                return Some(format!("stop, z {z}"));
            }
        }
        (ctx.now() >= trade.time_stop).then(|| "time stop".to_owned())
    }

    /// Cancels what is unfinished and starts to close both legs.
    fn close(&mut self, why: &str, ctx: &mut Ctx<'_>) {
        ctx.log(format!("close: {why}"));
        for id in self.state.live.iter().flatten() {
            ctx.cancel(id.clone());
        }
        self.state.phase = Phase::Closing;
        self.state.armed = false;
        self.close_legs(ctx);
    }

    /// One attempt to close every leg that has no order out, repeated on a timer
    /// until flat (an immediate answer to a refusal could loop forever). A leg
    /// without a trusted book waits: a fill across a data hole is not real.
    fn close_legs(&mut self, ctx: &mut Ctx<'_>) {
        for (leg, qty) in self.held(ctx).into_iter().enumerate() {
            if !qty.is_zero() && self.state.live[leg].is_none() && ctx.book(&self.legs[leg]).is_some() {
                self.state.live[leg] = Some(market(ctx, &self.legs[leg], -qty, true));
            }
        }
        ctx.set_timer(RETRY, ctx.now() + Duration::seconds(RETRY_SECS));
        self.review(ctx);
    }

    /// Moves to the phase that the positions and unfinished orders call for.
    fn review(&mut self, ctx: &mut Ctx<'_>) {
        let held = self.held(ctx);
        let done = self.state.live.iter().all(Option::is_none);
        let problem = match &self.state.phase {
            Phase::Idle if held != [Decimal::ZERO; 2] => "a position without a trade",
            Phase::Opening(t) if done && held == t.target => {
                self.state.phase = Phase::Holding(t.clone());
                return;
            }
            Phase::Opening(t) if (0..2).any(|i| self.state.live[i].is_none() && held[i] != t.target[i]) => "a leg was not filled",
            Phase::Holding(t) if held != t.target => "the position was changed from outside",
            Phase::Closing if done && held == [Decimal::ZERO; 2] => {
                ctx.cancel_timer(RETRY);
                self.state.phase = Phase::Idle;
                return;
            }
            _ => return,
        };
        self.close(problem, ctx);
    }

    fn forget(&mut self, client_id: &str) {
        for slot in &mut self.state.live {
            if slot.as_deref() == Some(client_id) {
                *slot = None;
            }
        }
    }
}

impl Strategy for Pairs {
    fn meta(&self) -> StrategyMeta {
        meta()
    }

    /// Funding and mark are also what the account settles the funding from.
    fn subscriptions(&self) -> Vec<Subscription> {
        vec![Subscription {
            instruments: self.legs.to_vec(),
            streams: vec![Stream::Book, Stream::Trades, Stream::Funding, Stream::Mark],
        }]
    }

    fn on_start(&mut self, ctx: &mut Ctx<'_>) {
        self.schedule_minute(ctx);
        // After a restore: orders that did not survive will never report back.
        let open: BTreeSet<&str> = ctx.open_orders().map(|o| o.req.client_id.as_str()).collect();
        for slot in &mut self.state.live {
            if slot.as_deref().is_some_and(|id| !open.contains(id)) {
                *slot = None;
            }
        }
        match self.state.phase {
            Phase::Opening(_) => ctx.set_timer(LEG_TIMEOUT, ctx.now() + self.cfg.leg_timeout),
            Phase::Closing => ctx.set_timer(RETRY, ctx.now() + Duration::seconds(RETRY_SECS)),
            Phase::Idle | Phase::Holding(_) => {}
        }
        self.review(ctx);
    }

    fn on_event(&mut self, ev: &Event, ctx: &mut Ctx<'_>) {
        match ev {
            Event::Market(e) => self.on_market(e),
            Event::Timer(MINUTE) => self.on_minute(ctx),
            Event::Timer(LEG_TIMEOUT) if matches!(self.state.phase, Phase::Opening(_)) => self.close("leg timeout", ctx),
            Event::Timer(RETRY) if self.state.phase == Phase::Closing => self.close_legs(ctx),
            Event::Exec(e) => {
                let finished = match &e.kind {
                    ExecKind::Fill(f) => f.remaining.is_zero(),
                    ExecKind::Cancelled { .. } | ExecKind::Reject { .. } => true,
                    ExecKind::Ack | ExecKind::Triggered { .. } => false,
                };
                if finished {
                    self.forget(&e.client_id);
                }
                self.review(ctx);
            }
            Event::Refused { client_id, .. } => {
                self.forget(client_id);
                self.review(ctx);
            }
            Event::Stale(id) => {
                if let Some(leg) = self.legs.iter().position(|l| l == id) {
                    self.last[leg] = None;
                }
            }
            _ => {}
        }
    }

    fn on_stop(&mut self, _ctx: &mut Ctx<'_>) {}

    fn snapshot(&self) -> Value {
        json!(self.state)
    }

    fn restore(&mut self, snapshot: &Value) -> Result<(), String> {
        let mut state = State::deserialize(snapshot).map_err(|e| e.to_string())?;
        // A warmup knows the minutes up to now, the snapshot those before the
        // stop, which may reach further back.
        let both = state.bars.drain(..).chain(self.state.bars.drain(..));
        let by_minute: BTreeMap<i64, Bar> = both.map(|b| (b.minute, b)).collect();
        state.bars = by_minute.into_values().collect();
        self.state = state;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::runtime::core::{build_account, InputKind, InstanceCore};
    use crate::platform::runtime::testkit::{drive, input, instrument, schedules, t};
    use crate::platform::runtime::{Action, MarketView, Outbox, World};
    use crate::platform::strategies::registry;
    use shared_core::fees::Role;
    use shared_core::market::{BookSnapshot, Funding, Instrument, Mark, OrderRequest, Position, TradePrint};
    use shared_core::types::Level;

    const SHIPPED: &str = include_str!("../../../../../config/strategies/pairs-eth-btc.yaml");

    fn legs() -> [InstrumentId; 2] {
        ["binance_usdm:ETHUSDT:perp", "binance_usdm:BTCUSDT:perp"].map(|s| s.parse().unwrap())
    }

    fn catalog() -> Vec<Instrument> {
        legs().into_iter().map(|id| Instrument { id, ..instrument() }).collect()
    }

    /// Window of one hour; `over` replaces parameters.
    fn cfg(over: &[(&str, Value)]) -> InstanceCfg {
        let [a, b] = legs();
        let mut cfg = InstanceCfg::from_yaml(&format!(
            "id: pairs\nstrategy: pairs\ninstruments: [\"{a}\", \"{b}\"]\nfee_tier: {{ binance_usdm: retail }}\n\
             latency: {{ binance_usdm: {{ order_ms: 50, cancel_ms: 50 }} }}\n\
             limits: {{ max_order_usd: \"2000\", max_position_usd: \"2000\" }}\n\
             params: {{ window_mins: 60, min_half_life_mins: 1, taker_fee_bps: \"5\" }}\n"
        ))
        .unwrap();
        for (name, value) in over {
            cfg.params.insert((*name).into(), value.clone());
        }
        cfg
    }

    fn plugin(over: &[(&str, Value)]) -> Pairs {
        let cfg = cfg(over);
        Pairs::new(&cfg, &Params::validate(&meta().params, &cfg.params).unwrap()).unwrap()
    }

    /// Repeatable noise in -0.5..0.5.
    fn noise(i: i64) -> f64 {
        let x = (i as f64 * 12.9898).sin() * 43_758.545_3;
        x - x.floor() - 0.5
    }

    /// Two perps near 3000 and 100000 tied by `beta`, one minute per call.
    struct Sim {
        core: InstanceCore,
        beta: f64,
        minute: i64,
        spread: f64,
        /// Displayed size of each leg.
        depth: [Decimal; 2],
        rate: Option<Decimal>,
        /// Settlement time of the funding, minutes.
        funding_at: i64,
        orders: Vec<(i64, OrderRequest)>,
        metrics: Vec<(i64, String, Decimal)>,
        log: Vec<String>,
    }

    impl Sim {
        fn starting_at(cfg: &InstanceCfg, beta: f64, minute: i64, snapshot: Option<&Value>) -> Self {
            let account = build_account(cfg, &catalog(), schedules(), t(0)).unwrap();
            let mut core = InstanceCore::new(cfg, account, registry::build(cfg).unwrap(), 1, t(0)).unwrap();
            if let Some(s) = snapshot {
                core.restore_strategy(s).unwrap();
            }
            let mut sim = Self {
                core,
                beta,
                minute,
                spread: 0.0,
                depth: [dec!(50); 2],
                rate: Some(dec!(0.0001)),
                funding_at: 10_000,
                orders: Vec::new(),
                metrics: Vec::new(),
                log: Vec::new(),
            };
            sim.feed(minute * 60_000, InputKind::Start { warmup: false });
            sim
        }

        fn new(cfg: &InstanceCfg, beta: f64) -> Self {
            Self::starting_at(cfg, beta, 0, None)
        }

        /// A full window of quiet prices.
        fn warmed(over: &[(&str, Value)], beta: f64) -> Self {
            let mut sim = Self::new(&cfg(over), beta);
            for _ in 0..60 {
                sim.drift(0.0);
            }
            assert!(sim.orders.is_empty(), "{:?}", sim.log);
            sim
        }

        fn feed(&mut self, ms: i64, kind: InputKind) {
            let out = drive(&mut self.core, input(ms, kind));
            self.orders.extend(out.intents.into_iter().map(|o| (self.minute, o)));
            self.metrics.extend(out.metrics.into_iter().map(|(n, v)| (self.minute, n, v)));
            self.log.extend(out.log.into_iter().filter(|r| r.line.contains("\"log\"")).map(|r| r.line));
        }

        fn market(&mut self, ms: i64, leg: usize, payload: MdPayload) {
            let instrument = legs()[leg].clone();
            self.feed(ms, InputKind::Market(MdEvent { instrument, ts_exchange: t(ms), ts_local: t(ms), payload }));
        }

        fn hedge_price(&self) -> f64 {
            (100_000.0_f64.ln() + 0.01 * (self.minute as f64 / 9.0).sin()).exp()
        }

        /// Trades both legs near the end of the minute, then lets it end.
        fn minute_at(&mut self, a: f64, b: f64) {
            let start = self.minute * 60_000;
            for (leg, price) in [a, b].into_iter().enumerate() {
                let price = decimal(price, 6).unwrap();
                let side = |p| vec![Level::new(p, self.depth[leg])];
                let book = BookSnapshot { bids: side(price - dec!(0.01)), asks: side(price + dec!(0.01)), sequence: None };
                self.market(start + 58_000, leg, MdPayload::Book(book));
                self.market(start + 58_000, leg, MdPayload::Mark(Mark { mark: price, index: None }));
                if let Some(rate) = self.rate {
                    let funding_time = Some(t(self.funding_at * 60_000));
                    self.market(start + 58_000, leg, MdPayload::Funding(Funding { rate, funding_time, predicted: true }));
                }
                let print = TradePrint { price, qty: dec!(0.001), aggressor: Side::Buy, trade_id: start.to_string() };
                self.market(start + 59_000, leg, MdPayload::Trade(print));
            }
            self.end_minute();
        }

        fn end_minute(&mut self) {
            let end = (self.minute + 1) * 60_000;
            for ms in [0, 100, 1_000, 1_100, 2_000, 2_100, 3_000] {
                self.feed(end + ms, InputKind::Tick);
            }
            self.minute += 1;
        }

        /// Spread as an AR(1) process with a half-life near 3 minutes and a
        /// deviation near 20 bps, plus `shock`.
        fn drift(&mut self, shock: f64) {
            self.spread = 0.8 * self.spread + 0.004 * noise(self.minute) + shock;
            let b = self.hedge_price();
            let a = (3_000.0_f64.ln() + self.beta * (b / 100_000.0).ln() + self.spread).exp();
            self.minute_at(a, b);
        }

        fn state(&self) -> State {
            State::deserialize(self.core.snapshot().unwrap()).unwrap()
        }

        /// The model that will judge this minute.
        fn model(&self) -> Model {
            let state = self.state();
            match state.phase {
                Phase::Holding(t) => t.model,
                _ => Model::fit(state.bars.iter().filter(|b| b.minute >= minute_of(t(0)) + self.minute - 60)).unwrap(),
            }
        }

        /// One minute that closes at exactly this `z`.
        fn at_z(&mut self, z: f64) {
            let m = self.model();
            let b = self.hedge_price();
            self.minute_at((float(m.alpha) + float(m.beta) * b.ln() + float(m.sigma) * z).exp(), b);
        }

        fn held(&self) -> [Decimal; 2] {
            legs().map(|l| self.core.account().exec().position(&l).qty)
        }

        fn flat(&self) -> bool {
            self.held() == [dec!(0); 2]
        }

        fn last_log(&self) -> &str {
            self.log.last().map_or("", String::as_str)
        }
    }

    fn close_to(x: f64, want: f64, tolerance: f64) {
        assert!((x - want).abs() <= tolerance, "{x} is not {want}");
    }

    #[test]
    fn should_fit_a_line_by_least_squares() {
        // Textbook example: x 1..5, y 2 4 5 4 5 -> 2.2 + 0.6 x, residuals -0.8 0.6 1 -0.6 -0.2.
        let line = ols(&[(1.0, 2.0), (2.0, 4.0), (3.0, 5.0), (4.0, 4.0), (5.0, 5.0)]).unwrap();
        close_to(line.intercept, 2.2, 1e-12);
        close_to(line.slope, 0.6, 1e-12);
        close_to(line.sse, 2.4, 1e-12);
        assert!(ols(&[(1.0, 1.0), (2.0, 2.0)]).is_none(), "two points leave no residual");
        assert!(ols(&[(1.0, 1.0), (1.0, 2.0), (1.0, 3.0)]).is_none(), "constant x");
    }

    #[test]
    fn should_measure_the_half_life_and_not_step_over_a_hole() {
        // s halves every ln 2 / -ln 0.9 = 6.5788 steps.
        let mut s: Vec<(i64, f64)> = (0..20).map(|i| (i, 0.9_f64.powi(i as i32))).collect();
        close_to(half_life(&s).unwrap(), 6.578_813, 1e-6);
        // Minutes 20..29 are missing and the level jumped meanwhile.
        s.extend((0..20).map(|i| (30 + i, -5.0 * 0.9_f64.powi(i as i32))));
        close_to(half_life(&s).unwrap(), 6.578_813, 1e-6);
        let trend: Vec<(i64, f64)> = (0..20).map(|i| (i, i as f64)).collect();
        assert!(half_life(&trend).is_none());
        let flip: Vec<(i64, f64)> = (0..20).map(|i| (i, if i % 2 == 0 { 1.0 } else { -1.0 })).collect();
        assert!(half_life(&flip).is_none(), "bid-ask bounce is not a spread to trade");
    }

    #[test]
    fn should_recover_the_hedge_ratio_and_the_deviation_of_a_bar() {
        // a = 2 * b ^ 0.5 * exp(+-0.001): beta 0.5, alpha ln 2. Pairs of equal b, so the residuals are exact.
        let bar = |minute: i64, b: f64, s: f64| Bar {
            minute,
            close: [decimal(2.0 * b.sqrt() * s.exp(), 12).unwrap(), decimal(b, 12).unwrap()],
        };
        let bars: Vec<Bar> = (0..40)
            .map(|i| bar(i, 100.0 + (i / 4) as f64, if i % 4 < 2 { 0.001 } else { -0.001 }))
            .collect();
        let m = Model::fit(bars.iter()).unwrap();
        close_to(float(m.beta), 0.5, 1e-8);
        close_to(float(m.alpha), std::f64::consts::LN_2, 1e-7);
        let sigma = (40.0 * 1e-6 / 38.0_f64).sqrt();
        close_to(float(m.sigma), sigma, 1e-9);
        close_to(float(m.z(&bar(40, 107.0, -0.003)).unwrap()), -0.003 / sigma, 1e-4);
    }

    #[test]
    fn should_judge_a_bar_by_a_model_that_does_not_know_it() {
        let run = |z: f64| {
            let mut sim = Sim::warmed(&[], 0.5);
            let want = sim.model();
            sim.at_z(z);
            let metric = |name: &str| sim.metrics.iter().find(|(m, n, _)| *m == 60 && n == name).unwrap().2;
            assert_eq!((metric("beta"), metric("half_life_mins")), (want.beta, want.half_life_mins));
            close_to(float(metric("z")), z, 1e-3);
        };
        run(1.0);
        run(-30.0);
    }

    #[test]
    fn should_not_change_past_decisions_when_the_future_is_cut() {
        let run = |minutes: i64| {
            let mut sim = Sim::new(&cfg(&[]), 0.5);
            for i in 0..minutes {
                sim.drift(match i {
                    70 | 150 => -0.0055,
                    110 => 0.0055,
                    _ => 0.0,
                });
            }
            sim
        };
        let full = run(200);
        assert!(full.orders.len() >= 8, "two round trips at least: {:?}", full.log);
        for cut in [70, 71, 72, 75, 111, 112, 130] {
            let want: Vec<_> = full.orders.iter().filter(|(m, _)| *m < cut).cloned().collect();
            assert_eq!(run(cut).orders, want, "{cut}");
        }
        assert_eq!(run(200).core.digest(), full.core.digest());
    }

    #[test]
    fn should_open_both_legs_by_hedge_ratio_and_lot() {
        for (z, signs) in [(-3.0, [1, -1]), (3.0, [-1, 1])] {
            let mut sim = Sim::warmed(&[], 0.5);
            let beta = sim.model().beta;
            sim.at_z(z);
            let held = sim.held();
            assert_eq!(held.map(|q| if q > dec!(0) { 1 } else { -1 }), signs);
            assert!(matches!(sim.state().phase, Phase::Holding(t) if t.target == held));
            let price = |leg: usize| sim.core.account().exec().reference_price(&legs()[leg]).unwrap();
            let usd = [held[0].abs() * price(0), held[1].abs() * price(1)];
            assert!(usd[0] + usd[1] <= dec!(2000) && usd[0] + usd[1] > dec!(1700), "{usd:?}");
            // BTC has the coarser lot (100 USD); ETH must match it to within its own lot (3 USD).
            assert!((usd[0] - usd[1] / beta).abs() < dec!(4), "{usd:?} {beta}");
        }
    }

    #[test]
    fn should_hold_between_the_levels_and_not_flap_around_the_exit() {
        let mut sim = Sim::warmed(&[], 0.5);
        sim.at_z(-3.0);
        let target = sim.held();
        // Below entry_z but not back yet: bug F6 closed the position here.
        for z in [-1.9, -1.0, -0.52] {
            sim.at_z(z);
            assert_eq!(sim.held(), target, "{z}");
        }
        sim.at_z(-0.48);
        assert!(sim.flat() && sim.last_log().contains("target"), "{}", sim.last_log());
        assert_eq!(sim.orders.len(), 4);
        for z in [-0.52, -0.48, -0.6, 0.52, -0.45] {
            sim.at_z(z);
        }
        assert_eq!(sim.orders.len(), 4, "{:?}", sim.log);
        sim.at_z(-3.0);
        assert_eq!(sim.orders.len(), 6, "armed again: {:?}", sim.log);
    }

    #[test]
    fn should_stop_a_diverging_trade_and_wait_for_the_mean_before_the_next() {
        for side in [1.0, -1.0] {
            let mut sim = Sim::warmed(&[], 0.5);
            sim.at_z(-3.0 * side);
            sim.at_z(-3.9 * side);
            assert!(!sim.flat());
            sim.at_z(-4.1 * side);
            assert!(sim.flat() && sim.last_log().contains("stop"), "{}", sim.last_log());
            let orders = sim.orders.len();
            for z in [-3.0, -2.5] {
                sim.at_z(z * side);
            }
            assert_eq!(sim.orders.len(), orders, "{:?}", sim.log);
            sim.at_z(0.0);
            sim.at_z(-3.0 * side);
            assert_eq!(sim.orders.len(), orders + 2, "{:?}", sim.log);
        }
    }

    #[test]
    fn should_close_after_some_half_lives() {
        let mut sim = Sim::warmed(&[], 0.5);
        let hold = float(sim.model().half_life_mins) * 3.0;
        sim.at_z(-3.0);
        let mut minutes = 0;
        while !sim.flat() && minutes < 100 {
            sim.at_z(-2.5);
            minutes += 1;
        }
        assert!(sim.last_log().contains("time stop"), "{}", sim.last_log());
        close_to(f64::from(minutes), hold.ceil(), 0.1);
    }

    #[test]
    fn should_trade_only_if_the_edge_pays_for_costs_and_known_funding() {
        let mut sim = Sim::warmed(&[("taker_fee_bps", json!("40"))], 0.5);
        sim.at_z(-3.0);
        assert!(sim.orders.is_empty() && sim.last_log().contains("skipped: edge"), "{}", sim.last_log());

        let mut sim = Sim::new(&cfg(&[]), 0.5);
        sim.rate = None;
        for _ in 0..60 {
            sim.drift(0.0);
        }
        sim.at_z(-3.0);
        assert!(sim.orders.is_empty() && sim.last_log().contains("funding rate not known"), "{}", sim.last_log());

        // An absurd rate: the long trade would pay far more than its edge, the short one receives.
        for (z, orders) in [(-3.0, 0), (3.0, 2)] {
            let mut sim = Sim::warmed(&[], 0.5);
            sim.rate = Some(dec!(2));
            sim.at_z(z);
            assert_eq!(sim.orders.len(), orders, "{}", sim.last_log());
        }
    }

    /// Both markets fresh at 100 / 100.02.
    fn world() -> World {
        let mut w = World::new(t(0), dec!(10000));
        for meta in catalog() {
            let id = meta.id.clone();
            let side = |p| vec![Level::new(p, dec!(1))];
            let book = BookSnapshot { bids: side(dec!(100)), asks: side(dec!(100.02)), sequence: None };
            w.markets.insert(id, MarketView { book: Some(book), fresh: true, ..MarketView::new(meta) });
        }
        w
    }

    fn model(beta: Decimal, half_life_mins: Decimal) -> Model {
        Model { alpha: dec!(0), beta, sigma: dec!(0.002), half_life_mins }
    }

    #[test]
    fn should_charge_the_funding_of_both_legs_over_the_half_life() {
        let (w, mut out) = (world(), Outbox::new("pairs", 1));
        let ctx = Ctx::new(&w, &mut out);
        let mut p = plugin(&[]);
        p.rate = [Some(dec!(0.0004)), Some(dec!(0.0001))];
        // 4 of 8 hours; long a pays 2 bps, short b gets 0.5 * 2 = 1 bps of a; the mean leg is 1.5 a.
        let m = model(dec!(2), dec!(240));
        assert_eq!(p.funding_bps(&m, true, &ctx).unwrap().round_dp(6), dec!(0.666667));
        assert_eq!(p.funding_bps(&m, false, &ctx), Some(dec!(0)), "income does not lower the bar");
        p.rate[1] = None;
        assert_eq!(p.funding_bps(&m, true, &ctx), None);
    }

    #[test]
    fn should_be_flat_within_the_timeout_when_one_leg_is_refused() {
        // 1200 + 600 USD: the limit of 1000 turns down the bigger leg. Orders take 50 ms, so the cancel of the other
        // one arrives in time only in the first two cases.
        for (beta, refused, cancel_ms, filled) in [(0.5, 0, 50, false), (2.0, 1, 50, false), (0.5, 0, 80, true), (2.0, 1, 80, true)] {
            let mut c = cfg(&[]);
            c.limits.max_order_usd = dec!(1000);
            for l in c.latency.values_mut() {
                l.cancel_ms = cancel_ms;
            }
            let mut sim = Sim::new(&c, beta);
            for _ in 0..60 {
                sim.drift(0.0);
            }
            sim.at_z(-3.0);
            let [a, b] = legs();
            let other = legs()[1 - refused].clone();
            let mut want = vec![(a, false), (b, false)];
            if filled {
                want.push((other.clone(), true));
            }
            let sent: Vec<_> = sim.orders.iter().map(|(_, o)| (o.instrument.clone(), o.reduce_only)).collect();
            assert_eq!(sent, want, "{:?}", sim.log);
            assert_eq!(sim.core.account().exec().position(&other).fees > dec!(0), filled);
            assert!(sim.flat());
            assert_eq!(sim.state().phase, Phase::Idle);
            assert!(!sim.state().armed, "not the same signal again");
        }
    }

    #[test]
    fn should_be_flat_within_the_timeout_when_one_leg_is_partly_filled() {
        for thin in [0, 1] {
            let mut sim = Sim::warmed(&[], 0.5);
            sim.depth[thin] = dec!(0.002);
            sim.at_z(-3.0);
            let exec = sim.core.account().exec();
            assert!(legs().iter().all(|l| exec.position(l).fees > dec!(0)), "both legs traded");
            assert!(sim.flat(), "{:?}", sim.held());
            assert!(sim.log.iter().any(|l| l.contains("a leg was not filled")));
            assert_eq!(sim.state().phase, Phase::Idle);
        }
    }

    #[test]
    fn should_cancel_the_late_leg_and_close_the_other_at_the_timeout() {
        let mut p = plugin(&[]);
        let [eth, btc] = legs();
        p.state.phase =
            Phase::Opening(Trade { model: model(dec!(1), dec!(10)), target: [dec!(2), dec!(-2)], time_stop: t(600_000) });
        p.state.live = [None, Some("late".into())];
        let mut w = world();
        w.positions.insert(eth.clone(), Position { qty: dec!(2), ..Position::flat(eth.clone(), dec!(1)) });
        let mut out = Outbox::new("pairs", 1);
        p.on_event(&Event::Timer(LEG_TIMEOUT), &mut Ctx::new(&w, &mut out));
        let actions = out.drain();
        assert!(actions.contains(&Action::Cancel { client_id: "late".into() }), "{actions:?}");
        let submitted = |actions: &[Action]| -> Vec<(InstrumentId, Side, Decimal, bool)> {
            let order = |a: &Action| match a {
                Action::Submit(o) => Some((o.instrument.clone(), o.side, o.qty, o.reduce_only)),
                _ => None,
            };
            actions.iter().filter_map(order).collect()
        };
        assert_eq!(submitted(&actions), [(eth.clone(), Side::Sell, dec!(2), true)]);

        // The late leg was filled before the cancel: it is closed at the next retry.
        w.positions.insert(eth.clone(), Position::flat(eth, dec!(1)));
        w.positions.insert(btc.clone(), Position { qty: dec!(-2), ..Position::flat(btc.clone(), dec!(1)) });
        p.state.live = [None, None];
        p.on_event(&Event::Timer(RETRY), &mut Ctx::new(&w, &mut out));
        assert_eq!(submitted(&out.drain()), [(btc, Side::Buy, dec!(2), true)]);
    }

    #[test]
    fn should_give_up_when_no_leg_arrives_in_time() {
        let mut c = cfg(&[("leg_timeout_ms", json!(500))]);
        for l in c.latency.values_mut() {
            l.order_ms = 2_500;
        }
        let mut sim = Sim::new(&c, 0.5);
        for _ in 0..60 {
            sim.drift(0.0);
        }
        sim.at_z(-3.0);
        assert_eq!(sim.orders.len(), 2);
        assert!(sim.log.iter().any(|l| l.contains("leg timeout")), "{:?}", sim.log);
        assert_eq!((sim.state().phase, sim.held()), (Phase::Idle, [dec!(0); 2]));
    }

    #[test]
    fn should_close_the_other_leg_when_one_is_closed_from_outside() {
        let mut sim = Sim::warmed(&[], 0.5);
        sim.at_z(-3.0);
        assert!(!sim.flat());
        sim.feed(sim.minute * 60_000 + 10_000, InputKind::Flatten);
        sim.at_z(-3.0);
        assert!(sim.flat());
        assert_eq!(sim.state().phase, Phase::Idle);
    }

    #[test]
    fn should_book_funding_on_both_legs() {
        let mut sim = Sim::warmed(&[], 0.5);
        sim.funding_at = 62;
        sim.at_z(-3.0);
        for _ in 0..3 {
            sim.at_z(-2.0);
        }
        let [a, b] = legs().map(|l| sim.core.account().exec().position(&l));
        assert!(!a.qty.is_zero() && a.funding < dec!(0), "the long leg pays: {a:?}");
        assert!(b.funding > dec!(0), "the short leg receives: {b:?}");
        let streams = &plugin(&[]).subscriptions()[0];
        assert_eq!(streams.instruments, legs());
        assert!(streams.streams.contains(&Stream::Funding) && streams.streams.contains(&Stream::Mark));
    }

    #[test]
    fn should_leave_a_hole_where_prints_may_be_missing() {
        let mut sim = Sim::new(&cfg(&[]), 0.5);
        sim.drift(0.0);
        sim.feed(sim.minute * 60_000 + 10_000, InputKind::Stale { instrument: legs()[1].clone(), reason: "test".into() });
        sim.end_minute();
        sim.drift(0.0);
        // No print but a live feed: the last price is still the close.
        sim.end_minute();
        let minutes: Vec<i64> = sim.state().bars.iter().map(|b| b.minute - minute_of(t(0))).collect();
        assert_eq!(minutes, [0, 2, 3]);
    }

    #[test]
    fn should_wait_for_a_full_window() {
        let mut sim = Sim::new(&cfg(&[]), 0.5);
        for _ in 0..70 {
            sim.drift(0.0);
        }
        let first = sim.metrics.iter().map(|(m, ..)| *m).min();
        assert_eq!(first, Some(54), "90 % of 60 bars");
        assert_eq!(sim.state().bars.len(), 61, "the window plus the newest bar");
    }

    #[test]
    fn should_continue_from_a_snapshot() {
        let c = cfg(&[]);
        let mut sim = Sim::warmed(&[], 0.5);
        let snapshot = sim.core.snapshot().unwrap();
        let mut restored = Sim::starting_at(&c, 0.5, sim.minute, Some(&snapshot));
        assert_eq!(restored.core.snapshot().unwrap(), snapshot);
        for s in [&mut sim, &mut restored] {
            s.at_z(-3.0);
        }
        assert_eq!(restored.orders, sim.orders);
        assert_eq!(restored.state(), sim.state());

        // The account was not restored with it: nothing to close, no phantom trade.
        let snapshot = sim.core.snapshot().unwrap();
        let orphan = Sim::starting_at(&c, 0.5, sim.minute, Some(&snapshot));
        assert_eq!((orphan.state().phase, orphan.orders.len()), (Phase::Idle, 0));
        assert!(plugin(&[]).restore(&json!({"bars": 1})).is_err());
    }

    /// The warmup has seen the time the host was down, the snapshot has not.
    #[test]
    fn should_not_put_an_older_history_over_the_warmed_up_one() {
        let mut sim = Sim::warmed(&[], 0.5);
        let mut old = sim.core.snapshot().unwrap();
        old["armed"] = json!(false);
        for _ in 0..30 {
            sim.drift(0.0);
        }
        let warmed = sim.state();
        sim.core.restore_strategy(&old).unwrap();
        let restored = sim.state();
        assert_eq!(restored.bars.back(), warmed.bars.back(), "the last half hour is there");
        assert!(restored.bars.iter().zip(restored.bars.iter().skip(1)).all(|(a, b)| a.minute < b.minute), "in order, each once");
        assert!(!restored.armed, "everything else is the snapshot's");

        // Less history than the snapshot has: both together.
        let mut short = Sim::starting_at(&cfg(&[]), 0.5, 88, None);
        short.drift(0.0);
        let own = short.state().bars;
        assert_eq!(own.len(), 1);
        short.core.restore_strategy(&json!(warmed)).unwrap();
        let both = short.state().bars;
        assert_eq!((both.len(), both.back()), (warmed.bars.len(), warmed.bars.back()));
        assert_eq!(both.iter().find(|b| b.minute == own[0].minute), own.front(), "its own bar wins");
    }

    #[test]
    fn should_not_wait_for_orders_that_a_restart_lost() {
        let mut p = plugin(&[]);
        let target = [dec!(2), dec!(-2)];
        p.state.phase = Phase::Opening(Trade { model: model(dec!(1), dec!(10)), target, time_stop: t(600_000) });
        p.state.live = [Some("x-1".into()), Some("x-2".into())];
        let mut w = world();
        for (leg, qty) in legs().into_iter().zip(target) {
            w.positions.insert(leg.clone(), Position { qty, ..Position::flat(leg, dec!(1)) });
        }
        let mut out = Outbox::new("pairs", 2);
        p.on_start(&mut Ctx::new(&w, &mut out));
        assert!(matches!(p.state.phase, Phase::Holding(_)), "both were filled meanwhile");
        w.positions.remove(&legs()[1]);
        p.on_start(&mut Ctx::new(&w, &mut out));
        assert_eq!(p.state.phase, Phase::Closing);
    }

    #[test]
    fn should_refuse_a_config_that_cannot_work() {
        let error = |c: &InstanceCfg| registry::build(c).err().expect("refused").field;
        assert_eq!(error(&cfg(&[("exit_z", json!("2"))])), "params.exit_z");
        assert_eq!(error(&cfg(&[("stop_z", json!("2"))])), "params.stop_z");
        assert_eq!(error(&cfg(&[("min_half_life_mins", json!(121))])), "params.min_half_life_mins");
        let mut c = cfg(&[]);
        c.params.remove("taker_fee_bps");
        assert_eq!(error(&c), "params.taker_fee_bps", "no silent default");
        let mut c = cfg(&[]);
        c.instruments.pop();
        assert_eq!(error(&c), "instruments");
        let mut c = cfg(&[]);
        c.instruments[0] = "binance_usdm:ETHUSDT:spot".parse().unwrap();
        assert_eq!(error(&c), "instruments");
    }

    #[test]
    fn should_ship_a_config_that_matches_its_fee_tier_and_limits() {
        let c = InstanceCfg::from_yaml(SHIPPED).unwrap();
        registry::build(&c).unwrap();
        assert_eq!((c.id.as_str(), c.instruments.as_slice()), ("pairs-eth-btc", legs().as_slice()));
        let account = build_account(&c, &catalog(), schedules(), t(0)).unwrap();
        let fee = account.exec().fees().fee(&legs()[0], Role::Taker, BPS).unwrap();
        let p = Params::validate(&meta().params, &c.params).unwrap();
        assert_eq!(p.decimal("taker_fee_bps").unwrap(), fee);
        let biggest_leg = p.decimal("gross_usd").unwrap() * MAX_BETA / (Decimal::ONE + MAX_BETA);
        assert!(biggest_leg < c.limits.max_order_usd && biggest_leg < c.limits.max_position_usd);
    }
}
