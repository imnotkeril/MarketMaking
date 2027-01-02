//! Order entry model (platform BLUEPRINT ADR-P1 `Execution`, F2-01).
//!
//! Venue-neutral orders, execution events and positions. The only
//! implementation in F0-F5 is the paper engine in `bot_core::platform::exec`;
//! no live implementation exists (live gates G0-G11 stay closed).
//!
//! The trait is synchronous and clock-explicit (ADR-P2 determinism): the
//! caller passes `now` and market events in order, the engine returns the
//! resulting [`ExecEvent`]s. A live host wraps it in a task; a replay host
//! drives it with the event clock, so both see identical fills.

use std::fmt;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use super::event::MdEvent;
use super::ids::InstrumentId;
use crate::fees::Role;
use crate::types::Side;

/// Order type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OrderKind {
    Limit { price: Decimal },
    Market,
    /// Becomes a market order when a print reaches `trigger` (buy: print >=
    /// trigger, sell: print <= trigger).
    StopMarket { trigger: Decimal },
    /// Becomes a limit order at `price` when a print reaches `trigger`, the
    /// same way as [`Self::StopMarket`]. Until then it has no place in the book.
    StopLimit { trigger: Decimal, price: Decimal },
}

impl OrderKind {
    /// Name, limit price and trigger, as the API and the pages show them.
    #[must_use]
    pub const fn parts(self) -> (&'static str, Option<Decimal>, Option<Decimal>) {
        match self {
            Self::Limit { price } => ("limit", Some(price), None),
            Self::Market => ("market", None, None),
            Self::StopMarket { trigger } => ("stop_market", None, Some(trigger)),
            Self::StopLimit { trigger, price } => ("stop_limit", Some(price), Some(trigger)),
        }
    }
}

/// Time in force.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tif {
    #[default]
    Gtc,
    /// Fill what crosses now, cancel the rest.
    Ioc,
    /// Fill completely on arrival within the limit price, else cancel without a
    /// fill. A reduce-only order is complete when nothing is left to reduce.
    Fok,
    /// Rest only; rejected if it would cross on arrival.
    PostOnly,
}

/// A new order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderRequest {
    /// Caller-chosen idempotency key, unique per account.
    pub client_id: String,
    pub instrument: InstrumentId,
    pub side: Side,
    /// Venue units (see [`super::Instrument`]).
    pub qty: Decimal,
    pub kind: OrderKind,
    #[serde(default)]
    pub tif: Tif,
    /// Only reduces the position; clamped to it at every fill.
    #[serde(default)]
    pub reduce_only: bool,
}

/// Order status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderStatus {
    /// Accepted, travelling to the venue (simulated latency).
    Pending,
    /// Resting (limit) or armed (stop).
    Open,
    PartiallyFilled,
    Filled,
    Cancelled,
    Rejected,
}

impl OrderStatus {
    /// `true` once nothing more can happen to the order.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Filled | Self::Cancelled | Self::Rejected)
    }
}

/// Current state of one order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderView {
    pub req: OrderRequest,
    pub status: OrderStatus,
    pub filled_qty: Decimal,
    /// Volume-weighted fill price, if anything filled.
    pub avg_price: Option<Decimal>,
    /// Displayed size still ahead of us at our price (resting limits only).
    pub queue_ahead: Option<Decimal>,
    /// A stop-limit order that has reached its trigger: a limit order from then
    /// on. Left out of the stored form of every other order.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub triggered: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl OrderView {
    /// Quantity not filled yet.
    #[must_use]
    pub fn remaining(&self) -> Decimal {
        self.req.qty - self.filled_qty
    }

    /// Price at which the order works as a limit order now; `None` for market
    /// orders and for stops that wait for their trigger.
    #[must_use]
    pub const fn limit_price(&self) -> Option<Decimal> {
        match self.req.kind {
            OrderKind::Limit { price } => Some(price),
            OrderKind::StopLimit { price, .. } if self.triggered => Some(price),
            _ => None,
        }
    }
}

/// One fill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FillInfo {
    pub price: Decimal,
    pub qty: Decimal,
    pub role: Role,
    /// Quote units; negative = rebate received.
    pub fee: Decimal,
    /// Remaining order quantity after this fill.
    pub remaining: Decimal,
}

/// What happened to an order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExecKind {
    /// Reached the venue: resting, armed, or about to execute.
    Ack,
    Reject { reason: String },
    Fill(FillInfo),
    Cancelled { reason: String },
    /// A stop reached its trigger and became a market or limit order.
    Triggered { price: Decimal },
}

/// An execution event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecEvent {
    pub ts: DateTime<Utc>,
    pub client_id: String,
    pub instrument: InstrumentId,
    pub side: Side,
    pub kind: ExecKind,
}

/// Net position in one instrument.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    pub instrument: InstrumentId,
    /// Signed venue units: > 0 long, < 0 short.
    pub qty: Decimal,
    /// Average entry price of the open quantity (0 when flat).
    pub avg_entry: Decimal,
    /// Realized price P&L in quote units, fees and funding excluded.
    pub realized: Decimal,
    /// Fees paid in quote units (negative = net rebates).
    pub fees: Decimal,
    /// Funding received (> 0) or paid (< 0) in quote units.
    pub funding: Decimal,
    /// Base units per contract.
    pub contract_size: Decimal,
}

impl Position {
    /// Flat position.
    #[must_use]
    pub const fn flat(instrument: InstrumentId, contract_size: Decimal) -> Self {
        Self {
            instrument,
            qty: Decimal::ZERO,
            avg_entry: Decimal::ZERO,
            realized: Decimal::ZERO,
            fees: Decimal::ZERO,
            funding: Decimal::ZERO,
            contract_size,
        }
    }

    /// Unrealized price P&L at `mark`.
    #[must_use]
    pub fn unrealized(&self, mark: Decimal) -> Decimal {
        (mark - self.avg_entry) * self.qty * self.contract_size
    }

    /// Realized + unrealized - fees + funding.
    #[must_use]
    pub fn net(&self, mark: Decimal) -> Decimal {
        self.realized + self.unrealized(mark) - self.fees + self.funding
    }

    /// Applies a fill: averages on add, realizes on reduce, re-opens at the
    /// fill price on a flip. Returns the realized price P&L of this fill.
    pub fn apply_fill(&mut self, side: Side, qty: Decimal, price: Decimal, fee: Decimal) -> Decimal {
        self.fees += fee;
        let delta = match side {
            Side::Buy => qty,
            Side::Sell => -qty,
        };
        let old = self.qty;
        let new = old + delta;
        let mut realized = Decimal::ZERO;
        if old.is_zero() || old.is_sign_positive() == delta.is_sign_positive() {
            // open or add
            let total = old.abs() + qty;
            self.avg_entry = (self.avg_entry * old.abs() + price * qty) / total;
        } else {
            let closed = qty.min(old.abs());
            let dir = if old.is_sign_positive() { Decimal::ONE } else { Decimal::NEGATIVE_ONE };
            realized = (price - self.avg_entry) * closed * dir * self.contract_size;
            self.realized += realized;
            if new.is_zero() {
                self.avg_entry = Decimal::ZERO;
            } else if new.is_sign_positive() != old.is_sign_positive() {
                self.avg_entry = price;
            }
        }
        self.qty = new;
        realized
    }

    /// Funding settlement: longs pay a positive rate. Returns the amount
    /// credited (negative = paid).
    pub fn accrue_funding(&mut self, rate: Decimal, mark: Decimal) -> Decimal {
        let amount = -(self.qty * self.contract_size * mark * rate);
        self.funding += amount;
        amount
    }
}

/// Why an order was refused before reaching the venue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecError(pub String);

impl fmt::Display for ExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ExecError {}

/// Order entry (ADR-P1). Paper only in this codebase.
pub trait Execution {
    /// Submits an order. Validation failures are returned as a `Reject`
    /// event, never as a panic; a reused `client_id` returns nothing.
    fn submit(&mut self, req: OrderRequest, now: DateTime<Utc>) -> Vec<ExecEvent>;

    /// Cancels one order (effective after the cancel latency).
    fn cancel(&mut self, client_id: &str, now: DateTime<Utc>) -> Vec<ExecEvent>;

    /// Cancels every open order, optionally of one instrument only.
    fn cancel_all(&mut self, instrument: Option<&InstrumentId>, now: DateTime<Utc>) -> Vec<ExecEvent>;

    /// Feeds a market event (in order); returns fills, triggers and acks it caused.
    fn on_market(&mut self, ev: &MdEvent) -> Vec<ExecEvent>;

    /// Advances the clock without market data (latency timers).
    fn advance(&mut self, now: DateTime<Utc>) -> Vec<ExecEvent>;

    /// Orders that are not terminal.
    fn open_orders(&self) -> Vec<OrderView>;

    /// Any order by client id, terminal ones included while retained.
    fn order(&self, client_id: &str) -> Option<OrderView>;

    /// Positions, flat ones included once touched.
    fn positions(&self) -> Vec<Position>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::{Kind, VenueId};
    use rust_decimal_macros::dec;

    fn pos() -> Position {
        Position::flat(InstrumentId::new(VenueId::new("binance_usdm").unwrap(), "BTCUSDT", Kind::Perp).unwrap(), dec!(1))
    }

    #[test]
    fn should_average_on_add_and_realize_on_reduce() {
        let mut p = pos();
        p.apply_fill(Side::Buy, dec!(1), dec!(100), dec!(0.05));
        p.apply_fill(Side::Buy, dec!(1), dec!(110), dec!(0.05));
        assert_eq!(p.avg_entry, dec!(105));
        let r = p.apply_fill(Side::Sell, dec!(0.5), dec!(115), dec!(0));
        assert_eq!(r, dec!(5));
        assert_eq!(p.qty, dec!(1.5));
        assert_eq!(p.avg_entry, dec!(105));
        assert_eq!(p.fees, dec!(0.10));
    }

    #[test]
    fn should_reopen_at_fill_price_on_flip() {
        let mut p = pos();
        p.apply_fill(Side::Sell, dec!(2), dec!(100), dec!(0));
        let r = p.apply_fill(Side::Buy, dec!(3), dec!(90), dec!(0));
        assert_eq!(r, dec!(20));
        assert_eq!(p.qty, dec!(1));
        assert_eq!(p.avg_entry, dec!(90));
        assert_eq!(p.unrealized(dec!(95)), dec!(5));
    }

    #[test]
    fn should_reset_avg_when_flat_and_net_fees_and_funding() {
        let mut p = pos();
        p.apply_fill(Side::Buy, dec!(1), dec!(100), dec!(1));
        assert_eq!(p.accrue_funding(dec!(0.0001), dec!(100)), dec!(-0.01));
        p.apply_fill(Side::Sell, dec!(1), dec!(101), dec!(1));
        assert_eq!(p.avg_entry, dec!(0));
        assert_eq!(p.net(dec!(200)), dec!(1) - dec!(2) - dec!(0.01));
    }

    #[test]
    fn should_round_trip_requests_and_events() {
        let req = OrderRequest {
            client_id: "c1".into(),
            instrument: pos().instrument,
            side: Side::Buy,
            qty: dec!(0.01),
            kind: OrderKind::StopMarket { trigger: dec!(101) },
            tif: Tif::Gtc,
            reduce_only: true,
        };
        let back: OrderRequest = serde_json::from_str(&serde_json::to_string(&req).unwrap()).unwrap();
        assert_eq!(back, req);
        let ev = ExecEvent {
            ts: Utc::now(),
            client_id: "c1".into(),
            instrument: req.instrument,
            side: Side::Sell,
            kind: ExecKind::Fill(FillInfo { price: dec!(1), qty: dec!(2), role: Role::Maker, fee: dec!(-0.1), remaining: dec!(0) }),
        };
        let mp: ExecEvent = rmp_serde::from_slice(&rmp_serde::to_vec_named(&ev).unwrap()).unwrap();
        assert_eq!(mp, ev);
    }
}
