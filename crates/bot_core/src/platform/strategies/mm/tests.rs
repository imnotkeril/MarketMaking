//! Behaviour of the plug-in inside a real [`InstanceCore`]: real risk gate,
//! real paper engine, scripted market. The engine's own maths is tested in
//! `quoting`, the parameters in `settings`.

use std::collections::BTreeSet;

use rust_decimal_macros::dec;
use shared_core::market::{Execution, Instrument, OrderRequest, TradePrint};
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
    let cfg = cfg(&[BINANCE], 0, "");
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
    assert_eq!(sent(&out), pairs(&[BINANCE]), "no backoff: the orders were not rejected");
}

#[test]
fn should_stop_quoting_while_locked() {
    let mut c = start(&cfg(&ALL, 0, ""));
    cycle(&mut c, 500, &ALL, dec!(2000.05));
    drive(&mut c, input(600, InputKind::Kill { on: true, reason: "test".into() }));
    assert_eq!(open(&c), 0);
    for ms in [1_000, 1_500] {
        let out = cycle(&mut c, ms, &ALL, dec!(2000.05));
        assert_eq!((cancels(&out), out.intents.len()), (0, 0), "at {ms}");
    }
    drive(&mut c, input(1_600, InputKind::Kill { on: false, reason: String::new() }));
    assert_eq!(sent(&cycle(&mut c, 2_000, &ALL, dec!(2000.05))), pairs(&ALL));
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
    assert!(c.restore_strategy(&json!([1])).is_err());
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
