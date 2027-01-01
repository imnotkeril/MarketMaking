//! Limits over all instances of the host (F3-09, BLUEPRINT ADR-P5): gross
//! exposure, checked before every opening order, and the total daily loss.
//!
//! Every instance has its own account and gate; they share one [`Portfolio`].
//! Exposure is the worst case: position plus every resting order of one side.
//! An admitted order counts at once, so two instances cannot both take the last
//! of the room. The marks of the other instances are at most one host tick old.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Days, NaiveDate, Utc};
use rust_decimal::Decimal;
use shared_core::market::{Execution, InstrumentId, OrderKind, OrderRequest};
use shared_core::types::Side;

use crate::platform::account::{Account, LockInfo, RiskDay};

/// Limits over all instances together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostLimits {
    /// Sum over instances and instruments, quote units.
    pub max_gross_usd: Decimal,
    /// Fraction of the summed day-start equity.
    pub daily_loss_pct: Decimal,
}

/// All instances together, as they last reported; zeros before the first report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostTotals {
    /// Exposure, see [`exposure`], and its limit.
    pub gross: Decimal,
    pub max_gross: Decimal,
    /// Equity at the start of the day, summed like `pnl` over the instances
    /// that have reached the newest day.
    pub start: Decimal,
    pub pnl: Decimal,
    /// Loss that locks every instance, as a positive amount.
    pub loss_limit: Decimal,
}

/// Last report of one instance.
#[derive(Debug, Clone, Copy)]
struct Slot {
    gross: Decimal,
    day: NaiveDate,
    start: Decimal,
    equity: Decimal,
}

#[derive(Debug)]
struct Book {
    limits: HostLimits,
    /// `None` until the first report.
    slots: Vec<Option<Slot>>,
    /// Exposure of instances without a task, as it was last known: they have no
    /// prices and no day, but what they hold takes room all the same.
    idle: BTreeMap<String, Decimal>,
    /// Last day the loss limit was reached: one breach per day.
    breached: Option<NaiveDate>,
}

impl Book {
    /// Exposure of all slots but `except` and of the idle instances.
    fn gross(&self, except: Option<usize>) -> Decimal {
        let slots = self.slots.iter().enumerate().filter(|(i, _)| Some(*i) != except).filter_map(|(_, s)| s.as_ref());
        slots.map(|s| s.gross).chain(self.idle.values().copied()).sum()
    }

    /// Newest day with its start equity and result. Around midnight some
    /// instances are still in the old day: they do not count.
    fn day(&self) -> Option<(NaiveDate, Decimal, Decimal)> {
        let day = self.slots.iter().flatten().map(|s| s.day).max()?;
        let today = || self.slots.iter().flatten().filter(|s| s.day == day);
        let start: Decimal = today().map(|s| s.start).sum();
        Some((day, start, today().map(|s| s.equity).sum::<Decimal>() - start))
    }
}

/// The shared account of all instances.
#[derive(Debug, Clone)]
pub struct Portfolio(Arc<Mutex<Book>>);

/// One instance's place in the [`Portfolio`].
#[derive(Debug)]
pub struct Member {
    book: Arc<Mutex<Book>>,
    slot: usize,
    instance: String,
}

fn locked(book: &Mutex<Book>) -> MutexGuard<'_, Book> {
    book.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Portfolio {
    #[must_use]
    pub fn new(limits: HostLimits) -> Self {
        Self(Arc::new(Mutex::new(Book { limits, slots: Vec::new(), idle: BTreeMap::new(), breached: None })))
    }

    /// Adds an instance that has a task from now on.
    #[must_use]
    pub fn join(&self, instance: &str) -> Member {
        let mut book = locked(&self.0);
        book.slots.push(None);
        Member { book: Arc::clone(&self.0), slot: book.slots.len() - 1, instance: instance.to_owned() }
    }

    /// Counts the exposure of an instance that does not run, until its task
    /// reports for the first time.
    pub fn idle(&self, instance: &str, gross: Decimal) {
        locked(&self.0).idle.insert(instance.to_owned(), gross);
    }

    #[must_use]
    pub fn totals(&self) -> HostTotals {
        let book = locked(&self.0);
        let (start, pnl) = book.day().map_or((Decimal::ZERO, Decimal::ZERO), |(_, start, pnl)| (start, pnl));
        HostTotals {
            gross: book.gross(None),
            max_gross: book.limits.max_gross_usd,
            start,
            pnl,
            loss_limit: start * book.limits.daily_loss_pct,
        }
    }
}

impl Member {
    /// Checks the orders of one step, all or none, and reserves their exposure
    /// until the next [`Self::report`]. Orders that only reduce always pass.
    ///
    /// # Errors
    /// Why the orders must not be sent.
    pub fn admit(&self, account: &Account, orders: &[OrderRequest]) -> Result<(), String> {
        if orders.iter().all(|o| account.reduces(o)) {
            return Ok(());
        }
        let (before, after) = (exposure(account, &[]), exposure(account, orders));
        let mut book = locked(&self.book);
        let (total, max) = (book.gross(Some(self.slot)) + after, book.limits.max_gross_usd);
        if after > before && total > max {
            return Err(format!("host gross exposure would be {total:.0} > max {max}"));
        }
        if let Some(slot) = &mut book.slots[self.slot] {
            slot.gross = after;
        }
        Ok(())
    }

    /// Takes the account as it is now. Returns the day, locked, when this report
    /// brings the total loss to its limit: once per UTC day.
    pub fn report(&self, account: &Account, now: DateTime<Utc>) -> Option<RiskDay> {
        let own = account.risk_day();
        let slot = Slot { gross: exposure(account, &[]), day: own.day, start: own.start_equity, equity: account.equity() };
        let mut book = locked(&self.book);
        book.slots[self.slot] = Some(slot);
        book.idle.remove(&self.instance);
        let (day, start, pnl) = book.day()?;
        if book.breached.is_some_and(|d| d >= day) {
            return None;
        }
        let pct = book.limits.daily_loss_pct;
        let limit = start * pct;
        if pnl > -limit {
            return None;
        }
        let reason =
            format!("daily loss of all instances {pnl:.2} reached the limit -{limit:.2} ({}%)", (pct * Decimal::ONE_HUNDRED).normalize());
        let until = (day + Days::new(1)).and_hms_opt(0, 0, 0)?.and_utc();
        book.breached = Some(day);
        Some(RiskDay { day, start_equity: start, lock: Some(LockInfo { at: now, reason, until }) })
    }
}

/// Gross exposure in quote units if everything that can still fill on one side
/// does: position, resting orders and `extra`, the worse side per instrument.
/// Reduce-only orders never add any.
#[must_use]
pub fn exposure(account: &Account, extra: &[OrderRequest]) -> Decimal {
    /// What one instrument can grow to, and a price in case it has no reference.
    struct Load {
        position: Decimal,
        buys: Decimal,
        sells: Decimal,
        fallback: Decimal,
    }
    let exec = account.exec();
    let mut all: BTreeMap<InstrumentId, Load> = BTreeMap::new();
    for p in exec.positions() {
        all.insert(p.instrument, Load { position: p.qty, buys: Decimal::ZERO, sells: Decimal::ZERO, fallback: p.avg_entry });
    }
    let resting = exec.open_orders().into_iter().map(|o| (o.remaining(), o.req));
    for (qty, req) in resting.chain(extra.iter().map(|o| (o.qty, o.clone()))) {
        if req.reduce_only {
            continue;
        }
        let entry = all.entry(req.instrument).or_insert(Load {
            position: Decimal::ZERO,
            buys: Decimal::ZERO,
            sells: Decimal::ZERO,
            fallback: Decimal::ZERO,
        });
        if let OrderKind::Limit { price } | OrderKind::StopLimit { price, .. } | OrderKind::StopMarket { trigger: price } = req.kind {
            entry.fallback = entry.fallback.max(price);
        }
        match req.side {
            Side::Buy => entry.buys += qty,
            Side::Sell => entry.sells += qty,
        }
    }
    all.iter()
        .map(|(id, s)| {
            let worst = (s.position + s.buys).abs().max((s.position - s.sells).abs());
            worst * exec.position(id).contract_size * exec.reference_price(id).unwrap_or(s.fallback)
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::super::core::build_account;
    use super::super::testkit::{btc, cfg, instrument, schedules, t};
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::market::{BookSnapshot, MdEvent, MdPayload, Tif};
    use shared_core::types::Level;

    const DAY_MS: i64 = 24 * 3_600_000;
    /// `t(0)` is 08:00 UTC.
    const MIDNIGHT_MS: i64 = 16 * 3_600_000;

    fn quote(a: &mut Account, ms: i64, price: Decimal) {
        let side = vec![Level::new(price, dec!(1000))];
        let payload = MdPayload::Book(BookSnapshot { bids: side.clone(), asks: side, sequence: None });
        a.on_market(&MdEvent { instrument: btc(), ts_exchange: t(ms), ts_local: t(ms), payload });
    }

    /// Deposit 10,000, no latency, book at 100 / 100, wide own limits.
    fn account() -> Account {
        let mut cfg = cfg(0);
        cfg.limits.max_position_usd = dec!(1_000_000);
        cfg.limits.max_order_usd = dec!(1_000_000);
        cfg.limits.daily_loss_pct = dec!(0.9);
        cfg.limits.max_drawdown_pct = dec!(0.9);
        let mut a = build_account(&cfg, &[instrument()], schedules(), t(0)).unwrap();
        quote(&mut a, 0, dec!(100));
        a
    }

    fn order(id: &str, side: Side, qty: Decimal, kind: OrderKind) -> OrderRequest {
        OrderRequest { client_id: id.into(), instrument: btc(), side, qty, kind, tif: Tif::Gtc, reduce_only: false }
    }

    fn market(id: &str, side: Side, qty: Decimal) -> OrderRequest {
        order(id, side, qty, OrderKind::Market)
    }

    fn rest(id: &str, side: Side, qty: Decimal, price: Decimal) -> OrderRequest {
        order(id, side, qty, OrderKind::Limit { price })
    }

    fn portfolio(gross: Decimal, loss: Decimal) -> Portfolio {
        Portfolio::new(HostLimits { max_gross_usd: gross, daily_loss_pct: loss })
    }

    #[test]
    fn gross_below_and_exactly_at_the_limit_passes_above_is_refused() {
        let (a, m) = (account(), portfolio(dec!(1000), dec!(0.5)).join("a"));
        m.report(&a, t(0));
        for (qty, passes) in [(dec!(9.999), true), (dec!(10), true), (dec!(10.001), false)] {
            let r = m.admit(&a, &[market("x", Side::Buy, qty)]);
            assert_eq!(r.is_ok(), passes, "{qty}: {r:?}");
        }
        assert!(m.admit(&a, &[market("x", Side::Sell, dec!(10.001))]).unwrap_err().contains("gross exposure would be 1000"));
    }

    #[test]
    fn exposure_takes_the_worse_side_and_ignores_reduce_only() {
        let mut a = account();
        a.place(market("long", Side::Buy, dec!(4)), t(1)).unwrap();
        assert_eq!(exposure(&a, &[]), dec!(400));
        a.place(rest("bid", Side::Buy, dec!(1), dec!(99.5)), t(2)).unwrap();
        a.place(rest("ask", Side::Sell, dec!(2), dec!(100.5)), t(2)).unwrap();
        assert_eq!(exposure(&a, &[]), dec!(500), "bought 1 more is worse than sold 2");
        assert_eq!(exposure(&a, &[market("flip", Side::Sell, dec!(10))]), dec!(800), "4 - 2 - 10 = -8");
        let close = OrderRequest { reduce_only: true, ..market("close", Side::Sell, dec!(50)) };
        assert_eq!(exposure(&a, &[close]), dec!(500));
    }

    #[test]
    fn two_instances_cannot_take_the_same_room() {
        let p = portfolio(dec!(1000), dec!(0.5));
        let (mut a, b, ma, mb) = (account(), account(), p.join("a"), p.join("b"));
        ma.report(&a, t(0));
        mb.report(&b, t(0));
        let six = [market("x", Side::Buy, dec!(6))];
        ma.admit(&a, &six).unwrap();
        // Not executed yet, but already taken.
        assert!(mb.admit(&b, &six).is_err());
        mb.admit(&b, &[market("y", Side::Sell, dec!(4))]).unwrap();
        // Refused by its own gate after all: the next report frees the room.
        ma.report(&a, t(1));
        mb.report(&b, t(1));
        mb.admit(&b, &six).unwrap();
        mb.report(&b, t(1));
        a.place(market("x", Side::Buy, dec!(6)), t(2)).unwrap();
        ma.report(&a, t(2));
        assert!(mb.admit(&b, &[market("z", Side::Buy, dec!(4.001))]).is_err());
    }

    #[test]
    fn a_position_without_a_task_takes_room_until_its_task_reports() {
        let p = portfolio(dec!(1000), dec!(0.5));
        let (mut a, b, mb) = (account(), account(), p.join("b"));
        p.idle("a", dec!(400));
        mb.report(&b, t(0));
        assert_eq!((p.totals().gross, p.totals().start), (dec!(400), dec!(10000)), "no day of its own");
        let six = [market("x", Side::Buy, dec!(6.001))];
        assert!(mb.admit(&b, &six).is_err());
        p.idle("a", dec!(300));
        a.place(market("long", Side::Buy, dec!(4)), t(1)).unwrap();
        let ma = p.join("a");
        assert_eq!(p.totals().gross, dec!(300), "joined, but not reported yet");
        ma.report(&a, t(1));
        assert_eq!(p.totals().gross, dec!(400), "counted once");
    }

    #[test]
    fn reducing_orders_pass_above_the_limit() {
        let (mut a, m) = (account(), portfolio(dec!(1000), dec!(0.5)).join("a"));
        a.place(market("long", Side::Buy, dec!(10)), t(1)).unwrap();
        quote(&mut a, 2, dec!(120));
        m.report(&a, t(2));
        assert!(m.admit(&a, &[market("more", Side::Buy, dec!(0.1))]).is_err());
        m.admit(&a, &[market("less", Side::Sell, dec!(10))]).unwrap();
        let close = OrderRequest { reduce_only: true, ..market("close", Side::Sell, dec!(10)) };
        m.admit(&a, &[close]).unwrap();
    }

    #[test]
    fn the_daily_loss_counts_all_instances_and_breaches_once() {
        // 10 % of 20,000: 2,000.
        let p = portfolio(dec!(1_000_000), dec!(0.1));
        let (mut a, mut b, ma, mb) = (account(), account(), p.join("a"), p.join("b"));
        assert_eq!(ma.report(&a, t(0)), None);
        assert_eq!(mb.report(&b, t(0)), None);
        a.place(market("a", Side::Buy, dec!(100)), t(1)).unwrap();
        b.place(market("b", Side::Buy, dec!(100)), t(1)).unwrap();
        // -900 and -1,000 plus 5 fee each: not yet.
        quote(&mut a, 2, dec!(91));
        assert_eq!(ma.report(&a, t(2)), None);
        quote(&mut b, 2, dec!(90));
        assert_eq!(mb.report(&b, t(2)), None);
        quote(&mut a, 3, dec!(90));
        let day = ma.report(&a, t(3)).expect("-2,010 <= -2,000");
        let lock = day.lock.unwrap();
        assert_eq!((day.start_equity, lock.at, lock.until), (dec!(20000), t(3), t(MIDNIGHT_MS)));
        assert!(lock.reason.contains("-2010.00"), "{}", lock.reason);
        assert_eq!(mb.report(&b, t(4)), None, "one breach per day");

        // Midnight: `a` rolls first; the old loss of `b` must not count for the new day.
        a.tick(t(MIDNIGHT_MS));
        assert_eq!(ma.report(&a, t(MIDNIGHT_MS)), None);
        assert_eq!(mb.report(&b, t(MIDNIGHT_MS)), None);
        b.tick(t(MIDNIGHT_MS + 100));
        assert_eq!(mb.report(&b, t(MIDNIGHT_MS + 100)), None);
        quote(&mut a, DAY_MS, dec!(70));
        let again = ma.report(&a, t(DAY_MS)).expect("a new day can breach again");
        assert_eq!(again.lock.unwrap().until, t(MIDNIGHT_MS + DAY_MS));
    }

    #[test]
    fn totals_add_up_all_instances_but_the_day_only_the_newest() {
        let p = portfolio(dec!(5000), dec!(0.1));
        let (mut a, b, ma, mb) = (account(), account(), p.join("a"), p.join("b"));
        let zero = HostTotals { gross: dec!(0), max_gross: dec!(5000), start: dec!(0), pnl: dec!(0), loss_limit: dec!(0) };
        assert_eq!(p.totals(), zero, "nobody has reported");
        a.place(market("a", Side::Buy, dec!(10)), t(1)).unwrap();
        quote(&mut a, 2, dec!(90));
        ma.report(&a, t(2));
        mb.report(&b, t(2));
        // 10 * (90 - 100) and a fee of 0.5 on 1,000.
        let day = HostTotals { gross: dec!(900), start: dec!(20000), pnl: dec!(-100.5), loss_limit: dec!(2000), ..zero };
        assert_eq!(p.totals(), day);

        // `a` is in the new day, `b` still in the old one: its exposure counts, its result does not.
        a.tick(t(MIDNIGHT_MS));
        ma.report(&a, t(MIDNIGHT_MS));
        let next = HostTotals { start: dec!(9899.5), pnl: dec!(0), loss_limit: dec!(989.95), ..day };
        assert_eq!(p.totals(), next);
        assert!(mb.admit(&b, &[market("b", Side::Buy, dec!(1))]).is_ok());
        assert_eq!(p.totals().gross, dec!(1000), "an admitted order counts at once");
    }

    #[test]
    fn the_daily_loss_limit_is_inclusive() {
        let (mut a, m) = (account(), portfolio(dec!(1_000_000), dec!(0.1005)).join("a"));
        a.place(market("a", Side::Buy, dec!(100)), t(1)).unwrap();
        quote(&mut a, 2, dec!(90.01));
        assert_eq!(m.report(&a, t(2)), None, "-1,004 with the fee of 5");
        quote(&mut a, 3, dec!(90));
        assert!(m.report(&a, t(3)).is_some(), "exactly -1,005");
    }
}
