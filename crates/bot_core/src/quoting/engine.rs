//! Quoting Engine (§5.4): runs on a fixed cycle (default 500ms,
//! `quoting.cycle_interval_ms`), producing a [`Quote`] per venue from the
//! latest orderbook, regime state, and net position.
//!
//! ```text
//! base_spread     = base_spread_bps * regime.spread_mult
//! inventory_skew  = (net_eth / max_position_eth) * max_skew_bps
//! bid = mid - half_spread + skew
//! ask = mid + half_spread + skew
//! size = quote_size_eth * regime.size_mult
//! ```
//!
//! On stale orderbook data (age > `market_data.stale_threshold_ms`) the
//! engine cancels all open orders on that venue (`OrderCmd::CancelAllVenue`)
//! and skips quoting it until fresh data arrives (§5.1, §5.4). When the run
//! mode is `Paused` or `Killed`, all venues are cancelled and no quotes are
//! produced.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::types::{
    Alert, AlertKind, AlertSeverity, Fill, OrderCmd, Orderbook, PlaceOrderCmd, Quote, RegimeState, RunMode, Side,
    Venue,
};
use tracing::{debug, warn};
use uuid::Uuid;

use crate::bus::Bus;
use crate::config::QuotingConfig;

use super::sizer::quote_size;
use super::skew::{inventory_skew_bps, skewed_quotes};
use super::spread::effective_spread;

/// Configuration needed by the [`QuotingEngine`] beyond [`QuotingConfig`]:
/// the position limit (for inventory skew, §8.2) and the staleness
/// threshold (for the §5.1/§5.4 stale-data pause).
#[derive(Debug, Clone, Copy)]
pub struct QuotingEngineConfig {
    pub quoting: QuotingConfigValues,
    pub max_position_eth: Decimal,
    pub stale_threshold_ms: u64,
}

/// Plain-data copy of the [`QuotingConfig`] fields the engine needs, so the
/// engine module does not need to depend on `serde`/`Deserialize`.
#[derive(Debug, Clone, Copy)]
pub struct QuotingConfigValues {
    pub cycle_interval_ms: u64,
    pub base_spread_bps: Decimal,
    pub max_skew_bps: Decimal,
    pub quote_size_eth: Decimal,
    pub requote_threshold_bps: Decimal,
    pub max_quote_life_ms: u64,
}

impl From<&QuotingConfig> for QuotingConfigValues {
    fn from(cfg: &QuotingConfig) -> Self {
        Self {
            cycle_interval_ms: cfg.cycle_interval_ms,
            base_spread_bps: cfg.base_spread_bps,
            max_skew_bps: cfg.max_skew_bps,
            quote_size_eth: cfg.quote_size_eth,
            requote_threshold_bps: cfg.requote_threshold_bps,
            max_quote_life_ms: cfg.max_quote_life_ms,
        }
    }
}

/// Our two-sided paper order on one venue, as last sent to the router.
/// A side is `None` once it has been filled (it is re-placed next cycle).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestingQuote {
    pub bid: Option<Decimal>,
    pub ask: Option<Decimal>,
    pub size: Decimal,
    pub placed_at: DateTime<Utc>,
}

/// Inputs of one requote decision (prices are absolute, not bps).
#[derive(Debug, Clone, Copy)]
pub struct RequoteInput {
    pub desired_bid: Decimal,
    pub desired_ask: Decimal,
    pub size: Decimal,
    pub half_spread: Decimal,
    /// `requote_threshold_bps` converted to a price distance at the current mid.
    pub threshold: Decimal,
    pub max_life_ms: u64,
    pub now: DateTime<Utc>,
}

/// Decides which bid/ask should rest on a venue, or `None` if the resting
/// orders stay as they are.
///
/// Passive-maker rule (why fills happen at all): a side the market is moving
/// *toward* keeps its price so the market can trade into it. A side is moved
/// to the desired price only when
/// - it is missing (first quote, or filled),
/// - it fell behind: desired is more aggressive by more than `threshold`
///   (market moved away; tighten back to the target spread),
/// - the market ran through it without a fill: desired is less aggressive by
///   more than a full half-spread,
/// - the quote is older than `max_life_ms` (both sides re-centred).
///
/// A size change alone re-sends both sides at the prices chosen above.
///
/// Re-centring both sides every cycle keeps the quotes a constant
/// half-spread from mid, so a print could only reach them on a move larger
/// than the half-spread within one cycle.
#[must_use]
pub fn plan_requote(input: &RequoteInput, resting: Option<&RestingQuote>) -> Option<(Decimal, Decimal)> {
    let desired = (input.desired_bid, input.desired_ask);
    let Some(r) = resting else {
        return Some(desired);
    };
    let age_ms = (input.now - r.placed_at).num_milliseconds();
    if age_ms > i64::try_from(input.max_life_ms).unwrap_or(i64::MAX) {
        return Some(desired);
    }
    let bid = match r.bid {
        Some(rb) if input.desired_bid <= rb + input.threshold && input.desired_bid >= rb - input.half_spread => rb,
        _ => input.desired_bid,
    };
    let ask = match r.ask {
        Some(ra) if input.desired_ask >= ra - input.threshold && input.desired_ask <= ra + input.half_spread => ra,
        _ => input.desired_ask,
    };
    if bid >= ask {
        return Some(desired);
    }
    // A size change (regime flip) re-sends at the passive prices: re-centring
    // here would reset the side the market is moving toward every few seconds.
    if r.size == input.size && r.bid == Some(bid) && r.ask == Some(ask) {
        None
    } else {
        Some((bid, ask))
    }
}

/// Quoting Engine task (§5.4). Maintains the latest per-venue [`Orderbook`],
/// [`RegimeState`], and net position from the bus, and on each cycle
/// produces a [`Quote`] per venue (or cancels on stale data / non-running
/// mode).
pub struct QuotingEngine {
    bus: Bus,
    cfg: QuotingEngineConfig,
    orderbooks: HashMap<Venue, Orderbook>,
    regime: RegimeState,
    net_eth: Decimal,
    /// Venues for which a stale-data alert has already been emitted, so we
    /// don't spam the alert channel every cycle while stale.
    stale_alerted: HashSet<Venue>,
    /// Orders we believe are resting per venue (cleared on cancel/fill).
    resting: HashMap<Venue, RestingQuote>,
}

impl QuotingEngine {
    #[must_use]
    pub fn new(bus: Bus, cfg: QuotingEngineConfig) -> Self {
        Self {
            bus,
            cfg,
            orderbooks: HashMap::new(),
            regime: RegimeState {
                regime: shared_core::types::Regime::Ranging,
                confidence: 1.0,
                spread_mult: 1.0,
                size_mult: 1.0,
                timestamp: Utc::now(),
            },
            net_eth: Decimal::ZERO,
            stale_alerted: HashSet::new(),
            resting: HashMap::new(),
        }
    }

    /// Runs the quoting loop until the kill switch is triggered. Intended to
    /// be spawned as a `tokio` task.
    pub async fn run(mut self) {
        let mut orderbook_rx = self.bus.subscribe_orderbook();
        let mut regime_rx = self.bus.subscribe_regime();
        let mut position_rx = self.bus.subscribe_positions();
        let mut fill_rx = self.bus.subscribe_fills();

        let mut ticker = tokio::time::interval(Duration::from_millis(self.cfg.quoting.cycle_interval_ms));

        loop {
            if self.bus.is_killed() {
                debug!("quoting engine stopping: kill switch active");
                break;
            }

            tokio::select! {
                _ = ticker.tick() => {
                    self.drain_updates(&mut orderbook_rx, &mut regime_rx, &mut position_rx);
                    self.run_cycle().await;
                }
                Ok(ob) = orderbook_rx.recv() => {
                    self.orderbooks.insert(ob.venue, ob);
                }
                Ok(regime) = regime_rx.recv() => {
                    self.regime = regime;
                }
                Ok(position) = position_rx.recv() => {
                    self.net_eth = position.net_eth;
                }
                Ok(fill) = fill_rx.recv() => {
                    self.on_fill(&fill);
                }
            }
        }
    }

    /// Drains any additional pending broadcast messages without blocking, so
    /// a cycle uses the freshest available state even if multiple updates
    /// arrived between ticks.
    fn drain_updates(
        &mut self,
        orderbook_rx: &mut tokio::sync::broadcast::Receiver<Orderbook>,
        regime_rx: &mut tokio::sync::broadcast::Receiver<RegimeState>,
        position_rx: &mut tokio::sync::broadcast::Receiver<shared_core::types::PositionState>,
    ) {
        while let Ok(ob) = orderbook_rx.try_recv() {
            self.orderbooks.insert(ob.venue, ob);
        }
        while let Ok(regime) = regime_rx.try_recv() {
            self.regime = regime;
        }
        while let Ok(position) = position_rx.try_recv() {
            self.net_eth = position.net_eth;
        }
    }

    /// A filled side is no longer resting; the next cycle re-places it.
    fn on_fill(&mut self, fill: &Fill) {
        if let Some(r) = self.resting.get_mut(&fill.venue) {
            match fill.side {
                Side::Buy => r.bid = None,
                Side::Sell => r.ask = None,
            }
        }
    }

    /// Runs a single quoting cycle for all venues.
    async fn run_cycle(&mut self) {
        let mode = self.bus.run_mode().await;
        if mode != RunMode::Running {
            for venue in Venue::ALL {
                self.cancel_venue(venue).await;
            }
            return;
        }

        let now = Utc::now();
        for venue in Venue::ALL {
            self.quote_venue(venue, now).await;
        }
    }

    /// Quotes a single venue, or cancels it if data is missing/stale.
    async fn quote_venue(&mut self, venue: Venue, now: chrono::DateTime<Utc>) {
        let Some(orderbook) = self.orderbooks.get(&venue) else {
            self.handle_stale(venue, u64::MAX).await;
            return;
        };

        let age_ms = (now - orderbook.timestamp).num_milliseconds().max(0) as u64;
        if age_ms > self.cfg.stale_threshold_ms {
            self.handle_stale(venue, age_ms).await;
            return;
        }

        let (Some(mid), Some(best_bid), Some(best_ask)) =
            (orderbook.mid_price(), orderbook.best_bid(), orderbook.best_ask())
        else {
            self.handle_stale(venue, age_ms).await;
            return;
        };

        // Fresh data: clear any prior stale-alert flag for this venue.
        self.stale_alerted.remove(&venue);

        let (half_spread, _full_spread_bps) =
            effective_spread(mid, self.cfg.quoting.base_spread_bps, self.regime.spread_mult);
        let skew_bps = inventory_skew_bps(self.net_eth, self.cfg.max_position_eth, self.cfg.quoting.max_skew_bps);
        let (desired_bid, desired_ask) = skewed_quotes(mid, half_spread, skew_bps);
        // Post-only never crosses the touch: when |skew| exceeds the half
        // spread, join the best bid/ask instead of resting through it.
        let desired_bid = desired_bid.min(best_bid.price);
        let desired_ask = desired_ask.max(best_ask.price);
        let size = quote_size(self.cfg.quoting.quote_size_eth, self.regime.size_mult);
        let input = RequoteInput {
            desired_bid,
            desired_ask,
            size,
            half_spread,
            threshold: mid * shared_core::math::bps_to_fraction(self.cfg.quoting.requote_threshold_bps),
            max_life_ms: self.cfg.quoting.max_quote_life_ms,
            now,
        };
        // Publish what actually rests in the (paper) book, not the target.
        let (bid, ask) = if let Some((bid, ask)) = plan_requote(&input, self.resting.get(&venue)) {
            self.place_quote(venue, bid, ask, size, now).await;
            (bid, ask)
        } else {
            let r = self.resting[&venue];
            (r.bid.unwrap_or(desired_bid), r.ask.unwrap_or(desired_ask))
        };

        let quote = Quote {
            venue,
            bid,
            ask,
            bid_size: size,
            ask_size: size,
            skew_bps: shared_core::math::to_f64(skew_bps),
            timestamp: now,
        };

        if self.bus.quote_tx.send(quote).is_err() {
            debug!(venue = ?venue, "no subscribers for quote_tx");
        }
    }

    /// Replaces this venue's orders: cancel everything resting, then post a
    /// post-only bid and ask. The paper venue has no queue position, so
    /// re-posting an unchanged side at the same price loses nothing.
    async fn place_quote(&mut self, venue: Venue, bid: Decimal, ask: Decimal, size: Decimal, now: DateTime<Utc>) {
        let tx = &self.bus.order_cmd_tx;
        let place = |side: Side, price: Decimal| {
            OrderCmd::Place(PlaceOrderCmd {
                client_order_id: Uuid::new_v4(),
                venue,
                side,
                price,
                size,
                post_only: true,
            })
        };
        if self.resting.contains_key(&venue) && tx.send(OrderCmd::CancelAllVenue(venue)).await.is_err() {
            warn!(venue = ?venue, "order_cmd_tx closed, cannot requote");
            return;
        }
        if tx.send(place(Side::Buy, bid)).await.is_err() || tx.send(place(Side::Sell, ask)).await.is_err() {
            warn!(venue = ?venue, "order_cmd_tx closed, cannot place quote");
            return;
        }
        self.resting.insert(
            venue,
            RestingQuote {
                bid: Some(bid),
                ask: Some(ask),
                size,
                placed_at: now,
            },
        );
    }

    /// Cancels all open orders on `venue` (stale data or non-running mode)
    /// and, on first transition into stale, emits a [`AlertKind::StaleData`]
    /// alert.
    async fn handle_stale(&mut self, venue: Venue, age_ms: u64) {
        self.cancel_venue(venue).await;

        if age_ms != u64::MAX && self.stale_alerted.insert(venue) {
            warn!(venue = ?venue, age_ms, "orderbook data stale, pausing quoting for venue");
            let alert = Alert {
                severity: AlertSeverity::Warning,
                kind: AlertKind::StaleData,
                venue: Some(venue),
                message: format!("orderbook data stale ({age_ms}ms), quoting paused for {venue:?}"),
                timestamp: Utc::now(),
            };
            let _ = self.bus.alert_tx.send(alert);
        }
    }

    /// Sends `OrderCmd::CancelAllVenue(venue)` on the order-command pipe.
    async fn cancel_venue(&mut self, venue: Venue) {
        self.resting.remove(&venue);
        if self.bus.order_cmd_tx.send(OrderCmd::CancelAllVenue(venue)).await.is_err() {
            warn!(venue = ?venue, "order_cmd_tx closed, cannot cancel venue");
        }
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
                quote_size_eth: dec!(0.1),
                requote_threshold_bps: dec!(1),
                max_quote_life_ms: 30_000,
            },
            max_position_eth: dec!(2),
            stale_threshold_ms: 500,
        }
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

        engine.net_eth = dec!(-0.847);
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
    async fn heavy_skew_never_crosses_the_book() {
        // H-B10: skew larger than the half-spread put asks 16-19 bps below the
        // market and every buy print filled them.
        let (bus, _order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut engine = QuotingEngine::new(bus.clone(), cfg());
        let mut quote_rx = bus.subscribe_quotes();
        let now = Utc::now();
        engine.orderbooks.insert(Venue::Binance, orderbook(Venue::Binance, dec!(2000), now));

        engine.net_eth = dec!(2); // long at the limit: skew +25bps, half-spread 5bps
        engine.quote_venue(Venue::Binance, now).await;
        let q = quote_rx.try_recv().expect("quote sent");
        assert!(q.ask >= dec!(2000.5), "ask {} crosses best ask", q.ask);
        assert!(q.bid < q.ask);

        engine.resting.clear();
        engine.net_eth = dec!(-2); // short at the limit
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
        });
        engine.quote_venue(Venue::Binance, now).await;

        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::CancelAllVenue(Venue::Binance))));
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::Place(p)) if p.side == Side::Buy));
        assert!(matches!(order_cmd_rx.try_recv(), Ok(OrderCmd::Place(p)) if p.side == Side::Sell));
    }
}
