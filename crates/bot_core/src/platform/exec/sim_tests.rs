//! SIM-01: the sensitivity bounds of the paper fill model (`QueueModel::Front`,
//! `QueueModel::ThroughOnly`) and cross fills (`with_cross_fill`). None of
//! them is a default; the default model is tested in `paper.rs` and
//! `queue_tests.rs`, and its results stay bit-for-bit the same.

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use shared_core::fees::Role;
use shared_core::market::{
    BookSnapshot, ExecEvent, ExecKind, Execution, FillInfo, Instrument, InstrumentId, InstrumentStatus, Kind, MdEvent, MdPayload,
    OrderKind, OrderRequest, OrderStatus, Tif, TradePrint, VenueId,
};
use shared_core::types::{Level, Side};

use super::{FeeBook, PaperConfig, PaperExecution, QueueModel};

fn t(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(1_800_000_000_000 + ms).unwrap()
}

fn btc() -> InstrumentId {
    InstrumentId::new(VenueId::new("binance_usdm").unwrap(), "BTCUSDT", Kind::Perp).unwrap()
}

/// Latency 10 ms; book 100.0 (2) / 99.9 (5) x 100.2 (1) / 100.3 (3).
fn engine(queue: QueueModel, cross: bool) -> PaperExecution {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees");
    let fees = FeeBook::new(crate::platform::fees::load_dir(&dir).unwrap(), "retail".into());
    let ms = Duration::milliseconds(10);
    let mut e = PaperExecution::new(PaperConfig { order_latency: ms, cancel_latency: ms, retain_terminal: 100 }, fees)
        .with_queue_model(queue)
        .with_cross_fill(cross);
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
    e.on_market(&book(0, &[(dec!(100.0), dec!(2)), (dec!(99.9), dec!(5))], &[(dec!(100.2), dec!(1)), (dec!(100.3), dec!(3))]));
    e
}

fn book(ms: i64, bids: &[(Decimal, Decimal)], asks: &[(Decimal, Decimal)]) -> MdEvent {
    let lv = |l: &[(Decimal, Decimal)]| l.iter().map(|(p, s)| Level::new(*p, *s)).collect();
    let payload = MdPayload::Book(BookSnapshot { bids: lv(bids), asks: lv(asks), sequence: None });
    MdEvent { instrument: btc(), ts_exchange: t(ms), ts_local: t(ms), payload }
}

/// A recorded book whose best ask is `ask` (size `size`): it crosses a bid of ours at or above `ask`.
fn ask_at(ms: i64, ask: Decimal, size: Decimal) -> MdEvent {
    book(ms, &[(dec!(99.8), dec!(5))], &[(ask, size), (dec!(100.3), dec!(3))])
}

fn sell_print(ms: i64, price: Decimal, qty: Decimal) -> MdEvent {
    let payload = MdPayload::Trade(TradePrint { price, qty, aggressor: Side::Sell, trade_id: ms.to_string() });
    MdEvent { instrument: btc(), ts_exchange: t(ms), ts_local: t(ms), payload }
}

fn bid(id: &str, price: Decimal) -> OrderRequest {
    OrderRequest { client_id: id.into(), instrument: btc(), side: Side::Buy, qty: dec!(1), kind: OrderKind::Limit { price }, tif: Tif::Gtc, reduce_only: false }
}

fn fills(evs: &[ExecEvent]) -> Vec<FillInfo> {
    evs.iter().filter_map(|e| if let ExecKind::Fill(f) = e.kind { Some(f) } else { None }).collect()
}

/// Submits a bid and lets it rest (latency 10 ms).
fn rest(e: &mut PaperExecution, id: &str, price: Decimal) {
    e.submit(bid(id, price), t(1));
    e.advance(t(20));
}

#[test]
fn front_fills_on_the_first_print_at_our_price_even_behind_a_displayed_queue() {
    let mut back = engine(QueueModel::CancelsBehind, false);
    let mut front = engine(QueueModel::Front, false);
    for e in [&mut back, &mut front] {
        rest(e, "b", dec!(100.0));
    }
    assert_eq!(back.order("b").unwrap().queue_ahead, Some(dec!(2)));
    assert_eq!(front.order("b").unwrap().queue_ahead, Some(dec!(0)));
    assert!(fills(&back.on_market(&sell_print(30, dec!(100.0), dec!(0.5)))).is_empty());
    let f = fills(&front.on_market(&sell_print(30, dec!(100.0), dec!(0.5))));
    assert_eq!((f.len(), f[0].qty, f[0].price, f[0].role), (1, dec!(0.5), dec!(100.0), Role::Maker));
    // A book that grows at our price does not put a front order back.
    front.on_market(&book(40, &[(dec!(100.0), dec!(9))], &[(dec!(100.2), dec!(1))]));
    assert_eq!(front.order("b").unwrap().queue_ahead, Some(dec!(0)));
}

#[test]
fn through_only_never_fills_at_our_price_but_fills_through_it() {
    let mut e = engine(QueueModel::ThroughOnly, false);
    // 100.1 has no displayed size: we create the level and are first; the default model fills the next print there.
    rest(&mut e, "b", dec!(100.1));
    assert!(fills(&e.on_market(&sell_print(30, dec!(100.1), dec!(1)))).is_empty());
    let f = fills(&e.on_market(&sell_print(40, dec!(100.0), dec!(0.4))));
    assert_eq!((f.len(), f[0].qty, f[0].price), (1, dec!(0.4), dec!(100.1)), "a print through our price fills at our price");

    let mut d = engine(QueueModel::CancelsBehind, false);
    rest(&mut d, "b", dec!(100.1));
    assert_eq!(fills(&d.on_market(&sell_print(30, dec!(100.1), dec!(1)))).len(), 1, "the default fills the first print at a created level");
}

#[test]
fn a_crossing_book_does_not_fill_without_the_option() {
    let mut e = engine(QueueModel::CancelsBehind, false);
    rest(&mut e, "b", dec!(100.0));
    assert!(fills(&e.on_market(&ask_at(30, dec!(100.0), dec!(0.4)))).is_empty());
    assert!(fills(&e.on_market(&ask_at(40, dec!(99.9), dec!(3)))).is_empty());
    assert_eq!(e.order("b").unwrap().filled_qty, dec!(0));
}

#[test]
fn a_crossing_book_fills_at_our_price_once_per_size_shown() {
    let mut e = engine(QueueModel::CancelsBehind, true);
    rest(&mut e, "b", dec!(100.0));
    // Not crossed: nothing.
    assert!(fills(&e.on_market(&book(25, &[(dec!(100.0), dec!(2))], &[(dec!(100.1), dec!(4))]))).is_empty());
    let f = fills(&e.on_market(&ask_at(30, dec!(100.0), dec!(0.4))));
    assert_eq!((f.len(), f[0].qty, f[0].price, f[0].role), (1, dec!(0.4), dec!(100.0), Role::Maker));
    // The same crossed size in the next book is the size that traded with us: no second fill.
    assert!(fills(&e.on_market(&ask_at(40, dec!(100.0), dec!(0.4)))).is_empty());
    // More size at or through our price: only the new part.
    let f = fills(&e.on_market(&ask_at(50, dec!(100.0), dec!(0.7))));
    assert_eq!(f[0].qty, dec!(0.3));
    // The cross ends, then a new one: fresh size, capped by what is left of the order.
    assert!(fills(&e.on_market(&book(60, &[(dec!(99.9), dec!(5))], &[(dec!(100.1), dec!(4))]))).is_empty());
    let f = fills(&e.on_market(&ask_at(70, dec!(99.9), dec!(2))));
    assert_eq!((f[0].qty, f[0].price), (dec!(0.3), dec!(100.0)), "a better ask still fills us at our own price");
    assert_eq!(e.order("b").unwrap().status, OrderStatus::Filled);
}

#[test]
fn crossing_size_is_shared_by_our_orders_in_submission_order() {
    let mut e = engine(QueueModel::CancelsBehind, true);
    e.submit(bid("first", dec!(100.0)), t(1));
    e.submit(bid("second", dec!(100.0)), t(2));
    e.advance(t(20));
    let f = fills(&e.on_market(&ask_at(30, dec!(100.0), dec!(1.5))));
    assert_eq!(f.iter().map(|x| x.qty).collect::<Vec<_>>(), vec![dec!(1), dec!(0.5)]);
    assert_eq!(e.order("first").unwrap().status, OrderStatus::Filled);
    assert_eq!(e.order("second").unwrap().filled_qty, dec!(0.5));
}
