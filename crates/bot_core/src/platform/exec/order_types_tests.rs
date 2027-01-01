//! TERM-03: fill-or-kill and stop-limit orders of the paper engine.

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use shared_core::fees::Role;
use shared_core::market::{
    BookSnapshot, ExecEvent, ExecKind, Execution, FillInfo, Instrument, InstrumentId, InstrumentStatus, Kind, MdEvent, MdPayload,
    OrderKind, OrderRequest, OrderStatus, OrderView, Tif, TradePrint, VenueId,
};
use shared_core::types::{Level, Side};

use super::{FeeBook, PaperConfig, PaperExecution};

type Levels<'a> = &'a [(Decimal, Decimal)];

const BIDS: Levels = &[(dec!(100.0), dec!(2)), (dec!(99.9), dec!(5))];
const ASKS: Levels = &[(dec!(100.1), dec!(1)), (dec!(100.2), dec!(3))];

fn t(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(1_800_000_000_000 + ms).unwrap()
}

fn btc() -> InstrumentId {
    InstrumentId::new(VenueId::new("binance_usdm").unwrap(), "BTCUSDT", Kind::Perp).unwrap()
}

fn bare(latency_ms: i64) -> PaperExecution {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees");
    let fees = FeeBook::new(crate::platform::fees::load_dir(&dir).unwrap(), "retail".into());
    let latency = Duration::milliseconds(latency_ms);
    let mut e = PaperExecution::new(PaperConfig { order_latency: latency, cancel_latency: latency, retain_terminal: 100 }, fees);
    e.register(Instrument {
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
    e
}

/// Bids 100.0 x 2, 99.9 x 5; asks 100.1 x 1, 100.2 x 3.
fn engine(latency_ms: i64) -> PaperExecution {
    let mut e = bare(latency_ms);
    e.on_market(&book(0, BIDS, ASKS));
    e
}

fn md(ms: i64, payload: MdPayload) -> MdEvent {
    MdEvent { instrument: btc(), ts_exchange: t(ms), ts_local: t(ms), payload }
}

fn book(ms: i64, bids: Levels, asks: Levels) -> MdEvent {
    let side = |levels: Levels| levels.iter().map(|(p, s)| Level::new(*p, *s)).collect();
    md(ms, MdPayload::Book(BookSnapshot { bids: side(bids), asks: side(asks), sequence: None }))
}

fn print(ms: i64, price: Decimal, qty: Decimal, aggressor: Side) -> MdEvent {
    md(ms, MdPayload::Trade(TradePrint { price, qty, aggressor, trade_id: ms.to_string() }))
}

fn req(id: &str, side: Side, qty: Decimal, kind: OrderKind) -> OrderRequest {
    OrderRequest { client_id: id.into(), instrument: btc(), side, qty, kind, tif: Tif::Gtc, reduce_only: false }
}

fn fok(id: &str, side: Side, qty: Decimal, price: Decimal) -> OrderRequest {
    OrderRequest { tif: Tif::Fok, ..req(id, side, qty, OrderKind::Limit { price }) }
}

fn stop_limit(trigger: Decimal, price: Decimal) -> OrderKind {
    OrderKind::StopLimit { trigger, price }
}

fn fills(evs: &[ExecEvent]) -> Vec<(Decimal, Decimal, Role)> {
    evs.iter()
        .filter_map(|e| if let ExecKind::Fill(FillInfo { price, qty, role, .. }) = e.kind { Some((price, qty, role)) } else { None })
        .collect()
}

fn triggers(evs: &[ExecEvent]) -> Vec<Decimal> {
    evs.iter().filter_map(|e| if let ExecKind::Triggered { price } = e.kind { Some(price) } else { None }).collect()
}

/// Reason of the only reject or cancel.
fn ended(evs: &[ExecEvent]) -> &str {
    let mut reasons = evs.iter().filter_map(|e| match &e.kind {
        ExecKind::Reject { reason } | ExecKind::Cancelled { reason } => Some(reason.as_str()),
        _ => None,
    });
    let reason = reasons.next().unwrap_or_else(|| panic!("nothing ended: {evs:?}"));
    assert!(reasons.next().is_none(), "{evs:?}");
    reason
}

fn view(e: &PaperExecution, id: &str) -> OrderView {
    e.order(id).unwrap()
}

// --- fill-or-kill ---

#[test]
fn should_fill_a_fok_order_completely_through_the_levels_within_its_price() {
    let mut e = engine(0);
    let evs = e.submit(fok("f", Side::Buy, dec!(3), dec!(100.2)), t(1));
    assert_eq!(fills(&evs), [(dec!(100.1), dec!(1), Role::Taker), (dec!(100.2), dec!(2), Role::Taker)]);
    assert_eq!(view(&e, "f").status, OrderStatus::Filled);
    // All that is there is enough, and so is a sell.
    let mut e = engine(0);
    assert_eq!(fills(&e.submit(fok("all", Side::Sell, dec!(7), dec!(99.9)), t(1))).len(), 2);
    assert_eq!(e.position(&btc()).qty, dec!(-7));
}

#[test]
fn should_cancel_a_fok_order_without_a_fill_when_the_depth_is_partial() {
    for (qty, price, why) in [
        (dec!(4.001), dec!(100.2), "one lot more than the whole depth"),
        (dec!(1.001), dec!(100.1), "the rest is above its price"),
        (dec!(1), dec!(100.0), "nothing within its price"),
    ] {
        let mut e = engine(0);
        let evs = e.submit(fok("f", Side::Buy, qty, price), t(1));
        assert!(fills(&evs).is_empty(), "{why}: {evs:?}");
        assert!(ended(&evs).starts_with("fok"), "{why}: {evs:?}");
        assert_eq!((view(&e, "f").status, view(&e, "f").filled_qty), (OrderStatus::Cancelled, dec!(0)), "{why}");
        assert!(e.open_orders().is_empty() && e.position(&btc()).qty.is_zero(), "{why}");
        // It took nothing from the book.
        let all = e.submit(req("m", Side::Buy, dec!(4), OrderKind::Market), t(2));
        assert_eq!(fills(&all).iter().map(|f| f.1).sum::<Decimal>(), dec!(4), "{why}");
    }
}

#[test]
fn should_judge_a_fok_order_by_the_book_it_meets_on_arrival() {
    let mut e = engine(10);
    assert!(e.submit(fok("thin", Side::Buy, dec!(3), dec!(100.2)), t(1)).is_empty());
    let evs = e.on_market(&book(5, BIDS, &[(dec!(100.1), dec!(1))]));
    assert!(evs.is_empty(), "still on its way: {evs:?}");
    let evs = e.advance(t(11));
    assert!(fills(&evs).is_empty() && ended(&evs).starts_with("fok"), "{evs:?}");

    let mut e = bare(10);
    e.on_market(&book(0, BIDS, &[(dec!(100.1), dec!(1))]));
    e.submit(fok("deep", Side::Buy, dec!(3), dec!(100.2)), t(1));
    e.on_market(&book(5, BIDS, ASKS));
    assert_eq!(fills(&e.advance(t(11))).len(), 2);
}

#[test]
fn should_measure_a_reduce_only_fok_order_against_the_position_left_on_arrival() {
    let sell = |id: &str, qty, price| OrderRequest { reduce_only: true, ..fok(id, Side::Sell, qty, price) };
    // 3 asked, 1 to close, 2 shown: complete with 1.
    let mut e = engine(0);
    e.submit(req("long", Side::Buy, dec!(1), OrderKind::Market), t(1));
    let evs = e.submit(sell("f", dec!(3), dec!(100.0)), t(2));
    assert_eq!(fills(&evs), [(dec!(100.0), dec!(1), Role::Taker)]);
    assert!(e.position(&btc()).qty.is_zero() && e.open_orders().is_empty());
    assert_eq!(view(&e, "f").status, OrderStatus::Cancelled, "the rest has nothing to close");

    // 4 to close, 2 shown at its price: no fill.
    let mut e = engine(0);
    e.submit(req("long", Side::Buy, dec!(4), OrderKind::Market), t(1));
    let evs = e.submit(sell("f", dec!(4), dec!(100.0)), t(2));
    assert!(fills(&evs).is_empty() && ended(&evs).starts_with("fok"), "{evs:?}");
    assert_eq!(e.position(&btc()).qty, dec!(4));

    // 4 to close when it was sent, 1.5 left when it arrives.
    let mut e = engine(0);
    e.submit(req("long", Side::Buy, dec!(4), OrderKind::Market), t(1));
    e.on_market(&book(2, &[(dec!(100.0), dec!(2)), (dec!(99.0), dec!(9))], ASKS));
    let ms = Duration::milliseconds(10);
    let mut slow = PaperExecution::new(PaperConfig { order_latency: ms, cancel_latency: ms, retain_terminal: 100 }, e.fees().clone());
    slow.register(e.instrument(&btc()).unwrap().clone());
    slow.restore_position(e.position(&btc()));
    slow.on_market(&book(3, &[(dec!(100.0), dec!(4)), (dec!(99.0), dec!(9))], ASKS));
    slow.submit(OrderRequest { reduce_only: true, ..req("m", Side::Sell, dec!(2.5), OrderKind::Market) }, t(4));
    slow.submit(sell("f", dec!(4), dec!(100.0)), t(5));
    let evs = slow.advance(t(20));
    assert_eq!(fills(&evs), [(dec!(100.0), dec!(2.5), Role::Taker), (dec!(100.0), dec!(1.5), Role::Taker)]);
    assert!(slow.position(&btc()).qty.is_zero());
}

#[test]
fn should_refuse_fok_without_a_limit_price() {
    let mut e = engine(0);
    for (id, kind) in [("m", OrderKind::Market), ("s", OrderKind::StopMarket { trigger: dec!(101) })] {
        let evs = e.submit(OrderRequest { tif: Tif::Fok, ..req(id, Side::Buy, dec!(1), kind) }, t(1));
        assert!(matches!(evs[0].kind, ExecKind::Reject { .. }) && evs.len() == 1, "{evs:?}");
    }
}

// --- stop-limit ---

#[test]
fn should_hold_a_stop_limit_out_of_the_book_until_the_trigger_trades() {
    let mut e = engine(0);
    // The limit crosses the book of now: without the trigger it would fill at once.
    let evs = e.submit(req("sl", Side::Buy, dec!(2), stop_limit(dec!(100.5), dec!(100.6))), t(1));
    assert!(matches!(evs[..], [ExecEvent { kind: ExecKind::Ack, .. }]), "{evs:?}");
    // Prints through its limit price and a book that crosses it do nothing.
    assert!(e.on_market(&print(2, dec!(100.4), dec!(50), Side::Buy)).is_empty());
    assert!(e.on_market(&print(3, dec!(99.0), dec!(50), Side::Sell)).is_empty());
    assert!(e.on_market(&book(4, BIDS, ASKS)).is_empty());
    let v = view(&e, "sl");
    assert_eq!((v.status, v.triggered, v.queue_ahead, v.limit_price()), (OrderStatus::Open, false, None, None));
}

#[test]
fn should_take_within_the_limit_and_rest_the_remainder_once_triggered() {
    let mut e = engine(0);
    e.submit(req("sl", Side::Buy, dec!(2), stop_limit(dec!(100.5), dec!(100.6))), t(1));
    e.on_market(&book(2, &[(dec!(100.4), dec!(3))], &[(dec!(100.5), dec!(1.5)), (dec!(100.7), dec!(9))]));
    let evs = e.on_market(&print(3, dec!(100.5), dec!(0.1), Side::Buy));
    assert_eq!(triggers(&evs), [dec!(100.5)]);
    assert_eq!(fills(&evs), [(dec!(100.5), dec!(1.5), Role::Taker)], "never above its limit of 100.6");
    let v = view(&e, "sl");
    assert_eq!((v.status, v.triggered, v.queue_ahead), (OrderStatus::PartiallyFilled, true, Some(dec!(0))));
    assert_eq!(v.limit_price(), Some(dec!(100.6)));
    // From here on a resting limit order: maker, at its price, once.
    let evs = e.on_market(&print(4, dec!(100.6), dec!(5), Side::Sell));
    assert_eq!(fills(&evs), [(dec!(100.6), dec!(0.5), Role::Maker)]);
    assert!(triggers(&evs).is_empty());
    assert_eq!(view(&e, "sl").status, OrderStatus::Filled);
}

#[test]
fn should_rest_behind_the_displayed_queue_after_the_trigger() {
    let mut e = engine(0);
    // Sell: triggered at 99.5 on the way down, offered at 99.8.
    e.submit(req("sl", Side::Sell, dec!(1), stop_limit(dec!(99.5), dec!(99.8))), t(1));
    e.on_market(&book(2, &[(dec!(99.4), dec!(3))], &[(dec!(99.6), dec!(1)), (dec!(99.8), dec!(4))]));
    // Through the trigger. The print came before the order was in the book.
    let evs = e.on_market(&print(3, dec!(99.4), dec!(50), Side::Sell));
    assert_eq!((triggers(&evs), fills(&evs).len()), (vec![dec!(99.4)], 0));
    assert_eq!(view(&e, "sl").queue_ahead, Some(dec!(4)));
    assert!(fills(&e.on_market(&print(4, dec!(99.8), dec!(3), Side::Buy))).is_empty());
    assert_eq!(view(&e, "sl").queue_ahead, Some(dec!(1)));
    let evs = e.on_market(&print(5, dec!(99.8), dec!(1.4), Side::Buy));
    assert_eq!(fills(&evs), [(dec!(99.8), dec!(0.4), Role::Maker)]);
    // The book moves it up as any limit order, and a print through fills it.
    let evs = e.on_market(&print(6, dec!(99.9), dec!(5), Side::Buy));
    assert_eq!(fills(&evs), [(dec!(99.8), dec!(0.6), Role::Maker)]);
}

#[test]
fn should_pay_the_fees_of_a_limit_order() {
    let fee = |evs: &[ExecEvent]| {
        evs.iter().filter_map(|e| if let ExecKind::Fill(f) = e.kind { Some(f.fee) } else { None }).collect::<Vec<_>>()
    };
    let (mut a, mut b) = (engine(0), engine(0));
    a.submit(req("sl", Side::Buy, dec!(2), stop_limit(dec!(100.5), dec!(100.6))), t(1));
    for e in [&mut a, &mut b] {
        e.on_market(&book(2, &[(dec!(100.4), dec!(3))], &[(dec!(100.5), dec!(1.5))]));
    }
    let taken = (a.on_market(&print(3, dec!(100.5), dec!(0.1), Side::Buy)), b.submit(req("l", Side::Buy, dec!(2), OrderKind::Limit { price: dec!(100.6) }), t(3)));
    assert_eq!((fee(&taken.0).len(), fee(&taken.0)), (1, fee(&taken.1)));
    let made = [&mut a, &mut b].map(|e| fee(&e.on_market(&print(4, dec!(100.6), dec!(5), Side::Sell))));
    assert!(made[0].len() == 1 && made[0] == made[1], "{made:?}");
}

#[test]
fn should_apply_the_latency_of_a_limit_order_and_refuse_a_trigger_that_has_passed() {
    let mut e = engine(10);
    assert!(e.submit(req("sl", Side::Buy, dec!(1), stop_limit(dec!(100.5), dec!(100.6))), t(1)).is_empty());
    // A print on the trigger while the order is on its way: too late.
    assert!(e.on_market(&print(5, dec!(100.5), dec!(1), Side::Buy)).is_empty());
    let evs = e.advance(t(11));
    assert_eq!((view(&e, "sl").status, ended(&evs)), (OrderStatus::Rejected, "stop would trigger immediately"));

    e.on_market(&print(12, dec!(100.0), dec!(1), Side::Sell));
    e.submit(req("sl2", Side::Buy, dec!(1), stop_limit(dec!(100.5), dec!(100.6))), t(13));
    assert_eq!(e.advance(t(23)).len(), 1, "armed");
    // At the venue the trigger acts at once, as for a stop-market order.
    let evs = e.on_market(&print(24, dec!(100.5), dec!(1), Side::Buy));
    assert_eq!((triggers(&evs).len(), fills(&evs).len()), (1, 1));
}

#[test]
fn should_cancel_a_stop_limit_before_and_after_its_trigger() {
    for fire in [false, true] {
        let mut e = engine(0);
        e.submit(req("sl", Side::Sell, dec!(1), stop_limit(dec!(99.5), dec!(101))), t(1));
        if fire {
            assert_eq!(triggers(&e.on_market(&print(2, dec!(99.5), dec!(1), Side::Sell))).len(), 1);
        }
        assert_eq!(view(&e, "sl").triggered, fire);
        assert_eq!(ended(&e.cancel("sl", t(3))), "cancelled");
        assert!(e.open_orders().is_empty());
        assert!(e.on_market(&print(4, dec!(99), dec!(9), Side::Sell)).is_empty());
        assert!(e.on_market(&print(5, dec!(102), dec!(9), Side::Buy)).is_empty());
    }
}

#[test]
fn should_follow_its_time_in_force_once_triggered() {
    let run = |tif: Tif| {
        let mut e = engine(0);
        let sent = e.submit(OrderRequest { tif, ..req("sl", Side::Buy, dec!(2), stop_limit(dec!(100.5), dec!(100.6))) }, t(1));
        assert_eq!(view(&e, "sl").status, OrderStatus::Open, "{tif:?} waits for the trigger: {sent:?}");
        e.on_market(&book(2, &[(dec!(100.4), dec!(3))], &[(dec!(100.5), dec!(1.5))]));
        let evs = e.on_market(&print(3, dec!(100.5), dec!(0.1), Side::Buy));
        assert_eq!(triggers(&evs).len(), 1);
        (fills(&evs).iter().map(|f| f.1).sum::<Decimal>(), view(&e, "sl").status)
    };
    assert_eq!(run(Tif::Gtc), (dec!(1.5), OrderStatus::PartiallyFilled));
    assert_eq!(run(Tif::Ioc), (dec!(1.5), OrderStatus::Cancelled));
    assert_eq!(run(Tif::Fok), (dec!(0), OrderStatus::Cancelled));
    assert_eq!(run(Tif::PostOnly), (dec!(0), OrderStatus::Rejected));
}

#[test]
fn should_check_both_prices_of_a_stop_limit() {
    let mut e = engine(0);
    for (id, kind, qty, why) in [
        ("a", stop_limit(dec!(100.55), dec!(100.6)), dec!(1), "not on tick"),
        ("b", stop_limit(dec!(100.5), dec!(100.65)), dec!(1), "not on tick"),
        ("c", stop_limit(dec!(0), dec!(100.6)), dec!(1), "not on tick"),
        ("d", stop_limit(dec!(100.5), dec!(100.6)), dec!(0.049), "below venue minimum"),
    ] {
        let evs = e.submit(req(id, Side::Buy, qty, kind), t(1));
        assert!(ended(&evs).contains(why) && view(&e, id).status == OrderStatus::Rejected, "{id}: {evs:?}");
    }
}

#[test]
fn should_end_a_reduce_only_stop_limit_with_its_position() {
    for fire in [false, true] {
        let mut e = engine(0);
        e.submit(req("long", Side::Buy, dec!(1), OrderKind::Market), t(1));
        e.submit(OrderRequest { reduce_only: true, ..req("sl", Side::Sell, dec!(5), stop_limit(dec!(99.5), dec!(101))) }, t(2));
        if fire {
            e.on_market(&print(3, dec!(99.5), dec!(1), Side::Sell));
        }
        assert_eq!((view(&e, "sl").status, view(&e, "sl").triggered), (OrderStatus::Open, fire));
        let evs = e.submit(req("close", Side::Sell, dec!(1), OrderKind::Market), t(4));
        assert_eq!(ended(&evs), "reduce-only: position closed");
    }
}

/// What a restart keeps of an order: its stored form.
fn stored(v: &OrderView) -> OrderView {
    serde_json::from_str(&serde_json::to_string(v).unwrap()).unwrap()
}

#[test]
fn should_restore_a_stop_limit_in_the_state_it_had() {
    let kind = stop_limit(dec!(100.5), dec!(100.6));
    // Not triggered: still out of the book, also if the last price is past the trigger.
    let mut e = engine(0);
    e.submit(req("sl", Side::Buy, dec!(2), kind), t(1));
    let mut b = bare(0);
    b.on_market(&print(10, dec!(100.9), dec!(1), Side::Buy));
    b.restore_order(stored(&view(&e, "sl")), t(11));
    b.on_market(&book(12, &[(dec!(100.4), dec!(3))], &[(dec!(100.5), dec!(1.5))]));
    let v = view(&b, "sl");
    assert_eq!((v.status, v.triggered, v.queue_ahead), (OrderStatus::Open, false, None));
    let evs = b.on_market(&print(13, dec!(100.5), dec!(0.1), Side::Buy));
    assert_eq!((triggers(&evs).len(), fills(&evs)), (1, vec![(dec!(100.5), dec!(1.5), Role::Taker)]));

    // Triggered and partly filled: a limit order, without a second trigger.
    let mut c = bare(0);
    c.restore_position(b.position(&btc()));
    c.restore_order(stored(&view(&b, "sl")), t(20));
    c.on_market(&book(21, &[(dec!(100.4), dec!(3))], &[(dec!(100.9), dec!(1))]));
    let v = view(&c, "sl");
    assert_eq!((v.status, v.triggered, v.filled_qty), (OrderStatus::PartiallyFilled, true, dec!(1.5)));
    let evs = c.on_market(&print(22, dec!(100.6), dec!(5), Side::Sell));
    assert!(triggers(&evs).is_empty());
    assert_eq!(fills(&evs), [(dec!(100.6), dec!(0.5), Role::Maker)]);
    assert_eq!((view(&c, "sl").status, c.position(&btc()).qty), (OrderStatus::Filled, dec!(2)));
}

#[test]
fn should_leave_the_stored_form_of_other_orders_as_it_was() {
    let mut e = engine(0);
    e.submit(req("l", Side::Buy, dec!(1), OrderKind::Limit { price: dec!(99) }), t(1));
    assert!(!serde_json::to_string(&view(&e, "l")).unwrap().contains("triggered"));
}
