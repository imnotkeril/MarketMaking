//! MM-Q1: queue position of a resting limit order under both queue models.
//!
//! `CancelsBehind` (default) is the model every earlier run used: a shrinking
//! displayed size moves us up only once it is below our queue ahead (every
//! cancel is assumed to be behind us). `ProRata` moves us up by the share of
//! each cancel that our queue ahead is of the level. Both put an order that
//! creates a level first and an order that joins a level behind its displayed
//! size; trades at our price eat the queue ahead first in both.

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use shared_core::fees::Role;
use shared_core::market::{
    BookSnapshot, ExecEvent, ExecKind, Execution, FillInfo, Instrument, InstrumentId, InstrumentStatus, Kind, MdEvent, MdPayload,
    OrderKind, OrderRequest, Tif, TradePrint, VenueId,
};
use shared_core::types::{Level, Side};

use super::{FeeBook, ImpactModel, PaperConfig, PaperExecution, QueueModel, ReplaceMode};

const LATENCY_MS: i64 = 10;

fn t(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(1_800_000_000_000 + ms).unwrap()
}

fn btc() -> InstrumentId {
    InstrumentId::new(VenueId::new("binance_usdm").unwrap(), "BTCUSDT", Kind::Perp).unwrap()
}

/// Order and cancel latency 10 ms; book 100.0 (2) / 99.9 (5) x 100.2 (1) / 100.3 (3): one empty tick (100.1) inside.
fn engine(queue: QueueModel) -> PaperExecution {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/fees");
    let fees = FeeBook::new(crate::platform::fees::load_dir(&dir).unwrap(), "retail".into());
    let ms = Duration::milliseconds(LATENCY_MS);
    let mut e = PaperExecution::new(PaperConfig { order_latency: ms, cancel_latency: ms, retain_terminal: 100 }, fees).with_queue_model(queue);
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
    e.on_market(&book(0, dec!(2)));
    e
}

/// The standard book with `size` displayed at the 100.0 bid.
fn book(ms: i64, size: Decimal) -> MdEvent {
    book_with(ms, &[(dec!(100.0), size), (dec!(99.9), dec!(5))])
}

fn book_with(ms: i64, bids: &[(Decimal, Decimal)]) -> MdEvent {
    let payload = MdPayload::Book(BookSnapshot {
        bids: bids.iter().map(|(p, s)| Level::new(*p, *s)).collect(),
        asks: vec![Level::new(dec!(100.2), dec!(1)), Level::new(dec!(100.3), dec!(3))],
        sequence: None,
    });
    MdEvent { instrument: btc(), ts_exchange: t(ms), ts_local: t(ms), payload }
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

fn ahead(e: &PaperExecution, id: &str) -> Option<Decimal> {
    e.order(id).unwrap().queue_ahead
}

/// `b` resting at `price` since t(10).
fn resting(queue: QueueModel, price: Decimal) -> PaperExecution {
    let mut e = engine(queue);
    e.submit(bid("b", price), t(0));
    e.advance(t(LATENCY_MS));
    e
}

const BOTH: [QueueModel; 2] = [QueueModel::CancelsBehind, QueueModel::ProRata];

#[test]
fn should_default_to_cancels_behind() {
    assert_eq!(QueueModel::default(), QueueModel::CancelsBehind);
}

#[test]
fn should_be_first_at_a_level_it_creates_and_fill_on_the_first_trade_there() {
    for q in BOTH {
        let mut e = resting(q, dec!(100.1));
        assert_eq!(ahead(&e, "b"), Some(Decimal::ZERO), "{q:?}: new level, nobody ahead");
        // Others join behind us, then some of them cancel: we stay first.
        e.on_market(&book_with(20, &[(dec!(100.1), dec!(4)), (dec!(100.0), dec!(2))]));
        e.on_market(&book_with(30, &[(dec!(100.1), dec!(1)), (dec!(100.0), dec!(2))]));
        assert_eq!(ahead(&e, "b"), Some(Decimal::ZERO), "{q:?}");
        let f = fills(&e.on_market(&sell_print(40, dec!(100.1), dec!(0.4))));
        assert_eq!(f.len(), 1, "{q:?}: the first print at our price fills us");
        assert_eq!((f[0].qty, f[0].role), (dec!(0.4), Role::Maker));
    }
}

#[test]
fn should_queue_behind_a_level_someone_else_created_before_our_order_arrived() {
    for q in BOTH {
        let mut e = engine(q);
        e.submit(bid("b", dec!(100.1)), t(0));
        // The level appears with 0.7 before our order reaches the venue at t(10).
        e.on_market(&book_with(5, &[(dec!(100.1), dec!(0.7)), (dec!(100.0), dec!(2))]));
        e.advance(t(LATENCY_MS));
        assert_eq!(ahead(&e, "b"), Some(dec!(0.7)), "{q:?}");
    }
}

#[test]
fn should_join_an_existing_level_behind_its_displayed_size_and_fill_after_it_trades() {
    for q in BOTH {
        let mut e = resting(q, dec!(100.0));
        assert_eq!(ahead(&e, "b"), Some(dec!(2)), "{q:?}");
        assert!(fills(&e.on_market(&sell_print(20, dec!(100.0), dec!(1.5)))).is_empty(), "{q:?}");
        // The book then shows the trade; that is no cancel, the queue ahead stays.
        e.on_market(&book(21, dec!(0.5)));
        assert_eq!(ahead(&e, "b"), Some(dec!(0.5)), "{q:?}");
        assert!(fills(&e.on_market(&sell_print(30, dec!(100.0), dec!(0.5)))).is_empty(), "{q:?}: exactly N traded, not yet us");
        let f = fills(&e.on_market(&sell_print(40, dec!(100.0), dec!(0.3))));
        assert_eq!(f.iter().map(|f| f.qty).sum::<Decimal>(), dec!(0.3), "{q:?}");
    }
}

#[test]
fn should_fill_after_the_queue_ahead_cancelled_when_nobody_is_behind() {
    for q in BOTH {
        let mut e = resting(q, dec!(100.0));
        e.on_market(&book(20, dec!(1.2)));
        e.on_market(&book(30, dec!(0)));
        assert_eq!(ahead(&e, "b"), Some(Decimal::ZERO), "{q:?}: everyone ahead cancelled");
        assert_eq!(fills(&e.on_market(&sell_print(40, dec!(100.0), dec!(0.2))))[0].qty, dec!(0.2), "{q:?}");
    }
}

#[test]
fn should_move_up_by_our_share_of_cancels_only_with_pro_rata() {
    // 2 ahead of us, then 3 join behind (5 shown), then 2 cancel (3 shown).
    let run = |q| {
        let mut e = resting(q, dec!(100.0));
        e.on_market(&book(20, dec!(5)));
        e.on_market(&book(30, dec!(3)));
        ahead(&e, "b").unwrap()
    };
    assert_eq!(run(QueueModel::CancelsBehind), dec!(2), "every cancel assumed behind us");
    assert_eq!(run(QueueModel::ProRata), dec!(1.2), "2 x 2/5 of the cancels were ahead");
}

#[test]
fn should_count_only_the_size_not_traded_as_cancelled() {
    // 2 ahead, 3 behind; a 1 lot print eats ahead (1 left), the book then shows 5 - 1 - 2 = 2: 2 cancelled of 4.
    let mut e = resting(QueueModel::ProRata, dec!(100.0));
    e.on_market(&book(20, dec!(5)));
    e.on_market(&sell_print(25, dec!(100.0), dec!(1)));
    assert_eq!(ahead(&e, "b"), Some(dec!(1)));
    e.on_market(&book(30, dec!(2)));
    assert_eq!(ahead(&e, "b"), Some(dec!(0.5)), "2 x 1/4 of the cancels were ahead");
}

#[test]
fn should_never_have_more_ahead_than_is_shown() {
    let mut e = resting(QueueModel::ProRata, dec!(100.0));
    e.on_market(&book(20, dec!(0.3)));
    assert_eq!(ahead(&e, "b"), Some(dec!(0.3)));
}

#[test]
fn should_lose_priority_on_cancel_replace_also_at_the_same_price() {
    for q in BOTH {
        let mut e = resting(q, dec!(100.1));
        assert_eq!(ahead(&e, "b"), Some(Decimal::ZERO));
        // 3 join behind us; a cancel-replace at the same price is a new order (Binance order.cancelReplace).
        e.on_market(&book_with(20, &[(dec!(100.1), dec!(3)), (dec!(100.0), dec!(2))]));
        e.cancel_replace("b", bid("same", dec!(100.1)), ReplaceMode::StopOnFailure, t(30));
        e.advance(t(30 + LATENCY_MS));
        assert_eq!(ahead(&e, "same"), Some(dec!(3)), "{q:?}: back of the level");
        // A price change gives the priority of the new level: behind its displayed size.
        e.cancel_replace("same", bid("moved", dec!(100.0)), ReplaceMode::StopOnFailure, t(50));
        e.advance(t(50 + LATENCY_MS));
        assert_eq!(ahead(&e, "moved"), Some(dec!(2)), "{q:?}: behind the 100.0 level");
    }
}

/// BIG-03: own impact prices a maker fill worse by the print law (fill size) plus the resting law (order size), and
/// nothing changes for a venue without a model.
#[test]
fn should_price_a_maker_fill_worse_by_the_impact_model_of_its_venue_only() {
    // a = 1 bps at $100 (the fill: 0.4 x 100.1 = $40.04), d = 1, rest = 2 bps at $100 (the order: 1 x 100.1 = $100.1).
    let m = ImpactModel { a_bps: dec!(1), d: dec!(1), ref_usd: dec!(100), rest_bps: dec!(2) };
    let want_bps = dec!(0.4004) + dec!(2.002);
    assert_eq!(m.bps(dec!(40.04), dec!(100.1), Role::Maker), want_bps);
    assert_eq!(m.bps(dec!(40.04), dec!(100.1), Role::Taker), dec!(0.4004), "a taker shows no resting size");
    let fill = |impact: Option<ImpactModel>, venue: &str| {
        let mut e = engine(QueueModel::CancelsBehind);
        if let Some(m) = impact {
            e = e.with_impact(VenueId::new(venue).unwrap(), m);
        }
        e.submit(bid("b", dec!(100.1)), t(0));
        e.advance(t(LATENCY_MS));
        let f = fills(&e.on_market(&sell_print(40, dec!(100.1), dec!(0.4))));
        assert_eq!(f.len(), 1);
        (f[0].price, e.position(&btc()).qty)
    };
    assert_eq!(fill(None, "binance_usdm").0, dec!(100.1), "no model: the recorded price");
    assert_eq!(fill(Some(m), "bybit_linear").0, dec!(100.1), "a model of another venue does nothing here");
    let (px, qty) = fill(Some(m), "binance_usdm");
    assert_eq!(px, dec!(100.1) + dec!(100.1) * want_bps / dec!(10000), "a buy pays more");
    assert_eq!(qty, dec!(0.4), "impact changes the price, never the quantity");
}
