//! Protecting stops of the manual account (TERM-01): a stop that closes the
//! whole position, like a Binance USD-M `STOP_MARKET` with `closePosition`.
//!
//! What differs from an ordinary reduce-only stop:
//! - its quantity follows the position at every fill, so it covers all of it
//!   after partial fills, additions and reductions, without a new request;
//! - there is one per position; [`PaperExecution::protect`] replaces it, and the
//!   old one works until the new one arrives;
//! - it is never refused by the engine: arriving behind the price it fires at
//!   once, and a halt does not stop it;
//! - once fired it goes on taking the book until the position is closed. An
//!   ordinary stop is cancelled when the book is exhausted, which would leave
//!   the rest of the position bare.
//!
//! Strategies never create one; without one nothing here runs.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::market::{ExecEvent, ExecKind, Execution, InstrumentId, OrderKind, OrderRequest, OrderStatus, OrderView, Tif};
use shared_core::types::Side;

use super::{Order, PaperExecution, Replace, ReplaceMode};

impl PaperExecution {
    /// Sends a stop that closes the whole position in `instrument` at
    /// `trigger`. It replaces the one that is there. Does nothing when the
    /// position is flat, the instrument is unknown or the client id was used.
    pub fn protect(&mut self, client_id: String, instrument: &InstrumentId, trigger: Decimal, now: DateTime<Utc>) -> Vec<ExecEvent> {
        let qty = self.position(instrument).qty;
        if qty.is_zero() || !self.instruments.contains_key(instrument) || !self.seen.insert(client_id.clone()) {
            return Vec::new();
        }
        let side = if qty > Decimal::ZERO { Side::Sell } else { Side::Buy };
        let replaces = self
            .protection_seq(instrument)
            .map(|old| Replace { client_id: self.orders[&old].view.req.client_id.clone(), mode: ReplaceMode::AllowFailure });
        self.seq += 1;
        let seq = self.seq;
        self.by_client.insert(client_id.clone(), seq);
        let view = OrderView {
            req: OrderRequest {
                client_id,
                instrument: instrument.clone(),
                side,
                qty: qty.abs(),
                kind: OrderKind::StopMarket { trigger },
                tif: Tif::Gtc,
                reduce_only: true,
            },
            status: OrderStatus::Pending,
            filled_qty: Decimal::ZERO,
            avg_price: None,
            queue_ahead: None,
            triggered: false,
            created_at: now,
            updated_at: now,
        };
        let activate_at = Some(now + self.order_delay(&instrument.venue));
        self.orders.insert(
            seq,
            Order { view, activate_at, cancel_at: None, at_venue: true, notional: Decimal::ZERO, replaces, shown: None, fired: false },
        );
        self.open.insert(seq);
        self.protecting.insert(seq);
        let out = self.advance(now);
        self.prune();
        out
    }

    /// Restores a protecting stop after its position. The newest one of an
    /// instrument replaces the others.
    pub fn restore_protection(&mut self, view: OrderView, now: DateTime<Utc>) {
        let (client_id, instrument) = (view.req.client_id.clone(), view.req.instrument.clone());
        let older = self.protection_seq(&instrument).map(|s| self.orders[&s].view.req.client_id.clone()).filter(|c| *c != client_id);
        self.restore_order(view, now);
        let Some(seq) = self.by_client.get(&client_id).copied().filter(|s| self.open.contains(s)) else { return };
        let Some(o) = self.orders.get_mut(&seq) else { return };
        o.at_venue = true;
        o.replaces = older.map(|client_id| Replace { client_id, mode: ReplaceMode::AllowFailure });
        self.protecting.insert(seq);
        self.follow_position(&instrument);
    }

    /// The stop that covers the open position in `id`: the one that has fired,
    /// else the newest.
    #[must_use]
    pub fn protection(&self, id: &InstrumentId) -> Option<OrderView> {
        self.protection_seq(id).map(|s| self.orders[&s].view.clone())
    }

    /// The protecting stop has fired and is closing the position.
    #[must_use]
    pub fn protection_fired(&self, id: &InstrumentId) -> bool {
        self.protection_seq(id).is_some_and(|s| self.orders[&s].fired)
    }

    /// `true` for a protecting stop that has not ended.
    #[must_use]
    pub fn is_protection(&self, client_id: &str) -> bool {
        self.by_client.get(client_id).is_some_and(|s| self.protecting.contains(s))
    }

    /// Last trade price.
    #[must_use]
    pub fn last_price(&self, id: &InstrumentId) -> Option<Decimal> {
        self.markets.get(id).and_then(|m| m.last)
    }

    /// Best price of one side of the book.
    #[must_use]
    pub fn best_price(&self, id: &InstrumentId, side: Side) -> Option<Decimal> {
        self.markets.get(id).and_then(|m| m.side(side).first()).map(|l| l.price)
    }

    /// Ends the protecting stops whose position is closed or has turned. The
    /// venue does that itself, so there is no latency.
    pub fn end_idle_protection(&mut self, ts: DateTime<Utc>) -> Vec<ExecEvent> {
        let idle: Vec<u64> = self.protecting.iter().copied().filter(|s| self.covers(*s).is_zero()).collect();
        idle.into_iter()
            .map(|s| self.finish(s, OrderStatus::Cancelled, ts, ExecKind::Cancelled { reason: "position closed".into() }))
            .collect()
    }

    /// How much of the position the protecting stop `seq` would close.
    fn covers(&self, seq: u64) -> Decimal {
        let req = &self.orders[&seq].view.req;
        self.reduce_capacity(&req.instrument, req.side)
    }

    fn protection_seq(&self, id: &InstrumentId) -> Option<u64> {
        let of_id = |s: &u64| self.orders[s].view.req.instrument == *id && !self.covers(*s).is_zero();
        let mine: BTreeSet<u64> = self.protecting.iter().copied().filter(of_id).collect();
        mine.iter().find(|s| self.orders[s].fired).or_else(|| mine.last()).copied()
    }

    /// Sets the quantity of the protecting stops to the position.
    pub(super) fn follow_position(&mut self, id: &InstrumentId) {
        for seq in self.protecting.iter().copied().collect::<Vec<_>>() {
            let covers = self.covers(seq);
            let v = &mut self.orders.get_mut(&seq).expect("open order exists").view;
            if v.req.instrument == *id && !covers.is_zero() {
                v.req.qty = v.filled_qty + covers;
            }
        }
    }

    /// The trigger of a protecting stop was reached at `price`.
    pub(super) fn fire_protection(&mut self, seq: u64, price: Decimal, ts: DateTime<Utc>, out: &mut Vec<ExecEvent>) {
        if self.covers(seq).is_zero() {
            return;
        }
        let o = self.orders.get_mut(&seq).expect("open order exists");
        if !o.fired {
            o.fired = true;
            o.view.updated_at = ts;
            out.push(Self::ev(&o.view, ts, ExecKind::Triggered { price }));
        }
        self.take(seq, None, ts, out);
    }

    /// Fired stops with a rest take what the new book shows.
    pub(super) fn work_protection(&mut self, id: &InstrumentId, ts: DateTime<Utc>) -> Vec<ExecEvent> {
        let mut out = Vec::new();
        for seq in self.protecting.iter().copied().collect::<Vec<_>>() {
            if self.orders[&seq].fired && self.orders[&seq].view.req.instrument == *id {
                self.take(seq, None, ts, &mut out);
            }
        }
        if !out.is_empty() {
            out.extend(self.sweep_reduce_only(id, ts));
        }
        out
    }
}
