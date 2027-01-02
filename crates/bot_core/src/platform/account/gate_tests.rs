//! Every limit of the gate below, exactly at and above its value (F3-07).

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use shared_core::market::{InstrumentId, OrderKind, OrderRequest, Tif};
use shared_core::types::Side::{self, Buy, Sell};

use super::risk::{AtLimit, OpenOrders, OrderWindow, RiskCfg, RiskCode, RiskGate, RiskView};

const MARKET: OrderKind = OrderKind::Market;

fn t(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(1_800_000_000_000 + ms).unwrap()
}

fn id(text: &str) -> InstrumentId {
    text.parse().unwrap()
}

fn limit(price: Decimal) -> OrderKind {
    OrderKind::Limit { price }
}

fn req(side: Side, qty: Decimal, kind: OrderKind) -> OrderRequest {
    OrderRequest {
        client_id: "c".into(),
        instrument: id("binance_usdm:BTCUSDT:perp"),
        side,
        qty,
        kind,
        tif: Tif::Gtc,
        reduce_only: false,
    }
}

fn reduce_only(side: Side, qty: Decimal, kind: OrderKind) -> OrderRequest {
    OrderRequest { reduce_only: true, ..req(side, qty, kind) }
}

/// Reference 100, equity 10,000, `open` resting on the order's side.
fn view(position: Decimal, open: Decimal) -> RiskView {
    RiskView { equity: dec!(10000), reference: Some(dec!(100)), position, open_same_side: open, open_stop_limits: AtLimit::default(), contract_size: dec!(1), locked: false }
}

/// Code of the refusal by a fresh gate, "" if the order passes.
fn check(cfg: &RiskCfg, req: &OrderRequest, v: &RiskView) -> &'static str {
    RiskGate::new(cfg.clone()).check(req, v, t(0)).map_or_else(|r| r.code.as_str(), |()| "")
}

#[test]
fn should_keep_the_refusal_codes_stable() {
    let codes = [
        (RiskCode::OrderRate, "order_rate"),
        (RiskCode::OrderWindow, "order_window"),
        (RiskCode::Locked, "locked"),
        (RiskCode::Instrument, "instrument"),
        (RiskCode::Collar, "collar"),
        (RiskCode::MaxOpenOrders, "max_open_orders"),
        (RiskCode::MaxVenueOrders, "max_venue_orders"),
        (RiskCode::NoReference, "no_reference"),
        (RiskCode::MaxOrder, "max_order"),
        (RiskCode::MaxPosition, "max_position"),
        (RiskCode::Leverage, "leverage"),
    ];
    for (code, text) in codes {
        assert_eq!(code.as_str(), text);
    }
}

#[test]
fn should_leave_every_new_limit_off_for_the_terminal() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/terminal.yaml");
    let file = config::Config::builder().add_source(config::File::from(path)).build().unwrap();
    for cfg in [file.get::<RiskCfg>("risk").unwrap(), RiskCfg::default()] {
        assert!(!cfg.worst_case_position);
        assert_eq!((&cfg.instruments, cfg.max_order_usd, cfg.band_bps), (&None, None, None));
        assert_eq!((cfg.max_open_orders, cfg.max_venue_orders, cfg.order_window), (None, None, None));
        assert_eq!(cfg.max_drawdown_pct, None);
        // Far away, large, many open: what the terminal always allowed.
        assert_eq!(check(&cfg, &req(Buy, dec!(1900), limit(dec!(1))), &view(dec!(0), dec!(0))), "");
        let many = OpenOrders { venue: 10_000, total: 10_000 };
        let gate = RiskGate::new(cfg);
        assert!(gate.check_open_orders(&req(Buy, dec!(1), limit(dec!(99))), &view(dec!(0), dec!(0)), many).is_ok());
    }
}

#[test]
fn should_cap_the_notional_of_one_order() {
    let cfg = RiskCfg { max_order_usd: Some(dec!(1000)), ..RiskCfg::default() };
    let flat = view(dec!(0), dec!(0));
    for (order, want) in [
        (req(Buy, dec!(9.99), MARKET), ""),
        (req(Buy, dec!(10), MARKET), ""),
        (req(Buy, dec!(10.01), MARKET), "max_order"),
        (req(Sell, dec!(10.01), MARKET), "max_order"),
        // Its own price when that is higher, the reference when the price is lower.
        (req(Buy, dec!(10), limit(dec!(100))), ""),
        (req(Buy, dec!(10), limit(dec!(100.1))), "max_order"),
        (req(Buy, dec!(10), limit(dec!(99))), ""),
        (req(Sell, dec!(10.01), limit(dec!(99.5))), "max_order"),
        (req(Buy, dec!(10), OrderKind::StopMarket { trigger: dec!(100) }), ""),
        (req(Buy, dec!(10), OrderKind::StopMarket { trigger: dec!(101) }), "max_order"),
    ] {
        assert_eq!(check(&cfg, &order, &flat), want, "{order:?}");
    }
    let contracts = RiskView { contract_size: dec!(0.1), ..flat };
    assert_eq!(check(&cfg, &req(Buy, dec!(100), MARKET), &contracts), "");
    assert_eq!(check(&cfg, &req(Buy, dec!(100.1), MARKET), &contracts), "max_order");
    // A position built by many orders can be closed by one.
    let long = view(dec!(50), dec!(0));
    assert_eq!(check(&cfg, &req(Sell, dec!(50), MARKET), &long), "");
    assert_eq!(check(&cfg, &reduce_only(Sell, dec!(50), MARKET), &long), "");
}

#[test]
fn should_keep_limit_prices_inside_the_band_on_both_sides() {
    let cfg = RiskCfg { band_bps: Some(dec!(50)), ..RiskCfg::default() };
    let flat = view(dec!(0), dec!(0));
    for side in [Buy, Sell] {
        for (price, want) in [
            (dec!(99.49), "collar"),
            (dec!(99.50), ""),
            (dec!(99.51), ""),
            (dec!(100.49), ""),
            (dec!(100.50), ""),
            (dec!(100.51), "collar"),
        ] {
            assert_eq!(check(&cfg, &req(side, dec!(1), limit(price)), &flat), want, "{side:?} {price}");
        }
    }
    assert_eq!(check(&cfg, &reduce_only(Sell, dec!(1), limit(dec!(150))), &view(dec!(1), dec!(0))), "collar");
    // A protective stop belongs far away.
    assert_eq!(check(&cfg, &req(Sell, dec!(1), OrderKind::StopMarket { trigger: dec!(50) }), &flat), "");
}

#[test]
fn should_collar_only_prices_through_the_reference_without_a_band() {
    let cfg = RiskCfg { collar_bps: dec!(50), ..RiskCfg::default() };
    let flat = view(dec!(0), dec!(0));
    for (side, price, want) in [
        (Buy, dec!(100.49), ""),
        (Buy, dec!(100.50), ""),
        (Buy, dec!(100.51), "collar"),
        (Buy, dec!(50), ""),
        (Sell, dec!(99.51), ""),
        (Sell, dec!(99.50), ""),
        (Sell, dec!(99.49), "collar"),
        (Sell, dec!(150), ""),
    ] {
        assert_eq!(check(&cfg, &req(side, dec!(1), limit(price)), &flat), want, "{side:?} {price}");
    }
}

#[test]
fn should_open_only_whitelisted_instruments() {
    let cfg = RiskCfg { instruments: Some([id("binance_usdm:ETHUSDT:perp")].into()), ..RiskCfg::default() };
    let eth = |r: OrderRequest| OrderRequest { instrument: id("binance_usdm:ETHUSDT:perp"), ..r };
    let same_symbol = |r: OrderRequest| OrderRequest { instrument: id("bybit_linear:ETHUSDT:perp"), ..r };
    let flat = view(dec!(0), dec!(0));
    assert_eq!(check(&cfg, &eth(req(Buy, dec!(1), MARKET)), &flat), "");
    assert_eq!(check(&cfg, &req(Buy, dec!(1), MARKET), &flat), "instrument");
    assert_eq!(check(&cfg, &same_symbol(req(Buy, dec!(1), MARKET)), &flat), "instrument");
    // A position left over from an older config can be closed.
    assert_eq!(check(&cfg, &req(Sell, dec!(1), MARKET), &view(dec!(1), dec!(0))), "");
    let nothing = RiskCfg { instruments: Some([].into()), ..RiskCfg::default() };
    assert_eq!(check(&nothing, &eth(req(Buy, dec!(1), MARKET)), &flat), "instrument");
}

#[test]
fn should_limit_orders_per_second_and_per_window() {
    let cfg = RiskCfg { max_orders_per_sec: 2, order_window: Some(OrderWindow { max_orders: 4, secs: 10 }), ..RiskCfg::default() };
    let mut gate = RiskGate::new(cfg);
    let long = view(dec!(5), dec!(0));
    let buy = req(Buy, dec!(1), MARKET);
    let close = reduce_only(Sell, dec!(5), MARKET);
    let take_profit = reduce_only(Sell, dec!(5), limit(dec!(100.5)));
    for (ms, order, want) in [
        (0, &buy, ""),
        (1, &buy, ""),
        (999, &buy, "order_rate"),
        (999, &close, "order_rate"),
        (1_000, &buy, ""),
        (2_000, &buy, ""),
        // Four in the window, the two refused ones do not count.
        (9_999, &buy, "order_window"),
        (9_999, &take_profit, "order_window"),
        // Closing now always works, and it counts.
        (9_999, &close, ""),
        (10_000, &buy, "order_window"),
        (10_001, &buy, ""),
    ] {
        let got = gate.check(order, &long, t(ms)).map_or_else(|r| r.code.as_str(), |()| "");
        assert_eq!(got, want, "{ms} {order:?}");
    }
}

#[test]
fn should_cap_open_orders_in_total_and_per_venue() {
    let cfg = RiskCfg { max_open_orders: Some(5), max_venue_orders: Some(3), ..RiskCfg::default() };
    let gate = RiskGate::new(cfg);
    let long = view(dec!(5), dec!(0));
    let code = |order: &OrderRequest, venue: usize, total: usize| {
        gate.check_open_orders(order, &long, OpenOrders { venue, total }).map_or_else(|r| r.code.as_str(), |()| "")
    };
    let bid = req(Buy, dec!(1), limit(dec!(99)));
    // Counts are without the new order: it becomes the 3rd / 5th.
    for (venue, total, want) in [
        (1, 3, ""),
        (2, 4, ""),
        (3, 4, "max_venue_orders"),
        (4, 4, "max_venue_orders"),
        (0, 5, "max_open_orders"),
        (0, 6, "max_open_orders"),
    ] {
        assert_eq!(code(&bid, venue, total), want, "{venue} {total}");
    }
    assert_eq!(code(&reduce_only(Sell, dec!(1), limit(dec!(101))), 5, 5), "max_open_orders", "it would rest");
    assert_eq!(code(&reduce_only(Sell, dec!(5), MARKET), 5, 5), "");
    assert_eq!(code(&OrderRequest { tif: Tif::Ioc, ..req(Sell, dec!(5), limit(dec!(100))) }, 5, 5), "");
    assert_eq!(code(&req(Buy, dec!(1), MARKET), 5, 5), "max_open_orders", "it opens");
}

#[test]
fn should_count_the_worst_case_towards_the_position_limit() {
    let cfg = RiskCfg { max_position_usd: dec!(1000), worst_case_position: true, ..RiskCfg::default() };
    let sides = [(Buy, dec!(1)), (Sell, dec!(-1))];
    // Position is in the direction of the order: > 0 grows, < 0 is opposite.
    for (position, open, qty, want) in [
        (dec!(0), dec!(0), dec!(9.99), ""),
        (dec!(0), dec!(4), dec!(6), ""),
        (dec!(0), dec!(4), dec!(6.01), "max_position"),
        (dec!(3), dec!(4), dec!(3), ""),
        (dec!(3), dec!(4), dec!(3.01), "max_position"),
        // Reduces even if all resting orders fill.
        (dec!(-5), dec!(3), dec!(2), ""),
        // May flip: the opposite position gives no extra room.
        (dec!(-5), dec!(8), dec!(2), ""),
        (dec!(-5), dec!(8), dec!(2.01), "max_position"),
        // Over the limit (the price moved): closing passes, flipping does not.
        (dec!(-20), dec!(0), dec!(20), ""),
        (dec!(-20), dec!(0), dec!(20.01), "max_position"),
        (dec!(20), dec!(0), dec!(0.01), "max_position"),
    ] {
        for (side, sign) in sides {
            let got = check(&cfg, &req(side, qty, MARKET), &view(position * sign, open));
            assert_eq!(got, want, "{side:?} position {position} open {open} qty {qty}");
        }
    }
    let contracts = RiskView { contract_size: dec!(0.1), ..view(dec!(0), dec!(40)) };
    assert_eq!(check(&cfg, &req(Buy, dec!(60), MARKET), &contracts), "");
    assert_eq!(check(&cfg, &req(Buy, dec!(60.1), MARKET), &contracts), "max_position");
}

#[test]
fn should_not_let_resting_orders_flip_a_locked_account() {
    let cfg = RiskCfg { worst_case_position: true, ..RiskCfg::default() };
    let v = RiskView { locked: true, ..view(dec!(5), dec!(3)) };
    assert_eq!(check(&cfg, &req(Sell, dec!(2), MARKET), &v), "");
    assert_eq!(check(&cfg, &req(Sell, dec!(2.01), MARKET), &v), "locked");
    assert_eq!(check(&cfg, &reduce_only(Sell, dec!(5), MARKET), &v), "");
    assert_eq!(check(&cfg, &req(Buy, dec!(0.01), MARKET), &v), "locked");
}

#[test]
fn should_keep_the_position_rule_of_the_terminal_when_the_worst_case_is_off() {
    let cfg = RiskCfg { max_position_usd: dec!(1000), ..RiskCfg::default() };
    for (position, open, qty, want) in [
        (dec!(0), dec!(4), dec!(6), ""),
        (dec!(0), dec!(4), dec!(6.01), "max_position"),
        (dec!(-5), dec!(8), dec!(7), ""),
        (dec!(-5), dec!(8), dec!(7.01), "max_position"),
        (dec!(-5), dec!(80), dec!(5), ""),
    ] {
        assert_eq!(check(&cfg, &req(Buy, qty, MARKET), &view(position, open)), want, "{position} {open} {qty}");
    }
}

#[test]
fn should_cap_leverage_at_the_equity() {
    let v = RiskView { equity: dec!(100), ..view(dec!(0), dec!(0)) };
    for worst_case_position in [false, true] {
        let cfg = RiskCfg { leverage_major: dec!(3), worst_case_position, ..RiskCfg::default() };
        for (qty, want) in [(dec!(2.99), ""), (dec!(3), ""), (dec!(3.01), "leverage")] {
            assert_eq!(check(&cfg, &req(Sell, qty, MARKET), &v), want, "{qty}");
        }
        let broke = RiskView { equity: dec!(-5), ..v };
        assert_eq!(check(&cfg, &req(Buy, dec!(0.01), MARKET), &broke), "leverage");
    }
}

#[test]
fn should_refuse_to_open_without_a_reference_price() {
    let v = RiskView { reference: None, ..view(dec!(1), dec!(0)) };
    let cfg = RiskCfg { max_order_usd: Some(dec!(1000)), band_bps: Some(dec!(50)), ..RiskCfg::default() };
    for cfg in [cfg, RiskCfg::default()] {
        assert_eq!(check(&cfg, &req(Buy, dec!(1), limit(dec!(1))), &v), "no_reference");
        assert_eq!(check(&cfg, &req(Sell, dec!(1), MARKET), &v), "");
    }
}

// --- TERM-03: fill-or-kill and stop-limit ---

fn stop_limit(trigger: Decimal, price: Decimal) -> OrderKind {
    OrderKind::StopLimit { trigger, price }
}

#[test]
fn should_count_a_stop_limit_at_its_limit_price() {
    let cfg = RiskCfg { max_position_usd: dec!(1100), leverage_major: dec!(1000), ..RiskCfg::default() };
    let flat = view(dec!(0), dec!(0));
    // Reference 100: 10 at 110 are 1100, one lot more is above the limit.
    assert_eq!(check(&cfg, &req(Buy, dec!(10), stop_limit(dec!(110), dec!(110))), &flat), "");
    assert_eq!(check(&cfg, &req(Buy, dec!(10.001), stop_limit(dec!(110), dec!(110))), &flat), "max_position");
    // A stop-market order of the same size still counts at the reference.
    assert_eq!(check(&cfg, &req(Buy, dec!(11), OrderKind::StopMarket { trigger: dec!(110) }), &flat), "");
    // A sell below the market counts at its own, lower price.
    assert_eq!(check(&cfg, &req(Sell, dec!(12.2), stop_limit(dec!(90), dec!(90))), &flat), "");
    assert_eq!(check(&cfg, &req(Sell, dec!(12.3), stop_limit(dec!(90), dec!(90))), &flat), "max_position");
    // Leverage: 100x of 10 is 1000.
    let poor = RiskView { equity: dec!(10), ..flat };
    let cfg = RiskCfg { leverage_major: dec!(100), ..cfg };
    assert_eq!(check(&cfg, &req(Buy, dec!(9), stop_limit(dec!(110), dec!(110))), &poor), "");
    assert_eq!(check(&cfg, &req(Buy, dec!(9.1), stop_limit(dec!(110), dec!(110))), &poor), "leverage");
    // One order.
    let cfg = RiskCfg { max_order_usd: Some(dec!(550)), ..RiskCfg::default() };
    assert_eq!(check(&cfg, &req(Buy, dec!(5), stop_limit(dec!(110), dec!(110))), &flat), "");
    assert_eq!(check(&cfg, &req(Buy, dec!(5.1), stop_limit(dec!(110), dec!(110))), &flat), "max_order");
}

#[test]
fn should_measure_the_collar_of_a_stop_limit_from_its_trigger() {
    let cfg = RiskCfg::default();
    let v = view(dec!(0), dec!(0));
    // 1 % through the trigger, however far the trigger is from the price.
    assert_eq!(check(&cfg, &req(Buy, dec!(1), stop_limit(dec!(200), dec!(202))), &v), "");
    assert_eq!(check(&cfg, &req(Buy, dec!(1), stop_limit(dec!(200), dec!(202.1))), &v), "collar");
    assert_eq!(check(&cfg, &req(Sell, dec!(1), stop_limit(dec!(50), dec!(49.5))), &v), "");
    assert_eq!(check(&cfg, &req(Sell, dec!(1), stop_limit(dec!(50), dec!(49.4))), &v), "collar");
}

#[test]
fn should_let_a_closing_fok_order_pass_full_order_books_but_not_a_stop_limit() {
    let gate = RiskGate::new(RiskCfg { max_open_orders: Some(1), ..RiskCfg::default() });
    let (v, full) = (view(dec!(5), dec!(0)), OpenOrders { venue: 1, total: 1 });
    let passes = |tif, kind| gate.check_open_orders(&OrderRequest { tif, ..reduce_only(Sell, dec!(1), kind) }, &v, full).is_ok();
    assert!(passes(Tif::Fok, limit(dec!(100))), "it never rests");
    for tif in [Tif::Gtc, Tif::Ioc, Tif::Fok] {
        assert!(!passes(tif, stop_limit(dec!(99), dec!(98.9))), "{tif:?}: it rests until the trigger");
    }
}
