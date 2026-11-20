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

use chrono::Utc;
use rust_decimal::Decimal;
use shared_core::types::{
    Alert, AlertKind, AlertSeverity, OrderCmd, Orderbook, Quote, RegimeState, RunMode, Venue,
};
use tracing::{debug, warn};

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
}

impl From<&QuotingConfig> for QuotingConfigValues {
    fn from(cfg: &QuotingConfig) -> Self {
        Self {
            cycle_interval_ms: cfg.cycle_interval_ms,
            base_spread_bps: cfg.base_spread_bps,
            max_skew_bps: cfg.max_skew_bps,
            quote_size_eth: cfg.quote_size_eth,
        }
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
        }
    }

    /// Runs the quoting loop until the kill switch is triggered. Intended to
    /// be spawned as a `tokio` task.
    pub async fn run(mut self) {
        let mut orderbook_rx = self.bus.subscribe_orderbook();
        let mut regime_rx = self.bus.subscribe_regime();
        let mut position_rx = self.bus.subscribe_positions();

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
        loop {
            match orderbook_rx.try_recv() {
                Ok(ob) => {
                    self.orderbooks.insert(ob.venue, ob);
                }
                Err(_) => break,
            }
        }
        loop {
            match regime_rx.try_recv() {
                Ok(regime) => self.regime = regime,
                Err(_) => break,
            }
        }
        loop {
            match position_rx.try_recv() {
                Ok(position) => self.net_eth = position.net_eth,
                Err(_) => break,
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

        let Some(mid) = orderbook.mid_price() else {
            self.handle_stale(venue, age_ms).await;
            return;
        };

        // Fresh data: clear any prior stale-alert flag for this venue.
        self.stale_alerted.remove(&venue);

        let (half_spread, _full_spread_bps) =
            effective_spread(mid, self.cfg.quoting.base_spread_bps, self.regime.spread_mult);
        let skew_bps = inventory_skew_bps(self.net_eth, self.cfg.max_position_eth, self.cfg.quoting.max_skew_bps);
        let (bid, ask) = skewed_quotes(mid, half_spread, skew_bps);
        let size = quote_size(self.cfg.quoting.quote_size_eth, self.regime.size_mult);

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
    async fn cancel_venue(&self, venue: Venue) {
        if self.bus.order_cmd_tx.send(OrderCmd::CancelAllVenue(venue)).await.is_err() {
            warn!(venue = ?venue, "order_cmd_tx closed, cannot cancel venue");
        }
    }
}

#[cfg(test)]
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
        // both sides should be pulled down vs. the flat case
        assert!(quote.bid < dec!(1999));
        assert!(quote.ask < dec!(2001));
    }
}
