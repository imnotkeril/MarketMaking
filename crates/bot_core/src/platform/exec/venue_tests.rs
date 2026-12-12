//! F3-08: several venues in one engine, halted instruments, cost per event.

use std::time::{Duration as StdDuration, Instant};

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use shared_core::market::{
    BookSnapshot, ExecEvent, ExecKind, Execution, FillInfo, Instrument, InstrumentId, InstrumentStatus, Kind, MdEvent,
    MdPayload, OrderKind, OrderRequest, OrderStatus, Tif, TradePrint, VenueId,
};
use shared_core::types::{Level, Side};

use super::{FeeBook, PaperConfig, PaperExecution, VenueLatency};

fn t(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(1_800_000_000_000 + ms).unwrap()
}

fn venue(id: &str) -> VenueId {
    VenueId::new(id).unwrap()
}

fn perp(v: &str) -> InstrumentId {
    InstrumentId::new(venue(v), "BTCUSDT", Kind::Perp).unwrap()
}

fn binance() -> InstrumentId {
    perp("binance_usdm")
}

fn bybit() -> InstrumentId {
    perp("bybit_linear")
}

fn instrument(id: InstrumentId, status: InstrumentStatus) -> Instrument {
    Instrument {
        id,
        base: "BTC".into(),
        quote: "USDT".into(),
        settle: "USDT".into(),
        tick_size: dec!(0.1),
        lot_size: dec!(0.001),
        min_notional: Some(dec!(5)),
        contract_size: dec!(1),
        funding_interval_h: Some(8),
        status,
        listed_at: None,
    }
}

fn fee_book() -> FeeBook {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees");
    FeeBook::new(crate::platform::fees::load_dir(&dir).unwrap(), "retail".into())
}

fn cfg(order_ms: i64, cancel_ms: i64, retain_terminal: usize) -> PaperConfig {
    PaperConfig { order_latency: Duration::milliseconds(order_ms), cancel_latency: Duration::milliseconds(cancel_ms), retain_terminal }
}

/// Both venues registered, each with a 100.0 x 100.1 book.
fn ready(mut e: PaperExecution) -> PaperExecution {
    for id in [binance(), bybit()] {
        e.register(instrument(id.clone(), InstrumentStatus::Trading));
        e.on_market(&book(&id, 0));
    }
    e
}

fn md(id: &InstrumentId, ms: i64, payload: MdPayload) -> MdEvent {
    MdEvent { instrument: id.clone(), ts_exchange: t(ms), ts_local: t(ms), payload }
}

fn book(id: &InstrumentId, ms: i64) -> MdEvent {
    let side = |best: Decimal, step: Decimal| (0..20).map(|i| Level::new(best + step * Decimal::from(i), dec!(5))).collect();
    md(id, ms, MdPayload::Book(BookSnapshot { bids: side(dec!(100.0), dec!(-0.1)), asks: side(dec!(100.1), dec!(0.1)), sequence: None }))
}

fn trade(id: &InstrumentId, ms: i64, price: Decimal, qty: Decimal, aggressor: Side) -> MdEvent {
    md(id, ms, MdPayload::Trade(TradePrint { price, qty, aggressor, trade_id: ms.to_string() }))
}

fn limit(cid: &str, id: &InstrumentId, side: Side, price: Decimal) -> OrderRequest {
    OrderRequest {
        client_id: cid.into(),
        instrument: id.clone(),
        side,
        qty: dec!(1),
        kind: OrderKind::Limit { price },
        tif: Tif::Gtc,
        reduce_only: false,
    }
}

fn market(cid: &str, id: &InstrumentId, side: Side) -> OrderRequest {
    OrderRequest { kind: OrderKind::Market, ..limit(cid, id, side, Decimal::ONE) }
}

fn fills(evs: &[ExecEvent]) -> Vec<FillInfo> {
    evs.iter().filter_map(|e| if let ExecKind::Fill(f) = e.kind { Some(f) } else { None }).collect()
}

fn reject_reason(evs: &[ExecEvent]) -> &str {
    evs.iter().find_map(|e| if let ExecKind::Reject { reason } = &e.kind { Some(reason.as_str()) } else { None }).unwrap_or("")
}

// ---- order of events ----

#[test]
fn should_report_due_events_in_time_order_when_a_cancel_lands_after_a_later_order() {
    let mut e = ready(PaperExecution::new(cfg(10, 100, 100), fee_book()));
    e.submit(limit("old", &binance(), Side::Buy, dec!(99.0)), t(0));
    e.advance(t(50));
    e.cancel("old", t(50)); // lands at 150
    e.submit(limit("new", &binance(), Side::Buy, dec!(99.0)), t(50)); // arrives at 60
    let evs = e.advance(t(500));
    let seen: Vec<_> = evs.iter().map(|x| (x.client_id.as_str(), x.ts)).collect();
    assert_eq!(seen, [("new", t(60)), ("old", t(150))]);
}

// ---- halted instrument ----

#[test]
fn should_refuse_opening_orders_but_allow_cancel_and_reduce_when_halted() {
    let mut e = ready(PaperExecution::new(cfg(0, 0, 100), fee_book()));
    e.submit(market("open", &binance(), Side::Buy), t(1));
    e.submit(limit("rest", &binance(), Side::Buy, dec!(99.0)), t(2));
    e.register(instrument(binance(), InstrumentStatus::Halted));

    assert!(reject_reason(&e.submit(limit("new", &binance(), Side::Buy, dec!(99.0)), t(3))).contains("not trading"));
    // Closing without the reduce-only flag could flip the position: refused.
    assert!(reject_reason(&e.submit(market("plain", &binance(), Side::Sell), t(4))).contains("not trading"));
    let evs = e.cancel("rest", t(5));
    assert!(matches!(evs[0].kind, ExecKind::Cancelled { .. }));
    let evs = e.submit(OrderRequest { reduce_only: true, ..market("close", &binance(), Side::Sell) }, t(6));
    assert_eq!(fills(&evs).iter().map(|f| f.qty).sum::<Decimal>(), dec!(1));
    assert!(e.position(&binance()).qty.is_zero());
    // The other venue is not affected.
    assert_eq!(fills(&e.submit(market("other", &bybit(), Side::Buy), t(7))).len(), 1);
}

#[test]
fn should_reject_on_arrival_when_the_halt_overtakes_an_order_in_flight() {
    let mut e = ready(PaperExecution::new(cfg(50, 50, 100), fee_book()));
    e.submit(market("m", &binance(), Side::Buy), t(0));
    e.register(instrument(binance(), InstrumentStatus::Halted));
    let evs = e.advance(t(50));
    assert!(reject_reason(&evs).contains("not trading"));
    assert_eq!(e.order("m").unwrap().status, OrderStatus::Rejected);
    assert!(e.position(&binance()).qty.is_zero());
}

#[test]
fn should_refuse_even_reduce_only_when_delisted() {
    let mut e = ready(PaperExecution::new(cfg(0, 0, 100), fee_book()));
    e.submit(market("open", &binance(), Side::Buy), t(1));
    e.register(instrument(binance(), InstrumentStatus::Delisted));
    let evs = e.submit(OrderRequest { reduce_only: true, ..market("close", &binance(), Side::Sell) }, t(2));
    assert!(reject_reason(&evs).contains("not trading"));
}

// ---- retained orders ----

#[test]
fn should_keep_only_the_newest_terminal_orders_and_every_open_one() {
    let mut e = ready(PaperExecution::new(cfg(0, 0, 2), fee_book()));
    e.submit(limit("open", &binance(), Side::Buy, dec!(99.0)), t(1));
    for i in 0..5 {
        let id = format!("c{i}");
        e.submit(limit(&id, &binance(), Side::Buy, dec!(99.0)), t(2 + i));
        e.cancel(&id, t(2 + i));
    }
    e.on_market(&book(&binance(), 10));
    let kept: Vec<_> = ["open", "c0", "c1", "c2", "c3", "c4"].into_iter().filter(|id| e.order(id).is_some()).collect();
    assert_eq!(kept, ["open", "c3", "c4"]);
    assert_eq!(e.open_orders().len(), 1);
    // A forgotten order is still a used client id.
    assert!(e.submit(limit("c0", &binance(), Side::Buy, dec!(99.0)), t(11)).is_empty());
}

/// 100,000 market events with 2,000 retained and 4 open orders. Scanning the
/// retained orders on every event costs far more than the budget.
#[test]
fn should_process_100k_events_within_budget_when_2000_orders_are_retained() {
    const BUDGET: StdDuration = StdDuration::from_secs(10);
    let mut e = ready(PaperExecution::new(cfg(0, 0, 2_000), fee_book()));
    for i in 0..2_000 {
        let id = format!("c{i}");
        e.submit(limit(&id, &binance(), Side::Buy, dec!(99.0)), t(1));
        e.cancel(&id, t(1));
    }
    for (i, px) in [dec!(99.0), dec!(98.9), dec!(98.8), dec!(98.7)].into_iter().enumerate() {
        e.submit(limit(&format!("o{i}"), &binance(), Side::Buy, px), t(1));
    }
    let events = [
        book(&binance(), 2),
        trade(&binance(), 2, dec!(100.0), dec!(0.1), Side::Sell),
        book(&bybit(), 2),
        trade(&bybit(), 2, dec!(100.1), dec!(0.1), Side::Buy),
    ];
    let start = Instant::now();
    for i in 0..100_000 {
        e.on_market(&events[i % events.len()]);
    }
    let took = start.elapsed();
    println!("100k events with 2,000 retained orders: {took:?}");
    assert!(e.order("c0").is_some(), "2,000 terminal orders are still retained");
    assert_eq!(e.open_orders().len(), 4);
    assert!(took < BUDGET, "{took:?} for 100k events, budget {BUDGET:?}");
}

// ---- latency and fees per venue ----

const fn lat(order: i64, cancel: i64, market_data: i64) -> VenueLatency {
    VenueLatency {
        order: Duration::milliseconds(order),
        cancel: Duration::milliseconds(cancel),
        market_data: Duration::milliseconds(market_data),
    }
}

#[test]
fn should_use_each_venues_own_latency_and_the_default_for_the_rest() {
    let e = PaperExecution::new(cfg(50, 70, 100), fee_book()).with_venue_latency(venue("bybit_linear"), lat(5, 8, 0));
    let mut e = ready(e);
    e.submit(limit("slow", &binance(), Side::Buy, dec!(99.0)), t(0));
    e.submit(limit("fast", &bybit(), Side::Buy, dec!(99.0)), t(0));
    let evs = e.advance(t(1_000));
    let acks: Vec<_> = evs.iter().map(|x| (x.client_id.as_str(), x.ts)).collect();
    assert_eq!(acks, [("fast", t(5)), ("slow", t(50))]);

    e.cancel_all(None, t(1_000));
    let evs = e.advance(t(2_000));
    let cancels: Vec<_> = evs.iter().map(|x| (x.client_id.as_str(), x.ts)).collect();
    assert_eq!(cancels, [("fast", t(1_008)), ("slow", t(1_070))]);
}

#[test]
fn should_add_market_data_delay_to_orders_and_cancels() {
    let e = PaperExecution::new(cfg(0, 0, 100), fee_book()).with_venue_latency(venue("binance_usdm"), lat(80, 60, 30));
    let mut e = ready(e);
    e.submit(limit("a", &binance(), Side::Buy, dec!(99.0)), t(0));
    assert!(e.advance(t(109)).is_empty());
    assert_eq!(e.advance(t(110))[0].ts, t(110));
    e.cancel("a", t(200));
    // A print through the price still fills while the cancel travels.
    assert_eq!(fills(&e.on_market(&trade(&binance(), 289, dec!(98.0), dec!(0.4), Side::Sell))).len(), 1);
    let evs = e.advance(t(290));
    assert!(matches!(evs[0].kind, ExecKind::Cancelled { .. }));
    assert_eq!(evs[0].ts, t(290));
}

#[test]
fn should_charge_each_venue_its_own_tier_and_the_account_tier_elsewhere() {
    let fees = fee_book().with_venue_tier(&venue("binance_usdm"), "vip9");
    assert_eq!((fees.tier(), fees.tier_of(&venue("binance_usdm")), fees.tier_of(&venue("bybit_linear"))), ("retail", "vip9", "retail"));
    let mut e = ready(PaperExecution::new(cfg(0, 0, 100), fees));
    // taker on 100.1: Binance vip9 1.7 bps, Bybit retail 5.5 bps
    assert_eq!(fills(&e.submit(market("a", &binance(), Side::Buy), t(1)))[0].fee, dec!(0.017017));
    assert_eq!(fills(&e.submit(market("b", &bybit(), Side::Buy), t(1)))[0].fee, dec!(0.055055));
    // maker on 99.0: Binance vip9 0 bps, Bybit retail 2 bps
    for (id, inst, fee) in [("c", binance(), dec!(0)), ("d", bybit(), dec!(0.0198))] {
        e.submit(limit(id, &inst, Side::Buy, dec!(99.0)), t(2));
        assert_eq!(fills(&e.on_market(&trade(&inst, 3, dec!(98.9), dec!(1), Side::Sell)))[0].fee, fee, "{id}");
    }
    assert_eq!(e.position(&bybit()).fees, dec!(0.074855));
}

#[test]
fn should_reject_orders_naming_the_venue_tier_that_does_not_exist() {
    let fees = fee_book().with_venue_tier(&venue("bybit_linear"), "nope");
    let mut e = ready(PaperExecution::new(cfg(0, 0, 100), fees));
    assert!(reject_reason(&e.submit(market("a", &bybit(), Side::Buy), t(1))).contains("bybit_linear tier nope"));
    assert_eq!(fills(&e.submit(market("b", &binance(), Side::Buy), t(1))).len(), 1);
}

#[test]
fn should_keep_a_restored_resting_order_but_refuse_one_in_flight_when_halted() {
    let mut before = ready(PaperExecution::new(cfg(50, 50, 100), fee_book()));
    before.submit(limit("resting", &binance(), Side::Buy, dec!(99.0)), t(0));
    before.advance(t(50));
    before.submit(limit("in_flight", &binance(), Side::Buy, dec!(99.0)), t(60));

    let mut after = PaperExecution::new(cfg(50, 50, 100), fee_book());
    after.register(instrument(binance(), InstrumentStatus::Halted));
    for view in before.open_orders() {
        after.restore_order(view, t(1_000));
    }
    after.advance(t(1_000));
    assert_eq!(after.order("resting").unwrap().status, OrderStatus::Open);
    assert_eq!(after.order("in_flight").unwrap().status, OrderStatus::Rejected);
    assert_eq!(after.open_orders().len(), 1);
}
