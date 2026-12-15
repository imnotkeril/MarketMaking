//! F3-29: paper cancel-replace, the four cancel / place outcomes and what
//! happens while the request is on its way.

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use shared_core::market::{
    BookSnapshot, ExecEvent, ExecKind, Execution, Instrument, InstrumentId, InstrumentStatus, Kind, MdEvent, MdPayload, OrderKind,
    OrderRequest, OrderStatus, Tif, TradePrint, VenueId,
};
use shared_core::types::{Level, Side};

use super::{FeeBook, PaperConfig, PaperExecution, ReplaceMode};

const LATENCY_MS: i64 = 10;

fn t(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(1_800_000_000_000 + ms).unwrap()
}

fn perp(symbol: &str) -> InstrumentId {
    InstrumentId::new(VenueId::new("binance_usdm").unwrap(), symbol, Kind::Perp).unwrap()
}

fn btc() -> InstrumentId {
    perp("BTCUSDT")
}

fn instrument(id: InstrumentId) -> Instrument {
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
        status: InstrumentStatus::Trading,
        listed_at: None,
    }
}

/// Order and cancel latency 10 ms, BTCUSDT and ETHUSDT with a 100.0 x 100.1 book.
fn engine() -> PaperExecution {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees");
    let fees = FeeBook::new(crate::platform::fees::load_dir(&dir).unwrap(), "retail".into());
    let ms = Duration::milliseconds(LATENCY_MS);
    let mut e = PaperExecution::new(PaperConfig { order_latency: ms, cancel_latency: ms, retain_terminal: 100 }, fees);
    for id in [btc(), perp("ETHUSDT")] {
        e.register(instrument(id.clone()));
        e.on_market(&md(&id, 0, MdPayload::Book(book())));
    }
    e
}

fn book() -> BookSnapshot {
    BookSnapshot {
        bids: vec![Level::new(dec!(100.0), dec!(2)), Level::new(dec!(99.9), dec!(5))],
        asks: vec![Level::new(dec!(100.1), dec!(1)), Level::new(dec!(100.2), dec!(3))],
        sequence: None,
    }
}

fn md(id: &InstrumentId, ms: i64, payload: MdPayload) -> MdEvent {
    MdEvent { instrument: id.clone(), ts_exchange: t(ms), ts_local: t(ms), payload }
}

fn sell_print(ms: i64, price: Decimal, qty: Decimal) -> MdEvent {
    md(&btc(), ms, MdPayload::Trade(TradePrint { price, qty, aggressor: Side::Sell, trade_id: ms.to_string() }))
}

fn bid(id: &str, price: Decimal) -> OrderRequest {
    OrderRequest {
        client_id: id.into(),
        instrument: btc(),
        side: Side::Buy,
        qty: dec!(1),
        kind: OrderKind::Limit { price },
        tif: Tif::Gtc,
        reduce_only: false,
    }
}

/// `old` resting at 99.9 since t(10).
fn resting() -> PaperExecution {
    let mut e = engine();
    e.submit(bid("old", dec!(99.9)), t(0));
    e.advance(t(LATENCY_MS));
    assert_eq!(e.order("old").unwrap().status, OrderStatus::Open);
    e
}

fn kinds<'a>(evs: &'a [ExecEvent], client_id: &str) -> Vec<&'a ExecKind> {
    evs.iter().filter(|e| e.client_id == client_id).map(|e| &e.kind).collect()
}

fn status(e: &PaperExecution, client_id: &str) -> OrderStatus {
    e.order(client_id).unwrap().status
}

/// `old` filled completely by a print at t(15), before the request arrives.
fn filled_before_arrival(mode: ReplaceMode) -> (PaperExecution, Vec<ExecEvent>) {
    let mut e = resting();
    e.cancel_replace("old", bid("new", dec!(99.8)), mode, t(12));
    e.on_market(&sell_print(15, dec!(99.8), dec!(1)));
    assert_eq!(status(&e, "old"), OrderStatus::Filled);
    let evs = e.advance(t(12 + LATENCY_MS));
    (e, evs)
}

#[test]
fn should_cancel_the_old_order_and_rest_the_new_one_when_both_succeed() {
    let mut e = resting();
    let evs = e.cancel_replace("old", bid("new", dec!(99.8)), ReplaceMode::StopOnFailure, t(20));
    assert!(evs.is_empty(), "nothing happens before the request arrives: {evs:?}");

    let evs = e.advance(t(20 + LATENCY_MS));

    assert_eq!(kinds(&evs, "old"), [&ExecKind::Cancelled { reason: "cancel-replace".into() }]);
    assert_eq!(kinds(&evs, "new"), [&ExecKind::Ack]);
    assert_eq!(evs[0].client_id, "old", "the cancel comes first");
    assert_eq!(e.open_orders().iter().map(|o| o.req.client_id.as_str()).collect::<Vec<_>>(), ["new"]);
    assert_eq!(e.order("old").unwrap().updated_at, t(20 + LATENCY_MS));
}

#[test]
fn should_cancel_the_old_order_when_the_new_one_fails_at_the_venue() {
    let mut e = resting();
    let mut cross = bid("new", dec!(100.1));
    cross.tif = Tif::PostOnly;

    e.cancel_replace("old", cross, ReplaceMode::StopOnFailure, t(20));
    let evs = e.advance(t(20 + LATENCY_MS));

    assert_eq!(kinds(&evs, "old"), [&ExecKind::Cancelled { reason: "cancel-replace".into() }]);
    assert_eq!(kinds(&evs, "new"), [&ExecKind::Reject { reason: "post-only would cross".into() }]);
    assert!(e.open_orders().is_empty());
}

#[test]
fn should_still_cancel_the_old_order_when_the_new_one_fails_its_checks_at_the_call() {
    let mut e = resting();

    let evs = e.cancel_replace("old", bid("new", dec!(99.85)), ReplaceMode::StopOnFailure, t(20));

    assert!(matches!(kinds(&evs, "new")[..], [ExecKind::Reject { reason }] if reason.contains("tick")), "{evs:?}");
    assert_eq!(status(&e, "old"), OrderStatus::Open, "the cancel is on its way");
    let evs = e.advance(t(20 + LATENCY_MS));
    assert_eq!(kinds(&evs, "old"), [&ExecKind::Cancelled { reason: "cancelled".into() }]);
    assert!(e.open_orders().is_empty());
}

#[test]
fn should_not_place_the_new_order_when_the_cancel_fails_and_the_mode_stops_on_failure() {
    let (e, evs) = filled_before_arrival(ReplaceMode::StopOnFailure);

    assert!(kinds(&evs, "old").is_empty());
    assert_eq!(kinds(&evs, "new"), [&ExecKind::Reject { reason: "cancel-replace: cancel failed: order old is already Filled".into() }]);
    assert_eq!(status(&e, "new"), OrderStatus::Rejected);
    assert!(e.open_orders().is_empty(), "no second bid after the first one filled");
}

#[test]
fn should_place_the_new_order_when_the_cancel_fails_and_the_mode_allows_failure() {
    let (e, evs) = filled_before_arrival(ReplaceMode::AllowFailure);

    assert!(kinds(&evs, "old").is_empty());
    assert_eq!(kinds(&evs, "new"), [&ExecKind::Ack]);
    assert_eq!(status(&e, "new"), OrderStatus::Open);
}

#[test]
fn should_reject_the_new_order_when_the_order_to_cancel_is_unknown_and_the_mode_stops_on_failure() {
    let mut e = engine();
    e.cancel_replace("nobody", bid("new", dec!(99.8)), ReplaceMode::StopOnFailure, t(0));

    let evs = e.advance(t(LATENCY_MS));

    assert_eq!(kinds(&evs, "new"), [&ExecKind::Reject { reason: "cancel-replace: cancel failed: unknown order nobody".into() }]);
}

#[test]
fn should_keep_both_orders_open_and_fillable_until_the_request_arrives() {
    let mut e = resting();
    e.cancel_replace("old", bid("new", dec!(99.8)), ReplaceMode::StopOnFailure, t(20));

    let open: Vec<String> = e.open_orders().into_iter().map(|o| o.req.client_id).collect();
    assert_eq!(open, ["old", "new"], "exposure counts both");
    assert_eq!(status(&e, "new"), OrderStatus::Pending);
    let evs = e.on_market(&sell_print(25, dec!(99.8), dec!(0.4)));
    assert!(matches!(kinds(&evs, "old")[..], [ExecKind::Fill(f)] if f.qty == dec!(0.4)), "{evs:?}");

    let evs = e.advance(t(20 + LATENCY_MS));
    assert_eq!(kinds(&evs, "old"), [&ExecKind::Cancelled { reason: "cancel-replace".into() }]);
    assert_eq!(e.order("old").unwrap().filled_qty, dec!(0.4));
    assert_eq!(status(&e, "new"), OrderStatus::Open);
}

#[test]
fn should_do_nothing_more_when_the_new_client_id_was_used_before() {
    let mut e = resting();

    let evs = e.cancel_replace("old", bid("old", dec!(99.8)), ReplaceMode::AllowFailure, t(20));
    e.advance(t(20 + LATENCY_MS));

    assert!(evs.is_empty());
    assert_eq!(status(&e, "old"), OrderStatus::Open);
}

#[test]
fn should_reject_without_cancelling_when_the_new_order_is_on_another_instrument() {
    let mut e = resting();
    let mut eth = bid("new", dec!(99.8));
    eth.instrument = perp("ETHUSDT");

    let evs = e.cancel_replace("old", eth, ReplaceMode::AllowFailure, t(20));
    e.advance(t(20 + LATENCY_MS));

    assert!(matches!(kinds(&evs, "new")[..], [ExecKind::Reject { reason }] if reason.contains("is not on")), "{evs:?}");
    assert_eq!(status(&e, "old"), OrderStatus::Open);
}

#[test]
fn should_still_cancel_the_old_order_when_the_new_one_is_cancelled_on_its_way() {
    let mut e = resting();
    e.cancel_replace("old", bid("new", dec!(99.8)), ReplaceMode::StopOnFailure, t(20));
    e.cancel("new", t(20));

    let evs = e.advance(t(20 + LATENCY_MS));
    let evs: Vec<ExecEvent> = evs.into_iter().chain(e.advance(t(20 + LATENCY_MS))).collect();

    assert_eq!(kinds(&evs, "new"), [&ExecKind::Cancelled { reason: "cancelled".into() }]);
    assert_eq!(kinds(&evs, "old"), [&ExecKind::Cancelled { reason: "cancelled".into() }]);
    assert_eq!(e.order("old").unwrap().updated_at, t(20 + LATENCY_MS));
    assert!(e.open_orders().is_empty());
}

#[test]
fn should_apply_with_zero_latency_in_the_same_call() {
    let ms = Duration::zero();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees");
    let fees = FeeBook::new(crate::platform::fees::load_dir(&dir).unwrap(), "retail".into());
    let mut e = PaperExecution::new(PaperConfig { order_latency: ms, cancel_latency: ms, retain_terminal: 100 }, fees);
    e.register(instrument(btc()));
    e.on_market(&md(&btc(), 0, MdPayload::Book(book())));
    e.submit(bid("old", dec!(99.9)), t(1));

    let evs = e.cancel_replace("old", bid("new", dec!(99.8)), ReplaceMode::StopOnFailure, t(2));

    assert_eq!(kinds(&evs, "old"), [&ExecKind::Cancelled { reason: "cancel-replace".into() }]);
    assert_eq!(kinds(&evs, "new"), [&ExecKind::Ack]);
}
