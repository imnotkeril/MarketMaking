//! Mandatory stop of the manual account (TERM-01, BLUEPRINT ADR-P5): no
//! position lives without a stop that closes all of it.
//!
//! - An opening order may carry a stop price. It becomes the stop of the whole
//!   position at the first fill of that order that opens or adds. Without one, a
//!   position that has no stop gets one at the default distance; an existing
//!   stop stays where it is.
//! - One stop per position ([`PaperExecution::protect`]): reduce-only, always as
//!   large as the position. It ends with the position and cannot be cancelled
//!   before, only moved ([`Account::set_stop`]).
//! - A stop on the wrong side, or one that would fire at once, is refused before
//!   the order is sent. An accepted one that the price has passed when the entry
//!   fills fires on arrival: its level was reached.
//! - The protecting stop does not pass the risk gate. It can only shrink the
//!   position, and a refusal by the order rate, a cap on open orders or a lock
//!   would leave the position bare. It does count as an open order for the
//!   orders of the owner, because it is one.
//! - Closing, locks and kills know nothing of the stop: they are never refused
//!   and never wait because of it.
//!
//! Off unless [`Account::with_stops`] is called: strategy instances have no
//! guard and keep their decisions.
//!
//! [`PaperExecution::protect`]: crate::platform::exec::PaperExecution::protect

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use shared_core::market::{ExecEvent, ExecKind, Execution, InstrumentId, OrderKind, OrderRequest, OrderView, Position};
use shared_core::types::Side;

use super::{Account, RiskCode, RiskRefusal};

/// Client ids of protecting stops start with this; an order of a caller may not.
pub const STOP_PREFIX: &str = "tmstop-";

/// Mandatory stop (config `terminal.yaml`, section `stop`). The default
/// distances are the owner's own stops (archive.md D2, risk rules): 0.1 % for
/// BTC / ETH, 0.3 % for the rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StopCfg {
    /// Every position must have a stop.
    pub required: bool,
    /// Distance of a default stop for symbols in `risk.majors` (0.001 = 0.1 %).
    pub default_major_pct: Decimal,
    /// The same for every other symbol.
    pub default_alt_pct: Decimal,
}

impl Default for StopCfg {
    fn default() -> Self {
        Self { required: true, default_major_pct: Decimal::new(1, 3), default_alt_pct: Decimal::new(3, 3) }
    }
}

impl StopCfg {
    /// Default distance of a stop for `symbol`.
    #[must_use]
    pub fn default_pct(&self, symbol: &str, majors: &[String]) -> Decimal {
        if majors.iter().any(|m| m == symbol) { self.default_major_pct } else { self.default_alt_pct }
    }

    /// Checks the distances.
    ///
    /// # Errors
    /// One is not between 0 and 1.
    pub fn check(&self) -> Result<(), String> {
        let ok = |p: Decimal| p > Decimal::ZERO && p < Decimal::ONE;
        if ok(self.default_major_pct) && ok(self.default_alt_pct) {
            return Ok(());
        }
        Err("stop.default_major_pct and stop.default_alt_pct must be between 0 and 1 (0.003 = 0.3 %)".into())
    }
}

/// A stop price that came with an order.
#[derive(Debug, Clone, Copy)]
struct Asked {
    price: Decimal,
    /// It has become the stop of the position: a later fill of the same order
    /// does not undo a move by the owner.
    used: bool,
}

#[derive(Debug)]
pub(super) struct Guard {
    cfg: StopCfg,
    /// By client id of orders that have not ended.
    asked: BTreeMap<String, Asked>,
    /// Positions that cannot have a stop yet: no price is known.
    waiting: BTreeSet<InstrumentId>,
    /// What the owner should know about the stop of a position.
    notes: BTreeMap<InstrumentId, String>,
    alerts: Vec<(InstrumentId, String)>,
    /// Protecting stops that changed since they were last stored.
    changed: BTreeSet<String>,
    seq: u64,
}

impl Guard {
    fn alert(&mut self, id: &InstrumentId, text: String) {
        self.notes.insert(id.clone(), text.clone());
        self.alerts.push((id.clone(), text));
    }
}

fn refuse<T>(reason: impl Into<String>) -> Result<T, RiskRefusal> {
    Err(RiskRefusal { code: RiskCode::Stop, reason: reason.into() })
}

/// `true` when a stop at `stop` lies on the losing side of `price`.
fn behind(long: bool, stop: Decimal, price: Decimal) -> bool {
    if long { stop < price } else { stop > price }
}

/// Of two prices the one closer to the stop of a position.
fn nearer(long: bool, a: Decimal, b: Decimal) -> Decimal {
    if long { a.min(b) } else { a.max(b) }
}

impl Account {
    /// Makes a stop mandatory for every position, unless `cfg` turns it off.
    #[must_use]
    pub fn with_stops(mut self, cfg: StopCfg) -> Self {
        self.guard = cfg.required.then(|| Guard {
            cfg,
            asked: BTreeMap::new(),
            waiting: BTreeSet::new(),
            notes: BTreeMap::new(),
            alerts: Vec::new(),
            changed: BTreeSet::new(),
            seq: 0,
        });
        self
    }

    /// Price a stop is measured against now: the last trade or the best quote,
    /// whichever is closer to it.
    fn stop_reference(&self, id: &InstrumentId, long: bool) -> Option<Decimal> {
        let quote = self.exec.best_price(id, if long { Side::Buy } else { Side::Sell });
        match (self.exec.last_price(id), quote) {
            (Some(a), Some(b)) => Some(nearer(long, a, b)),
            (a, b) => a.or(b).or_else(|| self.exec.reference_price(id)),
        }
    }

    fn check_stop_price(&self, id: &InstrumentId, long: bool, stop: Decimal, against: Decimal) -> Result<(), RiskRefusal> {
        if let Some(i) = self.exec.instrument(id) {
            if stop <= Decimal::ZERO || i.floor_price(stop) != stop {
                return refuse(format!("stop {stop} not on tick {}", i.tick_size));
            }
        }
        if behind(long, stop, against) {
            return Ok(());
        }
        let (what, side) = if long { ("long", "below") } else { ("short", "above") };
        refuse(format!("stop {stop} refused: the stop of a {what} must be {side} {against}, else it is on the wrong side or fires at once"))
    }

    /// The stop an order brings along, checked. `None`: the server sets it.
    pub(super) fn stop_of_order(&self, req: &OrderRequest, stop: Option<Decimal>) -> Result<Option<Decimal>, RiskRefusal> {
        if self.guard.is_none() {
            return if stop.is_some() { refuse("this account has no protecting stops") } else { Ok(None) };
        }
        if req.client_id.starts_with(STOP_PREFIX) {
            return refuse(format!("client ids starting with {STOP_PREFIX} belong to protecting stops"));
        }
        let Some(stop) = stop.filter(|_| !req.reduce_only) else { return Ok(None) };
        let long = req.side == Side::Buy;
        let now = self.stop_reference(&req.instrument, long);
        let against = match req.kind {
            // A stop entry fills at its trigger, wherever the price is now.
            OrderKind::StopMarket { trigger } => Some(trigger),
            OrderKind::Limit { price } => Some(now.map_or(price, |n| nearer(long, n, price))),
            // So does a stop-limit entry, or at its limit if that is better.
            OrderKind::StopLimit { trigger, price } => Some(nearer(long, trigger, price)),
            OrderKind::Market => now,
        };
        let Some(against) = against else { return refuse("no price yet to check the stop against") };
        match self.check_stop_price(&req.instrument, long, stop, against) {
            Ok(()) => Ok(Some(stop)),
            // Closing is never refused because of a stop.
            Err(_) if self.reduces(req) => Ok(None),
            Err(r) => Err(r),
        }
    }

    /// Remembers the stop of an order that is about to be sent.
    pub(super) fn ask_stop(&mut self, client_id: &str, stop: Option<Decimal>) {
        if let (Some(g), Some(price)) = (&mut self.guard, stop) {
            // A client id used before is not sent again and keeps its stop.
            if self.exec.order(client_id).is_none() {
                g.asked.insert(client_id.to_owned(), Asked { price, used: false });
            }
        }
    }

    /// Stop price an open order brought along.
    #[must_use]
    pub fn asked_stop(&self, client_id: &str) -> Option<Decimal> {
        self.guard.as_ref()?.asked.get(client_id).map(|a| a.price)
    }

    /// Why this order may not be cancelled: it is the stop of an open position.
    #[must_use]
    pub fn cancel_refusal(&self, client_id: &str) -> Option<String> {
        if self.guard.is_none() || !self.exec.is_protection(client_id) {
            return None;
        }
        let symbol = self.exec.order(client_id)?.req.instrument.symbol;
        Some(format!("this stop protects the open {symbol} position and cannot be cancelled: move it, or close the position"))
    }

    /// Moves the stop of an open position.
    ///
    /// # Errors
    /// No position, or a price the stop may not have. The old stop stays.
    pub fn set_stop(&mut self, id: &InstrumentId, price: Decimal, now: DateTime<Utc>) -> Result<Vec<ExecEvent>, RiskRefusal> {
        let Some(mut g) = self.guard.take() else { return refuse("this account has no protecting stops") };
        let r = self.move_stop(&mut g, id, price, now);
        self.guard = Some(g);
        let mut out = r?;
        self.guard_stops(now, &mut out);
        Ok(out)
    }

    fn move_stop(&mut self, g: &mut Guard, id: &InstrumentId, price: Decimal, now: DateTime<Utc>) -> Result<Vec<ExecEvent>, RiskRefusal> {
        let qty = self.exec.position(id).qty;
        if qty.is_zero() {
            return refuse(format!("no open position in {}", id.symbol));
        }
        if self.exec.protection_fired(id) {
            return refuse("the stop has fired and is closing the position");
        }
        let long = qty > Decimal::ZERO;
        let Some(against) = self.stop_reference(id, long) else { return refuse("no price yet to check the stop against") };
        self.check_stop_price(id, long, price, against)?;
        g.notes.remove(id);
        g.waiting.remove(id);
        if self.exec.protection(id).is_some_and(|s| s.req.kind == OrderKind::StopMarket { trigger: price }) {
            return Ok(Vec::new());
        }
        Ok(self.put_stop(g, id, price, now))
    }

    fn put_stop(&mut self, g: &mut Guard, id: &InstrumentId, price: Decimal, now: DateTime<Utc>) -> Vec<ExecEvent> {
        g.seq += 1;
        let client_id = format!("{STOP_PREFIX}{}-{}", now.timestamp_millis(), g.seq);
        g.changed.insert(client_id.clone());
        self.exec.protect(client_id, id, price, now)
    }

    /// Default stop of a position: the default distance from the average entry
    /// or from the price now, whichever is further from a loss already made, so
    /// that it never fires at once. `None` without a price.
    fn default_stop(&self, cfg: &StopCfg, p: &Position) -> Option<Decimal> {
        let inst = self.exec.instrument(&p.instrument)?;
        let long = p.qty > Decimal::ZERO;
        let from = nearer(long, p.avg_entry, self.stop_reference(&p.instrument, long)?);
        let pct = cfg.default_pct(&p.instrument.symbol, &self.gate.cfg().majors);
        Some(if long {
            inst.floor_price(from * (Decimal::ONE - pct)).max(inst.tick_size)
        } else {
            inst.ceil_price(from * (Decimal::ONE + pct))
        })
    }

    /// Runs after every call that can fill an order: afterwards every position
    /// has its stop. `out` holds the events of the call.
    pub(super) fn guard_stops(&mut self, now: DateTime<Utc>, out: &mut Vec<ExecEvent>) {
        // Without an event no position changed.
        if self.guard.as_ref().is_none_or(|g| out.is_empty() && g.waiting.is_empty()) {
            return;
        }
        let Some(mut g) = self.guard.take() else { return };
        self.protect_positions(&mut g, now, out);
        self.guard = Some(g);
    }

    fn protect_positions(&mut self, g: &mut Guard, now: DateTime<Utc>, out: &mut Vec<ExecEvent>) {
        out.extend(self.exec.end_idle_protection(now));
        let mut asked = BTreeMap::new();
        for e in out.iter().filter(|e| matches!(e.kind, ExecKind::Fill(_))) {
            let long = self.exec.position(&e.instrument).qty > Decimal::ZERO;
            let stop = self.exec.protection(&e.instrument);
            if let Some(s) = &stop {
                g.changed.insert(s.req.client_id.clone());
            }
            // Only once the order holds a position on its own side.
            if let Some(a) = g.asked.get_mut(&e.client_id).filter(|a| long == (e.side == Side::Buy) && (!a.used || stop.is_none())) {
                a.used = true;
                asked.insert(e.instrument.clone(), a.price);
            }
        }
        g.asked.retain(|id, _| self.exec.order(id).is_some_and(|o| !o.status.is_terminal()));

        let open: Vec<Position> = self.exec.positions().into_iter().filter(|p| !p.qty.is_zero()).collect();
        g.notes.retain(|id, _| open.iter().any(|p| p.instrument == *id));
        g.waiting.retain(|id| open.iter().any(|p| p.instrument == *id));
        for p in open {
            let id = &p.instrument;
            let stop = self.exec.protection(id);
            let price = match (asked.get(id), &stop) {
                (Some(a), Some(s)) if s.req.kind != OrderKind::StopMarket { trigger: *a } && !self.exec.protection_fired(id) => Some(*a),
                (_, Some(_)) => continue,
                (Some(a), None) => Some(*a),
                (None, None) => self.default_stop(&g.cfg, &p),
            };
            let Some(price) = price else {
                if g.waiting.insert(id.clone()) {
                    g.alert(id, format!("{} position without a stop: it is set at the first price", id.symbol));
                }
                continue;
            };
            if g.waiting.remove(id) {
                g.alert(id, format!("{} position was restored without a stop: default stop set at {price}", id.symbol));
            } else {
                g.notes.remove(id);
            }
            let events = self.put_stop(g, id, price, now);
            out.extend(events);
        }
        // A stop that fired on arrival closed its position.
        out.extend(self.exec.end_idle_protection(now));
        g.changed.extend(out.iter().filter(|e| e.client_id.starts_with(STOP_PREFIX)).map(|e| e.client_id.clone()));
    }

    /// Loads what an earlier run stored: positions, open orders with the stop
    /// each brought along. A position whose stop is missing gets the default
    /// one at the first price, with an alert; before a price nothing can fill.
    pub fn restore_with_stops(&mut self, positions: Vec<Position>, orders: Vec<(OrderView, Option<Decimal>)>, now: DateTime<Utc>) {
        for p in positions {
            self.exec.restore_position(p);
        }
        for (view, stop) in orders {
            let id = view.req.client_id.clone();
            if id.starts_with(STOP_PREFIX) {
                self.exec.restore_protection(view, now);
                continue;
            }
            if let (Some(g), Some(price)) = (&mut self.guard, stop) {
                g.asked.insert(id, Asked { price, used: !view.filled_qty.is_zero() });
            }
            self.exec.restore_order(view, now);
        }
        let Some(mut g) = self.guard.take() else { return };
        for p in self.exec.positions() {
            let id = &p.instrument;
            if p.qty.is_zero() || self.exec.protection(id).is_some() {
                continue;
            }
            g.waiting.insert(id.clone());
            g.alert(id, format!("{} position was restored without a stop: the default stop is set at the first price", id.symbol));
        }
        self.guard = Some(g);
    }

    /// The stop that protects the position in `id`.
    #[must_use]
    pub fn protection(&self, id: &InstrumentId) -> Option<OrderView> {
        self.exec.protection(id)
    }

    /// What the owner should know about the stop of a position.
    #[must_use]
    pub fn stop_note(&self, id: &InstrumentId) -> Option<&str> {
        self.guard.as_ref()?.notes.get(id).map(String::as_str)
    }

    /// Alerts since the last call.
    pub fn take_stop_alerts(&mut self) -> Vec<(InstrumentId, String)> {
        self.guard.as_mut().map(|g| std::mem::take(&mut g.alerts)).unwrap_or_default()
    }

    /// Protecting stops to store: new, resized or ended since the last call.
    pub fn take_changed_stops(&mut self) -> Vec<OrderView> {
        let ids = self.guard.as_mut().map(|g| std::mem::take(&mut g.changed)).unwrap_or_default();
        ids.iter().filter_map(|id| self.exec.order(id)).collect()
    }

    /// The stops of [`Self::take_changed_stops`] could not be stored: they come
    /// again.
    pub fn stops_not_stored(&mut self, stops: &[OrderView]) {
        if let Some(g) = &mut self.guard {
            g.changed.extend(stops.iter().map(|s| s.req.client_id.clone()));
        }
    }
}
