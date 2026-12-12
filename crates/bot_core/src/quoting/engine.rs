//! Async host of the [`QuotingCore`] (§5.4): feeds it from the [`Bus`] and runs
//! its fixed cycle (default 500ms, `quoting.cycle_interval_ms`).
//!
//! Every quoting decision lives in [`super::core`]; this file only reads the
//! channels, the run mode and the clock, and sends the returned actions in
//! order. A command that cannot be sent (router pipe closed, so nobody is left
//! to trade) is logged and dropped.

use std::time::Duration;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::types::{Fill, Orderbook, PositionState, RegimeState, Venue};
#[cfg(test)]
use shared_core::types::{AlertKind, OrderCmd, PlaceOrderCmd, RunMode, Side};
use tokio::sync::broadcast::Receiver;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::bus::{Bus, PlaceReject};
use crate::clock::SharedClock;
use crate::config::VenueSpreadOffsets;

use super::avellaneda::AsSettings;
use super::event_requote::EventRequoteSettings;
use super::fair_value::FairValueSettings;
use super::lead::LeadSettings;
use super::toxicity::ToxicitySettings;

pub use super::core::{
    aged_quotes, book_lot_step, clamp_to_touch, clamp_to_touch_margin, plan_requote, round_size_to_step, round_to_tick,
    touch_tick, QuoteAction, QuotingConfigValues, QuotingCore, QuotingEngineConfig, RequoteInput, RestingQuote,
    COLLAR_USE_FRACTION,
};

/// Quoting Engine task (§5.4): a [`QuotingCore`] on the bus.
pub struct QuotingEngine {
    bus: Bus,
    /// Time source (S3-B01): the wall clock live, simulated time in the backtest.
    clock: SharedClock,
    core: QuotingCore,
    /// Actions of the current input, sent by [`Self::send_actions`].
    actions: Vec<QuoteAction>,
}

impl QuotingEngine {
    #[must_use]
    pub fn new(bus: Bus, cfg: QuotingEngineConfig) -> Self {
        let clock = crate::clock::system();
        let core = QuotingCore::new(cfg, clock.now(), Uuid::new_v4);
        Self { bus, clock, core, actions: Vec::new() }
    }

    /// Replaces the time source (backtest: simulated time). Live keeps the
    /// default wall clock.
    #[must_use]
    pub fn with_clock(mut self, clock: SharedClock) -> Self {
        self.core.regime.timestamp = clock.now();
        self.clock = clock;
        self
    }

    /// See [`QuotingCore::with_avellaneda`].
    #[must_use]
    pub fn with_avellaneda(mut self, settings: Option<AsSettings>) -> Self {
        self.core = self.core.with_avellaneda(settings);
        self
    }

    /// See [`QuotingCore::with_event_requote`].
    #[must_use]
    pub fn with_event_requote(mut self, settings: EventRequoteSettings) -> Self {
        self.core = self.core.with_event_requote(settings);
        self
    }

    /// See [`QuotingCore::with_lead`].
    #[must_use]
    pub fn with_lead(mut self, settings: LeadSettings) -> Self {
        self.core = self.core.with_lead(settings);
        self
    }

    /// See [`QuotingCore::with_venue_spread_offsets`].
    #[must_use]
    pub fn with_venue_spread_offsets(mut self, offsets: VenueSpreadOffsets) -> Self {
        self.core = self.core.with_venue_spread_offsets(offsets);
        self
    }

    /// See [`QuotingCore::with_inventory_age`].
    #[must_use]
    pub fn with_inventory_age(mut self, secs: u64, min_frac: Decimal) -> Self {
        self.core = self.core.with_inventory_age(secs, min_frac);
        self
    }

    /// See [`QuotingCore::with_max_venue_divergence_bps`].
    #[must_use]
    pub fn with_max_venue_divergence_bps(mut self, bps: Decimal) -> Self {
        self.core = self.core.with_max_venue_divergence_bps(bps);
        self
    }

    /// See [`QuotingCore::with_price_collar_bps`].
    #[must_use]
    pub fn with_price_collar_bps(mut self, collar_bps: Decimal) -> Self {
        self.core = self.core.with_price_collar_bps(collar_bps);
        self
    }

    /// See [`QuotingCore::with_toxicity`].
    #[must_use]
    pub fn with_toxicity(mut self, settings: ToxicitySettings) -> Self {
        self.core = self.core.with_toxicity(settings);
        self
    }

    /// See [`QuotingCore::with_fair_value`].
    #[must_use]
    pub fn with_fair_value(mut self, settings: FairValueSettings) -> Self {
        self.core = self.core.with_fair_value(settings);
        self
    }

    /// See [`QuotingCore::with_touch_margin_ticks`].
    #[must_use]
    pub fn with_touch_margin_ticks(mut self, ticks: u32) -> Self {
        self.core = self.core.with_touch_margin_ticks(ticks);
        self
    }

    /// Runs the quoting loop until the kill switch is triggered. Intended to
    /// be spawned as a `tokio` task.
    pub async fn run(mut self) {
        let mut orderbook_rx = self.bus.subscribe_orderbook();
        let mut regime_rx = self.bus.subscribe_regime();
        let mut position_rx = self.bus.subscribe_positions();
        let mut fill_rx = self.bus.subscribe_fills();
        let mut reject_rx = self.bus.subscribe_place_rejects();
        let mut trade_rx = self.bus.subscribe_trades();
        let tox_on = self.core.toxicity.enabled();

        let mut ticker = tokio::time::interval(Duration::from_millis(self.core.cfg.quoting.cycle_interval_ms));

        loop {
            if self.bus.is_killed() {
                debug!("quoting engine stopping: kill switch active");
                break;
            }

            // Fixed priority instead of tokio's random pick, so a replay is
            // reproducible (S3R-02): own-order news first (rare, and the next
            // decision depends on it), then the cycle, then the two busy feeds.
            // The cycle drains the books, so it can never be starved by them.
            tokio::select! {
                biased;
                Ok(fill) = fill_rx.recv() => {
                    self.on_fill(&fill);
                }
                Ok(reject) = reject_rx.recv() => {
                    self.on_place_reject(&reject);
                }
                Ok(position) = position_rx.recv() => {
                    self.core.on_position(position.net_eth);
                }
                Ok(regime) = regime_rx.recv() => {
                    self.core.on_regime(regime);
                }
                _ = ticker.tick() => {
                    self.drain_updates(&mut orderbook_rx, &mut regime_rx, &mut position_rx);
                    self.run_cycle().await;
                }
                Ok(trade) = trade_rx.recv(), if tox_on => {
                    self.core.on_trade(&trade, self.clock.now());
                }
                Ok(ob) = orderbook_rx.recv() => {
                    let venue = ob.venue;
                    self.core.on_orderbook(ob);
                    self.flush_pulls().await;
                    self.on_book_event(venue, self.clock.now()).await;
                }
            }
        }
    }

    /// Drains any additional pending broadcast messages without blocking, so
    /// a cycle uses the freshest available state even if multiple updates
    /// arrived between ticks.
    fn drain_updates(
        &mut self,
        orderbook_rx: &mut Receiver<Orderbook>,
        regime_rx: &mut Receiver<RegimeState>,
        position_rx: &mut Receiver<PositionState>,
    ) {
        while let Ok(ob) = orderbook_rx.try_recv() {
            self.core.on_orderbook(ob);
        }
        while let Ok(regime) = regime_rx.try_recv() {
            self.core.on_regime(regime);
        }
        while let Ok(position) = position_rx.try_recv() {
            self.core.on_position(position.net_eth);
        }
    }

    fn on_fill(&mut self, fill: &Fill) {
        self.core.on_fill(fill.venue, fill.side, fill.price, self.clock.now());
    }

    fn on_place_reject(&mut self, reject: &PlaceReject) {
        self.core.on_place_reject_at(reject, self.clock.now());
    }

    /// Runs a single quoting cycle for all venues.
    async fn run_cycle(&mut self) {
        let mode = self.bus.run_mode().await;
        self.core.on_cycle(mode, self.clock.now(), &mut self.actions);
        self.send_actions().await;
    }

    /// Acts at once on the side pulls the last lead update started (S3-E02).
    async fn flush_pulls(&mut self) {
        self.flush_pulls_at(self.clock.now()).await;
    }

    async fn flush_pulls_at(&mut self, now: DateTime<Utc>) {
        // The run mode is only read when it matters: this runs on every book.
        if self.core.has_pulls() {
            let mode = self.bus.run_mode().await;
            self.core.flush_pulls(mode, now, &mut self.actions);
            self.send_actions().await;
        }
    }

    /// Event path (S3-E01): requotes the venue whose book just changed.
    async fn on_book_event(&mut self, venue: Venue, now: DateTime<Utc>) {
        if self.core.book_event_due(venue, now) {
            let mode = self.bus.run_mode().await;
            self.core.on_book_event(venue, mode, now, &mut self.actions);
            self.send_actions().await;
        }
    }

    /// Sends the collected actions in order; a full order pipe makes it wait.
    async fn send_actions(&mut self) {
        for action in self.actions.drain(..) {
            match action {
                QuoteAction::Order(cmd) => {
                    if self.bus.order_cmd_tx.send(cmd).await.is_err() {
                        warn!("order_cmd_tx closed, quoting command dropped");
                    }
                }
                QuoteAction::Quote(quote) => {
                    if self.bus.quote_tx.send(quote).is_err() {
                        debug!("no subscribers for quote_tx");
                    }
                }
                QuoteAction::Alert(alert) => {
                    let _ = self.bus.alert_tx.send(alert);
                }
            }
        }
    }
}

/// The engine tests below predate the split (F3-13) and read the state and the
/// per-venue step through the engine.
#[cfg(test)]
impl std::ops::Deref for QuotingEngine {
    type Target = QuotingCore;

    fn deref(&self) -> &QuotingCore {
        &self.core
    }
}

#[cfg(test)]
impl std::ops::DerefMut for QuotingEngine {
    fn deref_mut(&mut self) -> &mut QuotingCore {
        &mut self.core
    }
}

#[cfg(test)]
impl QuotingEngine {
    async fn quote_venue(&mut self, venue: Venue, now: DateTime<Utc>) {
        self.core.quote_venue(venue, now);
        self.core.take_actions(&mut self.actions);
        self.send_actions().await;
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::{Level, Regime};

    fn cfg() -> QuotingEngineConfig {
        QuotingEngineConfig {
            quoting: QuotingConfigValues {
                cycle_interval_ms: 500,
                base_spread_bps: dec!(10),
                max_skew_bps: dec!(25),
                // 2% of $10k = $200 = 0.1 base at mid 2000
                quote_notional_pct: dec!(0.02),
                requote_threshold_bps: dec!(1),
                max_quote_life_ms: 30_000,
            },
            capital_usd: dec!(10000),
            // 40% of $10k = $4000 = 2 base at mid 2000
            max_position_pct: dec!(0.40),
            stale_threshold_ms: 500,
        }
    }

    /// H-U1 defaults: 5% quote, 50% max position of $10k.
    fn cfg_h_u1() -> QuotingEngineConfig {
        let mut c = cfg();
        c.quoting.quote_notional_pct = dec!(0.05);
        c.max_position_pct = dec!(0.50);
        c
    }

    fn orderbook(venue: Venue, mid: Decimal, timestamp: chrono::DateTime<Utc>) -> Orderbook {
        let half = dec!(0.5);
        Orderbook {
            venue,
            bids: vec![Level::new(mid - half, dec!(1))],
            asks: vec![Level::new(mid + half, dec!(1))],
            timestamp,
            sequence: 1,
        }
    }

    #[tokio::test]
    async fn fresh_orderbook_produces_quote_with_zero_skew_when_flat() {
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let mut quote_rx = bus.subscribe_quotes();

        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));

        engine.quote_venue(Venue::Binance, now).await;

        let quote = quote_rx.try_recv().expect("quote sent");
        assert_eq!(quote.venue, Venue::Binance);
        assert_eq!(quote.skew_bps, 0.0);
        // half_spread = 5bps of 2000 = 1.0; bid = 2000-1=1999, ask=2000+1=2001
        assert_eq!(quote.bid, dec!(1999));
        assert_eq!(quote.ask, dec!(2001));
        assert_eq!(quote.bid_size, dec!(0.1));
    }

    #[tokio::test]
    async fn btc_and_eth_quote_the_same_usd_notional_in_their_own_units() {
        // H-B11: $500 per side whatever the pair.
        for (mid, expected_size) in [(dec!(60000), dec!(0.00833)), (dec!(3000), dec!(0.1667))] {
            let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
            let mut engine = QuotingEngine::new(bus.clone(), cfg_h_u1());
            let mut quote_rx = bus.subscribe_quotes();
            let now = Utc::now();
            engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, mid, now));
            engine.quote_venue(Venue::Binance, now).await;
            let q = quote_rx.try_recv().expect("quote sent");
            assert_eq!(q.bid_size.round_dp(expected_size.scale()), expected_size, "mid {mid}");
            assert!((q.bid_size * mid - dec!(500)).abs() < dec!(0.001), "mid {mid}");
            assert_eq!(q.bid_size, q.ask_size);
        }
    }

    #[tokio::test]
    async fn skew_uses_the_max_position_derived_from_the_current_mid() {
        // $5000 max position: 0.0833 BTC at 60k. Long 0.0416667 BTC = half the
        // limit -> skew = half of max_skew (12.5 bps). The same base position
        // on ETH at 3k is only 2.5% of its 1.667 limit.
        let now = Utc::now();
        let skew_at = |mid: Decimal| async move {
            let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
            let mut engine = QuotingEngine::new(bus.clone(), cfg_h_u1());
            let mut quote_rx = bus.subscribe_quotes();
            engine.net_base = dec!(0.0416667);
            engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, mid, now));
            engine.quote_venue(Venue::Binance, now).await;
            quote_rx.try_recv().expect("quote sent").skew_bps
        };
        assert!((skew_at(dec!(60000)).await - 12.5).abs() < 0.01);
        assert!((skew_at(dec!(3000)).await - 0.625).abs() < 0.01);
    }

    #[tokio::test]
    async fn no_valid_mid_means_no_quote_and_a_cancel() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg_h_u1());
        let mut quote_rx = bus.subscribe_quotes();
        let now = Utc::now();
        // zero-priced book: bid 0 / ask 0 -> mid 0
        let mut ob = orderbook(Venue::Binance, dec!(0.5), now);
        ob.bids = vec![Level::new(dec!(0), dec!(1))];
        ob.asks = vec![Level::new(dec!(0), dec!(1))];
        engine.orderbooks.insert(Venue::Binance, ob);
        engine.quote_venue(Venue::Binance, now).await;
        assert!(quote_rx.try_recv().is_err());
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::CancelAllVenue(Venue::Binance))));
        assert!(order_cmd_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn stale_orderbook_sends_cancel_and_alert() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let mut alert_rx = bus.subscribe_alerts();

        let now = Utc::now();
        let stale_time = now - chrono::Duration::milliseconds(1000);
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), stale_time));

        engine.quote_venue(Venue::Binance, now).await;

        let cmd = order_cmd_rx.try_recv().expect("cancel sent");
        assert!(matches!(cmd, OrderCmd::CancelAllVenue(Venue::Binance)));

        let alert = alert_rx.try_recv().expect("alert sent");
        assert_eq!(alert.kind, AlertKind::StaleData);
    }

    #[tokio::test]
    async fn missing_orderbook_sends_cancel_without_alert() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let mut alert_rx = bus.subscribe_alerts();

        let now = Utc::now();
        engine.quote_venue(Venue::Coinbase, now).await;

        let cmd = order_cmd_rx.try_recv().expect("cancel sent");
        assert!(matches!(cmd, OrderCmd::CancelAllVenue(Venue::Coinbase)));
        assert!(alert_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn non_running_mode_cancels_all_venues() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        bus.set_run_mode(RunMode::Paused).await;
        let mut engine = QuotingEngine::new(bus.clone(), cfg());

        let now = Utc::now();
        for venue in Venue::ALL {
            engine.orderbooks.insert(venue, orderbook(venue, dec!(2000), now));
        }

        engine.run_cycle().await;

        for venue in Venue::ALL {
            let cmd = order_cmd_rx.try_recv().expect("cancel sent");
            assert!(matches!(cmd, OrderCmd::CancelAllVenue(v) if v == venue));
        }
    }

    #[tokio::test]
    async fn short_position_applies_negative_skew() {
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let mut quote_rx = bus.subscribe_quotes();

        engine.net_base = dec!(-0.847);
        engine.regime = RegimeState {
            regime: Regime::Ranging,
            confidence: 1.0,
            spread_mult: 1.0,
            size_mult: 1.0,
            timestamp: Utc::now(),
        };

        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;

        let quote = quote_rx.try_recv().expect("quote sent");
        // skew = (-0.847/2.0)*25 = -10.5875bps -> negative skew
        assert!(quote.skew_bps < 0.0);
        // short: both sides move up vs. the flat case (1999 / 2001) so we buy back
        assert!(quote.bid > dec!(1999));
        assert!(quote.ask > dec!(2001));
        // ...but the bid never crosses the touch (book 1999.5 / 2000.5)
        assert!(quote.bid <= dec!(1999.5));
    }

    #[tokio::test]
    async fn should_move_the_reducing_side_to_the_touch_after_the_age_limit() {
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_inventory_age(60, dec!(0.05));
        let mut quote_rx = bus.subscribe_quotes();
        engine.net_base = dec!(0.1); // 5% of max 2.0, skew 1.25 bps

        let t0 = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), t0));
        engine.quote_venue(Venue::Binance, t0).await;
        let q = quote_rx.try_recv().expect("quote sent");
        assert!(q.ask > dec!(2000.5), "ask {} already at the touch", q.ask);
        let young_bid = q.bid;

        let t1 = t0 + chrono::Duration::seconds(61);
        engine.resting.clear();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), t1));
        engine.quote_venue(Venue::Binance, t1).await;
        let q = quote_rx.try_recv().expect("quote sent");
        assert_eq!(q.ask, dec!(2000.5), "aged long: ask joins the best ask");
        assert_eq!(q.bid, young_bid, "the increasing side is unchanged");
    }

    #[tokio::test]
    async fn should_widen_only_the_venue_with_a_spread_offset() {
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
        let offsets = VenueSpreadOffsets { kraken: dec!(2), ..VenueSpreadOffsets::default() };
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_venue_spread_offsets(offsets);
        let mut quote_rx = bus.subscribe_quotes();
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));
        engine.orderbooks.insert(Venue::Kraken, orderbook(Venue::Kraken, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        let plain = quote_rx.try_recv().expect("binance quote");
        engine.quote_venue(Venue::Kraken, now).await;
        let wide = quote_rx.try_recv().expect("kraken quote");
        // 2 bps of 2000 = 0.4 per side
        assert_eq!(plain.bid - wide.bid, dec!(0.4));
        assert_eq!(wide.ask - plain.ask, dec!(0.4));
    }

    #[tokio::test]
    async fn avellaneda_model_takes_over_spread_and_skew_once_the_variance_is_warm() {
        use crate::quoting::avellaneda::{AsSettings, VenueK, MIN_VOL_SAMPLES};
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
        let settings = AsSettings {
            gamma: 0.1,
            tau_s: 60.0,
            vol_halflife_s: 60.0,
            k: VenueK { binance: 0.5, coinbase: 0.27, kraken: 0.38 },
            min_spread_bps: 2.0,
            max_spread_bps: 40.0,
        };
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_avellaneda(Some(settings));
        let mut quote_rx = bus.subscribe_quotes();
        let t0 = Utc::now();
        engine.net_base = dec!(1); // half the 2.0 limit: q = 0.5
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), t0));

        // Cold variance: the linear model (skew 0.5 * 25 = 12.5 bps).
        engine.quote_venue(Venue::Binance, t0).await;
        let q = quote_rx.try_recv().expect("quote sent");
        assert!((q.skew_bps - 12.5).abs() < 1e-9, "{}", q.skew_bps);

        // +-1 bp every 0.5 s -> sigma^2 = 2 bps^2/s.
        let mut mid = 2000.0_f64;
        for i in 0..=MIN_VOL_SAMPLES {
            engine.avellaneda.as_mut().unwrap().observe(mid, t0 + chrono::Duration::milliseconds(500 * i64::from(i)));
            mid *= if i % 2 == 0 { (1e-4_f64).exp() } else { (-1e-4_f64).exp() };
        }
        engine.resting.clear();
        engine.quote_venue(Venue::Binance, t0).await;
        let q = quote_rx.try_recv().expect("quote sent");
        // skew = 0.5 * 0.1 * 2 * 60 = 6 bps; half = 6 + 10 ln 1.2 = 7.82 bps
        assert!((q.skew_bps - 6.0).abs() < 1e-6, "{}", q.skew_bps);
        // bid = 2000 - 2000 * (7.8232 + 6) bps = 1997.235 -> 1997.2 on the 0.1 grid
        assert_eq!(q.bid, dec!(1997.2));
        // ask = 2000 + 1.5646 - 1.2 = 2000.36 is inside the book: joins the best ask
        assert_eq!(q.ask, dec!(2000.5));
    }

    #[tokio::test]
    async fn heavy_skew_never_crosses_the_book() {
        // H-B10: skew larger than the half-spread put asks 16-19 bps below the
        // market and every buy print filled them.
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let mut quote_rx = bus.subscribe_quotes();
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));

        engine.net_base = dec!(2); // long at the limit: skew +25bps, half-spread 5bps
        engine.quote_venue(Venue::Binance, now).await;
        let q = quote_rx.try_recv().expect("quote sent");
        assert!(q.ask >= dec!(2000.5), "ask {} crosses best ask", q.ask);
        assert!(q.bid < q.ask);

        engine.resting.clear();
        engine.net_base = dec!(-2); // short at the limit
        engine.quote_venue(Venue::Binance, now).await;
        let q = quote_rx.try_recv().expect("quote sent");
        assert!(q.bid <= dec!(1999.5), "bid {} crosses best bid", q.bid);
        assert!(q.bid < q.ask);
    }

    // ---- order placement / passive requote (H-B7: the engine never placed orders) ----

    fn input(bid: Decimal, ask: Decimal, now: chrono::DateTime<Utc>) -> RequoteInput {
        RequoteInput {
            desired_bid: bid,
            desired_ask: ask,
            size: dec!(0.1),
            half_spread: dec!(1),
            threshold: dec!(0.2),
            max_life_ms: 30_000,
            now,
        }
    }

    fn resting(bid: Decimal, ask: Decimal, placed_at: chrono::DateTime<Utc>) -> RestingQuote {
        RestingQuote { bid: Some(bid), ask: Some(ask), size: dec!(0.1), placed_at }
    }

    #[test]
    fn requote_first_quote_uses_desired() {
        let now = Utc::now();
        assert_eq!(plan_requote(&input(dec!(1999), dec!(2001), now), None), Some((dec!(1999), dec!(2001))));
    }

    #[test]
    fn requote_unchanged_market_keeps_orders() {
        let now = Utc::now();
        let r = resting(dec!(1999), dec!(2001), now);
        assert_eq!(plan_requote(&input(dec!(1999.1), dec!(2001.1), now), Some(&r)), None);
    }

    #[test]
    fn requote_market_falling_keeps_bid_and_tightens_ask() {
        // mid 2000 -> 1999.5: desired bid 1998.5 (toward our bid: hold 1999),
        // desired ask 2000.5 is 0.5 below the resting 2001 (> 0.2 threshold): move it
        let now = Utc::now();
        let r = resting(dec!(1999), dec!(2001), now);
        assert_eq!(
            plan_requote(&input(dec!(1998.5), dec!(2000.5), now), Some(&r)),
            Some((dec!(1999), dec!(2000.5)))
        );
    }

    #[test]
    fn requote_market_ran_through_bid_pulls_it() {
        // desired bid 1997.8 is more than a half-spread (1.0) below the resting 1999
        let now = Utc::now();
        let r = resting(dec!(1999), dec!(2001), now);
        let (bid, _) = plan_requote(&input(dec!(1997.8), dec!(1999.8), now), Some(&r)).expect("requote");
        assert_eq!(bid, dec!(1997.8));
    }

    #[test]
    fn requote_filled_side_is_replaced() {
        let now = Utc::now();
        let mut r = resting(dec!(1999), dec!(2001), now);
        r.bid = None;
        assert_eq!(
            plan_requote(&input(dec!(1999), dec!(2001), now), Some(&r)),
            Some((dec!(1999), dec!(2001)))
        );
    }

    #[test]
    fn requote_size_change_keeps_passive_prices() {
        // Regime flips change size_mult every few seconds; re-centring on a
        // size change would throw away the passive side's progress (H-B7b).
        let now = Utc::now();
        let r = resting(dec!(1999), dec!(2001), now);
        let mut inp = input(dec!(1998.5), dec!(2000.5), now);
        inp.size = dec!(0.05);
        assert_eq!(plan_requote(&inp, Some(&r)), Some((dec!(1999), dec!(2000.5))));
        // unchanged prices still re-send so the new size reaches the book
        let mut same = input(dec!(1999), dec!(2001), now);
        same.size = dec!(0.05);
        assert_eq!(plan_requote(&same, Some(&r)), Some((dec!(1999), dec!(2001))));
    }

    #[test]
    fn requote_old_quote_is_refreshed() {
        let now = Utc::now();
        let r = resting(dec!(1999), dec!(2001), now - chrono::Duration::seconds(31));
        assert_eq!(
            plan_requote(&input(dec!(1999.1), dec!(2001.1), now), Some(&r)),
            Some((dec!(1999.1), dec!(2001.1)))
        );
    }

    #[tokio::test]
    async fn fresh_quote_places_post_only_bid_and_ask() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));

        engine.quote_venue(Venue::Binance, now).await;

        let mut placed = Vec::new();
        while let Ok(cmd) = order_cmd_rx.try_recv() {
            if let OrderCmd::Place(p) = cmd {
                assert!(p.post_only);
                assert_eq!(p.venue, Venue::Binance);
                placed.push((p.side, p.price, p.size));
            }
        }
        assert_eq!(placed, vec![(Side::Buy, dec!(1999), dec!(0.1)), (Side::Sell, dec!(2001), dec!(0.1))]);

        // same market next cycle: nothing re-sent
        engine.quote_venue(Venue::Binance, now).await;
        assert!(order_cmd_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn f05_orders_carry_the_aggregated_mid_of_the_fresh_venues() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));
        engine.orderbooks.insert(Venue::Coinbase, orderbook(Venue::Coinbase, dec!(2002), now));
        // A dead feed must not drag the aggregated mid.
        engine.orderbooks.insert(
            Venue::Kraken,
            orderbook(Venue::Kraken, dec!(3000), now - chrono::Duration::seconds(30)),
        );

        engine.quote_venue(Venue::Binance, now).await;

        let mut mids = Vec::new();
        while let Ok(cmd) = order_cmd_rx.try_recv() {
            if let OrderCmd::Place(p) = cmd {
                mids.push(p.mid_at_quote);
            }
        }
        assert_eq!(mids, vec![Some(dec!(2001)), Some(dec!(2001))], "bid and ask carry the aggregated mid");
    }

    fn placed_count(rx: &mut crate::bus::OrderCmdReceiver) -> (usize, usize) {
        let (mut places, mut cancels) = (0, 0);
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                OrderCmd::Place(_) => places += 1,
                OrderCmd::CancelAllVenue(_) => cancels += 1,
                OrderCmd::Cancel(_) => {}
            }
        }
        (places, cancels)
    }

    #[tokio::test]
    async fn should_not_quote_a_venue_whose_mid_is_far_from_every_peer() {
        // Live 2026-11-23: Coinbase ETH book stuck 60 bps under Binance and
        // Kraken; the bot sold there below the real market until the daily
        // loss kill.
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut alerts = bus.subscribe_alerts();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_max_venue_divergence_bps(dec!(25));
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(1800.5), now));
        engine.orderbooks.insert(Venue::Kraken, orderbook(Venue::Kraken, dec!(1800.6), now));
        engine.orderbooks.insert(Venue::Coinbase, orderbook(Venue::Coinbase, dec!(1789.7), now));

        engine.quote_venue(Venue::Coinbase, now).await;
        assert_eq!(placed_count(&mut order_cmd_rx), (0, 1), "diverged venue is pulled, not quoted");
        let alert = alerts.try_recv().expect("one alert");
        assert!(alert.message.contains("bps from the nearest venue"), "{}", alert.message);
        engine.quote_venue(Venue::Coinbase, now).await;
        assert!(alerts.try_recv().is_err(), "alert once per episode");

        // The correct venues still quote: each has a close peer.
        while order_cmd_rx.try_recv().is_ok() {}
        engine.quote_venue(Venue::Binance, now).await;
        assert_eq!(placed_count(&mut order_cmd_rx).0, 2);

        // Book back in line: Coinbase quotes again.
        engine.orderbooks.insert(Venue::Coinbase, orderbook(Venue::Coinbase, dec!(1800.4), now));
        engine.quote_venue(Venue::Coinbase, now).await;
        assert_eq!(placed_count(&mut order_cmd_rx).0, 2);
    }

    #[tokio::test]
    async fn should_quote_when_no_fresh_peer_exists_or_the_check_is_off() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_max_venue_divergence_bps(dec!(25));
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Coinbase, orderbook(Venue::Coinbase, dec!(1789.7), now));
        // The only peer is stale: nothing to judge against.
        engine.orderbooks.insert(
            Venue::Binance,
            orderbook(Venue::Binance, dec!(1800.5), now - chrono::Duration::seconds(30)),
        );
        engine.quote_venue(Venue::Coinbase, now).await;
        assert_eq!(placed_count(&mut order_cmd_rx).0, 2);

        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()); // default: off
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(1800.5), now));
        engine.orderbooks.insert(Venue::Coinbase, orderbook(Venue::Coinbase, dec!(1789.7), now));
        engine.quote_venue(Venue::Coinbase, now).await;
        assert_eq!(placed_count(&mut order_cmd_rx).0, 2);
    }

    fn book(bid: Decimal, ask: Decimal, timestamp: chrono::DateTime<Utc>) -> Orderbook {
        Orderbook {
            venue: Venue::Binance,
            bids: vec![Level::new(bid, dec!(1))],
            asks: vec![Level::new(ask, dec!(1))],
            timestamp,
            sequence: 1,
        }
    }

    #[tokio::test]
    async fn adv_held_bid_after_a_gap_is_never_above_the_best_ask() {
        // H-R1 R-04: short at the limit, bid joined 1999.5, book gaps to
        // 1998.7 / 1998.8; the held bid used to be re-sent through the ask.
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.net_base = dec!(-2);
        engine.orderbooks.insert(Venue::Binance, book(dec!(1999.5), dec!(2000.5), now));
        engine.quote_venue(Venue::Binance, now).await;
        while order_cmd_rx.try_recv().is_ok() {}

        engine.orderbooks.insert(Venue::Binance, book(dec!(1998.7), dec!(1998.8), now));
        engine.quote_venue(Venue::Binance, now).await;
        let mut bid = None;
        let mut ask = None;
        while let Ok(cmd) = order_cmd_rx.try_recv() {
            if let OrderCmd::Place(p) = cmd {
                match p.side {
                    Side::Buy => bid = Some(p.price),
                    Side::Sell => ask = Some(p.price),
                }
            }
        }
        let (bid, ask) = (bid.expect("bid re-posted"), ask.expect("ask re-posted"));
        assert!(bid < dec!(1998.8), "bid {bid} crosses best ask 1998.8");
        assert!(ask > dec!(1998.7), "ask {ask} crosses best bid 1998.7");
    }

    #[tokio::test]
    async fn held_quote_that_the_market_ran_through_without_requote_trigger_is_pulled() {
        // Plan says "keep" (desired within the hold band) but the resting bid
        // now sits at or above the best ask: it must be re-posted.
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, book(dec!(1999.5), dec!(2000.5), now));
        engine.resting.insert(
            Venue::Binance,
            RestingQuote { bid: Some(dec!(1999.5)), ask: Some(dec!(2001)), size: dec!(0.1), placed_at: now },
        );
        // gap down: desired bid ~1998.2 is within a half-spread (1.0) of the held 1999.5? no -
        // make the gap small enough that the plan holds: best ask 1999.4 < held bid 1999.5
        engine.orderbooks.insert(Venue::Binance, book(dec!(1999.3), dec!(1999.4), now));
        engine.quote_venue(Venue::Binance, now).await;
        let mut bids = Vec::new();
        while let Ok(cmd) = order_cmd_rx.try_recv() {
            if let OrderCmd::Place(p) = cmd {
                if p.side == Side::Buy {
                    bids.push(p.price);
                }
            }
        }
        assert_eq!(bids.len(), 1, "crossing held bid must be re-posted");
        assert!(bids[0] < dec!(1999.4));
    }

    #[tokio::test]
    async fn first_quote_after_a_stale_period_cancels_the_venue_before_posting() {
        // H-B14: the engine forgets `resting` when it goes stale; the re-post
        // must still be preceded by a CancelAllVenue for that venue.
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        while order_cmd_rx.try_recv().is_ok() {}

        let later = now + chrono::Duration::milliseconds(1000);
        engine.quote_venue(Venue::Binance, later).await; // stale
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::CancelAllVenue(Venue::Binance))));
        while order_cmd_rx.try_recv().is_ok() {}

        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), later));
        engine.quote_venue(Venue::Binance, later).await; // fresh again
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::CancelAllVenue(Venue::Binance))));
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::Place(p)) if p.side == Side::Buy));
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::Place(p)) if p.side == Side::Sell));
    }

    #[tokio::test]
    async fn fill_clears_side_and_next_cycle_requotes() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        while order_cmd_rx.try_recv().is_ok() {}

        engine.on_fill(&Fill {
            fill_id: "f1".into(),
            order_id: "o1".into(),
            venue: Venue::Binance,
            side: Side::Buy,
            size: dec!(0.1),
            price: dec!(1999),
            fee: Decimal::ZERO,
            pnl: None,
            timestamp: now,
            mid_at_quote: None,
            mid_at_fill: None,
        });
        engine.quote_venue(Venue::Binance, now).await;

        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::CancelAllVenue(Venue::Binance))));
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::Place(p)) if p.side == Side::Buy));
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::Place(p)) if p.side == Side::Sell));
    }

    // ---- B-01: venue-touch margin (R-25) and reject feedback (R-09) ----

    fn tight_book(timestamp: chrono::DateTime<Utc>) -> Orderbook {
        Orderbook {
            venue: Venue::Binance,
            bids: vec![Level::new(dec!(2000.00), dec!(1)), Level::new(dec!(1999.99), dec!(1))],
            asks: vec![Level::new(dec!(2000.01), dec!(1)), Level::new(dec!(2000.02), dec!(1))],
            timestamp,
            sequence: 1,
        }
    }

    fn drain_places(rx: &mut crate::bus::OrderCmdReceiver) -> Vec<PlaceOrderCmd> {
        let mut out = Vec::new();
        while let Ok(cmd) = rx.try_recv() {
            if let OrderCmd::Place(p) = cmd {
                out.push(p);
            }
        }
        out
    }

    #[test]
    fn touch_tick_is_the_finest_price_step_in_the_top_of_the_book() {
        let now = Utc::now();
        assert_eq!(touch_tick(&tight_book(now)), dec!(0.01));
        assert_eq!(touch_tick(&book(dec!(1999.5), dec!(2000.5), now)), dec!(0.1));
        assert_eq!(touch_tick(&book(dec!(60000), dec!(60001), now)), dec!(1));
    }

    #[test]
    fn should_round_the_bid_down_and_the_ask_up_to_the_tick() {
        let (bid, ask) = round_to_tick(dec!(61535.428336123456789), dec!(61560.000000000000001), dec!(0.01));
        assert_eq!((bid, ask), (dec!(61535.42), dec!(61560.01)));
        // already on the grid: unchanged
        assert_eq!(round_to_tick(dec!(2000.10), dec!(2000.30), dec!(0.1)), (dec!(2000.1), dec!(2000.3)));
        // whole-dollar tick
        assert_eq!(round_to_tick(dec!(60000.9), dec!(60001.1), dec!(1)), (dec!(60000), dec!(60002)));
        // a non-positive tick is a no-op
        assert_eq!(round_to_tick(dec!(1.2345), dec!(1.2355), Decimal::ZERO), (dec!(1.2345), dec!(1.2355)));
    }

    #[test]
    fn should_round_the_size_down_to_the_book_lot_step() {
        let now = Utc::now();
        let mut b = book(dec!(1999.5), dec!(2000.5), now);
        b.bids[0].size = dec!(1.2345);
        assert_eq!(book_lot_step(&b), dec!(0.0001));
        assert_eq!(round_size_to_step(dec!(0.24999918273645), dec!(0.0001)), dec!(0.2499));
        // a coarse estimated step would cut >1% (0.25 -> 0 at step 1): left as is
        assert_eq!(round_size_to_step(dec!(0.25), dec!(1)), dec!(0.25));
        assert_eq!(round_size_to_step(dec!(0.25), dec!(0.1)), dec!(0.25));
        assert_eq!(round_size_to_step(dec!(0.5), Decimal::ZERO), dec!(0.5));
    }

    #[tokio::test]
    async fn should_send_quote_prices_on_the_book_tick_grid() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(1800.5), now));
        let tick = touch_tick(&engine.orderbooks[&Venue::Binance]);
        let lot = book_lot_step(&engine.orderbooks[&Venue::Binance]);
        engine.quote_venue(Venue::Binance, now).await;
        let mut placed = 0;
        while let Ok(cmd) = order_cmd_rx.try_recv() {
            if let OrderCmd::Place(p) = cmd {
                assert_eq!(p.price % tick, Decimal::ZERO, "{} not on the {tick} grid", p.price);
                assert!(p.size > Decimal::ZERO && p.size <= dec!(1), "size {} vs lot {lot}", p.size);
                placed += 1;
            }
        }
        assert_eq!(placed, 2);
    }

    #[test]
    fn clamp_with_margin_keeps_both_sides_a_margin_off_the_opposite_touch() {
        let (bb, ba, tick) = (dec!(1999.5), dec!(2000.5), dec!(0.1));
        // A bid one tick under the ask is within the margin: join the bid instead.
        assert_eq!(clamp_to_touch_margin(dec!(2000.4), dec!(2001), bb, ba, tick), (dec!(1999.5), dec!(2001)));
        // ...two ticks under is fine.
        assert_eq!(clamp_to_touch_margin(dec!(2000.3), dec!(2001), bb, ba, tick), (dec!(2000.3), dec!(2001)));
        // An ask one tick over the bid is within the margin: join the ask instead.
        assert_eq!(clamp_to_touch_margin(dec!(1999), dec!(1999.6), bb, ba, tick), (dec!(1999), dec!(2000.5)));
        // Zero margin is the old rule: only at or through the touch.
        assert_eq!(clamp_to_touch_margin(dec!(2000.4), dec!(1999.6), bb, ba, Decimal::ZERO), (dec!(2000.4), dec!(1999.6)));
    }

    #[tokio::test]
    async fn quotes_keep_the_configured_margin_off_the_venues_own_touch() {
        // One-tick spread 2000.00 / 2000.01, short at the limit (skew pushes the bid up).
        let now = Utc::now();
        for (margin, expected_bid) in [(1, dec!(2000.00)), (2, dec!(1999.99))] {
            let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
            let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_touch_margin_ticks(margin);
            engine.net_base = dec!(-2);
            engine.orderbooks.insert(Venue::Binance, tight_book(now));
            engine.quote_venue(Venue::Binance, now).await;
            let bid = drain_places(&mut order_cmd_rx).into_iter().find(|p| p.side == Side::Buy).expect("bid").price;
            assert_eq!(bid, expected_bid, "margin {margin} ticks");
        }
    }

    #[tokio::test]
    async fn a_rejected_side_is_cleared_and_reposted_next_cycle() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        let first = drain_places(&mut order_cmd_rx);
        let bid_id = first.iter().find(|p| p.side == Side::Buy).expect("bid").client_order_id;

        engine.on_place_reject(&PlaceReject {
            venue: Venue::Binance,
            side: Side::Buy,
            client_order_id: bid_id,
            reason: "post_only_cross".into(),
        });
        let r = engine.resting[&Venue::Binance];
        assert_eq!((r.bid, r.ask.is_some()), (None, true), "only the rejected side is cleared");

        // Same market, inside the 1 s backoff: nothing is sent, the resting ask stays.
        engine.quote_venue(Venue::Binance, now).await;
        assert!(order_cmd_rx.try_recv().is_err(), "backed off: no cancel, no place");
        assert!(engine.resting[&Venue::Binance].ask.is_some());

        // Backoff over: only the rejected side is re-posted, without a cancel.
        let later = now + chrono::Duration::milliseconds(1_100);
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), later));
        engine.quote_venue(Venue::Binance, later).await;
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::Place(p)) if p.side == Side::Buy));
        assert!(order_cmd_rx.try_recv().is_err(), "no cancel, no ask re-post");
        let r = engine.resting[&Venue::Binance];
        assert!(r.bid.is_some() && r.ask.is_some());
    }

    fn reject_of(engine: &QuotingEngine, side: Side) -> PlaceReject {
        PlaceReject {
            venue: Venue::Binance,
            side,
            client_order_id: engine.sent_ids[&(Venue::Binance, side)],
            reason: "price_collar".into(),
        }
    }

    #[tokio::test]
    async fn a_persistent_reject_backs_off_exponentially_up_to_30s_and_a_fill_resets_it() {
        let (bus, mut rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        let mut now = Utc::now();
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        while rx.try_recv().is_ok() {}
        let mut waits = Vec::new();
        for i in 0..8 {
            let rej = reject_of(&engine, Side::Buy);
            engine.on_place_reject_at(&rej, now);
            let until = engine.reject_backoff[&(Venue::Binance, Side::Buy)].until;
            waits.push((until - now).num_milliseconds());
            // the instant the backoff ends the bid is posted again (and rejected again)
            now = until;
            engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
            engine.quote_venue(Venue::Binance, now).await;
            let places = drain_places(&mut rx);
            assert!(places.iter().any(|p| p.side == Side::Buy), "the bid is re-posted");
            if i < 4 {
                assert_eq!(places.len(), 1, "only the bid is re-posted");
            } // later the 30 s quote life also expires: a normal full requote
        }
        assert_eq!(waits, vec![1_000, 2_000, 4_000, 8_000, 16_000, 30_000, 30_000, 30_000]);

        // Within the wait the cycle sends nothing at all.
        let rej = reject_of(&engine, Side::Buy);
        engine.on_place_reject_at(&rej, now);
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        assert!(rx.try_recv().is_err());

        // A fill of that side resets the streak.
        assert!(engine.reject_backoff.contains_key(&(Venue::Binance, Side::Buy)));
        engine.on_fill(&Fill {
            fill_id: "f1".into(),
            order_id: "o1".into(),
            venue: Venue::Binance,
            side: Side::Buy,
            size: dec!(0.1),
            price: dec!(1999),
            fee: Decimal::ZERO,
            pnl: None,
            timestamp: now,
            mid_at_quote: None,
            mid_at_fill: None,
        });
        assert!(!engine.reject_backoff.contains_key(&(Venue::Binance, Side::Buy)));
    }

    #[tokio::test]
    async fn a_reject_streak_restarts_after_a_quiet_period() {
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        let now = Utc::now();
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        let rej = reject_of(&engine, Side::Buy);
        engine.on_place_reject_at(&rej, now);
        engine.on_place_reject_at(&rej, now + chrono::Duration::seconds(1));
        assert_eq!(engine.reject_backoff[&(Venue::Binance, Side::Buy)].streak, 2);
        engine.on_place_reject_at(&rej, now + chrono::Duration::seconds(120));
        assert_eq!(engine.reject_backoff[&(Venue::Binance, Side::Buy)].streak, 1);
    }

    #[tokio::test]
    async fn both_sides_backed_off_sends_nothing_and_one_side_backed_off_leaves_it_out() {
        let now = Utc::now();
        let (bus, mut rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        while rx.try_recv().is_ok() {}
        let (rb, ra) = (reject_of(&engine, Side::Buy), reject_of(&engine, Side::Sell));
        engine.on_place_reject_at(&rb, now);
        engine.on_place_reject_at(&ra, now);
        engine.quote_venue(Venue::Binance, now).await;
        assert!(rx.try_recv().is_err(), "both sides backed off");

        // The market moves: the ask must follow but the bid stays out (backed off).
        let (bus, mut rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        while rx.try_recv().is_ok() {}
        let rb = reject_of(&engine, Side::Buy);
        engine.on_place_reject_at(&rb, now);
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2010), now));
        engine.quote_venue(Venue::Binance, now).await;
        assert!(matches!(rx.try_recv(), Ok(OrderCmd::CancelAllVenue(_))));
        assert!(matches!(rx.try_recv(), Ok(OrderCmd::Place(p)) if p.side == Side::Sell));
        assert!(rx.try_recv().is_err(), "no bid while backed off");
        assert!(engine.resting[&Venue::Binance].bid.is_none());
    }

    // ---- S2R-03: widening is clamped to the price collar ----

    #[tokio::test]
    async fn chaotic_regime_full_skew_and_max_toxicity_stay_inside_the_collar() {
        // Review numbers: base 10 bps, chaotic x2.5 -> half-spread 12.5 bps;
        // toxicity factor 2 x direction 1.5 = x3; long at the limit -> skew 25 bps.
        // Unclamped the bid sits 62.5 bps under mid, past the 50 bps collar.
        let now = Utc::now();
        let setup = |collar: Option<Decimal>| {
            let (bus, _rx, _p) = Bus::new();
            let mut engine = QuotingEngine::new(bus, cfg());
            if let Some(c) = collar {
                engine = engine.with_price_collar_bps(c);
            }
            engine.regime.spread_mult = 2.5;
            engine.net_base = dec!(2);
            engine.tox_mults = (dec!(3), dec!(2));
            engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
            engine
        };
        let (bid, _) = quote_bid_ask(&mut setup(None), now).await;
        assert_eq!(bid, dec!(1987.5), "62.5 bps under mid without the clamp");
        let (bid, ask) = quote_bid_ask(&mut setup(Some(dec!(50))), now).await;
        assert_eq!(bid, dec!(1991), "clamped to 0.9 x 50 bps = 45 bps from fair");
        assert!((dec!(2000) - bid) / dec!(2000) * dec!(10000) <= dec!(50));
        assert!(ask >= dec!(2000.5));
    }

    #[tokio::test]
    async fn the_collar_clamp_leaves_ordinary_quotes_alone() {
        let now = Utc::now();
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_price_collar_bps(dec!(50));
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        assert_eq!(quote_bid_ask(&mut engine, now).await, (dec!(1999), dec!(2001)));
    }

    #[tokio::test]
    async fn a_reject_for_an_order_that_was_already_replaced_is_ignored() {
        let (bus, mut order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        while order_cmd_rx.try_recv().is_ok() {}

        engine.on_place_reject(&PlaceReject {
            venue: Venue::Binance,
            side: Side::Buy,
            client_order_id: Uuid::new_v4(), // not the bid we last sent
            reason: "old".into(),
        });
        assert!(engine.resting[&Venue::Binance].bid.is_some());
        engine.quote_venue(Venue::Binance, now).await;
        assert!(order_cmd_rx.try_recv().is_err(), "nothing re-sent");
    }

    // ---- S2-T03: fair value (microprice / OFI) ----

    fn touch_book(venue: Venue, bid: (Decimal, Decimal), ask: (Decimal, Decimal), ts: DateTime<Utc>) -> Orderbook {
        Orderbook {
            venue,
            bids: vec![Level::new(bid.0, bid.1)],
            asks: vec![Level::new(ask.0, ask.1)],
            timestamp: ts,
            sequence: 1,
        }
    }

    async fn quote_bid_ask(engine: &mut QuotingEngine, now: DateTime<Utc>) -> (Decimal, Decimal) {
        let mut quote_rx = engine.bus.subscribe_quotes();
        engine.quote_venue(Venue::Binance, now).await;
        let q = quote_rx.try_recv().expect("quote sent");
        (q.bid, q.ask)
    }

    #[tokio::test]
    async fn microprice_mode_centres_the_quotes_on_the_size_weighted_touch() {
        let now = Utc::now();
        // mid 2000, micro (1999.5*3 + 2000.5*1)/4 = 1999.75: heavy ask pushes fair down.
        let book = touch_book(Venue::Binance, (dec!(1999.5), dec!(1)), (dec!(2000.5), dec!(3)), now);
        let settings = FairValueSettings { mode: crate::config::FairValueMode::Microprice, ..FairValueSettings::default() };
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_fair_value(settings);
        engine.on_orderbook(book.clone());
        let (bid, ask) = quote_bid_ask(&mut engine, now).await;
        // raw 1998.75 / 2000.75 on the book's 0.1 grid: bid down, ask up,
        // centre still the microprice
        assert_eq!((bid, ask), (dec!(1998.7), dec!(2000.8)));
        assert_eq!((bid + ask) / dec!(2), dec!(1999.75), "centred on the microprice");

        // default (mid) with the same book: centred on 2000
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        engine.on_orderbook(book);
        assert_eq!(quote_bid_ask(&mut engine, now).await, (dec!(1999), dec!(2001)));
    }

    #[tokio::test]
    async fn ofi_shift_moves_the_centre_but_keeps_spread_and_touch_bounds() {
        let now = Utc::now();
        for (bid_qty, ask_qty, sign) in [(dec!(500), dec!(5), 1), (dec!(5), dec!(500), -1)] {
            let settings = FairValueSettings { ofi_alpha_bps: dec!(1), ..FairValueSettings::default() };
            let (bus, _rx, _p) = Bus::new();
            let mut engine = QuotingEngine::new(bus, cfg()).with_fair_value(settings);
            // 31 s of a steady touch (depth 5), then one-sided flow at `now`.
            let mut ms = 31_000;
            while ms > 0 {
                let ts = now - chrono::Duration::milliseconds(ms);
                engine.on_orderbook(touch_book(Venue::Binance, (dec!(1999.5), dec!(5)), (dec!(2000.5), dec!(5)), ts));
                ms -= 250;
            }
            engine.on_orderbook(touch_book(Venue::Binance, (dec!(1999.5), bid_qty), (dec!(2000.5), ask_qty), now));
            let (bid, ask) = quote_bid_ask(&mut engine, now).await;
            // |shift| capped at 0.5 bps of 2000 = 0.1
            let shift = dec!(0.1) * Decimal::from(sign);
            assert_eq!((bid, ask), (dec!(1999) + shift, dec!(2001) + shift));
            assert!(bid < ask);
            assert_eq!(ask - bid, dec!(2), "spread unchanged");
            assert!(bid <= dec!(1999.5) && ask >= dec!(2000.5), "never through the touch");
        }
    }

    #[tokio::test]
    async fn stale_lead_book_falls_back_to_mid() {
        let now = Utc::now();
        let settings = FairValueSettings { mode: crate::config::FairValueMode::Microprice, ..FairValueSettings::default() };
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_fair_value(settings);
        // Coinbase is fresh; the Binance book is 2 s old (stale threshold 500 ms).
        engine.on_orderbook(touch_book(Venue::Binance, (dec!(1999.5), dec!(1)), (dec!(2000.5), dec!(3)), now - chrono::Duration::seconds(2)));
        engine.on_orderbook(touch_book(Venue::Coinbase, (dec!(1999.5), dec!(1)), (dec!(2000.5), dec!(1)), now));
        let mut quote_rx = engine.bus.subscribe_quotes();
        engine.quote_venue(Venue::Coinbase, now).await;
        let q = quote_rx.try_recv().expect("quote sent");
        assert_eq!((q.bid, q.ask), (dec!(1999), dec!(2001)));
    }

    // ---- S2-T02: toxicity-adaptive spread ----

    fn tox_on() -> ToxicitySettings {
        ToxicitySettings { enabled: true, ..ToxicitySettings::default() }
    }

    fn flow_trade(side: Side) -> shared_core::types::Trade {
        shared_core::types::Trade {
            trade_id: "t".to_string(),
            venue: Venue::Binance,
            side,
            size: dec!(0.1),
            price: dec!(2000),
            timestamp: Utc::now(),
            is_our_fill: false,
        }
    }

    #[tokio::test]
    async fn toxicity_off_leaves_quotes_and_orders_identical() {
        let now = Utc::now();
        let book = orderbook(Venue::Binance, dec!(2000), now);
        let run = |engine: QuotingEngine, book: Orderbook| async move {
            let mut engine = engine;
            engine.on_orderbook(book);
            let mut quote_rx = engine.bus.subscribe_quotes();
            // heavy buy flow and a fill must not matter while disabled
            for _ in 0..30 {
                engine.toxicity.on_trade(&flow_trade(Side::Buy), now);
            }
            engine.refresh_toxicity(now);
            engine.quote_venue(Venue::Binance, now).await;
            let q = quote_rx.try_recv().expect("quote");
            (q.bid, q.ask, q.bid_size, engine.tox_mults)
        };
        let (bus, mut rx_a, _p) = Bus::new();
        let a = run(QuotingEngine::new(bus, cfg()), book.clone()).await;
        let (bus, mut rx_b, _p) = Bus::new();
        let b = run(QuotingEngine::new(bus, cfg()).with_toxicity(ToxicitySettings::default()), book).await;
        assert_eq!(a, b);
        assert_eq!((a.0, a.1), (dec!(1999), dec!(2001)));
        assert_eq!(a.3, (Decimal::ONE, Decimal::ONE));
        let (pa, pb) = (drain_places(&mut rx_a), drain_places(&mut rx_b));
        assert_eq!(pa.len(), 2);
        assert_eq!(
            pa.iter().map(|p| (p.side, p.price, p.size)).collect::<Vec<_>>(),
            pb.iter().map(|p| (p.side, p.price, p.size)).collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn both_side_widening_moves_each_quote_away_from_fair_value() {
        let now = Utc::now();
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.tox_mults = (dec!(1.5), dec!(1.5)); // half-spread 1.0 -> 1.5
        let (bid, ask) = quote_bid_ask(&mut engine, now).await;
        assert_eq!((bid, ask), (dec!(1998.5), dec!(2001.5)));
    }

    #[tokio::test]
    async fn asymmetric_widening_moves_only_the_hit_side() {
        let now = Utc::now();
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.tox_mults = (Decimal::ONE, dec!(2));
        assert_eq!(quote_bid_ask(&mut engine, now).await, (dec!(1999), dec!(2002)));

        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.tox_mults = (dec!(2), Decimal::ONE);
        assert_eq!(quote_bid_ask(&mut engine, now).await, (dec!(1998), dec!(2001)));
    }

    #[tokio::test]
    async fn widening_keeps_inventory_skew_and_never_goes_inside_the_touch() {
        let now = Utc::now();
        let (bus, _rx, _p) = Bus::new();
        let mut plain = QuotingEngine::new(bus, cfg());
        plain.net_base = dec!(0.1); // 5% of the limit: skew 1.25 bps = 0.25
        plain.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        let (pb, pa) = quote_bid_ask(&mut plain, now).await;

        let (bus, _rx, _p) = Bus::new();
        let mut wide = QuotingEngine::new(bus, cfg());
        wide.net_base = dec!(0.1);
        wide.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        wide.tox_mults = (dec!(2), dec!(2));
        let (wb, wa) = quote_bid_ask(&mut wide, now).await;
        assert!(wb <= pb && wa >= pa, "never narrower: ({wb},{wa}) vs ({pb},{pa})");
        assert_eq!((pb - wb, wa - pa), (dec!(1), dec!(1)), "one extra half-spread per side, skew intact");
        assert!(wb <= dec!(1999.5) && wa >= dec!(2000.5), "never inside the touch");
    }

    #[tokio::test]
    async fn a_resting_side_is_moved_out_when_widened_and_back_when_restored() {
        let now = Utc::now();
        let (bus, mut rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), now));
        engine.quote_venue(Venue::Binance, now).await;
        let first = drain_places(&mut rx);
        assert_eq!(first.iter().map(|p| p.price).collect::<Vec<_>>(), vec![dec!(1999), dec!(2001)]);

        // same market, widened: the passive rule alone would keep the old prices
        engine.tox_mults = (dec!(1.5), dec!(1.5));
        engine.quote_venue(Venue::Binance, now).await;
        let wide = drain_places(&mut rx);
        assert_eq!(wide.iter().map(|p| p.price).collect::<Vec<_>>(), vec![dec!(1998.5), dec!(2001.5)]);

        // restored: the quotes come back to the normal spread
        engine.tox_mults = (Decimal::ONE, Decimal::ONE);
        engine.quote_venue(Venue::Binance, now).await;
        let back = drain_places(&mut rx);
        assert_eq!(back.iter().map(|p| p.price).collect::<Vec<_>>(), vec![dec!(1999), dec!(2001)]);
    }

    #[tokio::test]
    async fn directional_flow_widens_the_ask_via_the_engine_cycle_then_restores() {
        let now = Utc::now();
        let (bus, _rx, _p) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_toxicity(tox_on());
        // 31 s of a steady touch (depth 5), then a bid-side surge: OFI_norm >> threshold.
        let mut ms = 31_000;
        while ms > 0 {
            let ts = now - chrono::Duration::milliseconds(ms);
            engine.on_orderbook(touch_book(Venue::Binance, (dec!(1999.5), dec!(5)), (dec!(2000.5), dec!(5)), ts));
            ms -= 250;
        }
        engine.on_orderbook(touch_book(Venue::Binance, (dec!(1999.5), dec!(500)), (dec!(2000.5), dec!(5)), now));
        for _ in 0..20 {
            engine.toxicity.on_trade(&flow_trade(Side::Buy), now);
        }
        engine.refresh_toxicity(now);
        assert_eq!(engine.tox_mults.0, Decimal::ONE);
        assert_eq!(engine.tox_mults.1, dec!(1.5));
        assert_eq!(quote_bid_ask(&mut engine, now).await, (dec!(1999), dec!(2001.5)));

        // flow gone and the 3 s hold over: restored
        let later = now + chrono::Duration::milliseconds(4_000);
        engine.on_orderbook(touch_book(Venue::Binance, (dec!(1999.5), dec!(5)), (dec!(2000.5), dec!(5)), later));
        engine.refresh_toxicity(later);
        assert_eq!(engine.tox_mults, (Decimal::ONE, Decimal::ONE));
    }

    // --- S3-E01 event-driven requote ---

    fn event_on(cap: usize) -> EventRequoteSettings {
        EventRequoteSettings { enabled: true, min_requote_ms: 100, max_orders_per_window: cap, window_ms: 10_000 }
    }

    fn places(rx: &mut crate::bus::OrderCmdReceiver) -> usize {
        let mut n = 0;
        while let Ok(cmd) = rx.try_recv() {
            if matches!(cmd, OrderCmd::Place(_)) {
                n += 1;
            }
        }
        n
    }

    fn ms(t: chrono::DateTime<Utc>, d: i64) -> chrono::DateTime<Utc> {
        t + chrono::Duration::milliseconds(d)
    }

    #[tokio::test]
    async fn e01_book_move_triggers_a_requote_of_that_venue() {
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_event_requote(event_on(45));
        let t0 = Utc::now();
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), t0));
        engine.quote_venue(Venue::Binance, t0).await;
        assert_eq!(places(&mut rx), 2);
        let mut quote_rx = bus.subscribe_quotes();

        // mid +1: the bid fell 1.0 behind (> 1 bps threshold), so it follows.
        let t1 = ms(t0, 150);
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2001), t1));
        engine.on_book_event(Venue::Binance, t1).await;
        assert!(places(&mut rx) >= 1, "book move must requote at once");
        assert!(quote_rx.try_recv().expect("quote published").bid > dec!(1999), "bid followed the move");
    }

    #[tokio::test]
    async fn e01_no_requote_when_nothing_moved() {
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_event_requote(event_on(45));
        let t0 = Utc::now();
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), t0));
        engine.quote_venue(Venue::Binance, t0).await;
        let _ = places(&mut rx);
        let mut quote_rx = bus.subscribe_quotes();

        let t1 = ms(t0, 500);
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), t1));
        engine.on_book_event(Venue::Binance, t1).await;
        assert_eq!(places(&mut rx), 0);
        assert!(rx.try_recv().is_err(), "no cancel either");
        assert!(quote_rx.try_recv().is_err(), "event path publishes only what it sent");
    }

    #[tokio::test]
    async fn e01_min_requote_ms_is_respected() {
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_event_requote(event_on(45));
        let t0 = Utc::now();
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), t0));
        engine.quote_venue(Venue::Binance, t0).await;
        let _ = places(&mut rx);

        let t1 = ms(t0, 50); // < 100 ms after the last requote
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2001), t1));
        engine.on_book_event(Venue::Binance, t1).await;
        assert_eq!(places(&mut rx), 0, "inside min_requote_ms");

        let t2 = ms(t0, 100);
        engine.on_book_event(Venue::Binance, t2).await;
        assert!(places(&mut rx) >= 1, "allowed once min_requote_ms has passed");
    }

    #[tokio::test]
    async fn e01_order_budget_is_never_exceeded() {
        let cap = 12;
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_event_requote(event_on(cap));
        let t0 = Utc::now();
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), t0));
        engine.quote_venue(Venue::Binance, t0).await;
        let mut sent: Vec<i64> = vec![0, 0];
        let _ = places(&mut rx);
        // A trending market: +1 every 100 ms for 30 s, a cycle every 500 ms.
        for step in 1..=300_i64 {
            let t = ms(t0, step * 100);
            let mid = dec!(2000) + Decimal::from(step);
            engine.on_orderbook(orderbook(Venue::Binance, mid, t));
            engine.on_book_event(Venue::Binance, t).await;
            if step % 5 == 0 {
                engine.quote_venue(Venue::Binance, t).await;
            }
            for _ in 0..places(&mut rx) {
                sent.push(step * 100);
            }
        }
        for (i, start) in sent.iter().enumerate() {
            let in_window = sent[i..].iter().take_while(|t| **t - start < 10_000).count();
            assert!(in_window <= cap, "{in_window} places in 10 s from {start} ms (cap {cap})");
        }
        assert!(engine.budget_skips > 0, "the trend must have hit the budget");
    }

    #[tokio::test]
    async fn e01_event_path_leaves_the_reserve_to_the_cycle() {
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_event_requote(event_on(6));
        let t0 = Utc::now();
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), t0));
        engine.quote_venue(Venue::Binance, t0).await; // 2 of 6 used
        let _ = places(&mut rx);
        let t1 = ms(t0, 200);
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2005), t1));
        engine.on_book_event(Venue::Binance, t1).await;
        assert_eq!(places(&mut rx), 0, "4 left = the reserve: the event path may not use it");
        engine.quote_venue(Venue::Binance, t1).await;
        assert!(places(&mut rx) >= 1, "the cycle may");
    }

    #[tokio::test]
    async fn e01_off_by_default_keeps_an_unlimited_budget() {
        let (bus, _rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        assert!(!engine.event.enabled);
        assert!(engine.budget.allows(Venue::Binance, 1_000, 0, Utc::now()));
    }

    /// A clock frozen at a fixed time (S3-B01 tests).
    struct FixedClock(DateTime<Utc>);

    impl crate::clock::Clock for FixedClock {
        fn now(&self) -> DateTime<Utc> {
            self.0
        }
    }

    fn sim_t0() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-26T10:00:00Z").unwrap().with_timezone(&Utc)
    }

    #[tokio::test]
    async fn should_quote_on_injected_time_when_clock_is_simulated() {
        // A book from a day ago is stale on the wall clock but fresh at the
        // injected time: the cycle must judge staleness on the injected clock.
        let (bus, mut rx, _f) = Bus::new();
        let clock: crate::clock::SharedClock = std::sync::Arc::new(FixedClock(ms(sim_t0(), 100)));
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_clock(clock);
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), sim_t0()));
        engine.run_cycle().await;
        assert_eq!(places(&mut rx), 2, "fresh at the injected time: both sides posted");
        assert_eq!(engine.resting[&Venue::Binance].placed_at, ms(sim_t0(), 100));
    }

    #[tokio::test]
    async fn should_cancel_on_injected_time_when_book_is_old_there() {
        let (bus, mut rx, _f) = Bus::new();
        let clock: crate::clock::SharedClock = std::sync::Arc::new(FixedClock(ms(sim_t0(), 600)));
        let mut engine = QuotingEngine::new(bus.clone(), cfg()).with_clock(clock);
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000), sim_t0()));
        engine.run_cycle().await;
        assert_eq!(places(&mut rx), 0, "600 ms old at the injected time: stale");
    }

    #[test]
    fn should_default_to_the_wall_clock_when_no_clock_injected() {
        let (bus, _rx, _f) = Bus::new();
        let engine = QuotingEngine::new(bus, cfg());
        let drift = (engine.clock.now() - Utc::now()).num_milliseconds().abs();
        assert!(drift < 1_000, "live default must read Utc::now()");
    }

    // --- S3-E03 lead fair value / S3-E02 lead-move side pull ---

    fn lead_fv() -> LeadSettings {
        LeadSettings { fair_value: true, ..LeadSettings::default() }
    }

    fn lead_pull_on() -> LeadSettings {
        LeadSettings {
            pull: super::super::lead::LeadPullSettings { enabled: true, ..Default::default() },
            ..LeadSettings::default()
        }
    }

    /// `(bid, ask)` quoted for `venue` (the quote is published on every cycle path).
    async fn quote_of(engine: &mut QuotingEngine, venue: Venue, now: DateTime<Utc>) -> (Decimal, Decimal) {
        let mut rx = engine.bus.subscribe_quotes();
        engine.quote_venue(venue, now).await;
        let q = rx.try_recv().expect("quote sent");
        (q.bid, q.ask)
    }

    fn cmds(rx: &mut crate::bus::OrderCmdReceiver) -> Vec<OrderCmd> {
        let mut v = Vec::new();
        while let Ok(c) = rx.try_recv() {
            v.push(c);
        }
        v
    }

    fn placed(cmds: &[OrderCmd], venue: Venue, side: Side) -> bool {
        cmds.iter().any(|c| matches!(c, OrderCmd::Place(p) if p.venue == venue && p.side == side))
    }

    fn cancelled(cmds: &[OrderCmd], venue: Venue) -> bool {
        cmds.iter().any(|c| matches!(c, OrderCmd::CancelAllVenue(v) if *v == venue))
    }

    /// Books: Binance `lead`, Coinbase `cb`, both stamped `ts`.
    fn feed(engine: &mut QuotingEngine, lead: Decimal, cb: Decimal, ts: DateTime<Utc>) {
        engine.on_orderbook(orderbook(Venue::Binance, lead, ts));
        engine.on_orderbook(orderbook(Venue::Coinbase, cb, ts));
    }

    #[tokio::test]
    async fn e03_lagging_venue_is_centred_on_binance_plus_basis() {
        let t0 = Utc::now();
        let (bus, _rx, _f) = Bus::new();
        let mut lead = QuotingEngine::new(bus, cfg()).with_lead(lead_fv());
        let (bus, _rx2, _f2) = Bus::new();
        let mut own = QuotingEngine::new(bus, cfg());
        // Coinbase trades 1 (5 bps) under Binance: the basis settles at -5 bps.
        for e in [&mut lead, &mut own] {
            feed(e, dec!(2000), dec!(1999), t0);
        }
        assert!((lead.lead.basis.bps(Venue::Coinbase).unwrap() + 5.0).abs() < 1e-6);
        // Binance drops to 1998, Coinbase has not moved yet.
        let t1 = ms(t0, 100);
        lead.on_orderbook(orderbook(Venue::Binance, dec!(1998), t1));
        own.on_orderbook(orderbook(Venue::Binance, dec!(1998), t1));
        let (lead_bid, _) = quote_of(&mut lead, Venue::Coinbase, t1).await;
        let (own_bid, _) = quote_of(&mut own, Venue::Coinbase, t1).await;
        // own mid 1999 -> bid 1998; lead centre ~1997.0 -> bid ~1996
        assert!(own_bid >= dec!(1997.9), "{own_bid}");
        assert!(lead_bid <= dec!(1996.1), "{lead_bid}");
    }

    #[tokio::test]
    async fn e03_stale_lead_falls_back_to_the_venue_mid() {
        let t0 = Utc::now();
        let (bus, _rx, _f) = Bus::new();
        let mut lead = QuotingEngine::new(bus, cfg()).with_lead(lead_fv());
        let (bus, _rx2, _f2) = Bus::new();
        let mut own = QuotingEngine::new(bus, cfg());
        feed(&mut lead, dec!(2000), dec!(1999), t0);
        feed(&mut own, dec!(2000), dec!(1999), t0);
        // Only Coinbase keeps updating; the Binance book is 800 ms old (> 500 ms).
        let t1 = ms(t0, 800);
        lead.on_orderbook(orderbook(Venue::Coinbase, dec!(1999), t1));
        own.on_orderbook(orderbook(Venue::Coinbase, dec!(1999), t1));
        assert_eq!(quote_of(&mut lead, Venue::Coinbase, t1).await, quote_of(&mut own, Venue::Coinbase, t1).await);
    }

    #[tokio::test]
    async fn e03_binance_quotes_are_unchanged() {
        let t0 = Utc::now();
        let (bus, _rx, _f) = Bus::new();
        let mut lead = QuotingEngine::new(bus, cfg()).with_lead(lead_fv());
        let (bus, _rx2, _f2) = Bus::new();
        let mut own = QuotingEngine::new(bus, cfg());
        feed(&mut lead, dec!(2000), dec!(1990), t0);
        feed(&mut own, dec!(2000), dec!(1990), t0);
        assert_eq!(quote_of(&mut lead, Venue::Binance, t0).await, quote_of(&mut own, Venue::Binance, t0).await);
    }

    #[tokio::test]
    async fn e03_off_leaves_the_lagging_venue_on_its_own_mid() {
        let t0 = Utc::now();
        let (bus, _rx, _f) = Bus::new();
        let mut off = QuotingEngine::new(bus, cfg()).with_lead(LeadSettings::default());
        let (bus, _rx2, _f2) = Bus::new();
        let mut own = QuotingEngine::new(bus, cfg());
        feed(&mut off, dec!(1990), dec!(2000), t0);
        feed(&mut own, dec!(1990), dec!(2000), t0);
        assert_eq!(quote_of(&mut off, Venue::Coinbase, t0).await, quote_of(&mut own, Venue::Coinbase, t0).await);
        assert_eq!(off.lead.basis.bps(Venue::Coinbase), None, "nothing is tracked while off");
    }

    /// Binance + Coinbase + Kraken quoted at 2000, then Binance +4 bps at t0+100 ms.
    async fn pull_setup(engine: &mut QuotingEngine, rx: &mut crate::bus::OrderCmdReceiver, t0: DateTime<Utc>) {
        engine.on_orderbook(orderbook(Venue::Kraken, dec!(2000), t0));
        feed(engine, dec!(2000), dec!(2000), t0);
        for v in Venue::ALL {
            engine.quote_venue(v, t0).await;
        }
        let _ = cmds(rx);
    }

    #[tokio::test]
    async fn e02_up_move_pulls_the_asks_of_the_lagging_venues_only() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;

        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000.8), ms(t0, 100)));
        engine.flush_pulls().await;
        let c = cmds(&mut rx);
        for v in [Venue::Coinbase, Venue::Kraken] {
            assert!(cancelled(&c, v), "{v:?} cancelled at once");
            assert!(placed(&c, v, Side::Buy), "{v:?} bid kept");
            assert!(!placed(&c, v, Side::Sell), "{v:?} ask pulled");
        }
        assert!(!cancelled(&c, Venue::Binance) && !placed(&c, Venue::Binance, Side::Sell), "Binance unaffected");
        assert_eq!(engine.resting[&Venue::Coinbase].ask, None);
        assert!(engine.resting[&Venue::Coinbase].bid.is_some());

        // while the venue lags the cycle keeps the ask off and leaves the bid alone
        let t1 = ms(t0, 400);
        feed(&mut engine, dec!(2000.8), dec!(2000), t1);
        engine.quote_venue(Venue::Coinbase, t1).await;
        assert!(cmds(&mut rx).is_empty(), "no ask re-posted, bid not touched");
    }

    #[tokio::test]
    async fn e02_down_move_pulls_the_bids() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;
        engine.on_orderbook(orderbook(Venue::Binance, dec!(1999.2), ms(t0, 100)));
        engine.flush_pulls().await;
        let c = cmds(&mut rx);
        assert!(cancelled(&c, Venue::Coinbase) && placed(&c, Venue::Coinbase, Side::Sell));
        assert!(!placed(&c, Venue::Coinbase, Side::Buy));
        assert_eq!(engine.resting[&Venue::Coinbase].bid, None);
    }

    #[tokio::test]
    async fn e02_side_is_restored_when_the_venue_catches_up() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000.8), ms(t0, 100)));
        engine.flush_pulls().await;
        let _ = cmds(&mut rx);

        // Coinbase follows to 2000.8: caught up, the ask comes back
        let t1 = ms(t0, 300);
        feed(&mut engine, dec!(2000.8), dec!(2000.8), t1);
        engine.quote_venue(Venue::Coinbase, t1).await;
        let c = cmds(&mut rx);
        assert!(placed(&c, Venue::Coinbase, Side::Sell), "ask restored");
        assert!(engine.lead.pull.get(Venue::Coinbase).is_none(), "pull ended on catch-up");
    }

    #[tokio::test]
    async fn e02_side_is_restored_after_pull_max_ms_even_without_catch_up() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000.8), ms(t0, 100)));
        engine.flush_pulls().await;
        let _ = cmds(&mut rx);

        // 2.2 s later Coinbase still sits at 2000: held side comes back anyway
        let t1 = ms(t0, 2_300);
        feed(&mut engine, dec!(2000.8), dec!(2000), t1);
        assert_eq!(engine.lead.pull.get(Venue::Coinbase).map(|p| p.0), Some(Side::Sell));
        engine.quote_venue(Venue::Coinbase, t1).await;
        let c = cmds(&mut rx);
        assert!(placed(&c, Venue::Coinbase, Side::Sell), "ask restored after pull_max_ms");
        assert_eq!(engine.lead.pull.get(Venue::Coinbase), None);
    }

    #[tokio::test]
    async fn e02_a_reversal_pulls_the_other_side_and_never_both() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000.8), ms(t0, 100)));
        engine.flush_pulls().await;
        let _ = cmds(&mut rx);

        // Binance falls back 6 bps within the window: bids are pulled, the ask returns
        engine.on_orderbook(orderbook(Venue::Binance, dec!(1999.6), ms(t0, 300)));
        engine.flush_pulls_at(Utc::now() + chrono::Duration::milliseconds(200)).await;
        let c = cmds(&mut rx);
        assert!(placed(&c, Venue::Coinbase, Side::Sell), "ask back");
        assert!(!placed(&c, Venue::Coinbase, Side::Buy), "bid pulled");
        let r = engine.resting[&Venue::Coinbase];
        assert!(r.ask.is_some() && r.bid.is_none(), "exactly one side off");
        assert_eq!(engine.lead.pull.get(Venue::Coinbase).map(|p| p.0), Some(Side::Buy));
    }

    #[tokio::test]
    async fn e02_stale_lead_releases_the_pull() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2000.8), ms(t0, 100)));
        engine.flush_pulls().await;
        let _ = cmds(&mut rx);
        // Coinbase alone updates 700 ms later: the Binance book is stale, the pull ends
        let t1 = ms(t0, 800);
        engine.on_orderbook(orderbook(Venue::Coinbase, dec!(2000), t1));
        engine.quote_venue(Venue::Coinbase, t1).await;
        assert!(placed(&cmds(&mut rx), Venue::Coinbase, Side::Sell));
    }

    #[tokio::test]
    async fn e02_off_by_default_nothing_is_pulled() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg());
        pull_setup(&mut engine, &mut rx, t0).await;
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2010), ms(t0, 100)));
        engine.flush_pulls().await;
        assert!(cmds(&mut rx).is_empty());
        assert!(engine.lead.new_pulls.is_empty());
    }

    fn pull_budget(cap: usize, enabled: bool) -> EventRequoteSettings {
        EventRequoteSettings { enabled, ..event_on(cap) }
    }

    /// S3R-05: pulls alone (no event path) also respect the order budget and
    /// `min_requote_ms`.
    #[tokio::test]
    async fn e02_a_bouncing_lead_cannot_flood_a_venue() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        let mut engine = QuotingEngine::new(bus, cfg()).with_event_requote(pull_budget(45, false)).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;
        let (mut posted, mut sweeps) = (0, 0);
        for step in 1..=200_i64 {
            // The lead jumps 10 bps up or down every 150 ms; the others follow nothing.
            let t = ms(t0, step * 50);
            let mid = if step / 3 % 2 == 0 { dec!(2000) } else { dec!(2002) };
            for v in [Venue::Coinbase, Venue::Kraken] {
                engine.on_orderbook(orderbook(v, dec!(2000), t));
            }
            engine.on_orderbook(orderbook(Venue::Binance, mid, t));
            engine.flush_pulls_at(t).await;
            let c = cmds(&mut rx);
            posted += c.iter().filter(|c| matches!(c, OrderCmd::Place(p) if p.venue == Venue::Coinbase)).count();
            sweeps += usize::from(cancelled(&c, Venue::Coinbase));
        }
        assert!(posted <= 45, "{posted} Places in 10 s");
        assert!(sweeps <= 101, "{sweeps} pulls in 10 s at min_requote_ms 100");
        assert!(posted > 10, "the probe must exercise the pull ({posted})");
    }

    /// S3R-06: with the budget spent the exposed side still comes off.
    #[tokio::test]
    async fn e02_a_pull_cancels_even_when_the_order_budget_is_spent() {
        let t0 = Utc::now();
        let (bus, mut rx, _f) = Bus::new();
        // Two Places per venue fit: the first quote uses them all.
        let mut engine = QuotingEngine::new(bus, cfg()).with_event_requote(pull_budget(2, true)).with_lead(lead_pull_on());
        pull_setup(&mut engine, &mut rx, t0).await;
        engine.on_orderbook(orderbook(Venue::Binance, dec!(2003), ms(t0, 100)));
        engine.flush_pulls_at(ms(t0, 100)).await;
        let c = cmds(&mut rx);
        assert!(cancelled(&c, Venue::Coinbase), "a cancel needs no budget");
        assert!(!c.iter().any(|c| matches!(c, OrderCmd::Place(_))), "no Place beyond the budget");
        let r = engine.resting[&Venue::Coinbase];
        assert!(r.bid.is_none() && r.ask.is_none(), "the engine knows nothing rests");
    }
}
