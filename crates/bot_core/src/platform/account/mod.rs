//! The paper account of the manual terminal and of every strategy instance
//! (BLUEPRINT ADR-P2, ADR-P5): the paper engine behind the risk gate, equity,
//! the UTC daily window with its loss / profit lock, the drawdown kill, and
//! funding settlement. Synchronous and clock-explicit, like the engine; the
//! host owns persistence and I/O.

pub mod risk;
mod stops;

#[cfg(test)]
mod account_tests;
#[cfg(test)]
mod gate_tests;
#[cfg(test)]
mod stop_tests;

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use shared_core::market::{
    ExecEvent, Execution, Instrument, InstrumentId, InstrumentStatus, MdEvent, MdPayload, OrderKind, OrderRequest, OrderView, Position, Tif,
    TradePrint,
};
use shared_core::types::Side;

pub use self::risk::{AtLimit, OpenOrders, OrderWindow, RiskCfg, RiskCode, RiskGate, RiskRefusal, RiskView};
pub use self::stops::{StopCfg, STOP_PREFIX};
use crate::platform::exec::{PaperExecution, ReplaceMode};

/// Why trading is locked for the rest of the UTC day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockInfo {
    pub at: DateTime<Utc>,
    pub reason: String,
    /// Next UTC midnight.
    pub until: DateTime<Utc>,
}

/// The daily window as persisted (`tm_risk_days`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskDay {
    pub day: NaiveDate,
    pub start_equity: Decimal,
    pub lock: Option<LockInfo>,
}

/// The drawdown limit was reached: no opening orders until it is cleared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawdownKill {
    pub at: DateTime<Utc>,
    pub reason: String,
}

/// A position with its live valuation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PositionSnap {
    #[serde(flatten)]
    pub position: Position,
    pub mark: Option<Decimal>,
    pub unrealized: Decimal,
    pub notional: Decimal,
}

/// Account state for the API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSnapshot {
    pub account: String,
    pub deposit: Decimal,
    pub fee_tier: String,
    /// Deposit + realized - fees + funding.
    pub balance: Decimal,
    pub unrealized: Decimal,
    pub equity: Decimal,
    pub day: NaiveDate,
    pub day_start_equity: Decimal,
    /// Equity minus day-start equity (fees and funding included).
    pub daily_pnl: Decimal,
    /// Loss that triggers the lock, in quote units (positive).
    pub daily_loss_limit: Decimal,
    /// Profit that locks trading when a profit lock is configured.
    pub daily_profit_lock: Option<Decimal>,
    pub lock: Option<LockInfo>,
    pub killed: bool,
    pub positions: Vec<PositionSnap>,
    pub open_orders: Vec<OrderView>,
}

/// Outcome of a risk-checked request: engine events, or the refusal.
pub type Submitted = Result<Vec<ExecEvent>, String>;

fn next_midnight(now: DateTime<Utc>) -> DateTime<Utc> {
    (now.date_naive() + chrono::Days::new(1)).and_hms_opt(0, 0, 0).map_or(now, |d| d.and_utc())
}

/// Paper account.
#[derive(Debug)]
pub struct Account {
    id: String,
    deposit: Decimal,
    exec: PaperExecution,
    gate: RiskGate,
    day: RiskDay,
    /// Kill switch of the operator.
    killed: bool,
    drawdown: Option<DrawdownKill>,
    /// Highest equity seen while a drawdown limit is set.
    peak: Decimal,
    /// Last predicted funding (rate, settlement time) per instrument.
    funding: HashMap<InstrumentId, (Decimal, DateTime<Utc>)>,
    /// The daily window changed (roll or lock): persist it.
    day_dirty: bool,
    /// Mandatory stops (TERM-01); `None` for strategy instances.
    guard: Option<stops::Guard>,
}

impl Account {
    /// New account; the daily window starts at `now` with the current equity.
    #[must_use]
    pub fn new(id: String, deposit: Decimal, exec: PaperExecution, risk: RiskCfg, now: DateTime<Utc>) -> Self {
        let mut a = Self {
            id,
            deposit,
            exec,
            gate: RiskGate::new(risk),
            day: RiskDay { day: now.date_naive(), start_equity: deposit, lock: None },
            killed: false,
            drawdown: None,
            peak: deposit,
            funding: HashMap::new(),
            day_dirty: true,
            guard: None,
        };
        a.day.start_equity = a.equity();
        a.peak = a.day.start_equity;
        a
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub const fn exec(&self) -> &PaperExecution {
        &self.exec
    }

    /// Mutable engine access for setup (instrument registration, restore).
    pub const fn exec_mut(&mut self) -> &mut PaperExecution {
        &mut self.exec
    }

    #[must_use]
    pub const fn risk_day(&self) -> &RiskDay {
        &self.day
    }

    /// Returns `true` once after the daily window changed.
    pub const fn take_day_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.day_dirty, false)
    }

    /// Loads what an earlier run of this account stored: positions, the last
    /// price of each instrument by its id, resting orders. Nothing is sent or
    /// filled here; an order is armed and comes back with the next event. Kills,
    /// the daily window and the peak stay as they are: see [`Self::set_killed`],
    /// [`Self::restore_day`] and [`Self::restore_peak`].
    ///
    /// # Errors
    /// The account has traded or was restored before, or the stored state is not
    /// one an account can have. Nothing was changed then.
    pub fn restore(
        &mut self,
        positions: &[Position],
        marks: &BTreeMap<String, Decimal>,
        orders: &[OrderView],
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        if !self.exec.is_untouched() {
            return Err("the account is in use".into());
        }
        let mut held = BTreeSet::new();
        if let Some(p) = positions.iter().find(|p| !held.insert(&p.instrument)) {
            return Err(format!("position in {} is there twice", p.instrument));
        }
        let mut ids = BTreeSet::new();
        for OrderView { req, status, .. } in orders {
            if !ids.insert(&req.client_id) {
                return Err(format!("order {} is there twice", req.client_id));
            }
            if status.is_terminal() || req.kind == OrderKind::Market {
                return Err(format!("order {} is not resting", req.client_id));
            }
            if self.exec.instrument(&req.instrument).is_none() {
                return Err(format!("order {} is on the unknown instrument {}", req.client_id, req.instrument));
            }
        }

        // Prices before orders, so that no price can fill one.
        for p in positions {
            self.exec.restore_position(p.clone());
            let Some(price) = marks.get(&p.instrument.to_string()).copied() else { continue };
            // As a trade: the first quote replaces it. A mark would stay.
            let print = TradePrint { price, qty: Decimal::ZERO, aggressor: Side::Buy, trade_id: "restore".into() };
            self.exec.on_market(&MdEvent {
                instrument: p.instrument.clone(),
                ts_exchange: now,
                ts_local: now,
                payload: MdPayload::Trade(print),
            });
        }
        for o in orders {
            self.exec.restore_order(o.clone(), now);
        }
        Ok(())
    }

    /// Restores the persisted daily window if it is today's.
    pub fn restore_day(&mut self, day: RiskDay) {
        if day.day == self.day.day {
            self.day = day;
            self.day_dirty = false;
        }
    }

    /// Why the drawdown limit killed the account, if it did.
    #[must_use]
    pub const fn drawdown_kill(&self) -> Option<&DrawdownKill> {
        self.drawdown.as_ref()
    }

    /// Equity the drawdown is measured from; persist it with the account.
    #[must_use]
    pub const fn peak_equity(&self) -> Decimal {
        self.peak
    }

    /// Restores the persisted peak, after the positions.
    pub const fn restore_peak(&mut self, peak: Decimal) {
        self.peak = peak;
    }

    /// The venue changed the status of an instrument. Unless it trades, the
    /// engine takes no opening order for it, nor one already on its way. What
    /// rests there stays: cancel it.
    pub fn set_status(&mut self, id: &InstrumentId, status: InstrumentStatus) {
        if let Some(instrument) = self.exec.instrument(id).cloned() {
            self.exec.register(Instrument { status, ..instrument });
        }
    }

    /// Kill switch: only reducing orders pass while on; turning it on cancels
    /// every opening order. Turning it off also clears a drawdown kill, and the
    /// drawdown then starts from the current equity.
    pub fn set_killed(&mut self, on: bool, now: DateTime<Utc>) -> Vec<ExecEvent> {
        self.killed = on;
        if on {
            let mut out = self.cancel_opening(now);
            self.guard_stops(now, &mut out);
            return out;
        }
        if self.drawdown.take().is_some() {
            self.peak = self.equity();
        }
        Vec::new()
    }

    /// Either kind of kill.
    const fn is_killed(&self) -> bool {
        self.killed || self.drawdown.is_some()
    }

    #[must_use]
    pub const fn locked(&self) -> bool {
        self.is_killed() || self.day.lock.is_some()
    }

    fn mark_of(&self, id: &InstrumentId, fallback: Decimal) -> Decimal {
        self.exec.reference_price(id).unwrap_or(fallback)
    }

    /// Sum of unrealized P&L at reference prices.
    #[must_use]
    pub fn unrealized(&self) -> Decimal {
        self.exec.positions().iter().map(|p| p.unrealized(self.mark_of(&p.instrument, p.avg_entry))).sum()
    }

    /// Deposit + realized - fees + funding.
    #[must_use]
    pub fn balance(&self) -> Decimal {
        self.deposit + self.exec.positions().iter().map(|p| p.realized - p.fees + p.funding).sum::<Decimal>()
    }

    #[must_use]
    pub fn equity(&self) -> Decimal {
        self.balance() + self.unrealized()
    }

    fn risk_view(&self, req: &OrderRequest) -> (RiskView, OpenOrders) {
        let pos = self.exec.position(&req.instrument);
        let open = self.exec.open_orders();
        let (mut open_same_side, mut open_stop_limits) = (Decimal::ZERO, AtLimit::default());
        for o in open.iter().filter(|o| o.req.instrument == req.instrument && o.req.side == req.side && !o.req.reduce_only) {
            open_same_side += o.remaining();
            open_stop_limits.add(o.req.kind, o.remaining());
        }
        let on_venue = open.iter().filter(|o| o.req.instrument.venue == req.instrument.venue).count();
        let view = RiskView {
            equity: self.equity(),
            reference: self.exec.reference_price(&req.instrument),
            position: pos.qty,
            open_same_side,
            open_stop_limits,
            contract_size: pos.contract_size,
            locked: self.locked(),
        };
        (view, OpenOrders { venue: on_venue, total: open.len() })
    }

    /// `true` when the gate takes the order for one that can only shrink the
    /// position.
    #[must_use]
    pub fn reduces(&self, req: &OrderRequest) -> bool {
        self.gate.reduces(req, &self.risk_view(req).0)
    }

    /// Risk check, then the engine.
    ///
    /// # Errors
    /// The limit that refuses the order; nothing reached the engine.
    pub fn place(&mut self, req: OrderRequest, now: DateTime<Utc>) -> Result<Vec<ExecEvent>, RiskRefusal> {
        self.place_with_stop(req, None, now)
    }

    /// [`Self::place`] with the price of the stop the position gets once the
    /// order fills; see [`Self::with_stops`].
    ///
    /// # Errors
    /// The limit that refuses the order, or a stop price it may not have;
    /// nothing reached the engine.
    pub fn place_with_stop(&mut self, req: OrderRequest, stop: Option<Decimal>, now: DateTime<Utc>) -> Result<Vec<ExecEvent>, RiskRefusal> {
        self.roll_day(now);
        let (view, open) = self.risk_view(&req);
        self.gate.check(&req, &view, now)?;
        self.gate.check_open_orders(&req, &view, open)?;
        let stop = self.stop_of_order(&req, stop)?;
        self.ask_stop(&req.client_id, stop);
        let mut out = self.exec.submit(req, now);
        out.extend(self.check_limits(now));
        self.guard_stops(now, &mut out);
        Ok(out)
    }

    /// [`Self::place`] for callers that only show the reason.
    ///
    /// # Errors
    /// The risk gate's reason; nothing reached the engine.
    pub fn submit(&mut self, req: OrderRequest, now: DateTime<Utc>) -> Submitted {
        self.place(req, now).map_err(|r| r.reason)
    }

    /// [`Self::place_with_stop`] for callers that only show the reason.
    ///
    /// # Errors
    /// The reason of the refusal; nothing reached the engine.
    pub fn submit_with_stop(&mut self, req: OrderRequest, stop: Option<Decimal>, now: DateTime<Utc>) -> Submitted {
        self.place_with_stop(req, stop, now).map_err(|r| r.reason)
    }

    /// Cancel-replace (F3-29): the new order passes the same gate as
    /// [`Self::place`] and costs one unit of the order budget; the cancel
    /// costs nothing. The position limit counts both orders until the request
    /// arrives; the open-order limits count the old one out, since it is gone
    /// once the new one is.
    ///
    /// # Errors
    /// The limit that refuses the new order; nothing reached the engine.
    pub fn cancel_replace(
        &mut self,
        cancel: &str,
        req: OrderRequest,
        mode: ReplaceMode,
        now: DateTime<Utc>,
    ) -> Result<Vec<ExecEvent>, RiskRefusal> {
        self.roll_day(now);
        let (view, mut open) = self.risk_view(&req);
        if let Some(old) = self.exec.open_orders().into_iter().find(|o| o.req.client_id == cancel) {
            open.total = open.total.saturating_sub(1);
            if old.req.instrument.venue == req.instrument.venue {
                open.venue = open.venue.saturating_sub(1);
            }
        }
        self.gate.check(&req, &view, now)?;
        self.gate.check_open_orders(&req, &view, open)?;
        self.stop_of_order(&req, None)?;
        if let Some(reason) = self.cancel_refusal(cancel) {
            return Err(RiskRefusal { code: RiskCode::Stop, reason });
        }
        let mut out = self.exec.cancel_replace(cancel, req, mode, now);
        out.extend(self.check_limits(now));
        self.guard_stops(now, &mut out);
        Ok(out)
    }

    /// Cancels one order. The protecting stop of an open position stays, see
    /// [`Self::cancel_refusal`].
    pub fn cancel(&mut self, client_id: &str, now: DateTime<Utc>) -> Vec<ExecEvent> {
        if self.cancel_refusal(client_id).is_some() {
            return Vec::new();
        }
        let mut out = self.exec.cancel(client_id, now);
        self.guard_stops(now, &mut out);
        out
    }

    /// Cancels every order but the protecting stops of open positions.
    pub fn cancel_all(&mut self, instrument: Option<&InstrumentId>, now: DateTime<Utc>) -> Vec<ExecEvent> {
        if self.guard.is_none() {
            return self.exec.cancel_all(instrument, now);
        }
        let orders = self.exec.open_orders().into_iter().filter(|o| instrument.is_none_or(|i| *i == o.req.instrument));
        let ids: Vec<String> = orders.map(|o| o.req.client_id).filter(|id| !self.exec.is_protection(id)).collect();
        let mut out: Vec<ExecEvent> = ids.iter().flat_map(|id| self.exec.cancel(id, now)).collect();
        self.guard_stops(now, &mut out);
        out
    }

    /// Closes the position by a reduce-only market order.
    ///
    /// # Errors
    /// Flat position, or the risk gate's reason.
    pub fn close(&mut self, instrument: &InstrumentId, client_id: String, now: DateTime<Utc>) -> Submitted {
        let q = self.exec.position(instrument).qty;
        if q.is_zero() {
            return Err("no position to close".into());
        }
        let side = if q > Decimal::ZERO { Side::Sell } else { Side::Buy };
        self.submit(
            OrderRequest { client_id, instrument: instrument.clone(), side, qty: q.abs(), kind: OrderKind::Market, tif: Tif::Ioc, reduce_only: true },
            now,
        )
    }

    /// Reverses the position by one market order of twice its size.
    ///
    /// # Errors
    /// Flat position, lock, or the risk gate's reason.
    pub fn reverse(&mut self, instrument: &InstrumentId, client_id: String, now: DateTime<Utc>) -> Submitted {
        let q = self.exec.position(instrument).qty;
        if q.is_zero() {
            return Err("no position to reverse".into());
        }
        let side = if q > Decimal::ZERO { Side::Sell } else { Side::Buy };
        self.submit(
            OrderRequest {
                client_id,
                instrument: instrument.clone(),
                side,
                qty: q.abs() * Decimal::TWO,
                kind: OrderKind::Market,
                tif: Tif::Ioc,
                reduce_only: false,
            },
            now,
        )
    }

    /// Market data in order: engine fills, funding settlement, lock check.
    pub fn on_market(&mut self, ev: &MdEvent) -> Vec<ExecEvent> {
        self.roll_day(ev.ts_local);
        if let MdPayload::Funding(f) = &ev.payload {
            if let Some((rate, at)) = self.funding.get(&ev.instrument).copied() {
                if ev.ts_exchange >= at {
                    let mark = self.mark_of(&ev.instrument, Decimal::ZERO);
                    if !mark.is_zero() {
                        self.exec.accrue_funding(&ev.instrument, rate, mark);
                    }
                    self.funding.remove(&ev.instrument);
                }
            }
            if let (true, Some(at)) = (f.predicted, f.funding_time) {
                self.funding.insert(ev.instrument.clone(), (f.rate, at));
            }
        }
        let mut out = self.exec.on_market(ev);
        out.extend(self.check_limits(ev.ts_local));
        self.guard_stops(ev.ts_local, &mut out);
        out
    }

    /// Clock without market data: latency timers, day roll, lock.
    pub fn tick(&mut self, now: DateTime<Utc>) -> Vec<ExecEvent> {
        self.roll_day(now);
        let mut out = self.exec.advance(now);
        out.extend(self.check_limits(now));
        self.guard_stops(now, &mut out);
        out
    }

    fn roll_day(&mut self, now: DateTime<Utc>) {
        if now.date_naive() != self.day.day {
            self.day = RiskDay { day: now.date_naive(), start_equity: self.equity(), lock: None };
            self.day_dirty = true;
        }
    }

    fn cancel_opening(&mut self, now: DateTime<Utc>) -> Vec<ExecEvent> {
        let ids: Vec<String> = self.exec.open_orders().into_iter().filter(|o| !o.req.reduce_only).map(|o| o.req.client_id).collect();
        ids.iter().flat_map(|id| self.exec.cancel(id, now)).collect()
    }

    fn check_limits(&mut self, now: DateTime<Utc>) -> Vec<ExecEvent> {
        let mut out = self.check_drawdown(now);
        out.extend(self.check_lock(now));
        out
    }

    /// Equity vs its peak; kills and cancels opening orders on breach.
    fn check_drawdown(&mut self, now: DateTime<Utc>) -> Vec<ExecEvent> {
        let Some(pct) = self.gate.cfg().max_drawdown_pct else { return Vec::new() };
        let equity = self.equity();
        self.peak = self.peak.max(equity);
        let (fall, limit) = (self.peak - equity, self.peak * pct);
        if self.drawdown.is_some() || fall < limit {
            return Vec::new();
        }
        let reason = format!("drawdown {fall:.2} from the peak {:.2} reached the limit {limit:.2} ({}%)", self.peak, pct * Decimal::ONE_HUNDRED);
        self.drawdown = Some(DrawdownKill { at: now, reason });
        self.cancel_opening(now)
    }

    /// Daily P&L vs the limits; locks and cancels opening orders on breach.
    fn check_lock(&mut self, now: DateTime<Utc>) -> Vec<ExecEvent> {
        if self.day.lock.is_some() {
            return Vec::new();
        }
        let cfg = self.gate.cfg();
        let pnl = self.equity() - self.day.start_equity;
        let loss_limit = self.day.start_equity * cfg.daily_loss_pct;
        let reason = if pnl <= -loss_limit {
            Some(format!("daily loss {pnl:.2} reached the limit -{loss_limit:.2} ({}%)", cfg.daily_loss_pct * Decimal::ONE_HUNDRED))
        } else {
            cfg.profit_lock_pct
                .map(|p| self.day.start_equity * p)
                .filter(|target| pnl >= *target)
                .map(|target| format!("daily profit {pnl:.2} reached the lock +{target:.2}"))
        };
        let Some(reason) = reason else { return Vec::new() };
        self.day.lock = Some(LockInfo { at: now, reason, until: next_midnight(now) });
        self.day_dirty = true;
        self.cancel_opening(now)
    }

    #[must_use]
    pub fn snapshot(&self) -> AccountSnapshot {
        let positions = self
            .exec
            .positions()
            .into_iter()
            .map(|p| {
                let mark = self.exec.reference_price(&p.instrument);
                let m = mark.unwrap_or(p.avg_entry);
                PositionSnap { unrealized: p.unrealized(m), notional: p.qty.abs() * p.contract_size * m, mark, position: p }
            })
            .collect();
        let equity = self.equity();
        AccountSnapshot {
            account: self.id.clone(),
            deposit: self.deposit,
            fee_tier: self.exec.fees().tier().to_string(),
            balance: self.balance(),
            unrealized: self.unrealized(),
            equity,
            day: self.day.day,
            day_start_equity: self.day.start_equity,
            daily_pnl: equity - self.day.start_equity,
            daily_loss_limit: self.day.start_equity * self.gate.cfg().daily_loss_pct,
            daily_profit_lock: self.gate.cfg().profit_lock_pct.map(|p| self.day.start_equity * p),
            lock: self.day.lock.clone(),
            killed: self.is_killed(),
            positions,
            open_orders: self.exec.open_orders(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::exec::{FeeBook, PaperConfig};
    use rust_decimal_macros::dec;
    use shared_core::market::{BookSnapshot, ExecKind, Funding, Instrument, InstrumentStatus, Kind, VenueId};
    use shared_core::types::Level;

    fn t(ms: i64) -> DateTime<Utc> {
        // 2027-01-15T08:00:00Z
        DateTime::from_timestamp_millis(1_800_000_000_000 + ms).unwrap()
    }

    fn btc() -> InstrumentId {
        InstrumentId::new(VenueId::new("binance_usdm").unwrap(), "BTCUSDT", Kind::Perp).unwrap()
    }

    fn account(risk: RiskCfg) -> Account {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees");
        let fees = FeeBook::new(crate::platform::fees::load_dir(&dir).unwrap(), "retail".into());
        let cfg = PaperConfig { order_latency: chrono::Duration::zero(), cancel_latency: chrono::Duration::zero(), retain_terminal: 100 };
        let mut exec = PaperExecution::new(cfg, fees);
        exec.register(Instrument {
            id: btc(),
            base: "BTC".into(),
            quote: "USDT".into(),
            settle: "USDT".into(),
            tick_size: dec!(0.1),
            lot_size: dec!(0.001),
            min_notional: Some(dec!(5)),
            contract_size: dec!(1),
            funding_interval_h: Some(8),
            status: InstrumentStatus::Trading,
            listed_at: None,
        });
        Account::new("test".into(), dec!(10000), exec, risk, t(0))
    }

    fn book(ms: i64, bid: Decimal, ask: Decimal) -> MdEvent {
        MdEvent {
            instrument: btc(),
            ts_exchange: t(ms),
            ts_local: t(ms),
            payload: MdPayload::Book(BookSnapshot { bids: vec![Level::new(bid, dec!(50))], asks: vec![Level::new(ask, dec!(50))], sequence: None }),
        }
    }

    fn mkt(id: &str, side: Side, qty: Decimal) -> OrderRequest {
        OrderRequest { client_id: id.into(), instrument: btc(), side, qty, kind: OrderKind::Market, tif: Tif::Gtc, reduce_only: false }
    }

    #[test]
    fn should_lock_at_the_daily_loss_incl_fees_and_allow_only_reductions() {
        let mut a = account(RiskCfg::default());
        a.on_market(&book(0, dec!(1000), dec!(1000.1)));
        a.submit(mkt("open", Side::Buy, dec!(10)), t(1)).unwrap();
        a.submit(OrderRequest { kind: OrderKind::Limit { price: dec!(900) }, ..mkt("bid", Side::Buy, dec!(1)) }, t(2)).unwrap();
        // fee 10 * 1000.1 * 5 bps = 5.0005; mark 950.1 -> unrealized -500 -> pnl -505 <= -500
        let evs = a.on_market(&book(3, dec!(950), dec!(950.2)));
        let lock = a.risk_day().lock.clone().expect("locked");
        assert!(lock.reason.contains("daily loss"));
        assert_eq!(lock.until, DateTime::parse_from_rfc3339("2027-01-16T00:00:00Z").unwrap());
        assert!(evs.iter().any(|e| e.client_id == "bid" && matches!(e.kind, ExecKind::Cancelled { .. })));
        assert!(a.submit(mkt("more", Side::Buy, dec!(1)), t(4)).is_err());
        assert!(a.reverse(&btc(), "rev".into(), t(5)).is_err());
        assert!(a.close(&btc(), "close".into(), t(6)).is_ok());
        assert!(a.exec().position(&btc()).qty.is_zero());
        assert!(a.take_day_dirty());
    }

    #[test]
    fn should_reset_the_lock_at_the_next_utc_day() {
        let mut a = account(RiskCfg { daily_loss_pct: dec!(0.00005), ..RiskCfg::default() });
        a.on_market(&book(0, dec!(1000), dec!(1000.1)));
        a.submit(mkt("open", Side::Buy, dec!(1)), t(1)).unwrap();
        a.tick(t(2));
        assert!(a.locked());
        let tomorrow = 16 * 3_600_000 + 1;
        a.tick(t(tomorrow));
        assert!(!a.locked());
        assert_eq!(a.risk_day().day, NaiveDate::from_ymd_opt(2027, 1, 16).unwrap());
        assert!(a.submit(mkt("again", Side::Buy, dec!(0.01)), t(tomorrow + 1)).is_ok());
    }

    #[test]
    fn should_lock_on_profit_when_configured_and_on_kill() {
        let mut a = account(RiskCfg { profit_lock_pct: Some(dec!(0.01)), ..RiskCfg::default() });
        a.on_market(&book(0, dec!(1000), dec!(1000.1)));
        a.submit(mkt("open", Side::Buy, dec!(2)), t(1)).unwrap();
        a.on_market(&book(2, dec!(1060), dec!(1060.1)));
        assert!(a.risk_day().lock.as_ref().unwrap().reason.contains("profit"));
        let mut b = account(RiskCfg::default());
        b.on_market(&book(0, dec!(1000), dec!(1000.1)));
        b.set_killed(true, t(1));
        assert!(b.submit(mkt("x", Side::Buy, dec!(1)), t(2)).is_err());
    }

    #[test]
    fn should_reverse_and_report_equity_with_fees() {
        let mut a = account(RiskCfg::default());
        a.on_market(&book(0, dec!(1000), dec!(1000.1)));
        a.submit(mkt("open", Side::Buy, dec!(1)), t(1)).unwrap();
        a.reverse(&btc(), "rev".into(), t(2)).unwrap();
        assert_eq!(a.exec().position(&btc()).qty, dec!(-1));
        let s = a.snapshot();
        // buy 1 @1000.1, sell 2 @1000: realized -0.1, fees 0.50005 + 1.0
        assert_eq!(s.balance, dec!(10000) - dec!(0.1) - dec!(0.50005) - dec!(1.0));
        assert_eq!(s.daily_pnl, s.equity - dec!(10000));
        assert_eq!(s.daily_loss_limit, dec!(500));
    }

    #[test]
    fn should_settle_funding_when_the_settlement_time_passes() {
        let mut a = account(RiskCfg::default());
        a.on_market(&book(0, dec!(1000), dec!(1000.1)));
        a.submit(mkt("open", Side::Buy, dec!(1)), t(1)).unwrap();
        let f = |ms: i64, rate: Decimal, at: i64| MdEvent {
            instrument: btc(),
            ts_exchange: t(ms),
            ts_local: t(ms),
            payload: MdPayload::Funding(Funding { rate, funding_time: Some(t(at)), predicted: true }),
        };
        a.on_market(&f(10, dec!(0.0001), 1000));
        a.on_market(&f(500, dec!(0.0002), 1000));
        assert!(a.exec().position(&btc()).funding.is_zero());
        a.on_market(&f(1001, dec!(0.0003), 2000));
        // mid 1000.05 x 1 x 0.0002, long pays
        assert_eq!(a.exec().position(&btc()).funding, dec!(-0.20001));
    }
}
