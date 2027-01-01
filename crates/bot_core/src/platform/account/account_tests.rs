//! Drawdown kill, and a long random session that must stay inside every limit
//! (F3-07).

use std::collections::{BTreeMap, VecDeque};

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use shared_core::market::{
    BookSnapshot, ExecEvent, ExecKind, Execution, Instrument, InstrumentId, InstrumentStatus, Mark, MdEvent, MdPayload, OrderKind,
    OrderRequest, OrderStatus, OrderView, Position, Tif, TradePrint,
};
use shared_core::types::{Level, Side};

use super::{Account, LockInfo, OrderWindow, RiskCfg, RiskCode, RiskDay, StopCfg, STOP_PREFIX};
use crate::platform::exec::{FeeBook, PaperConfig, PaperExecution};

pub(super) fn t(ms: i64) -> DateTime<Utc> {
    // 2027-01-15T08:00:00Z
    DateTime::from_timestamp_millis(1_800_000_000_000 + ms).unwrap()
}

pub(super) fn btc() -> InstrumentId {
    "binance_usdm:BTCUSDT:perp".parse().unwrap()
}

/// Same symbol on a second venue, half a coin per contract.
pub(super) fn bybit() -> InstrumentId {
    "bybit_linear:BTCUSDT:perp".parse().unwrap()
}

pub(super) fn account(deposit: Decimal, risk: RiskCfg, latency_ms: i64) -> Account {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees");
    let fees = FeeBook::new(crate::platform::fees::load_dir(&dir).unwrap(), "retail".into());
    let latency = Duration::milliseconds(latency_ms);
    let mut exec = PaperExecution::new(PaperConfig { order_latency: latency, cancel_latency: latency, retain_terminal: 50 }, fees);
    for (id, contract_size) in [(btc(), dec!(1)), (bybit(), dec!(0.5))] {
        exec.register(Instrument {
            id,
            base: "BTC".into(),
            quote: "USDT".into(),
            settle: "USDT".into(),
            tick_size: dec!(0.1),
            lot_size: dec!(0.001),
            min_notional: Some(dec!(5)),
            contract_size,
            funding_interval_h: Some(8),
            status: InstrumentStatus::Trading,
            listed_at: None,
        });
    }
    Account::new("test".into(), deposit, exec, risk, t(0))
}

pub(super) fn md(id: &InstrumentId, ms: i64, payload: MdPayload) -> MdEvent {
    MdEvent { instrument: id.clone(), ts_exchange: t(ms), ts_local: t(ms), payload }
}

pub(super) fn book(id: &InstrumentId, ms: i64, bid: Decimal, ask: Decimal, size: Decimal) -> MdEvent {
    let side = |price| vec![Level::new(price, size)];
    md(id, ms, MdPayload::Book(BookSnapshot { bids: side(bid), asks: side(ask), sequence: None }))
}

/// Book of BTC with this mid.
pub(super) fn mid(ms: i64, mid: Decimal) -> MdEvent {
    book(&btc(), ms, mid - dec!(0.05), mid + dec!(0.05), dec!(50))
}

pub(super) fn order(id: &str, side: Side, qty: Decimal, kind: OrderKind) -> OrderRequest {
    OrderRequest { client_id: id.into(), instrument: btc(), side, qty, kind, tif: Tif::Gtc, reduce_only: false }
}

pub(super) fn limit(price: Decimal) -> OrderKind {
    OrderKind::Limit { price }
}

fn cancelled(events: &[ExecEvent]) -> Vec<&str> {
    events.iter().filter(|e| matches!(e.kind, ExecKind::Cancelled { .. })).map(|e| e.client_id.as_str()).collect()
}

/// Deposit 10,000, 1 BTC bought at 1000.1 for a fee of 0.50005, one opening and
/// one reduce-only order resting. Equity = 9,999.49995 + mid - 1000.1.
fn long(max_drawdown_pct: Option<Decimal>) -> Account {
    let mut a = account(dec!(10000), RiskCfg { daily_loss_pct: dec!(0.9), max_drawdown_pct, ..RiskCfg::default() }, 0);
    a.on_market(&mid(0, dec!(1000.05)));
    a.submit(order("open", Side::Buy, dec!(1), OrderKind::Market), t(1)).unwrap();
    a.submit(order("bid", Side::Buy, dec!(1), limit(dec!(500))), t(2)).unwrap();
    a.submit(OrderRequest { reduce_only: true, ..order("tp", Side::Sell, dec!(1), limit(dec!(2000))) }, t(3)).unwrap();
    a
}

#[test]
fn should_kill_at_the_drawdown_limit_and_not_before() {
    // 100.50005 below the peak of 10,000 at mid 900.1.
    let pct = Some(dec!(0.010050005));
    let mut a = long(pct);
    assert!(cancelled(&a.on_market(&mid(10, dec!(900.2)))).is_empty());
    assert!(!a.locked() && a.drawdown_kill().is_none(), "below the limit");
    let events = a.on_market(&mid(11, dec!(900.1)));
    assert_eq!(cancelled(&events), ["bid"], "opening orders go, the reduce-only one stays");
    let kill = a.drawdown_kill().expect("killed exactly at the limit").clone();
    assert_eq!(kill.at, t(11));
    assert!(kill.reason.contains("drawdown"), "{}", kill.reason);
    assert!(a.locked() && a.snapshot().killed);
    assert!(a.risk_day().lock.is_none(), "not a daily lock");

    let mut a = long(pct);
    a.on_market(&mid(11, dec!(800)));
    assert!(a.drawdown_kill().is_some(), "above the limit");
}

#[test]
fn should_stay_killed_through_midnight_and_recovery_but_let_positions_close() {
    let mut a = long(Some(dec!(0.01)));
    a.on_market(&mid(10, dec!(800)));
    a.on_market(&mid(11, dec!(1500)));
    a.tick(t(24 * 3_600_000));
    let now = t(24 * 3_600_000 + 1);
    let refusal = a.place(order("more", Side::Buy, dec!(1), OrderKind::Market), now).unwrap_err();
    assert_eq!(refusal.code, RiskCode::Locked);
    a.place(order("out", Side::Sell, dec!(1), OrderKind::Market), now).unwrap();
    assert!(a.exec().position(&btc()).qty.is_zero());
}

#[test]
fn should_measure_the_drawdown_from_the_peak() {
    let mut a = long(Some(dec!(0.02)));
    a.on_market(&mid(10, dec!(1300.1)));
    assert_eq!(a.peak_equity(), dec!(10299.49995));
    a.on_market(&mid(11, dec!(1100.1)));
    assert!(a.drawdown_kill().is_none());
    // Still above the deposit, but 2 % of the peak = 205.99 below it.
    a.on_market(&mid(12, dec!(1094.1)));
    assert!(a.drawdown_kill().is_some());
}

#[test]
fn should_start_a_new_peak_only_when_a_drawdown_kill_is_cleared() {
    let mut a = long(Some(dec!(0.01)));
    a.on_market(&mid(10, dec!(950.1)));
    a.set_killed(true, t(11));
    a.set_killed(false, t(12));
    assert!(!a.locked());
    assert_eq!(a.peak_equity(), dec!(10000), "a manual kill says nothing about the peak");
    a.on_market(&mid(13, dec!(880.1)));
    assert!(a.drawdown_kill().is_some());
    a.set_killed(false, t(14));
    assert!(!a.locked() && a.drawdown_kill().is_none());
    assert_eq!(a.peak_equity(), dec!(9879.49995));
    a.tick(t(15));
    assert!(!a.locked(), "or clearing it would be impossible");
}

#[test]
fn should_restore_the_peak_after_a_restart() {
    let mut a = long(Some(dec!(0.05)));
    a.restore_peak(dec!(12000));
    a.tick(t(10));
    assert!(a.drawdown_kill().is_some());
    // Also a lower one than the deposit: the peak of a cleared kill.
    let mut b = account(dec!(10000), RiskCfg { max_drawdown_pct: Some(dec!(0.05)), ..RiskCfg::default() }, 0);
    b.restore_peak(dec!(8000));
    assert_eq!(b.peak_equity(), dec!(8000));
}

/// What the store keeps of an account: positions, last prices, open orders.
type Stored = (Vec<Position>, BTreeMap<String, Decimal>, Vec<OrderView>);

fn stored(a: &Account) -> Stored {
    let marks = [btc(), bybit()].into_iter().filter_map(|id| Some((id.to_string(), a.exec().reference_price(&id)?))).collect();
    (a.exec().positions(), marks, a.exec().open_orders())
}

fn fresh() -> Account {
    account(dec!(10000), RiskCfg { daily_loss_pct: dec!(0.9), ..RiskCfg::default() }, 50)
}

/// Everything a refused restore must leave alone.
fn state(a: &Account) -> (Stored, Decimal, Decimal, bool) {
    (stored(a), a.equity(), a.peak_equity(), a.locked())
}

#[test]
fn should_have_the_equity_positions_and_orders_of_before_the_stop() {
    let mut before = long(None);
    before.on_market(&book(&bybit(), 4, dec!(2000), dec!(2000.2), dec!(50)));
    let short = OrderRequest { instrument: bybit(), ..order("short", Side::Sell, dec!(3), OrderKind::Market) };
    before.submit(short, t(5)).unwrap();
    before.on_market(&mid(6, dec!(1200.1)));
    before.on_market(&book(&bybit(), 7, dec!(2100), dec!(2100.2), dec!(50)));
    let (positions, marks, orders) = stored(&before);
    assert_eq!((positions.len(), orders.len()), (2, 2));

    let mut after = fresh();
    after.restore(&positions, &marks, &orders, t(10_000)).unwrap();
    assert_eq!(after.equity(), before.equity(), "without one quote");
    assert_eq!(after.exec().positions(), positions);
    let ids = |orders: &[OrderView]| orders.iter().map(|o| (o.req.clone(), o.filled_qty)).collect::<Vec<_>>();
    assert_eq!(ids(&after.exec().open_orders()), ids(&orders), "same orders, same priority");

    // The first quote replaces the stored price.
    after.on_market(&mid(10_001, dec!(1300.1)));
    assert_eq!(after.equity(), before.equity() + dec!(100));
}

#[test]
fn should_not_send_fill_or_unlock_anything_while_restoring() {
    let mut before = long(None);
    // The last price went through the bid, as on an outage in a fast market.
    let (positions, mut marks, orders) = stored(&before);
    marks.insert(btc().to_string(), dec!(400));

    let mut after = fresh();
    after.set_killed(true, t(9_000));
    after.restore(&positions, &marks, &orders, t(10_000)).unwrap();
    assert!(after.locked() && after.snapshot().killed, "still killed");
    assert_eq!(after.exec().positions(), positions, "no fill");
    assert_eq!(after.exec().open_orders().len(), 2, "no order ended");
    let more = order("more", Side::Buy, dec!(1), limit(dec!(300)));
    assert_eq!(after.place(more, t(10_001)).unwrap_err().code, RiskCode::Locked);

    // A daily lock is not lifted either.
    let until = t(24 * 3_600_000);
    let lock = LockInfo { at: t(1), reason: "daily loss".into(), until };
    let mut after = fresh();
    after.restore_day(RiskDay { day: t(0).date_naive(), start_equity: dec!(10000), lock: Some(lock.clone()) });
    after.restore(&positions, &marks, &orders, t(10_000)).unwrap();
    assert_eq!(after.risk_day().lock, Some(lock));

    // The client ids are taken: the same order cannot be sent twice.
    before = fresh();
    before.restore(&positions, &marks, &orders, t(10_000)).unwrap();
    before.submit(order("bid", Side::Buy, dec!(1), limit(dec!(300))), t(10_001)).unwrap();
    assert_eq!(before.exec().open_orders().len(), 2);
}

#[test]
fn should_refuse_to_restore_over_an_account_in_use() {
    let (positions, marks, orders) = stored(&long(None));
    // Each of these left another kind of trace.
    let rejected = |a: &mut Account| drop(a.submit(order("bad", Side::Buy, dec!(0.0015), limit(dec!(500))), t(1)));
    let resting = |a: &mut Account| drop(a.submit(order("x", Side::Buy, dec!(1), limit(dec!(500))), t(1)));
    let restored = |a: &mut Account| a.restore(&positions, &marks, &[], t(1)).unwrap();
    let uses: [&dyn Fn(&mut Account); 3] = [&rejected, &resting, &restored];
    for (n, used) in uses.into_iter().enumerate() {
        let mut a = fresh();
        a.on_market(&mid(0, dec!(1000.05)));
        used(&mut a);
        let before = state(&a);
        let refusal = a.restore(&positions, &marks, &orders, t(2)).unwrap_err();
        assert!(refusal.contains("in use"), "{n}: {refusal}");
        assert_eq!(state(&a), before, "{n}");
    }
}

#[test]
fn should_refuse_a_stored_state_no_account_can_have() {
    let (positions, marks, orders) = stored(&long(None));
    let twice = |o: &[OrderView]| vec![o[0].clone(), o[0].clone()];
    let with = |f: &dyn Fn(&mut OrderView)| {
        let mut o = orders.clone();
        f(&mut o[1]);
        o
    };
    let unknown = "binance_usdm:ETHUSDT:perp".parse::<InstrumentId>().unwrap();
    let cases = [
        ("twice", vec![positions[0].clone(), positions[0].clone()], orders.clone()),
        ("twice", positions.clone(), twice(&orders)),
        ("not resting", positions.clone(), with(&|o| o.status = OrderStatus::Filled)),
        ("not resting", positions.clone(), with(&|o| o.req.kind = OrderKind::Market)),
        ("unknown instrument", positions.clone(), with(&|o| o.req.instrument = unknown.clone())),
    ];
    for (n, (why, positions, orders)) in cases.into_iter().enumerate() {
        let mut a = fresh();
        let before = state(&a);
        let refusal = a.restore(&positions, &marks, &orders, t(2)).unwrap_err();
        assert!(refusal.contains(why), "{n}: {refusal}");
        assert_eq!(state(&a), before, "{n}");
        assert!(a.exec().is_untouched(), "{n}");
    }
}

#[test]
fn should_never_kill_without_a_drawdown_limit() {
    let mut a = long(None);
    a.on_market(&mid(10, dec!(1)));
    assert!(a.drawdown_kill().is_none() && !a.locked());
}

#[test]
fn should_count_open_orders_per_venue_and_in_total() {
    let risk = RiskCfg { max_open_orders: Some(3), max_venue_orders: Some(2), ..RiskCfg::default() };
    let mut a = account(dec!(10000), risk, 50);
    for id in [btc(), bybit()] {
        a.on_market(&book(&id, 0, dec!(100), dec!(100.1), dec!(50)));
    }
    let on = |id: InstrumentId, name: &str| OrderRequest { instrument: id, ..order(name, Side::Buy, dec!(1), limit(dec!(99))) };
    a.place(on(btc(), "a"), t(1)).unwrap();
    a.place(on(btc(), "b"), t(1)).unwrap();
    assert_eq!(a.place(on(btc(), "c"), t(1)).unwrap_err().code, RiskCode::MaxVenueOrders);
    a.place(on(bybit(), "d"), t(1)).unwrap();
    assert_eq!(a.place(on(bybit(), "e"), t(1)).unwrap_err().code, RiskCode::MaxOpenOrders);
    a.cancel("a", t(100));
    assert_eq!(a.place(on(bybit(), "f"), t(149)).unwrap_err().code, RiskCode::MaxOpenOrders, "the cancel has not landed");
    a.tick(t(150));
    a.place(on(bybit(), "g"), t(151)).unwrap();
}

/// xorshift64: the same session on every run.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }

    /// `from + step * (0..n)`.
    fn decimal(&mut self, from: Decimal, step: Decimal, n: u64) -> Decimal {
        from + step * Decimal::from(self.below(n))
    }
}

fn random_order(rng: &mut Rng, id: &InstrumentId, n: u32) -> OrderRequest {
    let side = if rng.below(2) == 0 { Side::Buy } else { Side::Sell };
    let price = rng.decimal(dec!(98.8), dec!(0.1), 25);
    let (kind, tif) = match rng.below(10) {
        0 | 1 => (OrderKind::Market, Tif::Ioc),
        2 => (limit(price), Tif::Ioc),
        3 => (OrderKind::StopMarket { trigger: price }, Tif::Gtc),
        4 | 5 => (limit(price), Tif::PostOnly),
        _ => (limit(price), Tif::Gtc),
    };
    OrderRequest {
        client_id: format!("o{n}"),
        instrument: id.clone(),
        side,
        qty: rng.decimal(dec!(0.1), dec!(0.1), 45),
        kind,
        tif,
        reduce_only: rng.below(5) == 0,
    }
}

const MAX_OPEN: usize = 12;
const MAX_VENUE: usize = 7;
const MAX_POSITION: Decimal = dec!(1000);
/// Mark price, constant, so a limit in quote units is a limit in units.
const MARK: Decimal = dec!(100);

/// Position and open orders against the limits; returns |position| in quote
/// units.
fn assert_inside_limits(a: &Account, id: &InstrumentId, at: &str) -> Decimal {
    let p = a.exec().position(id);
    let usd = |qty: Decimal| qty * p.contract_size * MARK;
    let open = a.exec().open_orders();
    for (side, toward) in [(Side::Buy, p.qty), (Side::Sell, -p.qty)] {
        let resting: Decimal =
            open.iter().filter(|o| o.req.instrument == *id && o.req.side == side && !o.req.reduce_only).map(OrderView::remaining).sum();
        let worst = usd(toward.max(Decimal::ZERO) + resting);
        assert!(worst <= MAX_POSITION, "{at}: {id} {side:?} could reach {worst}, position {}", p.qty);
    }
    // Market and IOC orders on their way to close a position are over the cap.
    let rests = |o: &OrderRequest| o.kind != OrderKind::Market && o.tif != Tif::Ioc;
    let venue = open.iter().filter(|o| o.req.instrument.venue == id.venue && rests(&o.req)).count();
    let total = open.iter().filter(|o| rests(&o.req)).count();
    assert!(venue <= MAX_VENUE && total <= MAX_OPEN, "{at}: {venue} orders on {}, {total} in total", id.venue);
    usd(p.qty.abs())
}

#[test]
fn should_never_exceed_position_or_order_caps_in_a_random_session() {
    let risk = RiskCfg {
        daily_loss_pct: dec!(0.9),
        max_position_usd: MAX_POSITION,
        worst_case_position: true,
        max_order_usd: Some(dec!(400)),
        band_bps: Some(dec!(100)),
        max_open_orders: Some(MAX_OPEN),
        max_venue_orders: Some(MAX_VENUE),
        order_window: Some(OrderWindow { max_orders: 30, secs: 10 }),
        ..RiskCfg::default()
    };
    for (seed, latency_ms) in [(1, 0), (2, 50)] {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ seed);
        let mut a = account(dec!(1000000), risk.clone(), latency_ms);
        let ids = [btc(), bybit()];
        for id in &ids {
            a.on_market(&md(id, 0, MdPayload::Mark(Mark { mark: MARK, index: None })));
        }
        let mut ms = 0;
        let mut refused: BTreeMap<&str, u32> = BTreeMap::new();
        let mut accepted: VecDeque<DateTime<Utc>> = VecDeque::new();
        let (mut fills, mut largest) = (0, Decimal::ZERO);
        for n in 0..10_000 {
            // Bursts of orders, then quiet spells.
            ms += i64::try_from(if n % 50 < 25 { rng.below(60) } else { rng.below(900) }).unwrap();
            let id = &ids[usize::from(rng.below(2) == 0)];
            let at = format!("seed {seed}, order {n}");
            let mut events = match rng.below(5) {
                0 => {
                    let bid = rng.decimal(dec!(99), dec!(0.1), 20);
                    a.on_market(&book(id, ms, bid, bid + dec!(0.1), dec!(20)))
                }
                1 | 2 => {
                    let aggressor = if rng.below(2) == 0 { Side::Buy } else { Side::Sell };
                    let (price, qty) = (rng.decimal(dec!(98.9), dec!(0.1), 23), rng.decimal(dec!(0.5), dec!(0.5), 20));
                    a.on_market(&md(id, ms, MdPayload::Trade(TradePrint { price, qty, aggressor, trade_id: n.to_string() })))
                }
                3 => a.cancel(&format!("o{}", u64::from(n).saturating_sub(rng.below(30))), t(ms)),
                _ => a.tick(t(ms)),
            };
            assert_inside_limits(&a, id, &at);
            match a.place(random_order(&mut rng, id, n), t(ms)) {
                Ok(more) => {
                    events.extend(more);
                    accepted.push_back(t(ms));
                }
                Err(r) => *refused.entry(r.code.as_str()).or_default() += 1,
            }
            fills += events.iter().filter(|e| matches!(e.kind, ExecKind::Fill(_))).count();
            largest = largest.max(assert_inside_limits(&a, id, &at));
            while accepted.front().is_some_and(|x| *x <= t(ms - 1_000)) {
                accepted.pop_front();
            }
            assert!(accepted.len() <= 10, "{at}: {} orders in a second", accepted.len());
        }
        // The session means something only if it pushed against every limit.
        for code in ["collar", "max_open_orders", "max_order", "max_position", "max_venue_orders", "order_rate", "order_window"] {
            assert!(refused.get(code).is_some_and(|n| *n >= 20), "{code} hardly tested: {refused:?}");
        }
        assert!(fills > 500 && largest > dec!(900), "{fills} fills, largest position {largest}");
    }
}

/// Every third limit order as fill-or-kill, every fourth as stop-limit
/// (TERM-03). Strategies have neither, so only the manual session uses it.
fn with_new_types(mut o: OrderRequest, n: u32) -> OrderRequest {
    let OrderKind::Limit { price } = o.kind else { return o };
    if n.is_multiple_of(3) {
        o.tif = Tif::Fok;
    }
    if n.is_multiple_of(4) {
        o.kind = OrderKind::StopLimit { trigger: price, price: price + if n.is_multiple_of(8) { dec!(0.2) } else { dec!(-0.2) } };
    }
    o
}

/// The rule of the manual account: an open position has one stop for all of it,
/// a closed one has none.
pub(super) fn assert_covered(a: &Account, id: &InstrumentId, at: &str) {
    let qty = a.exec().position(id).qty;
    let Some(stop) = a.protection(id) else {
        let left = a.exec().open_orders().into_iter().any(|o| o.req.instrument == *id && o.req.client_id.starts_with(STOP_PREFIX));
        assert!(qty.is_zero() && !left, "{at}: {id} position {qty} is bare, or a stop is left over: {left}");
        return;
    };
    let side = if qty > Decimal::ZERO { Side::Sell } else { Side::Buy };
    assert!(!qty.is_zero() && !stop.status.is_terminal(), "{at}: {stop:?} for {qty}");
    assert!(stop.req.side == side && stop.req.reduce_only, "{at}: {stop:?} for {qty}");
    assert!(matches!(stop.req.kind, OrderKind::StopMarket { .. }), "{at}: {stop:?}");
    assert_eq!(stop.remaining(), qty.abs(), "{at}: the stop does not cover {id}");
}

#[test]
fn should_never_leave_a_manual_position_without_a_stop_in_a_random_session() {
    let risk = RiskCfg { daily_loss_pct: dec!(0.00005), max_position_usd: MAX_POSITION, max_open_orders: Some(6), ..RiskCfg::default() };
    let stops = StopCfg { default_major_pct: dec!(0.004), ..StopCfg::default() };
    for (seed, latency_ms) in [(1, 0), (2, 50), (3, 0), (4, 50)] {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ seed);
        let mut a = account(dec!(1000000), risk.clone(), latency_ms).with_stops(stops.clone());
        let ids = [btc(), bybit()];
        let mut ms = 0;
        let mut seen: BTreeMap<&str, u32> = BTreeMap::new();
        for n in 0..10_000 {
            // About a day in all, so that the daily lock comes and goes.
            ms += i64::try_from(rng.below(if n % 500 == 0 { 20_000_000 } else { 400 })).unwrap();
            let id = &ids[usize::from(rng.below(2) == 0)];
            let at = format!("seed {seed}, step {n}");
            let events = match rng.below(13) {
                0..=2 => {
                    let bid = rng.decimal(dec!(99), dec!(0.1), 20);
                    a.on_market(&book(id, ms, bid, bid + dec!(0.1), rng.decimal(dec!(0.2), dec!(1), 20)))
                }
                3..=5 => {
                    let aggressor = if rng.below(2) == 0 { Side::Buy } else { Side::Sell };
                    let (price, qty) = (rng.decimal(dec!(98.9), dec!(0.1), 23), rng.decimal(dec!(0.5), dec!(0.5), 20));
                    a.on_market(&md(id, ms, MdPayload::Trade(TradePrint { price, qty, aggressor, trade_id: n.to_string() })))
                }
                6 => {
                    let stop = a.protection(id).map(|s| s.req.client_id);
                    stop.map(|s| a.cancel(&s, t(ms))).unwrap_or_default()
                }
                7 => a.cancel_all((rng.below(2) == 0).then_some(id), t(ms)),
                8 => match a.set_stop(id, rng.decimal(dec!(98.5), dec!(0.1), 30), t(ms)) {
                    Ok(events) => {
                        *seen.entry("moved").or_default() += 1;
                        events
                    }
                    Err(_) => Vec::new(),
                },
                9 => a.close(id, format!("close{n}"), t(ms)).unwrap_or_default(),
                10 => a.reverse(id, format!("reverse{n}"), t(ms)).unwrap_or_default(),
                11 => a.cancel(&format!("o{}", u64::from(n).saturating_sub(rng.below(30))), t(ms)),
                _ => a.tick(t(ms)),
            };
            for i in &ids {
                assert_covered(&a, i, &at);
            }
            let before = a.exec().position(id).qty;
            let stop = (rng.below(2) == 0).then(|| rng.decimal(dec!(97.5), dec!(0.1), 50));
            let placed = a.place_with_stop(with_new_types(random_order(&mut rng, id, n), n), stop, t(ms));
            for i in &ids {
                assert_covered(&a, i, &at);
            }
            let after = a.exec().position(id).qty;
            if (before * after).is_sign_negative() && !(before * after).is_zero() {
                *seen.entry("flipped").or_default() += 1;
            }
            for o in events.iter().filter(|e| matches!(e.kind, ExecKind::Triggered { .. })).filter_map(|e| a.exec().order(&e.client_id)) {
                *seen.entry("triggered").or_default() += u32::from(o.triggered);
            }
            match placed {
                Err(r) => *seen.entry(r.code.as_str()).or_default() += 1,
                Ok(more) => {
                    let fired = |e: &&ExecEvent| e.client_id.starts_with(STOP_PREFIX) && matches!(e.kind, ExecKind::Triggered { .. });
                    *seen.entry("fired").or_default() += u32::try_from(events.iter().chain(&more).filter(fired).count()).unwrap();
                }
            }
        }
        for what in ["moved", "fired", "stop", "max_open_orders", "locked", "triggered"] {
            assert!(seen.get(what).is_some_and(|n| *n >= 20), "seed {seed}: {what} hardly tested: {seen:?}");
        }
        assert!(latency_ms > 0 || seen.get("flipped").is_some_and(|n| *n >= 20), "seed {seed}: {seen:?}");
    }
}
