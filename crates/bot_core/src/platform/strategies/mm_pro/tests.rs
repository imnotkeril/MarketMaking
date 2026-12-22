//! `mm_pro` inside a real [`InstanceCore`] (risk gate, paper engine), each
//! part against `mm` on the same scripted market.

use std::collections::BTreeSet;

use rust_decimal_macros::dec;
use shared_core::market::{Bbo, Execution, Instrument, OrderRequest, TradePrint};
use shared_core::types::Level;

use super::*;
use crate::platform::runtime::core::{build_account, Input, InputKind, InstanceCore, RecordKind, StepOut};
use crate::platform::runtime::testkit::{self, drive, input, schedules, t};
use crate::platform::strategies::registry;

const BINANCE: &str = "binance_spot:ETHUSDT:spot";
const KRAKEN: &str = "kraken_spot:ETH/USDT:spot";
const PERP: &str = "binance_usdm:ETHUSDT:perp";

fn id(s: &str) -> InstrumentId {
    s.parse().unwrap()
}

fn cfg(strategy: &str, ids: &[&str], params: &str) -> InstanceCfg {
    let venues: BTreeSet<_> = ids.iter().map(|i| i.split(':').next().unwrap()).collect();
    let per_venue = |v: &str| venues.iter().map(|n| format!("{n}: {v}")).collect::<Vec<_>>().join(", ");
    InstanceCfg::from_yaml(&format!(
        "id: t\nstrategy: {strategy}\ninstruments: {ids:?}\nfee_tier: {{ {} }}\nlatency: {{ {} }}\n\
         limits: {{ max_open_orders: 40, max_venue_orders: 20 }}\nparams: {{ regime_source: recorded, {params} }}\n",
        per_venue("retail"),
        per_venue("{ order_ms: 0, cancel_ms: 0 }"),
    ))
    .unwrap()
}

fn meta(s: &str) -> Instrument {
    let (tick, lot) = if s == KRAKEN { (dec!(0.1), dec!(0.01)) } else { (dec!(0.01), dec!(0.0001)) };
    Instrument { id: id(s), base: "ETH".into(), tick_size: tick, lot_size: lot, funding_interval_h: None, ..testkit::instrument() }
}

fn start(cfg: &InstanceCfg) -> InstanceCore {
    let catalog: Vec<_> = cfg.instruments.iter().map(|i| meta(&i.to_string())).collect();
    let account = build_account(cfg, &catalog, schedules(), t(0)).unwrap();
    let mut core = InstanceCore::new(cfg, account, registry::build(cfg).unwrap(), 1, t(0)).unwrap();
    drive(&mut core, input(0, InputKind::Start { warmup: false }));
    core
}

fn event(ms: i64, on: &str, payload: MdPayload) -> Input {
    input(ms, InputKind::Market(MdEvent { instrument: id(on), ts_exchange: t(ms), ts_local: t(ms), payload }))
}

/// Book around `mid`, 0.08 wide, `bid` / `ask` size on the touch.
fn book_sized(ms: i64, on: &str, mid: Decimal, bid: Decimal, ask: Decimal) -> Input {
    let side = |sign: Decimal, touch: Decimal| vec![Level::new(mid + sign * dec!(0.04), touch), Level::new(mid + sign * dec!(1), dec!(5.1234))];
    event(ms, on, MdPayload::Book(BookSnapshot { bids: side(dec!(-1), bid), asks: side(dec!(1), ask), sequence: None }))
}

fn print(ms: i64, on: &str, price: Decimal, aggressor: Side) -> Input {
    event(ms, on, MdPayload::Trade(TradePrint { price, qty: dec!(100), aggressor, trade_id: ms.to_string() }))
}

fn cycle_sized(core: &mut InstanceCore, ms: i64, on: &[&str], mid: Decimal, sizes: (Decimal, Decimal)) -> StepOut {
    for i in on {
        drive(core, book_sized(ms - 10, i, mid, sizes.0, sizes.1));
    }
    drive(core, input(ms, InputKind::Tick))
}

fn cycle(core: &mut InstanceCore, ms: i64, on: &[&str], mid: Decimal) -> StepOut {
    cycle_sized(core, ms, on, mid, (dec!(5.1234), dec!(5.1234)))
}

fn limit_of(o: &OrderRequest) -> Decimal {
    match o.kind {
        OrderKind::Limit { price } => price,
        _ => Decimal::ZERO,
    }
}

/// Open orders as (instrument, side, price, qty), sorted.
fn book_of(core: &InstanceCore) -> Vec<(String, Side, Decimal, Decimal)> {
    let mut v: Vec<_> = core.account().exec().open_orders().iter().map(|o| (o.req.instrument.to_string(), o.req.side, limit_of(&o.req), o.remaining())).collect();
    v.sort_by(|a, b| (&a.0, a.1 as u8, a.2).cmp(&(&b.0, b.1 as u8, b.2)));
    v
}

fn ids_of(core: &InstanceCore) -> BTreeSet<String> {
    core.account().exec().open_orders().iter().map(|o| o.req.client_id.clone()).collect()
}

/// The same market for both strategies; returns the open orders after each step.
fn script(core: &mut InstanceCore) -> Vec<Vec<(String, Side, Decimal, Decimal)>> {
    let on = [BINANCE, KRAKEN];
    let mut seen = Vec::new();
    cycle(core, 500, &on, dec!(2000.05));
    seen.push(book_of(core));
    drive(core, print(600, BINANCE, dec!(1995), Side::Sell));
    seen.push(book_of(core));
    for (ms, mid) in [(1_000, dec!(2000.05)), (1_500, dec!(2001.65)), (2_000, dec!(1998.35)), (31_000, dec!(1998.35)), (31_500, dec!(1998.35))] {
        cycle(core, ms, &on, mid);
        seen.push(book_of(core));
    }
    seen
}

#[test]
fn should_send_what_mm_sends_with_every_part_off() {
    let mut mm = start(&cfg("mm", &[BINANCE, KRAKEN], ""));
    let mut pro = start(&cfg("mm_pro", &[BINANCE, KRAKEN], ""));
    assert_eq!(script(&mut pro), script(&mut mm));
    assert_eq!(pro.snapshot().unwrap()["net"], mm.snapshot().unwrap()["net"]);
}

#[test]
fn should_rest_ladder_levels_behind_each_quote() {
    let mut c = start(&cfg("mm_pro", &[BINANCE], "ladder_levels: 3, ladder_step_bps: \"10\", ladder_size_mult: \"1.5\""));
    let out = cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    assert!(out.refused.is_empty(), "{:?}", out.refused);
    // Engine quote 1999.04 / 2001.06 x 0.2499, then 10 and 20 bps further, 1.5 times the size.
    let fine = vec![
        (BINANCE.to_owned(), Side::Buy, dec!(1995.04), dec!(0.3748)),
        (BINANCE.to_owned(), Side::Buy, dec!(1997.04), dec!(0.3748)),
        (BINANCE.to_owned(), Side::Buy, dec!(1999.04), dec!(0.2499)),
        (BINANCE.to_owned(), Side::Sell, dec!(2001.06), dec!(0.2499)),
        (BINANCE.to_owned(), Side::Sell, dec!(2003.07), dec!(0.3748)),
        (BINANCE.to_owned(), Side::Sell, dec!(2005.07), dec!(0.3748)),
    ];
    assert_eq!(book_of(&c), fine);
}

#[test]
fn should_send_only_the_ladder_levels_that_fit_the_position_cap() {
    // 0.25 + 2 x 0.375 ETH a side at 2000 is 2000 USD: over a 1500 USD cap, so the last level stays home.
    let mut cfg = cfg("mm_pro", &[BINANCE], "ladder_levels: 3, ladder_step_bps: \"10\", ladder_size_mult: \"1.5\"");
    cfg.limits.max_position_usd = dec!(1500);
    let mut c = start(&cfg);
    let out = cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    assert!(out.refused.is_empty(), "{:?}", out.refused);
    assert_eq!(book_of(&c).len(), 4);
    assert_eq!(c.snapshot().unwrap()["counters"]["ladder_skipped"], json!(2));
}

#[test]
fn should_not_take_a_ladder_fill_for_a_hit_of_the_quote() {
    let mut c = start(&cfg("mm_pro", &[BINANCE], "ladder_levels: 2, ladder_step_bps: \"10\""));
    cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    // A print at 1997 fills the bid at 1999.04 and the level at 1997.04 behind it.
    drive(&mut c, print(600, BINANCE, dec!(1997), Side::Sell));
    assert_eq!(c.snapshot().unwrap()["net"], json!("0.4998"));
    let out = cycle(&mut c, 1_000, &[BINANCE], dec!(2000.05));
    let bids = out.intents.iter().filter(|o| o.side == Side::Buy).count();
    assert!(bids <= 2, "one quote and its level at most: {out:?}");
}

#[test]
fn should_keep_the_queue_place_where_mm_sends_again() {
    let on = [BINANCE];
    let run = |strategy: &str, params: &str| {
        let mut c = start(&cfg(strategy, &on, params));
        cycle(&mut c, 500, &on, dec!(2000.05));
        let first = ids_of(&c);
        // Past max_quote_life_ms (30 s) the engine re-sends at the same prices.
        let sent: usize = (1_000..=31_500).step_by(500).map(|ms| cycle(&mut c, ms, &on, dec!(2000.05)).intents.len()).sum();
        (first, ids_of(&c), sent, book_of(&c))
    };
    let (mm_before, mm_after, mm_sent, mm_book) = run("mm", "");
    let (pro_before, pro_after, pro_sent, pro_book) = run("mm_pro", "keep_queue: true");
    assert_eq!(mm_sent, 2);
    assert!(mm_before.is_disjoint(&mm_after), "mm sends new orders");
    assert_eq!(pro_sent, 0);
    assert_eq!(pro_before, pro_after, "the same orders rest");
    assert_eq!(pro_book, mm_book, "at the same prices");
}

#[test]
fn should_replace_a_kept_order_once_the_price_leaves_the_band() {
    let on = [BINANCE];
    let mut c = start(&cfg("mm_pro", &on, "keep_queue: true, keep_band_bps: \"1\""));
    cycle(&mut c, 500, &on, dec!(2000.05));
    let first = ids_of(&c);
    let out = cycle(&mut c, 1_000, &on, dec!(2001.65)); // 8 bps: both sides move
    assert_eq!(out.intents.len(), 2);
    assert!(first.is_disjoint(&ids_of(&c)));
    assert_eq!(ids_of(&c).len(), 2);
}

#[test]
fn should_pull_the_ask_on_buying_flow_and_quote_it_again_later() {
    let on = [BINANCE];
    let mut c = start(&cfg("mm_pro", &on, "tox_pull: true, tox_flow_usd: \"100000\", tox_hold_ms: 2000"));
    cycle(&mut c, 500, &on, dec!(2000.05));
    // 100 ETH bought between our quotes: 200,005 USD of buying, no fill.
    drive(&mut c, print(600, BINANCE, dec!(2000.05), Side::Buy));
    let sides: Vec<Side> = book_of(&c).iter().map(|o| o.1).collect();
    assert_eq!(sides, [Side::Buy], "the ask is pulled");
    assert_eq!(c.snapshot().unwrap()["counters"]["pulls"], json!([0, 1]));
    let out = cycle(&mut c, 1_000, &on, dec!(2000.05));
    assert!(out.intents.iter().all(|o| o.side == Side::Buy), "held: {out:?}");
    let mut back = false;
    for ms in (1_500..=8_000).step_by(500) {
        cycle(&mut c, ms, &on, dec!(2000.05));
        back |= book_of(&c).iter().any(|o| o.1 == Side::Sell);
    }
    assert!(back, "the ask is quoted again after the hold");
}

#[test]
fn should_pull_a_side_after_a_burst_of_own_fills() {
    let on = [BINANCE];
    let mut c = start(&cfg("mm_pro", &on, "tox_pull: true, tox_flow_usd: \"0\", tox_fill_burst: 1, tox_hold_ms: 5000"));
    cycle(&mut c, 500, &on, dec!(2000.05));
    drive(&mut c, print(600, BINANCE, dec!(1995), Side::Sell));
    assert_eq!(c.snapshot().unwrap()["counters"]["pulls"], json!([1, 0]));
    let out = cycle(&mut c, 1_000, &on, dec!(2000.05));
    assert!(out.intents.iter().all(|o| o.side == Side::Sell), "no new bid while pulled: {out:?}");
}

#[test]
fn should_shift_quotes_toward_the_heavy_side() {
    let on = [BINANCE];
    let quotes = |strategy: &str, params: &str| {
        let mut c = start(&cfg(strategy, &on, params));
        let out = cycle_sized(&mut c, 500, &on, dec!(2000.05), (dec!(15.1234), dec!(5.1234)));
        out.intents.iter().map(|o| (o.side, limit_of(o), o.qty)).collect::<Vec<_>>()
    };
    let mm = quotes("mm", "");
    let pro = quotes("mm_pro", "imb_enabled: true, imb_levels: 1, imb_shift_bps: \"3\", imb_size_mult: \"0.5\"");
    assert_eq!(mm, [(Side::Buy, dec!(1999.04), dec!(0.2499)), (Side::Sell, dec!(2001.06), dec!(0.2499))]);
    let (bid, ask) = (pro[0], pro[1]);
    assert!(bid.1 > mm[0].1 && ask.1 > mm[1].1, "both quotes move up: {pro:?}");
    assert!(bid.2 > mm[0].2 && ask.2 < mm[1].2, "the bid grows, the ask shrinks: {pro:?}");
}

#[test]
fn should_hedge_the_spot_inventory_on_the_perp() {
    let ids = [BINANCE, PERP];
    let mut c = start(&cfg("mm_pro", &ids, "hedge_enabled: true, hedge_band_usd: \"100\""));
    drive(&mut c, book_sized(400, PERP, dec!(2000.55), dec!(5.1234), dec!(5.1234)));
    cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    assert!(book_of(&c).iter().all(|o| o.0 == BINANCE), "nothing on the perp while flat");
    drive(&mut c, print(600, BINANCE, dec!(1995), Side::Sell)); // long 0.2499 ETH ~ 500 USD
    drive(&mut c, book_sized(990, PERP, dec!(2000.55), dec!(5.1234), dec!(5.1234)));
    let out = cycle(&mut c, 1_000, &[BINANCE], dec!(2000.05));
    let hedge: Vec<_> = out.intents.iter().filter(|o| o.instrument == id(PERP)).collect();
    assert_eq!(hedge.len(), 1, "{out:?}");
    assert_eq!((hedge[0].side, hedge[0].qty, hedge[0].kind), (Side::Sell, dec!(0.2499), OrderKind::Market));
    let snap = c.snapshot().unwrap();
    assert_eq!((snap["net"].clone(), snap["hedge"].clone()), (json!("0.2499"), json!("-0.2499")));
    // Residual zero: nothing more.
    let out = cycle(&mut c, 1_500, &[BINANCE], dec!(2000.05));
    assert!(out.intents.iter().all(|o| o.instrument != id(PERP)));
}

#[test]
fn should_refuse_a_perp_without_hedge_and_a_hedge_without_perp() {
    let err = |c: &InstanceCfg| registry::build(c).err().expect("refused").field;
    assert_eq!(err(&cfg("mm_pro", &[BINANCE, PERP], "")), "instruments");
    assert_eq!(err(&cfg("mm_pro", &[BINANCE], "hedge_enabled: true")), "instruments");
    let other = "binance_usdm:BTCUSDT:perp";
    assert_eq!(err(&cfg("mm_pro", &[BINANCE, other], "hedge_enabled: true")), "instruments");
}

#[test]
fn should_quote_a_lone_perp_like_a_spot_market() {
    let mut c = start(&cfg("mm_pro", &[PERP], ""));
    let out = cycle(&mut c, 500, &[PERP], dec!(2000.05));
    assert!(out.refused.is_empty(), "{:?}", out.refused);
    // Same prices and sizes as the spot case of should_rest_ladder_levels_behind_each_quote, on the perp's instrument.
    assert_eq!(
        book_of(&c),
        [(PERP.to_owned(), Side::Buy, dec!(1999.04), dec!(0.2499)), (PERP.to_owned(), Side::Sell, dec!(2001.06), dec!(0.2499))]
    );
    let subs = registry::build(&cfg("mm_pro", &[PERP], "")).unwrap().subscriptions();
    assert_eq!(subs.len(), 1, "no separate hedge subscription");
    assert_eq!(subs[0].instruments, [id(PERP)]);
    // A print through the bid fills it: the position is on the perp, long.
    drive(&mut c, print(600, PERP, dec!(1995), Side::Sell));
    assert_eq!(c.snapshot().unwrap()["net"], json!("0.2499"));
}

#[test]
fn should_quote_a_lone_mexc_spot_book_and_refuse_it_next_to_others() {
    const MEXC: &str = "mexc_spot:ETHUSDT:spot";
    let mut c = start(&cfg("mm_pro", &[MEXC], ""));
    let out = cycle(&mut c, 500, &[MEXC], dec!(2000.05));
    assert!(out.refused.is_empty(), "{:?}", out.refused);
    assert_eq!(
        book_of(&c),
        [(MEXC.to_owned(), Side::Buy, dec!(1999.04), dec!(0.2499)), (MEXC.to_owned(), Side::Sell, dec!(2001.06), dec!(0.2499))]
    );
    let err = |c: &InstanceCfg| registry::build(c).err().expect("refused").field;
    assert_eq!(err(&cfg("mm_pro", &[MEXC, BINANCE], "")), "instruments");
    assert_eq!(err(&cfg("mm_pro", &["okx_spot:ETHUSDT:spot"], "")), "instruments");
}

#[test]
fn should_not_quote_a_perp_whose_contract_is_not_one_unit() {
    let ids = [PERP];
    let cfg = cfg("mm_pro", &ids, "");
    let catalog = vec![Instrument { contract_size: dec!(0.1), ..meta(PERP) }];
    let account = build_account(&cfg, &catalog, schedules(), t(0)).unwrap();
    let mut c = InstanceCore::new(&cfg, account, registry::build(&cfg).unwrap(), 1, t(0)).unwrap();
    drive(&mut c, input(0, InputKind::Start { warmup: false }));
    cycle(&mut c, 500, &[PERP], dec!(2000.05));
    assert!(book_of(&c).is_empty(), "nothing is sent when sizes would be wrong");
}

#[test]
fn should_list_the_parameters_of_mm_and_of_the_parts() {
    let names: BTreeSet<_> = super::meta().params.iter().map(|p| p.name).collect();
    let mm: BTreeSet<_> = crate::platform::strategies::mm::meta().params.iter().map(|p| p.name).collect();
    assert!(names.is_superset(&mm));
    assert_eq!(names.len(), mm.len() + pro::specs().len(), "no name used twice");
}

// Fast path (BIG-04b): `touch`, `cancel_replace` and `pace_from_budget` act as in `mm`.

const FAST: &str = "event_driven: true, touch: true";
const REPLACE: &str = "event_driven: true, touch: true, cancel_replace: true";

/// A touch around `mid`, 0.02 wide.
fn touch(ms: i64, on: &str, mid: Decimal) -> Input {
    event(ms, on, MdPayload::Bbo(Bbo { bid: mid - dec!(0.01), bid_size: dec!(2), ask: mid + dec!(0.01), ask_size: dec!(2) }))
}

fn lines(out: &StepOut, text: &str) -> usize {
    out.log.iter().filter(|r| r.kind == RecordKind::Action && r.line.contains(text)).count()
}

fn replaces(out: &StepOut) -> usize {
    lines(out, "\"cancel_replace\"")
}

/// Cancels of a venue or of one order, not the cancel half of a cancel-replace.
fn cancels(out: &StepOut) -> usize {
    out.log.iter().filter(|r| r.kind == RecordKind::Action && r.line.contains("\"cancel") && !r.line.contains("\"cancel_replace\"")).count()
}

fn open(core: &InstanceCore) -> usize {
    core.account().exec().open_orders().len()
}

#[test]
fn should_subscribe_the_touch_only_when_asked() {
    let streams = |params: &str| registry::build(&cfg("mm_pro", &[BINANCE], params)).unwrap().subscriptions()[0].streams.clone();
    assert_eq!(streams(""), [Stream::Book, Stream::Trades]);
    assert_eq!(streams(FAST), [Stream::Book, Stream::Bbo, Stream::Trades]);
    let hedged = registry::build(&cfg("mm_pro", &[BINANCE, PERP], "event_driven: true, touch: true, hedge_enabled: true")).unwrap().subscriptions();
    assert_eq!(hedged[1].streams, [Stream::Book], "the hedge perp keeps to its depth");
}

#[test]
fn should_requote_on_the_touch_only_when_asked() {
    let moved = |params: &str| {
        let mut c = start(&cfg("mm_pro", &[BINANCE], params));
        cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
        drive(&mut c, touch(700, BINANCE, dec!(2002.05))).intents.len()
    };
    assert_eq!(moved(FAST), 2, "the touch moved 10 bps: a requote of both sides");
    assert_eq!(moved("event_driven: true"), 0, "without touch the BBO is not seen");
}

#[test]
fn should_replace_resting_quotes_with_one_request_per_side() {
    let mut c = start(&cfg("mm_pro", &[BINANCE], REPLACE));
    let first = cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    assert_eq!((replaces(&first), first.intents.len()), (0, 2), "nothing rests yet: plain orders");
    let out = drive(&mut c, touch(700, BINANCE, dec!(2002.05)));
    assert_eq!((replaces(&out), cancels(&out), out.intents.len()), (2, 0, 2), "one request per side, no cancel");
    assert_eq!(open(&c), 2, "the old pair is gone, the new one rests");
    // Off: a cancel of the venue and two new orders, as before.
    let mut slow = start(&cfg("mm_pro", &[BINANCE], FAST));
    cycle(&mut slow, 500, &[BINANCE], dec!(2000.05));
    let out = drive(&mut slow, touch(700, BINANCE, dec!(2002.05)));
    assert_eq!((replaces(&out), cancels(&out), out.intents.len()), (0, 1, 2));
}

#[test]
fn should_replace_the_ladder_levels_too() {
    let mut cfg = cfg("mm_pro", &[BINANCE], "event_driven: true, touch: true, cancel_replace: true, ladder_levels: 3, ladder_step_bps: \"10\"");
    cfg.limits.max_orders_per_sec = 100; // room for the ladder in the same second
    let mut c = start(&cfg);
    cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    assert_eq!(open(&c), 6);
    let out = drive(&mut c, touch(700, BINANCE, dec!(2002.05)));
    assert_eq!((replaces(&out), cancels(&out), out.intents.len()), (6, 0, 6), "{out:?}");
    assert_eq!(open(&c), 6);
}

#[test]
fn should_replace_only_what_the_keep_part_lets_go() {
    // A 1 bps band: a 10 bps move lets both quotes go, the same prices keep them.
    let params = "event_driven: true, touch: true, cancel_replace: true, keep_queue: true, keep_band_bps: \"1\"";
    let mut c = start(&cfg("mm_pro", &[BINANCE], params));
    cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    let first = ids_of(&c);
    let out = drive(&mut c, touch(700, BINANCE, dec!(2002.05)));
    assert_eq!((replaces(&out), cancels(&out)), (2, 0));
    assert!(first.is_disjoint(&ids_of(&c)));
    assert_eq!(open(&c), 2);
}

#[test]
fn should_replace_only_the_side_that_is_not_pulled() {
    let params = "event_driven: true, touch: true, cancel_replace: true, tox_pull: true, tox_flow_usd: \"100000\", tox_hold_ms: 60000";
    let mut c = start(&cfg("mm_pro", &[BINANCE], params));
    cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    drive(&mut c, print(600, BINANCE, dec!(2000.05), Side::Buy)); // the ask is pulled
    let out = drive(&mut c, touch(700, BINANCE, dec!(2002.05)));
    assert_eq!((replaces(&out), out.intents.len()), (1, 1), "{out:?}");
    assert!(out.intents.iter().all(|o| o.side == Side::Buy), "{out:?}");
    let sides: Vec<Side> = book_of(&c).iter().map(|o| o.1).collect();
    assert_eq!(sides, [Side::Buy]);
}

#[test]
fn should_replace_with_latency_and_still_end_with_one_pair() {
    let mut cfg = cfg("mm_pro", &[BINANCE], REPLACE);
    cfg.latency.values_mut().for_each(|l| (l.order_ms, l.cancel_ms) = (80, 80));
    let mut c = start(&cfg);
    cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    drive(&mut c, input(600, InputKind::Tick));
    assert_eq!(open(&c), 2);
    let out = drive(&mut c, touch(700, BINANCE, dec!(2002.05)));
    assert_eq!(replaces(&out), 2);
    assert_eq!(open(&c), 4, "both pairs count until the request arrives");
    for ms in (710..=900).step_by(10) {
        drive(&mut c, touch(ms, BINANCE, dec!(2002.05)));
    }
    assert_eq!(open(&c), 2, "one pair after arrival");
}

/// With every part off `mm_pro` on the fast path sends what `mm` sends.
#[test]
fn should_send_what_mm_sends_on_the_fast_path() {
    let params = "event_driven: true, touch: true, cancel_replace: true, pace_from_budget: true";
    let run = |strategy: &str| {
        let mut cfg = cfg(strategy, &[BINANCE, KRAKEN], params);
        cfg.limits.order_window = Some(crate::platform::account::risk::OrderWindow { max_orders: 46, secs: 10 });
        let mut c = start(&cfg);
        let mut seen = Vec::new();
        for ms in (1..=6_000).step_by(5) {
            let mid = if (ms / 5) % 2 == 0 { dec!(2000.05) } else { dec!(2002.05) };
            let mut out = drive(&mut c, touch(ms, BINANCE, mid));
            if ms % 100 == 1 {
                out = drive(&mut c, book_sized(ms, BINANCE, mid, dec!(5.1234), dec!(5.1234)));
                drive(&mut c, book_sized(ms, KRAKEN, dec!(2000.05), dec!(5.1234), dec!(5.1234)));
            }
            if ms % 500 == 0 {
                out = drive(&mut c, input(ms, InputKind::Tick));
            }
            seen.push((ms, replaces(&out), out.intents.len(), book_of(&c)));
        }
        seen
    };
    let (pro, mm) = (run("mm_pro"), run("mm"));
    assert!(mm.iter().map(|s| s.1).sum::<usize>() > 0, "mm replaces");
    assert_eq!(pro, mm);
}


/// MM-Q01: quotes (side, price) sent after `setup` on the same scripted market, for the parameters.
fn q01_quotes(params: &str, max_position: Decimal, setup: impl Fn(&mut InstanceCore) -> StepOut) -> Vec<(Side, Decimal)> {
    let mut cfg = cfg("mm_pro", &[BINANCE], params);
    cfg.limits.max_position_usd = max_position;
    let mut c = start(&cfg);
    let out = setup(&mut c);
    let mut v: Vec<_> = out.intents.iter().map(|o| (o.side, limit_of(o))).collect();
    v.sort_by_key(|q| q.0 as u8);
    v
}

#[test]
fn should_send_what_mm_pro_sends_with_the_q01_parts_off() {
    let run = |params: &str| {
        let mut c = start(&cfg("mm_pro", &[BINANCE], params));
        let mut seen = script(&mut c);
        seen.push(book_of(&c));
        seen
    };
    let off = run("");
    // Every part set but its switch off.
    let set = "as_flow_bps: \"9\", as_micro_weight: \"1\", vw_range_bps: \"0.1\", vw_widen_bps: \"9\", ia_bps: \"9\", fc_threshold: \"0.1\"";
    assert_eq!(run(set), off);
}

#[test]
fn should_skew_both_quotes_up_on_buying_flow() {
    let setup = |c: &mut InstanceCore| {
        drive(c, print(100, BINANCE, dec!(2000.05), Side::Buy)); // 200,005 USD of buying, no quote yet
        cycle(c, 500, &[BINANCE], dec!(2000.05))
    };
    let off = q01_quotes("", dec!(5000), setup);
    let on = q01_quotes("as_skew: true, as_flow_usd: \"100000\", as_flow_bps: \"5\"", dec!(5000), setup);
    assert_eq!(off.len(), 2);
    // +5 bps of 1999.04 / 2001.06 is 2000.0395 / 2002.0603, rounded to the tick away from the touch.
    assert_eq!(off, [(Side::Buy, dec!(1999.04)), (Side::Sell, dec!(2001.06))]);
    assert_eq!(on, [(Side::Buy, dec!(2000.03)), (Side::Sell, dec!(2002.07))]);
    // The window is over: the flow no longer counts.
    let later = |c: &mut InstanceCore| {
        drive(c, print(100, BINANCE, dec!(2000.05), Side::Buy));
        cycle(c, 3_000, &[BINANCE], dec!(2000.05))
    };
    assert_eq!(q01_quotes("as_skew: true, as_flow_usd: \"100000\", as_flow_bps: \"5\"", dec!(5000), later), q01_quotes("", dec!(5000), later));
}

#[test]
fn should_widen_both_quotes_after_a_fast_move_only() {
    let setup = |c: &mut InstanceCore| {
        drive(c, book_sized(100, BINANCE, dec!(2000.05), dec!(5.1234), dec!(5.1234)));
        cycle(c, 500, &[BINANCE], dec!(2002.05)) // 10 bps in 400 ms
    };
    let calm = |c: &mut InstanceCore| {
        drive(c, book_sized(100, BINANCE, dec!(2002.05), dec!(5.1234), dec!(5.1234)));
        cycle(c, 500, &[BINANCE], dec!(2002.05))
    };
    let params = "vol_widen: true, vw_range_bps: \"2\", vw_widen_bps: \"1\", vw_cap: \"3\"";
    let (off, fast) = (q01_quotes("", dec!(5000), setup), q01_quotes(params, dec!(5000), setup));
    assert!(fast[0].1 < off[0].1 && fast[1].1 > off[1].1, "wider: {off:?} -> {fast:?}");
    assert_eq!(q01_quotes(params, dec!(5000), calm), q01_quotes("", dec!(5000), calm), "a calm market is quoted as before");
}

#[test]
fn should_widen_the_inventory_adding_side_only() {
    let setup = |c: &mut InstanceCore| {
        cycle(c, 500, &[BINANCE], dec!(2000.05));
        drive(c, print(600, BINANCE, dec!(1995), Side::Sell)); // our bid fills: long 0.2499 ETH ~ 500 USD
        cycle(c, 1_000, &[BINANCE], dec!(2000.05))
    };
    // 500 USD of a 1000 USD cap: half of 10 bps.
    let off = q01_quotes("", dec!(1000), setup);
    let on = q01_quotes("inv_asym: true, ia_bps: \"10\"", dec!(1000), setup);
    let sell = |v: &[(Side, Decimal)]| v.iter().find(|q| q.0 == Side::Sell).map(|q| q.1);
    let buy = |v: &[(Side, Decimal)]| v.iter().find(|q| q.0 == Side::Buy).map(|q| q.1);
    assert_eq!(sell(&on), sell(&off), "the reducing side stays");
    assert!(buy(&on) < buy(&off), "the adding side moves away: {off:?} -> {on:?}");
}

#[test]
fn should_take_a_side_off_when_its_book_leans_against_it_and_quote_it_after_the_hold() {
    let on = [BINANCE];
    let mut c = start(&cfg("mm_pro", &on, "flip_cancel: true, fc_levels: 1, fc_threshold: \"0.5\", fc_hold_ms: 2000"));
    cycle(&mut c, 500, &on, dec!(2000.05));
    assert_eq!(book_of(&c).len(), 2);
    // Asks 20, bids 1: the bid is about to be run over.
    drive(&mut c, book_sized(600, BINANCE, dec!(2000.05), dec!(1), dec!(20)));
    let sides: Vec<Side> = book_of(&c).iter().map(|o| o.1).collect();
    assert_eq!(sides, [Side::Sell], "the bid is pulled");
    assert_eq!(c.snapshot().unwrap()["counters"]["flips"], json!(1));
    let out = cycle_sized(&mut c, 1_000, &on, dec!(2000.05), (dec!(1), dec!(20)));
    assert!(out.intents.iter().all(|o| o.side == Side::Sell), "held: {out:?}");
    let mut back = false;
    for ms in (3_000..=9_000).step_by(500) {
        cycle(&mut c, ms, &on, dec!(2000.05));
        back |= book_of(&c).iter().any(|o| o.1 == Side::Buy);
    }
    assert!(back, "the bid is quoted again after the hold, once the book is level");
}

// ---- LEAD-01: quoting off a leading market ----

const MEXC: &str = "mexc_spot:ETHUSDT:spot";
const LEAD: &str = "binance_usdm:ETHUSDT:perp";
const LEAD_ON: &str = "lead_enabled: true, lead_move_bps: \"2\", lead_hold_ms: 1000";

fn lead_print(ms: i64, price: Decimal) -> Input {
    print(ms, LEAD, price, Side::Buy)
}

#[test]
fn should_pull_the_ask_when_the_leader_moves_up_before_the_follower() {
    let run = |ids: &[&str], params: &str| {
        let mut c = start(&cfg("mm_pro", ids, params));
        cycle(&mut c, 500, &[MEXC], dec!(2000.05));
        drive(&mut c, lead_print(600, dec!(2000.05)));
        drive(&mut c, lead_print(700, dec!(2002)));
        let sides: Vec<Side> = book_of(&c).iter().map(|o| o.1).collect();
        // The follower has not moved: a buyer lifts the ask that is still there.
        drive(&mut c, print(800, MEXC, dec!(2002), Side::Buy));
        (sides, c.snapshot().unwrap())
    };
    let (sides, shown) = run(&[MEXC, LEAD], LEAD_ON);
    assert_eq!(sides, [Side::Buy], "the ask is pulled at the leader's move");
    assert_eq!(shown["net"], json!("0"), "not lifted");
    assert_eq!(shown["counters"]["lead_pulls"], json!([0, 1]));
    let (sides, shown) = run(&[MEXC], "");
    assert_eq!(sides, [Side::Buy, Side::Sell], "without the leader both quotes stay");
    assert_eq!(shown["net"], json!("-0.2499"), "the ask is lifted");
}

#[test]
fn should_name_the_leader_last_and_subscribe_to_its_stream() {
    let err = |c: &InstanceCfg| registry::build(c).err().expect("refused").field;
    assert_eq!(err(&cfg("mm_pro", &[MEXC], LEAD_ON)), "instruments", "no leader");
    assert_eq!(err(&cfg("mm_pro", &[MEXC, LEAD], "")), "instruments", "a lone extra perp is not the leader without the flag");
    let subs = |params: &str| registry::build(&cfg("mm_pro", &[MEXC, LEAD], params)).unwrap().subscriptions();
    let lead = subs(LEAD_ON);
    assert_eq!(lead.len(), 2);
    assert_eq!((lead[0].instruments.clone(), lead[1].instruments.clone()), (vec![id(MEXC)], vec![id(LEAD)]));
    assert_eq!(lead[1].streams, [Stream::Trades]);
    assert_eq!(subs(&format!("{LEAD_ON}, lead_stream: bbo"))[1].streams, [Stream::Bbo]);
}

#[test]
fn should_skew_both_quotes_toward_the_leader() {
    let quotes = |params: &str| {
        let mut c = start(&cfg("mm_pro", &[MEXC, LEAD], params));
        drive(&mut c, book_sized(100, MEXC, dec!(2000.05), dec!(5.1234), dec!(5.1234)));
        drive(&mut c, lead_print(200, dec!(2000.05)));
        drive(&mut c, lead_print(300, dec!(2000.25)));
        cycle(&mut c, 500, &[MEXC], dec!(2000.05));
        book_of(&c).into_iter().map(|o| (o.1, o.2)).collect::<Vec<_>>()
    };
    // 1 bps gap: under the pull threshold, half of it shifts both quotes up.
    let plain = quotes("lead_enabled: true, lead_move_bps: \"5\"");
    let skewed = quotes("lead_enabled: true, lead_move_bps: \"5\", lead_skew: \"0.5\"");
    assert_eq!(plain, [(Side::Buy, dec!(1999.04)), (Side::Sell, dec!(2001.06))]);
    assert!(skewed.iter().zip(&plain).all(|(s, p)| s.1 > p.1), "{plain:?} -> {skewed:?}");
}

/// End to end through the replay host: 60 s of a slow follower (MEXC book every 500 ms) and a leader that moves
/// 400 ms earlier, twice (up at 20 s, down at 40 s), with a print through the stale quote in between each time.
mod lead_replay {
    use super::*;
    use crate::platform::runtime::replay::{HistoryHost, Summary, Window};
    use crate::platform::runtime::source_md::{Item, MdRow};

    fn row(ms: i64, on: &str, payload: MdPayload) -> MdRow {
        MdRow { at: t(ms), item: Item::Market(MdEvent { instrument: id(on), ts_exchange: t(ms), ts_local: t(ms), payload }) }
    }

    fn follower_mid(ms: i64) -> Decimal {
        if (20_500..40_500).contains(&ms) { dec!(2004.05) } else { dec!(2000.05) }
    }

    fn leader(ms: i64) -> Decimal {
        if (20_000..40_000).contains(&ms) { dec!(2004.05) } else { dec!(2000.05) }
    }

    /// Follower rows only, or with the leader's prints merged in (by arrival).
    fn rows(with_leader: bool) -> Vec<MdRow> {
        let mut out = Vec::new();
        for ms in (0..60_000).step_by(100) {
            if ms % 500 == 0 {
                let mid = follower_mid(ms);
                let side = |sign: Decimal| vec![Level::new(mid + sign * dec!(0.04), dec!(5.1234)), Level::new(mid + sign * dec!(1), dec!(5.1234))];
                out.push(row(ms, MEXC, MdPayload::Book(BookSnapshot { bids: side(dec!(-1)), asks: side(dec!(1)), sequence: None })));
            }
            if ms == 20_200 {
                out.push(row(ms, MEXC, MdPayload::Trade(TradePrint { price: dec!(2003), qty: dec!(1), aggressor: Side::Buy, trade_id: "up".into() })));
            }
            if ms == 40_200 {
                out.push(row(ms, MEXC, MdPayload::Trade(TradePrint { price: dec!(2001), qty: dec!(1), aggressor: Side::Sell, trade_id: "down".into() })));
            }
            if with_leader && ms >= 1_000 {
                out.push(row(ms + 50, LEAD, MdPayload::Trade(TradePrint { price: leader(ms + 50), qty: dec!(1), aggressor: Side::Buy, trade_id: ms.to_string() })));
            }
        }
        out.sort_by_key(|r| r.at);
        out
    }

    fn replay(ids: &[&str], params: &str, with_leader: bool) -> (Summary, String) {
        let cfg = cfg("mm_pro", ids, params);
        let catalog: Vec<_> = cfg.instruments.iter().map(|i| meta(&i.to_string())).collect();
        let window = Window { from: t(0), to: t(60_000), warmup: Duration::zero() };
        let out = std::env::temp_dir().join(format!("mm-lead01-{}-{}-{with_leader}", std::process::id(), params.len()));
        let mut host = HistoryHost::new(&cfg, &catalog, schedules(), &window, &out).unwrap();
        host.feed_rows(rows(with_leader)).unwrap();
        let summary = host.finish().unwrap();
        let log = std::fs::read_to_string(out.join("decisions.log")).unwrap();
        std::fs::remove_dir_all(out).unwrap();
        (summary, log)
    }

    #[test]
    fn should_reproduce_the_run_with_the_flag_off_and_avoid_both_stale_fills_with_it_on() {
        let (base, _) = replay(&[MEXC], "", false);
        assert_eq!(base.fills, 2, "the ask is lifted at 20.2 s and the bid hit at 40.2 s: {base:?}");
        // Flag off: the same run, to the digest.
        let (off, _) = replay(&[MEXC], "lead_enabled: false", false);
        assert_eq!(off, base);
        // Flag off with the leader's rows in the feed: they reach no strategy, nothing traded changes.
        let (fed, _) = replay(&[MEXC], "lead_enabled: false", true);
        assert_eq!((fed.orders, fed.fills, fed.notional, fed.equity, &fed.refused), (base.orders, base.fills, base.notional, base.equity, &base.refused));
        // Flag on: both sides are pulled 400 ms before the follower moves; neither stale quote is filled.
        let (on, log) = replay(&[MEXC, LEAD], LEAD_ON, true);
        assert_eq!(on.fills, 0, "{on:?}");
        assert!(on.equity > base.equity, "{} vs {}", on.equity, base.equity);
        let counters: String = log.lines().filter(|l| l.contains("mm_pro counters")).collect();
        assert!(counters.contains(r#"lead_pulls\":[1,1]"#), "{counters}");
    }
}
