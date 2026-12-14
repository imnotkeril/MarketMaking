//! Stats of one instance: equity curve, P&L split, markouts, rates (F3-12). The
//! live host and the replay feed the same [`Stats`], so their numbers compare.
//!
//! The split is counted on its own from fills and prices, never as a remainder:
//!
//! ```text
//! pnl = spread + inventory - fees + funding + unattributed
//! ```
//!
//! - `spread`: every fill against the book mid it traded at.
//! - `inventory`: the position revalued at the account's reference price (mark,
//!   else mid, else last trade), and mark against mid at every fill.
//! - `fees` (positive = paid) and `funding` (positive = received) are the
//!   account's own.
//! - `unattributed` is what the account knows and the stats do not: fills of a
//!   run whose stats were not stored. Anything but 0 otherwise is a bug.
//!
//! ADR-P4: the equity is also given with the retail fees of the same fills, or
//! not at all if they are not known for every fill.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, DurationRound, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::json;
use shared_core::fees::{Role, RETAIL};
use shared_core::market::{ExecEvent, ExecKind, Execution, FillInfo, InstrumentId, MdEvent, MdPayload, Stream};
use shared_core::math::markout::markout;
use shared_core::types::Side;

use super::config::InstanceCfg;
use super::core::{Input, InputKind, InstanceCore, State, StepOut};
use super::store::{EquityPoint, Markout};
use crate::platform::account::Account;
use crate::platform::exec::FeeBook;

/// Markout horizons, seconds.
pub const HORIZONS_S: [u32; 2] = [5, 30];

/// Decimals of the derived numbers in a [`Report`].
const REPORT_DP: u32 = 8;

/// Far below anything an account can notice, above the rounding of an average
/// price.
const TOLERANCE: Decimal = Decimal::from_parts(1, 0, 0, false, 9);

/// Markouts of one horizon, summed up.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkoutSum {
    pub fills: u64,
    /// Sum over the fills, not the mean.
    pub bps: Decimal,
    /// Quote units.
    pub usd: Decimal,
}

/// Everything that has to go on after a restart; part of the saved state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Totals {
    pub spread: Decimal,
    pub inventory: Decimal,
    /// Fees of the counted fills at the chosen tiers and at retail.
    pub fees: Decimal,
    pub fees_retail: Decimal,
    /// Fills without a retail rate.
    pub no_retail: u64,
    pub intents: u64,
    /// Refused orders by code.
    pub refused: BTreeMap<String, u64>,
    pub fills: u64,
    pub maker_fills: u64,
    /// Traded, quote units.
    pub notional: Decimal,
    /// Highest P&L so far, at least 0: the deposit itself.
    pub peak: Decimal,
    pub max_drawdown: Decimal,
    /// Fraction of the peak equity.
    pub max_drawdown_pct: Decimal,
    /// Time in which the strategy could trade.
    pub running_ms: i64,
    pub markouts: BTreeMap<u32, MarkoutSum>,
    /// Fills so far of the orders that are still open.
    pub fill_no: BTreeMap<String, u32>,
}

/// Mean markout of one horizon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkoutMean {
    pub fills: u64,
    /// Plain mean over the fills, positive = good for us.
    pub bps: Decimal,
    /// Sum, quote units.
    pub usd: Decimal,
}

/// The stats at one moment, quote units. See the module doc for the split.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// Equity change since the deposit.
    pub pnl: Decimal,
    pub spread: Decimal,
    pub inventory: Decimal,
    pub fees: Decimal,
    pub funding: Decimal,
    pub unattributed: Decimal,
    /// Equity with the retail fee tier; `None` if some fill has no retail fee.
    pub equity_retail: Option<Decimal>,
    pub max_drawdown: Decimal,
    /// Fraction of the peak equity.
    pub max_drawdown_pct: Decimal,
    /// Hours in which the strategy could trade; the base of the rates.
    pub hours: Decimal,
    /// Orders that passed every check.
    pub orders: u64,
    pub fills: u64,
    pub maker_fills: u64,
    pub refused: u64,
    pub orders_per_hour: Decimal,
    pub fills_per_hour: Decimal,
    pub refused_per_hour: Decimal,
    /// By horizon in seconds, maker fills only.
    pub markouts: BTreeMap<u32, MarkoutMean>,
}

/// Collects the stats of one [`InstanceCore`].
#[derive(Debug)]
pub struct Stats {
    totals: Totals,
}

impl Stats {
    /// Starts at `core` as it is now, going on from `saved`.
    #[must_use]
    pub fn new(_cfg: &InstanceCfg, _core: &InstanceCore, saved: Option<Totals>) -> Self {
        Self { totals: saved.unwrap_or_default() }
    }

    /// Call before the core gets `input`.
    pub fn before(&mut self, _input: &Input, _core: &InstanceCore) {}

    /// Call after every step and resume.
    pub fn after(&mut self, _out: &StepOut, _core: &InstanceCore) {}

    /// Minutes that ended since the last call.
    pub fn take_points(&mut self) -> Vec<EquityPoint> {
        Vec::new()
    }

    /// Markouts measured since the last call.
    pub fn take_markouts(&mut self) -> Vec<Markout> {
        Vec::new()
    }

    /// What has to be saved for a restart.
    #[must_use]
    pub const fn totals(&self) -> &Totals {
        &self.totals
    }

    /// The equity curve at this moment.
    #[must_use]
    pub fn point(&self, _account: &Account) -> EquityPoint {
        unimplemented!()
    }

    /// The stats at this moment.
    #[must_use]
    pub fn report(&self, _account: &Account) -> Report {
        unimplemented!()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use rust_decimal_macros::dec;
    use serde_json::{from_value, to_value};
    use shared_core::fees::FeeSchedule;
    use shared_core::market::{Funding, Mark, OrderKind, StreamGap, Tif};

    use super::super::core::build_account;
    use super::super::ctx::NewOrder;
    use super::super::event::Event;
    use super::super::testkit::{book, btc, cfg, input, instrument, limit, market, t, trade, Scripted};
    use super::*;

    /// Retail 2 / 5 bps; `mm` gets half a basis point for making, pays 2 for taking.
    fn fees() -> BTreeMap<String, FeeSchedule> {
        let schedule = json!({
            "venue": "binance_usdm", "checked": "2026-12-14", "source": "test",
            "tiers": [
                { "id": "retail", "maker_bps": "2", "taker_bps": "5" },
                { "id": "mm", "maker_bps": "-0.5", "taker_bps": "2" }
            ]
        });
        BTreeMap::from([("binance_usdm".to_owned(), from_value(schedule).unwrap())])
    }

    fn on_tier(tier: &str) -> InstanceCfg {
        let mut c = cfg(0);
        c.fee_tier.values_mut().for_each(|t| tier.clone_into(t));
        c
    }

    fn market_order(side: Side, qty: Decimal) -> NewOrder {
        NewOrder { instrument: btc(), side, qty, kind: OrderKind::Market, tif: Tif::Ioc, reduce_only: false }
    }

    /// A core that sends `orders` at its next market event, and its stats.
    struct Rig {
        cfg: InstanceCfg,
        core: InstanceCore,
        stats: Stats,
        orders: Arc<Mutex<Vec<NewOrder>>>,
        points: Vec<EquityPoint>,
        markouts: Vec<Markout>,
    }

    impl Rig {
        fn with(cfg: InstanceCfg, account: Account, generation: u64, at: DateTime<Utc>, saved: Option<Totals>) -> Self {
            let orders = Arc::new(Mutex::new(Vec::new()));
            let queue = Arc::clone(&orders);
            let strategy = Scripted::new(move |event, ctx| {
                if matches!(event, Some(Event::Market(_))) {
                    queue.lock().unwrap().drain(..).for_each(|o| drop(ctx.submit(o)));
                }
            });
            let core = InstanceCore::new(&cfg, account, Box::new(strategy), generation, at).unwrap();
            let stats = Stats::new(&cfg, &core, saved);
            Self { cfg, core, stats, orders, points: Vec::new(), markouts: Vec::new() }
        }

        fn new(tier: &str) -> Self {
            let cfg = on_tier(tier);
            let account = build_account(&cfg, &[instrument()], fees(), t(0)).unwrap();
            Self::with(cfg, account, 1, t(0), None)
        }

        fn started(tier: &str) -> Self {
            let mut r = Self::new(tier);
            r.feed(input(0, InputKind::Start { warmup: false }));
            r.feed(book(1, dec!(99.9), dec!(100.1)));
            r
        }

        fn feed(&mut self, input: Input) {
            self.stats.before(&input, &self.core);
            let mut out = self.core.step(input).unwrap();
            loop {
                self.stats.after(&out, &self.core);
                if out.intents.is_empty() {
                    break;
                }
                out = self.core.resume(Ok(())).unwrap();
            }
            self.points.extend(self.stats.take_points());
            self.markouts.extend(self.stats.take_markouts());
        }

        fn send(&mut self, order: NewOrder, with: Input) {
            self.orders.lock().unwrap().push(order);
            self.feed(with);
            assert!(self.orders.lock().unwrap().is_empty(), "sent");
        }

        fn mark(&mut self, ms: i64, mark: Decimal) {
            self.feed(market(ms, MdPayload::Mark(Mark { mark, index: None })));
        }

        fn funding(&mut self, ms: i64, rate: Decimal, settles: i64) {
            let funding = Funding { rate, funding_time: Some(t(settles)), predicted: true };
            self.feed(market(ms, MdPayload::Funding(funding)));
        }

        fn report(&self) -> Report {
            self.stats.report(self.core.account())
        }

        /// The same instance after a restart at `ms`.
        fn restarted(&self, ms: i64, saved: Option<Totals>) -> Self {
            let mut account = build_account(&self.cfg, &[instrument()], fees(), t(ms)).unwrap();
            let exec = self.core.account().exec();
            let marks = exec.reference_price(&btc()).map(|p| (btc().to_string(), p)).into_iter().collect();
            account.restore(&exec.positions(), &marks, &exec.open_orders(), t(ms)).unwrap();
            let mut r = Self::with(self.cfg.clone(), account, 2, t(ms), saved);
            r.feed(input(ms, InputKind::Start { warmup: false }));
            r
        }
    }

    /// Passive buy of 2 at 99.9 (rebate), mark to 100.5, one funding payment,
    /// then a market sell of 3 at 101: the position flips to -1.
    fn first_half(r: &mut Rig) {
        r.send(limit(Side::Buy, dec!(2), dec!(99.9)), book(1_000, dec!(99.9), dec!(100.1)));
        r.feed(trade(2_000, dec!(99.8), dec!(2), Side::Sell));
        r.mark(3_000, dec!(100.5));
        r.funding(3_100, dec!(0.0001), 4_000);
        r.funding(4_000, dec!(0.0001), 28_804_000);
    }

    fn second_half(r: &mut Rig) {
        r.mark(9_000, dec!(100.5));
        r.send(market_order(Side::Sell, dec!(3)), book(10_000, dec!(101), dec!(101.2)));
        r.mark(20_000, dec!(100));
    }

    /// By hand, with the mid at 100 and later 101.1:
    ///
    /// | part | buy 2 @ 99.9 | held | sell 3 @ 101 | held |
    /// |---|---|---|---|---|
    /// | spread | 2 * 0.1 = 0.2 | | -3 * 0.1 = -0.3 | |
    /// | inventory | 0 | 2 * 0.5 = 1 | -3 * (100.5 - 101.1) = 1.8 | -1 * -0.5 = 0.5 |
    /// | fees | 199.8 * -0.5 bps = -0.00999 | | 303 * 2 bps = 0.0606 | |
    /// | at retail | 199.8 * 2 bps = 0.03996 | | 303 * 5 bps = 0.1515 | |
    /// | funding | | -2 * 100.5 * 0.0001 = -0.0201 | | |
    #[test]
    fn should_split_a_flip_with_funding_and_a_rebate_exactly() {
        let mut r = Rig::started("mm");
        first_half(&mut r);
        second_half(&mut r);

        let s = r.report();
        assert_eq!((s.spread, s.inventory, s.fees, s.funding), (dec!(-0.1), dec!(3.3), dec!(0.05061), dec!(-0.0201)));
        assert_eq!(s.pnl, dec!(3.12929));
        assert_eq!(s.pnl, r.core.account().equity() - r.cfg.deposit);
        assert_eq!(s.spread + s.inventory - s.fees + s.funding, s.pnl, "nothing is left over");
        assert_eq!(s.unattributed, Decimal::ZERO);
        assert_eq!(s.equity_retail, Some(r.cfg.deposit + s.pnl - dec!(0.14085)), "0.19146 at retail instead of 0.05061");
        assert_eq!((s.orders, s.fills, s.maker_fills, s.refused), (2, 2, 1, 0));
        assert_eq!(r.core.account().exec().position(&btc()).qty, dec!(-1), "it did flip");
    }

    #[test]
    fn should_leave_nothing_unattributed_over_a_long_run() {
        let mut r = Rig::started("mm");
        let mut seed = 7_u64;
        let mut roll = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            i64::try_from((seed >> 33) % n).unwrap()
        };
        let mut mid = dec!(100);
        for i in 1..3_000_i64 {
            let ms = i * 2_000;
            mid = (mid + Decimal::new(roll(11) - 5, 1)).clamp(dec!(90), dec!(110));
            let side = if roll(2) == 0 { Side::Buy } else { Side::Sell };
            let qty = Decimal::new(roll(2_000) + 100, 3);
            let order = if roll(3) == 0 { market_order(side, qty) } else { limit(side, qty, mid - Decimal::from(side.sign()) * dec!(0.1)) };
            r.orders.lock().unwrap().push(order);
            r.feed(book(ms, mid - dec!(0.1), mid + dec!(0.1)));
            r.feed(trade(ms + 500, mid - dec!(0.2), Decimal::new(roll(3_000) + 1, 3), Side::Sell));
            r.feed(trade(ms + 600, mid + dec!(0.2), Decimal::new(roll(3_000) + 1, 3), Side::Buy));
            match roll(4) {
                0 => r.mark(ms + 700, mid + Decimal::new(roll(7) - 3, 1)),
                1 => r.funding(ms + 700, Decimal::new(roll(9) - 4, 4), ms + 800),
                _ => r.feed(input(ms + 700, InputKind::Tick)),
            }
        }
        let s = r.report();
        assert!(s.fills > 500 && s.maker_fills > 100 && !s.funding.is_zero(), "a real run: {s:?}");
        assert_eq!(s.unattributed, Decimal::ZERO, "{s:?}");
        assert_eq!(s.pnl, (r.core.account().equity() - r.cfg.deposit).round_dp(REPORT_DP));
        assert!(s.equity_retail.unwrap() < r.core.account().equity(), "retail pays more");
    }

    #[test]
    fn should_measure_passive_fills_at_the_mid_just_before_each_horizon() {
        let mut r = Rig::started("mm");
        first_half(&mut r);
        second_half(&mut r);
        assert_eq!(r.markouts.len(), 1, "5 s after the fill at 2 s");
        // The book of 32.5 s is too new for the horizon at 32 s.
        r.feed(book(32_500, dec!(150), dec!(150.2)));
        r.feed(input(60_000, InputKind::Tick));

        let [five, thirty] = r.markouts.as_slice() else { panic!("the taker fill has none: {:?}", r.markouts) };
        let same = |m: &Markout| (m.client_id.clone(), m.fill_no, m.side.clone(), m.price, m.qty, m.fill_ts);
        assert_eq!(same(five), ("probe-1-1".to_owned(), 0, "BUY".to_owned(), dec!(99.9), dec!(2), t(2_000)));
        assert_eq!(same(five), same(thirty));
        assert_eq!((five.horizon_s, five.mid, five.markout_bps.round_dp(4)), (5, dec!(100), dec!(10.0100)));
        assert_eq!((thirty.horizon_s, thirty.mid, thirty.markout_bps.round_dp(4)), (30, dec!(101.1), dec!(120.1201)));
        let s = r.report();
        assert_eq!((s.markouts[&5].fills, s.markouts[&5].usd, s.markouts[&30].usd), (1, dec!(0.2), dec!(2.4)));
    }

    #[test]
    fn should_not_measure_a_markout_without_a_trusted_book() {
        let stale = |ms| input(ms, InputKind::Stale { instrument: btc(), reason: "test".into() });
        let gap = |ms| market(ms, MdPayload::Gap(StreamGap { stream: Stream::Book, reason: "test".into() }));
        for hole in [stale(6_000), gap(6_000)] {
            let mut r = Rig::started("mm");
            r.send(limit(Side::Buy, dec!(2), dec!(99.9)), book(1_000, dec!(99.9), dec!(100.1)));
            r.feed(trade(2_000, dec!(99.8), dec!(2), Side::Sell));
            r.feed(hole);
            r.feed(book(8_000, dec!(101), dec!(101.2)));
            r.feed(input(40_000, InputKind::Tick));
            let got: Vec<_> = r.markouts.iter().map(|m| (m.horizon_s, m.mid)).collect();
            assert_eq!(got, [(30, dec!(101.1))], "none at 7 s");
            assert!(!r.report().markouts.contains_key(&5));
        }
    }

    #[test]
    fn should_number_the_fills_of_one_order() {
        let mut r = Rig::started("mm");
        r.send(limit(Side::Buy, dec!(2), dec!(99.9)), book(1_000, dec!(99.9), dec!(100.1)));
        for ms in [2_000, 2_100, 2_200] {
            r.feed(trade(ms, dec!(99.8), dec!(0.5), Side::Sell));
        }
        assert_eq!(r.stats.totals().fill_no, BTreeMap::from([("probe-1-1".to_owned(), 3)]));
        r.feed(trade(2_300, dec!(99.8), dec!(5), Side::Sell));
        assert!(r.stats.totals().fill_no.is_empty(), "forgotten when the order is done");
        r.feed(input(8_000, InputKind::Tick));
        assert_eq!(r.markouts.iter().map(|m| m.fill_no).collect::<Vec<_>>(), [0, 1, 2, 3]);
    }

    #[test]
    fn should_track_the_deepest_fall_from_the_highest_equity() {
        let mut r = Rig::started("retail");
        r.send(market_order(Side::Buy, dec!(1)), book(1_000, dec!(99.9), dec!(100.1)));
        let fee = dec!(100.1) * dec!(0.0005);
        for (ms, mark) in [(2_000, 110), (3_000, 104), (4_000, 108), (5_000, 103), (6_000, 109)] {
            r.mark(ms, Decimal::from(mark));
        }
        let s = r.report();
        assert_eq!(s.max_drawdown, dec!(7), "110 to 103");
        let peak = r.cfg.deposit + dec!(110) - dec!(100.1) - fee;
        assert_eq!(s.max_drawdown_pct, (dec!(7) / peak).round_dp(REPORT_DP));
    }

    #[test]
    fn should_count_a_loss_from_the_deposit_as_a_drawdown() {
        let mut r = Rig::started("retail");
        r.send(market_order(Side::Buy, dec!(1)), book(1_000, dec!(99.9), dec!(100.1)));
        r.mark(2_000, dec!(99.1));
        assert_eq!(r.report().max_drawdown, dec!(1) + dec!(100.1) * dec!(0.0005));
    }

    #[test]
    fn should_give_rates_per_hour_of_trading_time() {
        let mut r = Rig::new("mm");
        r.feed(input(0, InputKind::Start { warmup: true }));
        r.send(market_order(Side::Buy, dec!(1)), book(600_000, dec!(99.9), dec!(100.1)));
        r.feed(input(1_800_000, InputKind::EndWarmup));
        r.send(market_order(Side::Buy, dec!(1)), book(1_800_000, dec!(99.9), dec!(100.1)));
        r.send(market_order(Side::Buy, dec!(100)), book(1_900_000, dec!(99.9), dec!(100.1)));
        r.feed(input(1_800_000 + 1_800_000, InputKind::Tick));
        r.feed(input(1_800_000 + 1_800_000, InputKind::Stop));
        r.feed(input(9_000_000, InputKind::Tick));

        let s = r.report();
        assert_eq!(s.hours, dec!(0.5), "neither the warmup nor the time after the stop");
        assert_eq!((s.orders, s.fills, s.refused), (1, 1, 2), "one muted, one over the order limit");
        assert_eq!((s.orders_per_hour, s.fills_per_hour, s.refused_per_hour), (dec!(2), dec!(2), dec!(4)));
        assert_eq!(r.stats.totals().refused, BTreeMap::from([("max_order".to_owned(), 1), ("warmup".to_owned(), 1)]));
    }

    #[test]
    fn should_report_zero_rates_before_the_start() {
        let s = Rig::new("mm").report();
        assert_eq!((s.hours, s.fills_per_hour, s.pnl), (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
        assert_eq!(s.equity_retail, Some(on_tier("mm").deposit));
    }

    #[test]
    fn should_close_one_equity_point_per_minute() {
        let mut r = Rig::new("mm");
        r.feed(input(0, InputKind::Start { warmup: true }));
        r.feed(input(61_000, InputKind::Tick));
        r.feed(input(119_000, InputKind::EndWarmup));
        assert!(r.points.is_empty(), "a warmup has no equity curve");
        r.send(market_order(Side::Buy, dec!(1)), book(119_500, dec!(99.9), dec!(100.1)));
        r.mark(119_900, dec!(103));
        let equity = r.core.account().equity();
        r.mark(120_000, dec!(90));
        let [p] = r.points.as_slice() else { panic!("{:?}", r.points) };
        assert_eq!((p.ts, p.equity), (t(60_000), equity), "as it was when the minute ended");
        assert_eq!((p.realized, p.unrealized), (Decimal::ZERO, dec!(103) - dec!(100.1)));
        assert_eq!((p.fees, p.funding), (dec!(100.1) * dec!(0.0002), Decimal::ZERO));
        assert_eq!(p.equity_retail, Some(equity - dec!(100.1) * dec!(0.0003)));
        assert_eq!(from_value::<Report>(p.detail.clone()).unwrap().pnl, equity - r.cfg.deposit);
        r.feed(input(300_000, InputKind::Tick));
        assert_eq!(r.points.len(), 2, "no invented points for a hole");
        let last = r.stats.point(r.core.account());
        assert_eq!((last.ts, last.equity), (t(300_000), r.core.account().equity()));
    }

    #[test]
    fn should_go_on_after_a_restart_as_if_there_was_none() {
        let mut whole = Rig::started("mm");
        first_half(&mut whole);
        whole.feed(input(8_000, InputKind::Tick));
        let stored = to_value(whole.stats.totals()).unwrap();
        let mut second = whole.restarted(8_000, Some(from_value(stored).unwrap()));
        assert_eq!(second.report(), whole.report(), "nothing moves by the restart itself");
        second_half(&mut whole);
        second_half(&mut second);
        assert_eq!(second.report(), whole.report());
    }

    #[test]
    fn should_say_what_it_cannot_know_after_a_restart_without_stats() {
        for (tier, retail_known) in [("mm", false), ("retail", true)] {
            let mut whole = Rig::started(tier);
            first_half(&mut whole);
            whole.feed(input(8_000, InputKind::Tick));
            let before = whole.report();
            let mut r = whole.restarted(8_000, None);
            second_half(&mut whole);
            second_half(&mut r);
            let (s, full) = (r.report(), whole.report());
            assert_eq!((s.pnl, s.fees, s.funding), (full.pnl, full.fees, full.funding), "the account knows these");
            assert_eq!(s.unattributed, before.spread + before.inventory, "{tier}");
            assert_eq!(s.spread + s.inventory - s.fees + s.funding + s.unattributed, s.pnl);
            assert_eq!(s.equity_retail, retail_known.then(|| r.core.account().equity()), "{tier}");
        }
    }
}
