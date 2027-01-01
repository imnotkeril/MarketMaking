//! Mandatory stop of the manual account, one test per rule (TERM-01).

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use shared_core::market::{ExecEvent, ExecKind, Execution, InstrumentId, MdEvent, MdPayload, OrderKind, OrderRequest, OrderView, Tif, TradePrint};
use shared_core::types::Side;

use super::account_tests::{account, assert_covered, book, btc, bybit, limit, md, mid, order, t};
use super::{Account, RiskCfg, RiskCode, StopCfg, STOP_PREFIX};
use crate::platform::exec::ReplaceMode;

const MARKET: OrderKind = OrderKind::Market;

/// Default stop 2 % away, to keep the numbers round.
fn two_percent() -> StopCfg {
    StopCfg { default_major_pct: dec!(0.02), ..StopCfg::default() }
}

fn manual_with(risk: RiskCfg, latency_ms: i64) -> Account {
    let mut a = account(dec!(100000), risk, latency_ms).with_stops(two_percent());
    a.on_market(&mid(0, dec!(1000.05)));
    a
}

fn manual() -> Account {
    manual_with(RiskCfg::default(), 0)
}

fn print(ms: i64, price: Decimal, qty: Decimal) -> MdEvent {
    md(&btc(), ms, MdPayload::Trade(TradePrint { price, qty, aggressor: Side::Sell, trade_id: ms.to_string() }))
}

fn stop_of(a: &Account) -> OrderView {
    a.protection(&btc()).expect("the position has a stop")
}

fn trigger(o: &OrderView) -> Decimal {
    match o.req.kind {
        OrderKind::StopMarket { trigger } => trigger,
        other => panic!("not a stop: {other:?}"),
    }
}

/// Side, size and trigger of the stop.
fn stop(a: &Account) -> (Side, Decimal, Decimal) {
    let s = stop_of(a);
    assert!(s.req.reduce_only && s.req.client_id.starts_with(STOP_PREFIX));
    (s.req.side, s.remaining(), trigger(&s))
}

fn place(a: &mut Account, o: OrderRequest, stop: Option<Decimal>, ms: i64) -> Vec<ExecEvent> {
    a.place_with_stop(o, stop, t(ms)).unwrap()
}

fn position(a: &Account) -> Decimal {
    a.exec().position(&btc()).qty
}

fn refusal(a: &mut Account, o: OrderRequest, stop: Decimal, ms: i64) -> String {
    let r = a.place_with_stop(o, Some(stop), t(ms)).unwrap_err();
    assert_eq!(r.code, RiskCode::Stop);
    r.reason
}

#[test]
fn should_set_the_default_stop_when_the_order_has_none() {
    let mut a = manual();
    place(&mut a, order("long", Side::Buy, dec!(1), MARKET), None, 1);
    // Bid 1000.0 is nearer to the stop than the entry 1000.1: 1000 x 0.98.
    assert_eq!(stop(&a), (Side::Sell, dec!(1), dec!(980)));

    let mut a = manual();
    place(&mut a, order("short", Side::Sell, dec!(1), MARKET), None, 1);
    // 1000.1 x 1.02 = 1020.102, up to the tick.
    assert_eq!(stop(&a), (Side::Buy, dec!(1), dec!(1020.2)));
}

#[test]
fn should_use_the_owner_distances_by_symbol_class() {
    let cfg = StopCfg::default();
    let majors = RiskCfg::default().majors;
    assert!(cfg.required);
    assert_eq!(cfg.default_pct("BTCUSDT", &majors), dec!(0.001));
    assert_eq!(cfg.default_pct("SOLUSDT", &majors), dec!(0.003));
    assert!(cfg.check().is_ok());
    for bad in [dec!(0), dec!(1), dec!(-0.1)] {
        assert!(StopCfg { default_alt_pct: bad, ..cfg.clone() }.check().is_err(), "{bad}");
    }
}

#[test]
fn should_use_the_stop_of_the_order() {
    let mut a = manual();
    place(&mut a, order("long", Side::Buy, dec!(1), MARKET), Some(dec!(950)), 1);
    assert_eq!(stop(&a), (Side::Sell, dec!(1), dec!(950)));
}

#[test]
fn should_cover_the_whole_position_through_partial_fills_adding_and_reducing() {
    let mut a = manual();
    place(&mut a, order("bid", Side::Buy, dec!(3), limit(dec!(990))), Some(dec!(900)), 1);
    assert!(a.protection(&btc()).is_none(), "no position, no stop");
    // Two partial fills, one of 1 and one of 0.5.
    a.on_market(&print(2, dec!(989.9), dec!(1)));
    let first = stop_of(&a).req.client_id;
    assert_eq!(stop(&a), (Side::Sell, dec!(1), dec!(900)));
    a.on_market(&print(3, dec!(989.9), dec!(0.5)));
    assert_eq!(stop(&a), (Side::Sell, dec!(1.5), dec!(900)));
    // A second entry without a stop keeps the one that is there.
    a.on_market(&mid(4, dec!(990.05)));
    place(&mut a, order("add", Side::Buy, dec!(1), MARKET), None, 5);
    assert_eq!(stop(&a), (Side::Sell, dec!(2.5), dec!(900)));
    // Reducing by a plain and by a reduce-only order.
    place(&mut a, order("less", Side::Sell, dec!(0.5), MARKET), None, 6);
    assert_eq!(stop(&a), (Side::Sell, dec!(2), dec!(900)));
    place(&mut a, OrderRequest { reduce_only: true, ..order("ro", Side::Sell, dec!(1), MARKET) }, None, 7);
    assert_eq!(stop(&a), (Side::Sell, dec!(1), dec!(900)));
    assert_eq!(stop_of(&a).req.client_id, first, "one stop, resized in place");
    // A second entry with its own stop moves the stop of all of it.
    place(&mut a, order("add2", Side::Buy, dec!(1), MARKET), Some(dec!(950)), 8);
    assert_eq!(stop(&a), (Side::Sell, dec!(2), dec!(950)));
    assert_covered(&a, &btc(), "after everything");
}

#[test]
fn should_not_undo_a_move_with_a_later_fill_of_the_same_order() {
    let mut a = manual();
    place(&mut a, order("bid", Side::Buy, dec!(3), limit(dec!(990))), Some(dec!(900)), 1);
    a.on_market(&print(2, dec!(989.9), dec!(1)));
    a.set_stop(&btc(), dec!(930), t(3)).unwrap();
    a.on_market(&print(4, dec!(989.9), dec!(1)));
    assert_eq!(stop(&a), (Side::Sell, dec!(2), dec!(930)));
}

#[test]
fn should_turn_the_stop_with_the_position() {
    let mut a = manual();
    place(&mut a, order("long", Side::Buy, dec!(1), MARKET), None, 1);
    let old = stop_of(&a).req.client_id;
    place(&mut a, order("flip", Side::Sell, dec!(3), MARKET), Some(dec!(1100)), 2);
    assert_eq!(position(&a), dec!(-2));
    assert_eq!(stop(&a), (Side::Buy, dec!(2), dec!(1100)));
    assert!(a.exec().order(&old).unwrap().status.is_terminal());
    a.reverse(&btc(), "rev".into(), t(3)).unwrap();
    assert_eq!(position(&a), dec!(2));
    assert_eq!(stop(&a), (Side::Sell, dec!(2), dec!(980)));
    assert_covered(&a, &btc(), "after the reversal");
}

#[test]
fn should_refuse_to_cancel_the_stop_and_keep_it_on_cancel_all() {
    let mut a = manual();
    place(&mut a, order("long", Side::Buy, dec!(1), MARKET), None, 1);
    place(&mut a, order("bid", Side::Buy, dec!(1), limit(dec!(900))), None, 2);
    let id = stop_of(&a).req.client_id;
    let reason = a.cancel_refusal(&id).expect("refused");
    assert!(reason.contains("BTCUSDT") && reason.contains("move it, or close"), "{reason}");
    assert!(a.cancel(&id, t(3)).is_empty());
    assert_covered(&a, &btc(), "after the cancel");
    for scope in [Some(btc()), None] {
        a.cancel_all(scope.as_ref(), t(4));
        assert_eq!(a.exec().open_orders().len(), 1, "only the stop is left");
        assert_covered(&a, &btc(), "after cancel all");
    }
    assert!(a.cancel_refusal("bid").is_none());

    // Nor by the way round of a cancel-replace.
    let tp = OrderRequest { reduce_only: true, ..order("tp", Side::Sell, dec!(1), limit(dec!(1100))) };
    let r = a.cancel_replace(&id, tp, ReplaceMode::StopOnFailure, t(5)).unwrap_err();
    assert_eq!(r.code, RiskCode::Stop);
    a.tick(t(6));
    assert_covered(&a, &btc(), "after the cancel-replace");
}

#[test]
fn should_end_the_stop_with_the_position() {
    let mut a = manual();
    place(&mut a, order("long", Side::Buy, dec!(1), MARKET), None, 1);
    let id = stop_of(&a).req.client_id;
    a.close(&btc(), "close".into(), t(2)).unwrap();
    assert!(a.exec().open_orders().is_empty() && a.cancel_refusal(&id).is_none());
}

#[test]
fn should_move_the_stop_and_keep_the_old_one_until_the_new_one_is_there() {
    let mut a = manual_with(RiskCfg::default(), 50);
    place(&mut a, order("long", Side::Buy, dec!(1), MARKET), None, 1);
    a.tick(t(100));
    a.tick(t(200));
    a.set_stop(&btc(), dec!(990), t(300)).unwrap();
    let open: Vec<Decimal> = a.exec().open_orders().iter().map(trigger).collect();
    assert_eq!(open, [dec!(980), dec!(990)], "both, while the new one travels");
    a.tick(t(350));
    assert_eq!(stop(&a), (Side::Sell, dec!(1), dec!(990)));
    assert_eq!(a.exec().open_orders().len(), 1);
    // Wider is allowed too; the same price does nothing.
    a.set_stop(&btc(), dec!(970), t(400)).unwrap();
    a.set_stop(&btc(), dec!(970), t(401)).unwrap();
    a.tick(t(500));
    assert_eq!(stop(&a), (Side::Sell, dec!(1), dec!(970)));
    assert_eq!(a.exec().open_orders().len(), 1);
}

#[test]
fn should_refuse_to_move_the_stop_to_a_bad_price() {
    let mut a = manual();
    assert!(a.set_stop(&btc(), dec!(990), t(1)).unwrap_err().reason.contains("no open position"));
    place(&mut a, order("long", Side::Buy, dec!(1), MARKET), None, 1);
    // At the bid, above the market, off the tick, not a price.
    for bad in [dec!(1000), dec!(1100), dec!(990.05), dec!(0), dec!(-1)] {
        let r = a.set_stop(&btc(), bad, t(2)).unwrap_err();
        assert_eq!(r.code, RiskCode::Stop, "{bad}");
        assert_eq!(stop(&a), (Side::Sell, dec!(1), dec!(980)), "{bad}: the old one stays");
    }
}

#[test]
fn should_refuse_a_wrong_stop_before_the_order_is_sent() {
    let mut a = manual();
    a.on_market(&print(1, dec!(999), dec!(0.001)));
    let long = |kind| order("x", Side::Buy, dec!(1), kind);
    let short = |kind| order("x", Side::Sell, dec!(1), kind);
    let cases = [
        // Wrong side.
        (long(MARKET), dec!(1050)),
        (short(MARKET), dec!(950)),
        (long(limit(dec!(990))), dec!(990)),
        (short(limit(dec!(1010))), dec!(1005)),
        (long(OrderKind::StopMarket { trigger: dec!(1010) }), dec!(1010)),
        // Would fire at once: the last trade was at 999.
        (long(MARKET), dec!(999)),
        (long(limit(dec!(1005))), dec!(1001)),
        // Off the tick.
        (long(MARKET), dec!(990.01)),
    ];
    for (n, (o, stop)) in cases.into_iter().enumerate() {
        let reason = refusal(&mut a, o, stop, 2 + 1000 * i64::try_from(n).unwrap());
        assert!(reason.contains("stop") && reason.contains(&stop.to_string()), "{n}: {reason}");
        assert!(a.exec().order("x").is_none() && position(&a).is_zero(), "{n}: nothing was sent");
    }
    // A stop entry above the market may have its stop above the market.
    place(&mut a, long(OrderKind::StopMarket { trigger: dec!(1010) }), Some(dec!(1005)), 20_000);
}

#[test]
fn should_fire_on_arrival_when_the_price_has_passed_the_stop() {
    let mut a = manual_with(RiskCfg::default(), 50);
    place(&mut a, order("bid", Side::Buy, dec!(1), limit(dec!(990))), Some(dec!(985)), 1);
    a.tick(t(60));
    // The print that fills the entry is already behind its stop.
    a.on_market(&print(100, dec!(980), dec!(5)));
    assert_eq!(position(&a), dec!(1));
    assert_covered(&a, &btc(), "the stop is on its way");
    let events = a.tick(t(150));
    assert!(events.iter().any(|e| matches!(e.kind, ExecKind::Triggered { price } if price == dec!(980))), "{events:?}");
    assert!(position(&a).is_zero() && a.exec().open_orders().is_empty());
}

#[test]
fn should_close_all_of_it_when_the_stop_fires_even_in_a_thin_book() {
    let mut a = manual();
    place(&mut a, order("long", Side::Buy, dec!(5), MARKET), None, 1);
    a.on_market(&book(&btc(), 2, dec!(979), dec!(979.1), dec!(2)));
    a.on_market(&print(3, dec!(980), dec!(1)));
    assert_eq!(position(&a), dec!(3), "the book had 2");
    assert_covered(&a, &btc(), "the rest");
    assert!(a.set_stop(&btc(), dec!(900), t(4)).unwrap_err().reason.contains("fired"), "too late to move it");
    a.on_market(&book(&btc(), 5, dec!(978), dec!(978.1), dec!(2)));
    assert_eq!(position(&a), dec!(1));
    a.on_market(&book(&btc(), 6, dec!(985), dec!(985.1), dec!(2)));
    assert!(position(&a).is_zero() && a.exec().open_orders().is_empty(), "also when the price is back");
}

/// What the store keeps: positions, and open orders with the stop they brought.
fn stored(a: &Account) -> (Vec<shared_core::market::Position>, Vec<(OrderView, Option<Decimal>)>) {
    let orders = a.exec().open_orders().into_iter().map(|o| { let s = a.asked_stop(&o.req.client_id); (o, s) }).collect();
    (a.exec().positions(), orders)
}

fn restarted(positions: Vec<shared_core::market::Position>, orders: Vec<(OrderView, Option<Decimal>)>, now: DateTime<Utc>) -> Account {
    let mut a = account(dec!(100000), RiskCfg::default(), 50).with_stops(two_percent());
    a.restore_with_stops(positions, orders, now);
    a
}

#[test]
fn should_have_the_stop_again_after_a_restart() {
    let mut a = manual();
    place(&mut a, order("long", Side::Buy, dec!(1), MARKET), Some(dec!(950)), 1);
    place(&mut a, order("bid", Side::Buy, dec!(1), limit(dec!(900))), Some(dec!(890)), 2);
    let id = stop_of(&a).req.client_id;
    let (positions, orders) = stored(&a);

    let mut b = restarted(positions.clone(), orders.clone(), t(10_000));
    assert_eq!(stop(&b), (Side::Sell, dec!(1), dec!(950)), "before any price");
    assert_eq!(stop_of(&b).req.client_id, id);
    assert!(b.take_stop_alerts().is_empty());
    assert!(b.cancel_refusal(&id).is_some());
    // The stop of the resting entry came back as well.
    b.on_market(&mid(10_001, dec!(1000.05)));
    b.on_market(&print(10_002, dec!(949.9), dec!(0.001)));
    assert!(position(&b).is_zero(), "it works");
    b.on_market(&print(10_003, dec!(899.9), dec!(5)));
    b.tick(t(10_100));
    assert_eq!(stop(&b), (Side::Sell, dec!(1), dec!(890)));

    // The price went through the stop while the process was down.
    let mut c = restarted(positions, orders, t(10_000));
    c.on_market(&mid(10_001, dec!(930.05)));
    c.on_market(&print(10_002, dec!(930), dec!(0.001)));
    assert!(position(&c).is_zero());
}

#[test]
fn should_give_a_restored_position_without_a_stop_one_and_an_alert() {
    let mut a = manual();
    place(&mut a, order("long", Side::Buy, dec!(1), MARKET), None, 1);
    let (positions, _) = stored(&a);
    for (now, expected) in [(dec!(1100.05), dec!(980)), (dec!(900.05), dec!(882))] {
        let mut b = restarted(positions.clone(), Vec::new(), t(10_000));
        let alerts = b.take_stop_alerts();
        assert_eq!(alerts.len(), 1);
        assert!(alerts[0].1.contains("restored without a stop"), "{alerts:?}");
        assert!(b.stop_note(&btc()).is_some());
        // From the entry 1000.1, or from the price when that is worse: it never fires at once.
        b.on_market(&mid(10_001, now));
        assert_eq!(stop(&b).2.round(), expected, "at {now}");
        assert!(b.take_stop_alerts()[0].1.contains("default stop set at"));
        assert_covered(&b, &btc(), "restored");
        b.set_stop(&btc(), dec!(800), t(10_002)).unwrap();
        assert!(b.stop_note(&btc()).is_none(), "the owner has seen to it");
    }
}

#[test]
fn should_keep_only_the_newest_of_two_restored_stops() {
    let mut a = manual_with(RiskCfg::default(), 50);
    place(&mut a, order("long", Side::Buy, dec!(1), MARKET), None, 1);
    a.tick(t(60));
    a.tick(t(120));
    a.set_stop(&btc(), dec!(990), t(200)).unwrap();
    // Stopped while the new one was on its way.
    let (positions, orders) = stored(&a);
    assert_eq!(orders.len(), 2);
    let mut b = restarted(positions, orders, t(10_000));
    assert_eq!(stop(&b).2, dec!(990));
    b.tick(t(10_001));
    assert_eq!(b.exec().open_orders().len(), 1);
    assert_eq!(stop(&b), (Side::Sell, dec!(1), dec!(990)));
}

#[test]
fn should_never_refuse_closing_because_of_a_stop() {
    let mut a = manual();
    place(&mut a, order("long", Side::Buy, dec!(2), MARKET), None, 1);
    // A bad stop on an order that only closes is ignored.
    place(&mut a, order("part", Side::Sell, dec!(1), MARKET), Some(dec!(1)), 2);
    assert_eq!(position(&a), dec!(1));
    a.set_killed(true, t(3));
    assert_covered(&a, &btc(), "killed: the stop is no opening order");
    a.close(&btc(), "close".into(), t(4)).unwrap();
    assert!(position(&a).is_zero());

    // A restored position that cannot have a stop yet closes all the same.
    let mut b = manual();
    place(&mut b, order("long", Side::Buy, dec!(1), MARKET), None, 1);
    let mut c = restarted(stored(&b).0, Vec::new(), t(10));
    assert!(c.close(&btc(), "close".into(), t(11)).is_ok());

    // Closing while the stop is working.
    let mut d = manual();
    place(&mut d, order("long", Side::Buy, dec!(5), MARKET), None, 1);
    d.on_market(&book(&btc(), 2, dec!(979), dec!(979.1), dec!(2)));
    d.on_market(&print(3, dec!(980), dec!(1)));
    assert!(d.close(&btc(), "close".into(), t(4)).is_ok());
}

#[test]
fn should_set_the_stop_even_when_a_limit_would_refuse_an_order() {
    // The entry uses up every limit; the stop is not asked to pass them.
    let risk = RiskCfg { max_open_orders: Some(1), max_venue_orders: Some(1), max_orders_per_sec: 2, ..RiskCfg::default() };
    let mut a = manual_with(risk, 0);
    place(&mut a, order("bid", Side::Buy, dec!(1), limit(dec!(500))), None, 1);
    let over = a.place(order("bid2", Side::Buy, dec!(1), limit(dec!(500))), t(2)).unwrap_err();
    assert_eq!(over.code, RiskCode::MaxOpenOrders);
    a.on_market(&print(3, dec!(499), dec!(0.5)));
    assert_covered(&a, &btc(), "at the cap on open orders and the order rate");
    // It counts for the owner's orders.
    a.cancel("bid", t(2000));
    assert_eq!(a.place(order("bid3", Side::Buy, dec!(1), limit(dec!(400))), t(2001)).unwrap_err().code, RiskCode::MaxOpenOrders);

    // Locked for the day by the very fill that opened the position.
    let mut b = manual_with(RiskCfg { daily_loss_pct: dec!(0.000001), ..RiskCfg::default() }, 0);
    place(&mut b, order("long", Side::Buy, dec!(1), MARKET), None, 1);
    assert!(b.locked());
    assert_covered(&b, &btc(), "locked");
    b.set_stop(&btc(), dec!(990), t(2)).expect("moving it is allowed while locked");
}

#[test]
fn should_keep_the_ids_of_stops_to_itself() {
    let mut a = manual();
    let r = a.place(order(&format!("{STOP_PREFIX}1"), Side::Buy, dec!(1), MARKET), t(1)).unwrap_err();
    assert_eq!(r.code, RiskCode::Stop);
}

#[test]
fn should_tell_which_stops_to_store() {
    let mut a = manual();
    place(&mut a, order("long", Side::Buy, dec!(1), MARKET), None, 1);
    let stops = a.take_changed_stops();
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0].req.qty, dec!(1));
    assert!(a.take_changed_stops().is_empty());
    a.stops_not_stored(&stops);
    assert_eq!(a.take_changed_stops(), stops, "again after a failed write");
    place(&mut a, order("add", Side::Buy, dec!(1), MARKET), None, 2);
    assert_eq!(a.take_changed_stops()[0].req.qty, dec!(2));
    a.close(&btc(), "close".into(), t(3)).unwrap();
    assert!(a.take_changed_stops()[0].status.is_terminal());
}

#[test]
fn should_leave_accounts_without_the_rule_alone() {
    let off = StopCfg { required: false, ..StopCfg::default() };
    for mut a in [account(dec!(10000), RiskCfg::default(), 0), account(dec!(10000), RiskCfg::default(), 0).with_stops(off)] {
        a.on_market(&mid(0, dec!(1000.05)));
        a.place(order("long", Side::Buy, dec!(1), MARKET), t(1)).unwrap();
        assert!(a.exec().open_orders().is_empty() && a.take_changed_stops().is_empty());
        assert_eq!(a.place_with_stop(order("b", Side::Buy, dec!(1), MARKET), Some(dec!(900)), t(2)).unwrap_err().code, RiskCode::Stop);
    }
}

#[test]
fn should_protect_every_instrument_by_itself() {
    let mut a = manual();
    let on = |id: InstrumentId, name: &str, side| OrderRequest { instrument: id, ..order(name, side, dec!(1), MARKET) };
    a.on_market(&book(&bybit(), 0, dec!(2000), dec!(2000.1), dec!(50)));
    a.place(on(btc(), "a", Side::Buy), t(1)).unwrap();
    a.place(on(bybit(), "b", Side::Sell), t(2)).unwrap();
    assert_covered(&a, &btc(), "long");
    assert_covered(&a, &bybit(), "short");
    a.close(&btc(), "c".into(), t(3)).unwrap();
    assert_covered(&a, &btc(), "flat");
    assert_covered(&a, &bybit(), "still short");
    assert_eq!(a.exec().open_orders()[0].req.tif, Tif::Gtc);
}

// --- TERM-03: fill-or-kill and stop-limit entries ---

fn stop_limit(trigger: Decimal, price: Decimal) -> OrderKind {
    OrderKind::StopLimit { trigger, price }
}

#[test]
fn should_check_the_stop_of_a_stop_limit_against_its_entry_price() {
    // The price is 1000. A long entry between 1010 and 1012, a short one between 990 and 988.
    let mut a = manual();
    for (n, side, kind, bad, good) in [
        (1, Side::Buy, stop_limit(dec!(1010), dec!(1012)), dec!(1010), dec!(1009.9)),
        (2, Side::Sell, stop_limit(dec!(990), dec!(988)), dec!(990), dec!(990.1)),
        // The limit is the better price: the order fills there or not at all.
        (3, Side::Buy, stop_limit(dec!(1010), dec!(1005)), dec!(1005), dec!(1004.9)),
    ] {
        let reason = refusal(&mut a, order(&format!("bad{n}"), side, dec!(1), kind), bad, n);
        assert!(reason.contains("must be"), "{reason}");
        place(&mut a, order(&format!("ok{n}"), side, dec!(1), kind), Some(good), n);
        assert_eq!(a.asked_stop(&format!("ok{n}")), Some(good));
    }
}

#[test]
fn should_give_the_position_of_a_stop_limit_its_stop() {
    let mut a = manual();
    place(&mut a, order("sl", Side::Buy, dec!(1), stop_limit(dec!(1010), dec!(1012))), Some(dec!(1005)), 1);
    assert!(a.protection(&btc()).is_none(), "no position, no stop");
    a.on_market(&mid(2, dec!(1010)));
    a.on_market(&print(3, dec!(1010), dec!(1)));
    assert_eq!(position(&a), dec!(1));
    assert_eq!(stop(&a), (Side::Sell, dec!(1), dec!(1005)));
    assert_covered(&a, &btc(), "after the trigger");
}

#[test]
fn should_give_the_position_of_a_fok_order_its_stop() {
    let fok = |id: &str, qty| OrderRequest { tif: Tif::Fok, ..order(id, Side::Buy, qty, limit(dec!(1001))) };
    let mut a = manual();
    // The book shows 50.
    place(&mut a, fok("no", dec!(51)), Some(dec!(990)), 1);
    assert!(position(&a).is_zero() && a.protection(&btc()).is_none() && a.asked_stop("no").is_none());
    place(&mut a, fok("yes", dec!(50)), Some(dec!(990)), 2);
    assert_eq!(stop(&a), (Side::Sell, dec!(50), dec!(990)));
    a.on_market(&mid(3, dec!(1000.05)));
    let reason = refusal(&mut a, fok("bad", dec!(1)), dec!(1000), 4);
    assert!(reason.contains("must be below"), "{reason}");
}

#[test]
fn should_count_resting_stop_limits_at_their_limit_price() {
    let mut a = manual_with(RiskCfg { max_position_usd: dec!(3300), ..RiskCfg::default() }, 0);
    let entry = stop_limit(dec!(1100), dec!(1100));
    for n in 1..=3 {
        place(&mut a, order(&format!("sl{n}"), Side::Buy, dec!(1), entry), None, n);
    }
    // 3 x 1100 rest; at the reference of 1000.05 another 0.29 would still fit.
    let r = a.place(order("more", Side::Buy, dec!(0.1), limit(dec!(990))), t(4)).unwrap_err();
    assert_eq!(r.code, RiskCode::MaxPosition);
}
