//! Behaviour of the plug-in inside a real [`InstanceCore`]: real risk gate,
//! real paper engine, scripted market. The engine's own maths is tested in
//! `quoting`, the parameters in `settings`.

use std::collections::BTreeSet;

use rust_decimal_macros::dec;
use shared_core::market::{Bbo, Execution, Instrument, OrderRequest, StreamGap, TradePrint};
use shared_core::types::Level;

use super::*;
use crate::config::{PaperConfig, RiskConfig};
use crate::platform::runtime::core::{build_account, Input, InputKind, InstanceCore, RecordKind, StepOut};
use crate::platform::runtime::testkit::{self, drive, input, schedules, t};
use crate::platform::strategies::registry;

const BINANCE: &str = "binance_spot:ETHUSDT:spot";
const COINBASE: &str = "coinbase_spot:ETH-USDT:spot";
const KRAKEN: &str = "kraken_spot:ETH/USDT:spot";
const ALL: [&str; 3] = [BINANCE, COINBASE, KRAKEN];

fn id(s: &str) -> InstrumentId {
    s.parse().unwrap()
}

/// Instance over `ids`, no latency; `extra` is further YAML.
fn cfg(ids: &[&str], order_ms: u32, extra: &str) -> InstanceCfg {
    let venues: BTreeSet<_> = ids.iter().map(|i| i.split(':').next().unwrap()).collect();
    let per_venue = |v: String| venues.iter().map(|n| format!("{n}: {v}")).collect::<Vec<_>>().join(", ");
    InstanceCfg::from_yaml(&format!(
        "id: mm-t\nstrategy: mm\ninstruments: {ids:?}\nfee_tier: {{ {} }}\nlatency: {{ {} }}\n{extra}",
        per_venue("retail".into()),
        per_venue(format!("{{ order_ms: {order_ms}, cancel_ms: 0 }}")),
    ))
    .unwrap()
}

/// Tick 0.01 and lot 0.0001; Kraken is coarser than what its book shows.
fn meta(s: &str) -> Instrument {
    let (tick, lot) = if s == KRAKEN { (dec!(0.1), dec!(0.01)) } else { (dec!(0.01), dec!(0.0001)) };
    Instrument { id: id(s), base: "ETH".into(), tick_size: tick, lot_size: lot, funding_interval_h: None, ..testkit::instrument() }
}

fn core_of(cfg: &InstanceCfg, catalog: &[Instrument], warmup: bool) -> InstanceCore {
    let account = build_account(cfg, catalog, schedules(), t(0)).unwrap();
    let mut core = InstanceCore::new(cfg, account, registry::build(cfg).unwrap(), 1, t(0)).unwrap();
    drive(&mut core, input(0, InputKind::Start { warmup }));
    core
}

/// Started instance on the usual catalog.
fn start(cfg: &InstanceCfg) -> InstanceCore {
    core_of(cfg, &cfg.instruments.iter().map(|i| meta(&i.to_string())).collect::<Vec<_>>(), false)
}

fn event(ms: i64, on: &str, payload: MdPayload) -> Input {
    input(ms, InputKind::Market(MdEvent { instrument: id(on), ts_exchange: t(ms), ts_local: t(ms), payload }))
}

/// Two-level book around `mid`, 0.08 wide.
fn book(ms: i64, on: &str, mid: Decimal) -> Input {
    let side = |sign: Decimal| [dec!(0.04), dec!(1)].map(|d| Level::new(mid + sign * d, dec!(5.1234))).to_vec();
    event(ms, on, MdPayload::Book(BookSnapshot { bids: side(dec!(-1)), asks: side(dec!(1)), sequence: None }))
}

fn print(ms: i64, on: &str, price: Decimal, aggressor: Side) -> Input {
    event(ms, on, MdPayload::Trade(TradePrint { price, qty: dec!(100), aggressor, trade_id: ms.to_string() }))
}

fn tick(core: &mut InstanceCore, ms: i64) -> StepOut {
    drive(core, input(ms, InputKind::Tick))
}

/// Fresh books with this mid on every venue of `on`.
fn books(core: &mut InstanceCore, ms: i64, on: &[&str], mid: Decimal) {
    for i in on {
        drive(core, book(ms, i, mid));
    }
}

/// Books 10 ms before each of the cycles, then the cycle.
fn cycle(core: &mut InstanceCore, ms: i64, on: &[&str], mid: Decimal) -> StepOut {
    books(core, ms - 10, on, mid);
    tick(core, ms)
}

fn limit_of(o: &OrderRequest) -> Decimal {
    match o.kind {
        OrderKind::Limit { price } => price,
        other => panic!("not a limit: {other:?}"),
    }
}

fn sent(out: &StepOut) -> Vec<(String, Side)> {
    out.intents.iter().map(|o| (o.instrument.to_string(), o.side)).collect()
}

fn pairs(on: &[&str]) -> Vec<(String, Side)> {
    on.iter().flat_map(|i| [Side::Buy, Side::Sell].map(|s| ((*i).to_owned(), s))).collect()
}

/// Lines of the decision log of this kind that contain `text`.
fn lines(out: &StepOut, kind: RecordKind, text: &str) -> usize {
    out.log.iter().filter(|r| r.kind == kind && r.line.contains(text)).count()
}

fn cancels(out: &StepOut) -> usize {
    lines(out, RecordKind::Action, "\"cancel_all\"")
}

fn open(core: &InstanceCore) -> usize {
    core.account().exec().open_orders().len()
}

#[test]
fn should_quote_both_sides_of_every_venue_on_the_cycle() {
    let mut c = start(&cfg(&ALL, 0, ""));
    books(&mut c, 100, &ALL, dec!(2000.05));
    assert!(tick(&mut c, 499).intents.is_empty());
    let out = tick(&mut c, 500);
    assert_eq!(sent(&out), pairs(&ALL));
    assert!(out.intents.iter().all(|o| o.tif == Tif::PostOnly && !o.reduce_only));
    // Half spread 5 bps of 2000.05 = 1.000025; 500 USD = 0.24999 ETH.
    let quotes: Vec<_> = out.intents.iter().map(|o| (limit_of(o), o.qty)).collect();
    let fine = [(dec!(1999.04), dec!(0.2499)), (dec!(2001.06), dec!(0.2499))];
    assert_eq!(quotes[..2], fine, "Binance");
    assert_eq!(quotes[2..4], fine, "Coinbase");
    assert_eq!(quotes[4..], [(dec!(1999.0), dec!(0.24)), (dec!(2001.1), dec!(0.24))], "Kraken: the steps of the catalog, away from the mid");
    assert_eq!(open(&c), 6);
}

#[test]
fn should_replace_only_the_venue_that_moved_and_cancel_first() {
    // No computed regime: the jump would make it chaotic and move every venue.
    let mut c = start(&cfg(&ALL, 0, "params: { regime_source: recorded }\n"));
    cycle(&mut c, 500, &ALL, dec!(2000.05));
    books(&mut c, 900, &[COINBASE, KRAKEN], dec!(2000.05));
    drive(&mut c, book(900, BINANCE, dec!(2000.85)));
    assert!(tick(&mut c, 999).intents.is_empty(), "nothing between two cycles");
    let out = tick(&mut c, 1_000);
    assert_eq!(sent(&out), pairs(&[BINANCE]));
    let kinds: Vec<_> = out.executions.iter().map(|e| matches!(e.kind, ExecKind::Cancelled { .. })).collect();
    assert_eq!(kinds, [true, true, false, false], "cancels before the new pair: {:?}", out.executions);
    assert_eq!(open(&c), 6);
    // Our own cancel is no reject: the next move is followed at once.
    let out = cycle(&mut c, 1_500, &ALL, dec!(2001.65));
    assert_eq!(sent(&out), pairs(&ALL));
}

#[test]
fn should_keep_quotes_that_are_still_right() {
    let mut c = start(&cfg(&ALL, 0, ""));
    cycle(&mut c, 500, &ALL, dec!(2000.05));
    for ms in [1_000, 1_500, 2_000] {
        let out = cycle(&mut c, ms, &ALL, dec!(2000.05));
        assert!(out.intents.is_empty() && cancels(&out) == 0, "at {ms}: {out:?}");
    }
}

#[test]
fn should_run_regime_before_cycle_and_stay_on_the_grid() {
    let mut c = start(&cfg(&[BINANCE], 0, ""));
    let timers = |out: &StepOut| -> Vec<String> {
        let of = |r: &&crate::platform::runtime::core::Record| r.line.contains("set_timer");
        out.log.iter().filter(of).map(|r| r.line.split_once("\"data\":").unwrap().1.trim_end_matches('}').to_owned()).collect()
    };
    let line = |id: u32, ms: i64| format!("{{\"id\":{id},\"at\":{}", serde_json::to_string(&t(ms)).unwrap());
    assert_eq!(timers(&tick(&mut c, 500)), [line(2, 1_000)]);
    assert_eq!(timers(&tick(&mut c, 1_000)), [line(1, 2_000), line(2, 1_500)]);
    // 1500 is served late, 2000 is not reached; a missed point is not made up for.
    assert_eq!(timers(&tick(&mut c, 1_730)), [line(2, 2_000)]);
    let late = timers(&tick(&mut c, 4_100));
    assert_eq!(late, [line(1, 5_000), line(2, 4_500)]);
}

#[test]
fn should_back_off_longer_after_every_refusal_of_the_gate() {
    // Room for the bid only: the ask is refused every time.
    let mut c = start(&cfg(&[BINANCE], 0, "limits: { max_venue_orders: 1 }\n"));
    let mut refused = Vec::new();
    for ms in (500..=8_000).step_by(500) {
        let out = cycle(&mut c, ms, &[BINANCE], dec!(2000.05));
        assert!(out.refused.iter().all(|r| r.code == "max_venue_orders"), "{:?}", out.refused);
        refused.extend(out.refused.iter().map(|_| ms));
    }
    assert_eq!(refused, [500, 1_500, 3_500, 7_500], "1 s, 2 s, 4 s");
    assert_eq!(open(&c), 1, "the bid keeps resting");
}

#[test]
fn should_not_send_less_than_one_lot_and_back_off() {
    // The limits would allow one lot, the quote is smaller.
    let cfg = cfg(&[BINANCE], 0, "limits: { max_order_usd: 3000 }\n");
    let mut c = core_of(&cfg, &[Instrument { lot_size: dec!(1), ..meta(BINANCE) }], false);
    let mut logged = Vec::new();
    for ms in (500..=4_000).step_by(500) {
        let out = cycle(&mut c, ms, &[BINANCE], dec!(2000.05));
        assert!(out.intents.is_empty());
        logged.extend((0..lines(&out, RecordKind::Action, "below one lot")).map(|_| ms));
    }
    assert_eq!(logged, [500, 500, 1_500, 1_500, 3_500, 3_500], "both sides, then 1 s and 2 s later");
}

#[test]
fn should_back_off_the_side_the_venue_rejected() {
    // 200 ms to the venue: the market falls through the bid on the way.
    let mut c = start(&cfg(&[BINANCE], 200, ""));
    assert_eq!(sent(&cycle(&mut c, 500, &[BINANCE], dec!(2000.05))), pairs(&[BINANCE]));
    drive(&mut c, book(600, BINANCE, dec!(1995.05)));
    let out = tick(&mut c, 700);
    let rejected: Vec<_> = out.executions.iter().filter(|e| matches!(e.kind, ExecKind::Reject { .. })).map(|e| e.side).collect();
    assert_eq!(rejected, [Side::Buy], "{:?}", out.executions);
    let sell = [(BINANCE.to_owned(), Side::Sell)];
    assert_eq!(sent(&cycle(&mut c, 1_000, &[BINANCE], dec!(1995.05))), sell, "the bid waits until 1700");
    assert!(!sent(&cycle(&mut c, 1_500, &[BINANCE], dec!(1995.05))).iter().any(|(_, s)| *s == Side::Buy));
    assert!(sent(&cycle(&mut c, 2_000, &[BINANCE], dec!(1995.05))).iter().any(|(_, s)| *s == Side::Buy));
}

#[test]
fn should_quote_on_the_first_cycle_after_the_warmup() {
    let cfg = cfg(&[BINANCE], 0, "");
    let mut c = core_of(&cfg, &[meta(BINANCE)], true);
    for ms in [500, 1_000, 1_500] {
        let out = cycle(&mut c, ms, &[BINANCE], dec!(2000.05));
        assert_eq!(out.refused.iter().map(|r| r.code.as_str()).collect::<Vec<_>>(), ["warmup", "warmup"], "at {ms}");
    }
    drive(&mut c, input(1_600, InputKind::EndWarmup));
    let out = cycle(&mut c, 2_000, &[BINANCE], dec!(2000.05));
    assert_eq!((sent(&out), out.refused.len()), (pairs(&[BINANCE]), 0));
    assert_eq!(open(&c), 2);
}

#[test]
fn should_cap_the_net_position_over_all_venues() {
    // Two quotes of 500 USD fit, a third does not; the gate would allow every one.
    let mut c = start(&cfg(&ALL, 0, "limits: { max_position_usd: 1000 }\n"));
    let out = cycle(&mut c, 500, &ALL, dec!(2000.05));
    assert_eq!(sent(&out), pairs(&[BINANCE, COINBASE]));
    assert_eq!(lines(&out, RecordKind::Action, "net position would be"), 2);
    for i in [BINANCE, COINBASE] {
        drive(&mut c, print(600, i, dec!(1995), Side::Sell));
    }
    assert_eq!(c.snapshot().unwrap()["net"], json!("0.4998"));
    let mut sides = BTreeSet::new();
    for ms in (1_000..=3_000).step_by(500) {
        sides.extend(sent(&cycle(&mut c, ms, &ALL, dec!(2000.05))).into_iter().map(|(_, s)| s.sign()));
    }
    assert_eq!(sides, BTreeSet::from([Side::Sell.sign()]), "only the reducing side");
}

#[test]
fn should_let_reducing_orders_pass_above_the_cap() {
    let cfg = cfg(&ALL, 0, "limits: { max_position_usd: 1000 }\n");
    let mut mm = Mm::new(&cfg, &Params::validate(&meta_params(), &cfg.params).unwrap()).unwrap();
    let mid = dec!(2000);
    for (net, side, qty, passes) in [
        (dec!(1), Side::Sell, dec!(0.25), true),
        (dec!(1), Side::Buy, dec!(0.25), false),
        (dec!(-1), Side::Buy, dec!(0.25), true),
        (dec!(0.6), Side::Sell, dec!(1.15), false), // through zero to -0.55
        (dec!(0), Side::Buy, dec!(0.5), true),
        (dec!(0), Side::Buy, dec!(0.5001), false),
    ] {
        mm.shown.net = net;
        assert_eq!(mm.check_net(side, qty, mid).is_ok(), passes, "{net} {side:?} {qty}");
    }
    // What already rests on the side counts, with what is left of it.
    mm.shown.net = Decimal::ZERO;
    let order = Live { place: Uuid::nil(), venue: Venue::Kraken, side: Side::Buy, left: dec!(0.3) };
    mm.live.insert("a".into(), order);
    assert!(mm.check_net(Side::Buy, dec!(0.25), mid).is_err());
    assert!(mm.check_net(Side::Sell, dec!(0.25), mid).is_ok());
}

fn meta_params() -> Vec<crate::platform::runtime::ParamSpec> {
    super::meta().params
}

#[test]
fn should_take_fills_into_the_net_position_and_repost_the_side() {
    let mut c = start(&cfg(&[BINANCE, KRAKEN], 0, ""));
    cycle(&mut c, 500, &[BINANCE, KRAKEN], dec!(2000.05));
    let out = drive(&mut c, print(600, BINANCE, dec!(1995), Side::Sell));
    assert!(matches!(&out.executions[..], [ExecEvent { kind: ExecKind::Fill(f), side: Side::Buy, .. }] if f.qty == dec!(0.2499)), "{out:?}");
    drive(&mut c, print(600, KRAKEN, dec!(2005), Side::Buy));
    assert_eq!(c.snapshot().unwrap()["net"], json!("0.0099"), "long on one venue, short on the other");
    let out = cycle(&mut c, 1_000, &[BINANCE, KRAKEN], dec!(2000.05));
    assert!(sent(&out).contains(&(BINANCE.into(), Side::Buy)) && sent(&out).contains(&(KRAKEN.into(), Side::Sell)), "{out:?}");
    assert_eq!(open(&c), 4);
}

#[test]
fn should_pull_a_venue_whose_book_stopped_once_and_come_back() {
    let mut c = start(&cfg(&ALL, 0, ""));
    cycle(&mut c, 500, &ALL, dec!(2000.05));
    // Binance is silent: 510 ms old at the next cycle, above the 500 ms of the engine.
    let others = [COINBASE, KRAKEN];
    let out = cycle(&mut c, 1_000, &others, dec!(2000.05));
    assert_eq!((cancels(&out), open(&c)), (1, 4));
    let shown = c.snapshot().unwrap()["quotes"].as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(shown, ["coinbase", "kraken"], "a pulled quote is not shown");
    let out = cycle(&mut c, 1_500, &others, dec!(2000.05));
    assert_eq!((cancels(&out), out.intents.len()), (0, 0), "not repeated every cycle");
    let out = cycle(&mut c, 2_000, &ALL, dec!(2000.05));
    assert_eq!(sent(&out), pairs(&[BINANCE]));
}

#[test]
fn should_pause_a_venue_the_runtime_calls_stale() {
    let mut c = start(&cfg(&ALL, 0, ""));
    cycle(&mut c, 500, &ALL, dec!(2000.05));
    // The last book is still young enough for the engine.
    drive(&mut c, input(900, InputKind::Stale { instrument: id(BINANCE), reason: "gap".into() }));
    assert_eq!(open(&c), 4, "pulled by the runtime");
    let others = [COINBASE, KRAKEN];
    for ms in [1_000, 1_500] {
        let out = cycle(&mut c, ms, &others, dec!(2000.05));
        assert_eq!((cancels(&out), out.intents.len(), out.refused.len()), (0, 0, 0), "at {ms}");
    }
    let out = cycle(&mut c, 2_000, &ALL, dec!(2000.05));
    assert_eq!(sent(&out), pairs(&[BINANCE]));
}

#[test]
fn should_come_back_when_the_book_returns_before_the_next_cycle() {
    for cancel_ms in [0, 80] {
        let mut cfg = cfg(&ALL, 0, "");
        cfg.latency.values_mut().for_each(|l| l.cancel_ms = cancel_ms);
        let mut c = start(&cfg);
        cycle(&mut c, 500, &ALL, dec!(2000.05));
        books(&mut c, 890, &ALL, dec!(2000.05));
        drive(&mut c, input(900, InputKind::Stale { instrument: id(BINANCE), reason: "gap".into() }));
        // No cycle sees the empty book, so only the cancels tell the engine.
        books(&mut c, 950, &[BINANCE], dec!(2000.05));
        let again: Vec<_> = (1_000..=2_500).step_by(500).flat_map(|ms| sent(&cycle(&mut c, ms, &ALL, dec!(2000.05)))).collect();
        assert_eq!((again, open(&c)), (pairs(&[BINANCE]), 6), "cancel latency {cancel_ms}");
    }
}

#[test]
fn should_stop_quoting_while_locked() {
    let mut c = start(&cfg(&ALL, 0, ""));
    cycle(&mut c, 500, &ALL, dec!(2000.05));
    drive(&mut c, input(600, InputKind::Kill { on: true, reason: "test".into() }));
    assert_eq!((open(&c), &c.snapshot().unwrap()["quotes"]), (0, &json!({})));
    // Longer than the backoff after the cancels, which would hide a missing pause.
    for ms in (1_000..=4_000).step_by(500) {
        let out = cycle(&mut c, ms, &ALL, dec!(2000.05));
        assert_eq!((cancels(&out), out.intents.len()), (0, 0), "at {ms}");
    }
    drive(&mut c, input(4_100, InputKind::Kill { on: false, reason: String::new() }));
    assert_eq!(sent(&cycle(&mut c, 4_500, &ALL, dec!(2000.05))), pairs(&ALL));
}

#[test]
fn should_not_count_replaced_or_filled_size_against_the_cap() {
    // Room for one quote a side: the old one must be off the books first.
    let mut c = start(&cfg(&[BINANCE], 0, "limits: { max_position_usd: 600 }\nparams: { regime_source: recorded }\n"));
    cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    assert_eq!(sent(&cycle(&mut c, 1_000, &[BINANCE], dec!(2000.85))), pairs(&[BINANCE]));

    // Room for two: 0.1 filled and 0.1499 resting on Coinbase leave it for Binance.
    let on = [BINANCE, COINBASE];
    let mut c = start(&cfg(&on, 0, "limits: { max_position_usd: 1000 }\nparams: { regime_source: recorded }\n"));
    cycle(&mut c, 500, &on, dec!(2000.05));
    let small = TradePrint { price: dec!(1995), qty: dec!(0.1), aggressor: Side::Sell, trade_id: "1".into() };
    drive(&mut c, event(600, COINBASE, MdPayload::Trade(small)));
    assert_eq!(c.snapshot().unwrap()["net"], json!("0.1"));
    books(&mut c, 990, &[COINBASE], dec!(2000.05));
    let out = cycle(&mut c, 1_000, &[BINANCE], dec!(1999.25));
    assert!(sent(&out).contains(&(BINANCE.into(), Side::Buy)), "{:?}", sent(&out));
}

#[test]
fn should_measure_the_age_of_a_book_on_its_own_clock() {
    let mut c = start(&cfg(&[BINANCE], 0, ""));
    let Input { at, kind: InputKind::Market(mut e) } = book(490, BINANCE, dec!(2000.05)) else { unreachable!() };
    e.ts_exchange = t(-10_000);
    drive(&mut c, Input { at, kind: InputKind::Market(e) });
    assert_eq!(sent(&tick(&mut c, 500)), pairs(&[BINANCE]));

    // The classifier stamps the wall clock; that must not get out.
    let cfg = cfg(&[BINANCE], 0, "");
    let mut r = Regimes::new(&Settings::new(&cfg, &Params::validate(&meta_params(), &cfg.params).unwrap()).unwrap());
    assert!(r.tick(t(0)).is_none(), "nothing before the first book");
    let side = |price| vec![Level::new(price, dec!(1))];
    r.on_book(&Orderbook { venue: Venue::Binance, bids: side(dec!(2000)), asks: side(dec!(2001)), timestamp: t(0), sequence: 0 }, t(0));
    assert_eq!(r.tick(t(7)).unwrap().timestamp, t(7));
}

/// Eight seconds of an unchanged book, with or without prints that only buy.
fn one_sided(params: &str, prints: bool) -> InstanceCore {
    let mut c = start(&cfg(&[BINANCE], 0, params));
    for i in 0..160 {
        let ms = 500 + i * 50;
        if i % 5 == 0 {
            drive(&mut c, book(ms, BINANCE, dec!(2000.05)));
        }
        if prints {
            drive(&mut c, print(ms + 10, BINANCE, dec!(2000.05), Side::Buy));
        }
    }
    assert_eq!(c.account().exec().positions().len(), 0, "the prints are inside our quotes");
    c
}

#[test]
fn should_feed_prints_to_the_regime_and_to_the_engine() {
    let regime = |prints| one_sided("", prints).snapshot().unwrap()["regime"].clone();
    assert_eq!((regime(false), regime(true)), (json!(Regime::Ranging), json!(Regime::Trending)));
    let quotes = |prints| one_sided("params: { regime_source: recorded, toxicity_enabled: true }\n", prints).snapshot().unwrap()["quotes"].clone();
    assert_eq!(quotes(false), json!({ "binance": ["1999.04", "2001.06"] }));
    assert_ne!(quotes(true), quotes(false), "toxic flow widens");
}

#[test]
fn should_pull_the_lagging_venues_at_once_when_the_lead_moves() {
    for (params, want) in [("", 0), ("params: { regime_source: recorded, lead_pull_enabled: true }\n", 2)] {
        let mut c = start(&cfg(&ALL, 0, params));
        cycle(&mut c, 500, &ALL, dec!(2000.05));
        let out = drive(&mut c, book(700, BINANCE, dec!(2000.85)));
        assert_eq!(cancels(&out), want, "4 bps up, before the next cycle: {params:?}");
    }
}

#[test]
fn should_requote_on_the_book_only_when_event_driven() {
    for (extra, want) in [("", 0), ("params: { event_driven: true }\n", 2)] {
        let mut c = start(&cfg(&[BINANCE], 0, extra));
        cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
        assert_eq!(drive(&mut c, book(700, BINANCE, dec!(2001.05))).intents.len(), want, "{extra:?}");
    }
}

fn recorded(ms: i64, regime: Regime) -> Input {
    input(ms, InputKind::Regime { regime, confidence: 0.9 })
}

#[test]
fn should_use_recorded_regimes_with_its_own_multipliers() {
    let mut c = start(&cfg(&[BINANCE], 0, "params: { regime_source: recorded, multipliers_chaotic_size_mult: \"0.2\" }\n"));
    drive(&mut c, recorded(400, Regime::Chaotic));
    let out = cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    // 2.5 x 5 bps = 2.5000625, 0.2 x 0.24999 ETH.
    let quotes: Vec<_> = out.intents.iter().map(|o| (limit_of(o), o.qty)).collect();
    assert_eq!(quotes, [(dec!(1997.54), dec!(0.0499)), (dec!(2002.56), dec!(0.0499))]);
    assert_eq!(c.snapshot().unwrap()["regime"], json!(Regime::Chaotic));
    // Nothing else changes it: the plugin computes none of its own.
    cycle(&mut c, 2_000, &[BINANCE], dec!(2000.05));
    assert_eq!(c.snapshot().unwrap()["regime"], json!(Regime::Chaotic));
}

#[test]
fn should_use_the_multipliers_of_the_recorded_regime() {
    let params = "params: { regime_source: recorded, multipliers_ranging_size_mult: \"0.4\", \
                  multipliers_trending_size_mult: \"0.6\", multipliers_chaotic_size_mult: \"0.2\" }\n";
    for (regime, qty) in [(Regime::Ranging, dec!(0.0999)), (Regime::Trending, dec!(0.1499)), (Regime::Chaotic, dec!(0.0499))] {
        let mut c = start(&cfg(&[BINANCE], 0, params));
        drive(&mut c, recorded(400, regime));
        let out = cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
        assert_eq!(out.intents.iter().map(|o| o.qty).collect::<Vec<_>>(), [qty, qty], "{regime:?}");
    }
}

#[test]
fn should_compute_its_regime_unless_told_otherwise() {
    let mut c = start(&cfg(&[BINANCE], 0, ""));
    drive(&mut c, recorded(400, Regime::Chaotic));
    let out = cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    assert_eq!(limit_of(&out.intents[0]), dec!(1999.04), "a recorded regime is ignored");
    // 10 bps up and down ten times a second.
    for i in 0..40 {
        drive(&mut c, book(600 + i * 100, BINANCE, dec!(2000.05) + Decimal::from(i % 2 * 2)));
    }
    tick(&mut c, 5_000);
    assert_eq!(c.snapshot().unwrap()["regime"], json!(Regime::Chaotic));
}

#[test]
fn should_decide_the_same_for_the_same_inputs() {
    let run = |last: Decimal| {
        let mut c = start(&cfg(&ALL, 30, "params: { event_driven: true, toxicity_enabled: true, model: as }\n"));
        for i in 0..200_i64 {
            let mid = dec!(2000.05) + Decimal::new(i * 37 % 23, 1);
            let on = ALL[usize::try_from(i).unwrap() % 3];
            drive(&mut c, book(i * 70, on, mid));
            let aggressor = if i % 2 == 0 { Side::Buy } else { Side::Sell };
            drive(&mut c, print(i * 70 + 20, on, mid + Decimal::from(aggressor.sign()), aggressor));
        }
        drive(&mut c, book(14_500, BINANCE, last));
        let fills = c.account().exec().positions().len();
        (c.digest(), c.snapshot().unwrap(), fills)
    };
    let first = run(dec!(2000.05));
    assert!(first.2 > 0, "a run without fills proves little");
    assert_eq!(run(dec!(2000.05)), first);
    assert_ne!(run(dec!(2000.06)).0, first.0);
}

#[test]
fn should_refuse_instruments_it_cannot_quote_as_one_pair() {
    for (ids, hint) in [
        (&["gate:ETH_USDT:spot"][..], "quotes binance_spot"),
        (&[BINANCE, "kraken_spot:BTC/USDT:spot"][..], "same pair"),
        (&[BINANCE, "binance_spot:ETHUSDC:spot"][..], "one instrument per venue"),
    ] {
        let e = registry::build(&cfg(ids, 0, "")).err().expect("refused");
        assert_eq!(e.field, "instruments");
        assert!(e.message.contains(hint), "{}", e.message);
    }
}

#[test]
fn should_accept_its_own_snapshot_only() {
    let mut c = start(&cfg(&[BINANCE], 0, ""));
    cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    let snapshot = c.snapshot().unwrap();
    assert_eq!(snapshot["quotes"]["binance"], json!(["1999.04", "2001.06"]), "{snapshot}");
    c.restore_strategy(&snapshot).unwrap();
    // Written before F3-33 had `no_room`.
    c.restore_strategy(&json!({ "regime": null, "net": "0", "quotes": {} })).unwrap();
    assert!(c.restore_strategy(&json!([1])).is_err());
}

// ---- position cap of one venue (F3-34) -------------------------------------

/// Recorded regime, a smallest order of 5 USD.
fn capped(on: &[&str], max_position_usd: u32, cancel_ms: u32) -> InstanceCore {
    capped_with(on, max_position_usd, cancel_ms, "")
}

/// `param` is appended to the parameters.
fn capped_with(on: &[&str], max_position_usd: u32, cancel_ms: u32, param: &str) -> InstanceCore {
    let limits = format!("limits: {{ max_position_usd: {max_position_usd} }}\nparams: {{ regime_source: recorded{param} }}\n");
    let mut cfg = cfg(on, 0, &limits);
    cfg.latency.values_mut().for_each(|l| l.cancel_ms = cancel_ms);
    let catalog: Vec<_> = on.iter().map(|i| Instrument { min_notional: Some(dec!(5)), ..meta(i) }).collect();
    core_of(&cfg, &catalog, false)
}

/// Quotes at `ms`, then the bid on Binance and the ask on Coinbase fill: the net position stays 0.
fn apart(c: &mut InstanceCore, ms: i64) -> StepOut {
    let out = cycle(c, ms, &[BINANCE, COINBASE], dec!(2000.05));
    drive(c, print(ms + 100, BINANCE, dec!(1990), Side::Sell));
    drive(c, print(ms + 110, COINBASE, dec!(2010), Side::Buy));
    assert_eq!(c.snapshot().unwrap()["net"], json!("0.0000"));
    out
}

#[test]
fn should_not_quote_the_side_that_has_no_room_on_its_venue() {
    let on = [BINANCE, COINBASE];
    let mut c = capped(&on, 1_000, 0);
    for ms in [500, 1_000] {
        assert!(apart(&mut c, ms).refused.is_empty());
    }
    // 0.4998 of 0.49998 on each venue: what is left is worth less than 5 USD.
    let reducing = [(BINANCE.to_owned(), Side::Sell), (COINBASE.to_owned(), Side::Buy)];
    for ms in (1_500..=6_000).step_by(500) {
        let out = cycle(&mut c, ms, &on, dec!(2000.05));
        assert_eq!((sent(&out), out.refused.len(), cancels(&out)), (Vec::new(), 0, 0), "at {ms}: the other side keeps its place");
    }
    let resting: Vec<_> = c.account().exec().open_orders().into_iter().map(|o| (o.req.instrument.to_string(), o.req.side)).collect();
    assert_eq!(resting, reducing);
    assert_eq!(c.snapshot().unwrap()["no_room"], json!({ "binance": ["BUY"], "coinbase": ["SELL"] }), "the dashboard sees why");
    // Above the cap at the new price: what reduces still follows the market.
    let out = cycle(&mut c, 6_500, &on, dec!(2003.05));
    assert_eq!((sent(&out), out.refused.len()), (reducing.to_vec(), 0));
}

#[test]
fn should_quote_the_capped_side_on_the_next_cycle_after_a_reducing_fill() {
    let mut c = capped(&[BINANCE, COINBASE], 1_000, 0);
    apart(&mut c, 500);
    apart(&mut c, 1_000);
    for ms in (1_500..=9_000).step_by(500) {
        cycle(&mut c, ms, &[BINANCE, COINBASE], dec!(2000.05));
    }
    drive(&mut c, print(9_100, BINANCE, dec!(2010), Side::Buy));
    let out = cycle(&mut c, 9_500, &[BINANCE, COINBASE], dec!(2000.05));
    assert!(sent(&out).contains(&(BINANCE.into(), Side::Buy)), "{:?}", sent(&out));
    assert_eq!(c.snapshot().unwrap()["no_room"], json!({ "coinbase": ["SELL"] }), "room again on binance");
    assert!(out.refused.is_empty());
}

#[test]
fn should_cut_the_order_to_the_room_left_on_its_venue() {
    let mut c = capped(&[BINANCE], 800, 0);
    cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    drive(&mut c, print(600, BINANCE, dec!(1990), Side::Sell));
    let out = cycle(&mut c, 1_000, &[BINANCE], dec!(2000.05));
    let sizes: Vec<_> = out.intents.iter().map(|o| (o.side, o.qty)).collect();
    assert_eq!(sizes, [(Side::Buy, dec!(0.1500)), (Side::Sell, dec!(0.2499))], "800 / 2000.05 - 0.2499 = 0.15009");
    assert!(out.refused.is_empty());
}

#[test]
fn should_count_orders_whose_cancel_is_on_its_way_against_the_room() {
    // 800 / 2003.05 - 0.2499 = 0.14949; of 500 nothing is left.
    for (cap, first) in [(800, Some(dec!(0.1494))), (500, None)] {
        let mut c = capped(&[BINANCE], cap, 100);
        cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
        // The quotes move; the old ones can still fill for 100 ms.
        let out = cycle(&mut c, 1_000, &[BINANCE], dec!(2003.05));
        assert!(out.refused.is_empty(), "{cap}: {:?}", out.refused);
        assert_eq!(out.intents.first().map(|o| o.qty), first, "{cap}");
        assert_eq!(cancels(&out), 1, "{cap}: what is outdated goes either way");
        let out = cycle(&mut c, 1_500, &[BINANCE], dec!(2006.05));
        assert_eq!((sent(&out), out.refused.len()), (pairs(&[BINANCE]), 0), "{cap}");
    }
}

#[test]
fn should_cut_the_order_to_the_order_limit_of_the_instance() {
    // The gate values an ask at its price, so a quote of exactly the limit is above it.
    let mut c = start(&cfg(&[BINANCE], 0, "limits: { max_order_usd: 500 }\n"));
    let out = cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    assert_eq!((sent(&out), out.refused.len()), (pairs(&[BINANCE]), 0));
}

/// Without the cut the engine asks for the full size and the gate, unchanged, refuses it.
#[test]
fn should_leave_the_cap_to_the_gate_when_the_venue_room_is_off() {
    let on = [BINANCE, COINBASE];
    for (param, refused) in [("", 0), (", venue_room: false", 2)] {
        let mut c = capped_with(&on, 1_000, 0, param);
        apart(&mut c, 500);
        apart(&mut c, 1_000);
        let out = cycle(&mut c, 1_500, &on, dec!(2000.05));
        assert_eq!(out.refused.len(), refused, "{param:?}: the bid on Binance and the ask on Coinbase");
        let resting: Vec<_> = c.account().exec().open_orders().into_iter().map(|o| (o.req.instrument.to_string(), o.req.side)).collect();
        assert_eq!(resting, [(BINANCE.to_owned(), Side::Sell), (COINBASE.to_owned(), Side::Buy)], "{param:?}: only what reduces");
    }
}

/// After a crash the engine starts without a memory of its orders: it must quote
/// again whether they are gone or still rest, and leave none of them behind.
#[test]
fn should_quote_again_after_a_crash_and_replace_what_survived() {
    let c = cfg(&ALL, 0, "");
    let mut old = start(&c);
    cycle(&mut old, 500, &ALL, dec!(2000.05));
    let left = old.account().exec().open_orders();
    assert_eq!(left.len(), 6);
    for survive in [false, true] {
        let catalog: Vec<_> = ALL.iter().map(|i| meta(i)).collect();
        let mut account = build_account(&c, &catalog, schedules(), t(1_000)).unwrap();
        let orders = if survive { left.clone() } else { Vec::new() };
        account.restore(&[], &BTreeMap::new(), &orders, t(1_000)).unwrap();
        let mut new = InstanceCore::new(&c, account, registry::build(&c).unwrap(), 2, t(1_000)).unwrap();
        new.restore_strategy(&old.snapshot().unwrap()).unwrap();
        drive(&mut new, input(1_000, InputKind::Start { warmup: false }));
        // The market moved: what rests at the old prices must not stay.
        let out = cycle(&mut new, 1_500, &ALL, dec!(2001.65));
        assert_eq!(sent(&out), pairs(&ALL), "survived: {survive}");
        let ids: Vec<_> = new.account().exec().open_orders().into_iter().map(|o| o.req.client_id).collect();
        assert!(ids.len() == 6 && ids.iter().all(|i| i.starts_with("mm-t-2-")), "survived: {survive}, open: {ids:?}");
    }
}

/// `config/strategies/mm-*.yaml` is the `bot` of `config/config.yaml`: limits,
/// latency, fees and pair, with the engine parameters left at their defaults
/// (those are compared in `settings`).
#[test]
fn should_configure_both_instances_like_the_live_bots() {
    const FILES: [(&str, &str, &str); 2] = [
        ("mm-eth", "ETH/USDT", include_str!("../../../../../../config/strategies/mm-eth.yaml")),
        ("mm-btc", "BTC/USDT", include_str!("../../../../../../config/strategies/mm-btc.yaml")),
    ];
    let live = config::File::from_str(include_str!("../../../../../../config/config.yaml"), config::FileFormat::Yaml);
    let live = config::Config::builder().add_source(live).build().unwrap();
    let risk: RiskConfig = live.get("risk").unwrap();
    let paper: PaperConfig = live.get("paper").unwrap();
    for (name, pair, yaml) in FILES {
        let cfg = InstanceCfg::from_yaml(yaml).unwrap();
        assert_eq!((cfg.id.as_str(), cfg.warmup_mins), (name, 0), "the file name; the live host has no warmup");
        assert!(cfg.params.is_empty() && registry::build(&cfg).is_ok());

        let money = |fraction: Decimal| risk.capital_usd * fraction;
        let l = &cfg.limits;
        assert_eq!(cfg.deposit, risk.capital_usd);
        assert_eq!(l.max_position_usd, money(risk.max_position_pct));
        assert_eq!(l.max_order_usd, money(risk.max_order_notional_pct));
        assert_eq!((l.collar_bps, l.daily_loss_pct), (risk.price_collar_bps, risk.daily_loss_pct));
        assert_eq!(l.max_drawdown_pct, Decimal::try_from(risk.max_drawdown_pct).unwrap());
        assert_eq!((l.max_venue_orders, l.max_open_orders), (Some(risk.max_open_orders_per_venue), risk.max_open_orders_total));
        let window = l.order_window.unwrap();
        assert_eq!((window.max_orders, u64::from(window.secs)), (risk.max_orders_per_window * 3, risk.order_rate_window_secs));

        let markets = markets(&cfg.instruments).unwrap();
        assert_eq!(markets.iter().map(|(v, _)| *v).collect::<Vec<_>>(), Venue::ALL);
        let symbols = [pair.replace('/', ""), pair.replace('/', "-"), pair.to_owned()];
        for ((venue, id), symbol) in markets.into_iter().zip(symbols) {
            assert_eq!(id.symbol, symbol);
            let (latency, fee) = paper.venue_params(venue);
            let ours = cfg.latency[&id.venue];
            let ours = [ours.order_ms, ours.cancel_ms, ours.market_data_ms].map(u64::from);
            assert_eq!(ours, [latency.placement_ms, latency.cancel_ms, latency.market_data_ms], "{id}");
            let rates = schedules()[id.venue.as_str()].rates(&id.symbol, &cfg.fee_tier[&id.venue]).unwrap();
            assert_eq!(rates.maker_bps, fee.maker_fee_bps, "{id}");
        }
    }
}

// --- Fast path (F3-31) ---

const FAST: &str = "params: { event_driven: true, touch: true, regime_source: recorded }\n";

/// A touch around `mid`, 0.02 wide.
fn touch(ms: i64, on: &str, mid: Decimal) -> Input {
    let bbo = Bbo { bid: mid - dec!(0.01), bid_size: dec!(2), ask: mid + dec!(0.01), ask_size: dec!(2) };
    event(ms, on, MdPayload::Bbo(bbo))
}

fn gap(ms: i64, on: &str) -> Input {
    event(ms, on, MdPayload::Gap(StreamGap { stream: Stream::Book, reason: "feed reconnected".into() }))
}

fn replaces(out: &StepOut) -> usize {
    lines(out, RecordKind::Action, "\"cancel_replace\"")
}

#[test]
fn should_subscribe_the_touch_only_when_asked() {
    let streams = |extra: &str| registry::build(&cfg(&[BINANCE], 0, extra)).unwrap().subscriptions()[0].streams.clone();
    assert_eq!(streams(""), [Stream::Book, Stream::Trades]);
    assert_eq!(streams(FAST), [Stream::Book, Stream::Bbo, Stream::Trades]);
    let alone = registry::build(&cfg(&[BINANCE], 0, "params: { touch: true }\n"));
    assert!(alone.is_err_and(|e| e.to_string().contains("event_driven")), "the touch needs the event path");
}

#[test]
fn should_requote_on_the_touch_and_keep_it_over_an_older_depth_book() {
    let mut c = start(&cfg(&[BINANCE], 0, FAST));
    cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    let out = drive(&mut c, touch(700, BINANCE, dec!(2001.05)));
    assert_eq!(sent(&out), pairs(&[BINANCE]), "the touch moved: requoted at once");
    assert!(out.intents.iter().all(|o| (limit_of(o) - dec!(2001.05)).abs() < dec!(1.1)), "around the touch: {:?}", out.intents);
    // A depth book with the old top arrives after the newer touch.
    let out = drive(&mut c, book(900, BINANCE, dec!(2000.05)));
    assert!(out.intents.is_empty(), "the touch stays the top of the book");
    let top = c.book(&id(BINANCE)).map(|b| (b.bids[0].price, b.asks[0].price, b.bids.len()));
    assert_eq!(top, Some((dec!(2001.04), dec!(2001.06), 3)), "the depth behind the touch stays");
    assert_eq!(c.book(&id(BINANCE)).map(|b| b.asks.len()), Some(1), "the old asks in front of the touch are gone");
    // Without the touch parameter the stream is not wanted and the book is the depth.
    let mut slow = start(&cfg(&[BINANCE], 0, "params: { event_driven: true, regime_source: recorded }\n"));
    cycle(&mut slow, 500, &[BINANCE], dec!(2000.05));
    assert!(drive(&mut slow, touch(700, BINANCE, dec!(2001.05))).intents.is_empty());
}

#[test]
fn should_lay_the_touch_over_the_depth_in_the_paper_venue_too() {
    let (bids, asks) = (vec![Level::new(dec!(99), dec!(1)), Level::new(dec!(98), dec!(1))], vec![Level::new(dec!(101), dec!(1)), Level::new(dec!(102), dec!(1))]);
    let up = Bbo { bid: dec!(101.5), bid_size: dec!(3), ask: dec!(101.6), ask_size: dec!(4) };
    let (b, a) = crate::platform::exec::with_touch(&bids, &asks, &up);
    assert_eq!(b, [Level::new(dec!(101.5), dec!(3)), Level::new(dec!(99), dec!(1)), Level::new(dec!(98), dec!(1))]);
    assert_eq!(a, [Level::new(dec!(101.6), dec!(4)), Level::new(dec!(102), dec!(1))], "the crossed ask is gone");
    let same = Bbo { bid: dec!(99), bid_size: dec!(2), ask: dec!(101), ask_size: dec!(1) };
    let (b, a) = crate::platform::exec::with_touch(&bids, &asks, &same);
    assert_eq!((b[0], b.len(), a.len()), (Level::new(dec!(99), dec!(2)), 2, 2), "the same top: only its size");
}

#[test]
fn should_pace_touch_requotes_to_the_order_budget() {
    let extra = "params: { event_driven: true, touch: true, pace_from_budget: true, regime_source: recorded }\n\
                 limits: { max_position_usd: 5000, max_order_usd: 1000, max_open_orders: 12, order_window: { max_orders: 23, secs: 10 } }\n";
    let s = Settings::new(&cfg(&[BINANCE], 0, extra), &Params::validate(&settings::specs(), &serde_json::Map::new()).unwrap()).unwrap();
    assert_eq!(s.quoting.min_requote_ms, 100, "the parameters alone");
    let mut c = start(&cfg(&[BINANCE], 0, extra));
    let mut places: Vec<i64> = Vec::new();
    // 400 touches a second for 30 s, each one moving the mid by 2 USD (10 bps) up or down.
    for ms in (1..=30_000).step_by(5) {
        let mid = if (ms / 5) % 2 == 0 { dec!(2000.05) } else { dec!(2002.05) };
        let mut out = drive(&mut c, touch(ms, BINANCE, mid));
        if ms % 100 == 1 {
            out.intents.extend(drive(&mut c, book(ms, BINANCE, mid)).intents);
        }
        if ms % 500 == 0 {
            out.intents.extend(tick(&mut c, ms).intents);
        }
        places.extend(out.intents.iter().map(|_| ms));
    }
    assert!(places.len() >= 50, "it spends the budget: {}", places.len());
    for pair in places.chunks(2).collect::<Vec<_>>().windows(2) {
        assert!(pair[1][0] - pair[0][0] >= 1_112, "requotes {} ms apart", pair[1][0] - pair[0][0]);
    }
    for (i, at) in places.iter().enumerate() {
        let in_window = places[i..].iter().take_while(|t| **t < at + 10_000).count();
        assert!(in_window <= 23, "{in_window} orders in the 10 s from {at} ms");
    }
    // 23 orders per 10 s and venue = 198,720 a day, under the 200,000 of the venue.
    assert!(places.len() <= 3 * 23, "{} orders in 30 s", places.len());
}

#[test]
fn should_raise_the_requote_gap_to_the_budget_pace() {
    let at = |window: &str| {
        let extra = format!("params: {{ event_driven: true, pace_from_budget: true }}\nlimits: {{ max_position_usd: 5000, max_order_usd: 1000, max_open_orders: 12, order_window: {window} }}\n");
        let c = cfg(&ALL, 0, &extra);
        Settings::new(&c, &Params::validate(&settings::specs(), &c.params).unwrap()).unwrap().quoting.min_requote_ms
    };
    // 69 orders per 10 s over three venues = 23 per venue, 4 of them left to the cycle = 9 two-sided requotes.
    assert_eq!(at("{ max_orders: 69, secs: 10 }"), 1_112);
    assert_eq!(at("{ max_orders: 3000, secs: 10 }"), 100, "never below min_requote_ms");
}

#[test]
fn should_not_storm_after_a_reconnect() {
    let extra = "params: { event_driven: true, touch: true, pace_from_budget: true, cancel_replace: true, regime_source: recorded }\n\
                 limits: { max_position_usd: 5000, max_order_usd: 1000, max_open_orders: 12, order_window: { max_orders: 69, secs: 10 } }\n";
    let mut c = start(&cfg(&ALL, 0, extra));
    cycle(&mut c, 500, &ALL, dec!(2000.05));
    assert_eq!(open(&c), 6);
    drive(&mut c, gap(600, BINANCE));
    assert_eq!(open(&c), 4, "the runtime pulled Binance");
    // The feed is back: 5 s of 500 touches a second and a depth book every 100 ms, all moving.
    let mut binance = Vec::new();
    for ms in (601..=5_600).step_by(2) {
        // 10 bps up and down: inside the 25 bps the venue may stray from the others.
        let mid = dec!(2000.05) + Decimal::from(2 * ((ms / 2) % 2));
        let mut out = drive(&mut c, touch(ms, BINANCE, mid));
        if ms % 100 == 1 {
            books(&mut c, ms, &[COINBASE, KRAKEN], dec!(2000.05));
            out.intents.extend(drive(&mut c, book(ms, BINANCE, mid)).intents);
        }
        if ms % 500 == 0 {
            out.intents.extend(tick(&mut c, ms).intents);
        }
        binance.extend(out.intents.iter().filter(|o| o.instrument == id(BINANCE)).map(|_| ms));
    }
    // Quoted again within one pace, then one two-sided requote per 1112 ms, whatever the touch does.
    assert!(binance.first().is_some_and(|at| *at <= 500 + 1_112 + 2), "back at {:?}", binance.first());
    assert!((8..=10).contains(&binance.len()), "{} Binance orders in the 5 s after the reconnect: {binance:?}", binance.len());
    for pair in binance.chunks(2).collect::<Vec<_>>().windows(2) {
        assert!(pair[1][0] - pair[0][0] >= 1_112, "requotes {} ms apart", pair[1][0] - pair[0][0]);
    }
    assert_eq!(open(&c), 6, "quoted again on every venue");
}

#[test]
fn should_replace_resting_quotes_with_one_request_per_side() {
    let fast = "params: { event_driven: true, touch: true, cancel_replace: true, regime_source: recorded }\n";
    let mut c = start(&cfg(&[BINANCE], 0, fast));
    let first = cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    assert_eq!((replaces(&first), first.intents.len()), (0, 2), "nothing rests yet: plain orders");
    let out = drive(&mut c, touch(700, BINANCE, dec!(2001.05)));
    assert_eq!((replaces(&out), cancels(&out), out.intents.len()), (2, 0, 2), "one request per side, no cancel-all");
    assert_eq!(open(&c), 2, "the old pair is gone, the new one rests");
    // Off: a cancel of the venue and two new orders, as in `mm-*`.
    let mut slow = start(&cfg(&[BINANCE], 0, FAST));
    cycle(&mut slow, 500, &[BINANCE], dec!(2000.05));
    let out = drive(&mut slow, touch(700, BINANCE, dec!(2001.05)));
    assert_eq!((replaces(&out), cancels(&out), out.intents.len()), (0, 1, 2));
}

#[test]
fn should_replace_with_latency_and_still_end_with_one_pair() {
    let fast = "params: { event_driven: true, touch: true, cancel_replace: true, regime_source: recorded }\n";
    let mut cfg = cfg(&[BINANCE], 80, fast);
    cfg.latency.values_mut().for_each(|l| l.cancel_ms = 80);
    let mut c = start(&cfg);
    cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    tick(&mut c, 600);
    assert_eq!(open(&c), 2);
    drive(&mut c, touch(700, BINANCE, dec!(2001.05)));
    assert_eq!(open(&c), 4, "both pairs count until the request arrives");
    for ms in (710..=900).step_by(10) {
        drive(&mut c, touch(ms, BINANCE, dec!(2001.05)));
    }
    assert_eq!(open(&c), 2, "one pair after arrival");
}

/// The fast instances are `mm-*` with the fast-path parameters and the order
/// window of the venue's daily limit; nothing else differs.
#[test]
fn should_configure_the_fast_instances_as_mm_plus_the_fast_path() {
    const FILES: [(&str, &str); 2] = [
        (include_str!("../../../../../../config/strategies/mm-eth.yaml"), include_str!("../../../../../../config/strategies/mm-eth-fast.yaml")),
        (include_str!("../../../../../../config/strategies/mm-btc.yaml"), include_str!("../../../../../../config/strategies/mm-btc-fast.yaml")),
    ];
    for (slow, fast) in FILES {
        let (slow, fast) = (InstanceCfg::from_yaml(slow).unwrap(), InstanceCfg::from_yaml(fast).unwrap());
        assert_eq!(fast.id, format!("{}-fast", slow.id));
        assert_eq!((&fast.instruments, fast.deposit, &fast.fee_tier, &fast.latency), (&slow.instruments, slow.deposit, &slow.fee_tier, &slow.latency));
        assert_eq!((fast.stale_ms, fast.warmup_mins), (slow.stale_ms, slow.warmup_mins));
        let keys: Vec<&str> = fast.params.keys().map(String::as_str).collect();
        assert_eq!(keys, ["cancel_replace", "event_driven", "pace_from_budget", "touch"]);
        assert!(fast.params.values().all(|v| *v == json!(true)));
        let window = fast.limits.order_window.unwrap();
        let per_day = window.max_orders / 3 * 86_400 / window.secs as usize;
        assert!((190_000..200_000).contains(&per_day), "{per_day} orders a day and venue");
        let same = LimitsCfg { order_window: slow.limits.order_window, ..fast.limits.clone() };
        assert_eq!(format!("{same:?}"), format!("{:?}", slow.limits), "only the order window differs");
        let built = registry::build(&fast).unwrap();
        assert!(built.subscriptions()[0].streams.contains(&Stream::Bbo));
        let s = Settings::new(&fast, &Params::validate(&settings::specs(), &fast.params).unwrap()).unwrap();
        assert_eq!(s.quoting.min_requote_ms, 1_112, "about one two-sided requote a second");
    }
}

#[test]
fn should_forget_the_touch_at_a_gap() {
    let mut c = start(&cfg(&[BINANCE], 0, FAST));
    cycle(&mut c, 500, &[BINANCE], dec!(2000.05));
    drive(&mut c, touch(700, BINANCE, dec!(2001.05)));
    drive(&mut c, gap(800, BINANCE));
    drive(&mut c, book(900, BINANCE, dec!(2000.05)));
    let top = c.book(&id(BINANCE)).map(|b| (b.bids[0].price, b.asks[0].price));
    assert_eq!(top, Some((dec!(2000.01), dec!(2000.09))), "the depth after the gap, not the touch before it");
}
