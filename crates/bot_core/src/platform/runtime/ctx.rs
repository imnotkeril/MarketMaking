//! The only door of a strategy to the world: read [`World`], write [`Outbox`].
//!
//! [`Ctx`] borrows the world read-only and queues actions; nothing is executed
//! inside a strategy call. The core drains the outbox afterwards and sends
//! every order through the risk gate. No I/O, no wall clock.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use shared_core::market::{
    BookSnapshot, Instrument, InstrumentId, Mark, OrderKind, OrderRequest, OrderView, Position, Tif,
};
use shared_core::types::Side;

use super::event::TimerId;
use crate::platform::exec::ReplaceMode;

/// Latest view of one instrument.
#[derive(Debug, Clone, PartialEq)]
pub struct MarketView {
    pub meta: Instrument,
    pub book: Option<BookSnapshot>,
    pub mark: Option<Mark>,
    /// `false` until the first book and while the data is stale.
    pub fresh: bool,
}

impl MarketView {
    /// No data yet.
    #[must_use]
    pub const fn new(meta: Instrument) -> Self {
        Self { meta, book: None, mark: None, fresh: false }
    }
}

/// State of one instance as its strategy sees it. Maintained by the core
/// (ordered maps: iteration order must not depend on a hash seed).
#[derive(Debug, Clone)]
pub struct World {
    /// Runtime clock; never moves backwards.
    pub now: DateTime<Utc>,
    pub markets: BTreeMap<InstrumentId, MarketView>,
    pub positions: BTreeMap<InstrumentId, Position>,
    /// Not terminal, by client id.
    pub open_orders: BTreeMap<String, OrderView>,
    pub equity: Decimal,
    /// Daily loss lock or kill is on.
    pub locked: bool,
}

impl World {
    /// Empty world at `now`.
    #[must_use]
    pub const fn new(now: DateTime<Utc>, equity: Decimal) -> Self {
        Self {
            now,
            markets: BTreeMap::new(),
            positions: BTreeMap::new(),
            open_orders: BTreeMap::new(),
            equity,
            locked: false,
        }
    }
}

/// An order as the strategy states it; the runtime adds the client id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewOrder {
    pub instrument: InstrumentId,
    pub side: Side,
    /// Venue units.
    pub qty: Decimal,
    pub kind: OrderKind,
    pub tif: Tif,
    pub reduce_only: bool,
}

/// What a strategy asked for, in call order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Action {
    Submit(OrderRequest),
    Cancel { client_id: String },
    /// Cancels `cancel` and places `order` in one request (F3-29, Binance
    /// `order.cancelReplace`): one unit of the order budget, not atomic.
    CancelReplace { cancel: String, order: OrderRequest, mode: ReplaceMode },
    /// `None` = every instrument of the instance.
    CancelAll { instrument: Option<InstrumentId> },
    SetTimer { id: TimerId, at: DateTime<Utc> },
    CancelTimer { id: TimerId },
    Metric { name: String, value: Decimal },
    Log { message: String },
}

/// Queued actions plus the deterministic client-id counter
/// (`<instance>-<generation>-<seq>`). The generation grows by one on every
/// start and is persisted first, so ids never repeat across restarts.
#[derive(Debug, Clone)]
pub struct Outbox {
    prefix: String,
    next_seq: u64,
    actions: Vec<Action>,
}

impl Outbox {
    /// Outbox of one run of an instance; ids start at 1.
    #[must_use]
    pub fn new(instance_id: &str, generation: u64) -> Self {
        Self { prefix: format!("{instance_id}-{generation}"), next_seq: 1, actions: Vec::new() }
    }

    /// Takes everything queued since the last call, in order.
    #[must_use]
    pub fn drain(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.actions)
    }
}

/// Handle given to every strategy callback.
#[derive(Debug)]
pub struct Ctx<'a> {
    world: &'a World,
    out: &'a mut Outbox,
}

impl<'a> Ctx<'a> {
    /// Built by the core for one callback.
    #[must_use]
    pub const fn new(world: &'a World, out: &'a mut Outbox) -> Self {
        Self { world, out }
    }

    /// Runtime clock: receive time live, event time in replay.
    #[must_use]
    pub const fn now(&self) -> DateTime<Utc> {
        self.world.now
    }

    /// Tick, lot, minimum notional, contract size.
    #[must_use]
    pub fn instrument(&self, id: &InstrumentId) -> Option<&'a Instrument> {
        self.world.markets.get(id).map(|m| &m.meta)
    }

    /// Last book, or `None` while the data is missing or stale.
    #[must_use]
    pub fn book(&self, id: &InstrumentId) -> Option<&'a BookSnapshot> {
        self.world.markets.get(id).filter(|m| m.fresh).and_then(|m| m.book.as_ref())
    }

    /// Last mark and index price.
    #[must_use]
    pub fn mark(&self, id: &InstrumentId) -> Option<Mark> {
        self.world.markets.get(id).and_then(|m| m.mark)
    }

    /// `None` until the instrument was traded once.
    #[must_use]
    pub fn position(&self, id: &InstrumentId) -> Option<&'a Position> {
        self.world.positions.get(id)
    }

    /// Signed position in venue units, 0 when never traded.
    #[must_use]
    pub fn position_qty(&self, id: &InstrumentId) -> Decimal {
        self.position(id).map_or(Decimal::ZERO, |p| p.qty)
    }

    /// Open orders as of the start of this callback: an order submitted in
    /// the same callback is not here yet.
    pub fn open_orders(&self) -> impl Iterator<Item = &'a OrderView> + use<'a> {
        self.world.open_orders.values()
    }

    /// Deposit + P&L - fees + funding, marked to market.
    #[must_use]
    pub const fn equity(&self) -> Decimal {
        self.world.equity
    }

    /// Only reducing orders pass.
    #[must_use]
    pub const fn locked(&self) -> bool {
        self.world.locked
    }

    /// Queues an order and returns its client id. The outcome arrives later as
    /// [`super::Event::Exec`] or [`super::Event::Refused`].
    pub fn submit(&mut self, order: NewOrder) -> String {
        let client_id = format!("{}-{}", self.out.prefix, self.out.next_seq);
        self.out.next_seq += 1;
        let NewOrder { instrument, side, qty, kind, tif, reduce_only } = order;
        let req = OrderRequest { client_id: client_id.clone(), instrument, side, qty, kind, tif, reduce_only };
        self.out.actions.push(Action::Submit(req));
        client_id
    }

    /// Cancels `cancel` and places `order` in one request; returns the new
    /// client id. Not atomic: the cancel can succeed while the new order
    /// fails, and with [`ReplaceMode::StopOnFailure`] a failed cancel (the old
    /// order filled first) keeps the new one from being placed. Refused before
    /// it is sent, the cancel still goes as a plain one.
    pub fn cancel_replace(&mut self, cancel: impl Into<String>, order: NewOrder, mode: ReplaceMode) -> String {
        let client_id = format!("{}-{}", self.out.prefix, self.out.next_seq);
        self.out.next_seq += 1;
        let NewOrder { instrument, side, qty, kind, tif, reduce_only } = order;
        let order = OrderRequest { client_id: client_id.clone(), instrument, side, qty, kind, tif, reduce_only };
        self.out.actions.push(Action::CancelReplace { cancel: cancel.into(), order, mode });
        client_id
    }

    /// Cancels one order.
    pub fn cancel(&mut self, client_id: impl Into<String>) {
        self.out.actions.push(Action::Cancel { client_id: client_id.into() });
    }

    /// Cancels every open order, optionally of one instrument only.
    pub fn cancel_all(&mut self, instrument: Option<InstrumentId>) {
        self.out.actions.push(Action::CancelAll { instrument });
    }

    /// Fires [`super::Event::Timer`] once at `at` (runtime clock).
    pub fn set_timer(&mut self, id: TimerId, at: DateTime<Utc>) {
        self.out.actions.push(Action::SetTimer { id, at });
    }

    /// Drops a pending timer.
    pub fn cancel_timer(&mut self, id: TimerId) {
        self.out.actions.push(Action::CancelTimer { id });
    }

    /// Records a numeric series point.
    pub fn metric(&mut self, name: impl Into<String>, value: Decimal) {
        self.out.actions.push(Action::Metric { name: name.into(), value });
    }

    /// Adds a line to the decision log.
    pub fn log(&mut self, message: impl Into<String>) {
        self.out.actions.push(Action::Log { message: message.into() });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::market::InstrumentStatus;
    use shared_core::types::Level;

    fn id() -> InstrumentId {
        "binance_usdm:BTCUSDT:perp".parse().unwrap()
    }

    fn world() -> World {
        let meta = Instrument {
            id: id(),
            base: "BTC".into(),
            quote: "USDT".into(),
            settle: "USDT".into(),
            tick_size: dec!(0.1),
            lot_size: dec!(0.001),
            min_notional: None,
            contract_size: dec!(1),
            funding_interval_h: Some(8),
            status: InstrumentStatus::Trading,
            listed_at: None,
        };
        let mut w = World::new(DateTime::UNIX_EPOCH, dec!(10000));
        w.markets.insert(id(), MarketView::new(meta));
        w
    }

    fn order() -> NewOrder {
        NewOrder {
            instrument: id(),
            side: Side::Buy,
            qty: dec!(0.01),
            kind: OrderKind::Limit { price: dec!(100) },
            tif: Tif::PostOnly,
            reduce_only: false,
        }
    }

    fn submit_twice(generation: u64) -> (Vec<String>, Vec<Action>) {
        let w = world();
        let mut out = Outbox::new("grid-sol", generation);
        let ids = (0..2).map(|_| Ctx::new(&w, &mut out).submit(order())).collect();
        (ids, out.drain())
    }

    #[test]
    fn should_give_deterministic_client_ids_that_differ_between_generations() {
        let (ids, actions) = submit_twice(3);
        assert_eq!(ids, ["grid-sol-3-1", "grid-sol-3-2"]);
        assert_eq!(submit_twice(3), (ids, actions));
        assert_eq!(submit_twice(4).0, ["grid-sol-4-1", "grid-sol-4-2"]);
    }

    #[test]
    fn should_keep_counting_after_a_drain_and_keep_call_order() {
        let w = world();
        let mut out = Outbox::new("a", 1);
        {
            let mut ctx = Ctx::new(&w, &mut out);
            let first = ctx.submit(order());
            ctx.cancel(first);
            ctx.set_timer(1, ctx.now());
        }
        let actions = out.drain();
        assert!(matches!(
            actions.as_slice(),
            [Action::Submit(_), Action::Cancel { .. }, Action::SetTimer { id: 1, .. }]
        ));
        assert!(out.drain().is_empty());
        assert_eq!(Ctx::new(&w, &mut out).submit(order()), "a-1-2");
    }

    #[test]
    fn should_hide_a_stale_book() {
        let mut w = world();
        let mut out = Outbox::new("a", 1);
        let book = BookSnapshot {
            bids: vec![Level::new(dec!(99), dec!(1))],
            asks: vec![Level::new(dec!(101), dec!(1))],
            sequence: None,
        };
        w.markets.get_mut(&id()).unwrap().book = Some(book.clone());
        assert_eq!(Ctx::new(&w, &mut out).book(&id()), None);
        w.markets.get_mut(&id()).unwrap().fresh = true;
        assert_eq!(Ctx::new(&w, &mut out).book(&id()), Some(&book));
    }

    #[test]
    fn should_report_a_flat_position_before_the_first_trade() {
        let w = world();
        let mut out = Outbox::new("a", 1);
        let ctx = Ctx::new(&w, &mut out);
        assert_eq!(ctx.position_qty(&id()), dec!(0));
        assert!(ctx.position(&id()).is_none());
        assert_eq!(ctx.open_orders().count(), 0);
    }
}
