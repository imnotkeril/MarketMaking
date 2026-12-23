//! Signal Engine (§5.2): cumulative delta, order-flow imbalance, trade
//! momentum, volatility acceleration, and large-print detection.
//!
//! Each sub-signal lives in its own module with its own unit tests
//! (target coverage 95%, §14.3). [`SignalEngine`] composes them and
//! produces a [`SignalState`] on each orderbook tick.

pub mod cumulative_delta;
pub mod large_print;
pub mod order_flow_imbalance;
pub mod trade_momentum;
pub mod vpin;
pub mod vol_acceleration;

use shared_core::types::{Orderbook, SignalState, Trade};

use crate::config::SignalsConfig;
use cumulative_delta::CumulativeDelta;
use large_print::LargePrintDetector;
use order_flow_imbalance::OrderFlowImbalance;
use trade_momentum::TradeMomentum;
use vol_acceleration::{VenueVols, VolAcceleration, VolSampling};

/// Stateful signal engine. Owns rolling windows for each sub-signal and is
/// fed every trade and orderbook update; call [`SignalEngine::compute`] on
/// each orderbook tick to produce the current [`SignalState`].
pub struct SignalEngine {
    cum_delta: CumulativeDelta,
    ofi: OrderFlowImbalance,
    momentum: TradeMomentum,
    vol_accel: VolAcceleration,
    /// Set with [`VolSampling::Time`]; then it is used instead of `vol_accel`.
    venue_vols: Option<VenueVols>,
    large_print: LargePrintDetector,
}

impl SignalEngine {
    /// The engine of a `signals` section, with its `vol_sampling`.
    #[must_use]
    pub fn from_config(c: &SignalsConfig) -> Self {
        let mut engine = Self::new(
            c.cum_delta_window_secs,
            c.ofi_levels,
            c.momentum_window_trades,
            c.vol_window_size,
            c.vol_sample_interval_secs,
            c.large_print_threshold_eth,
            c.large_print_tail_window_secs,
            c.large_print_tail_threshold,
        );
        engine.venue_vols =
            (c.vol_sampling == VolSampling::Time).then(|| VenueVols::new(c.vol_window_size, c.vol_sample_interval_secs));
        engine
    }

    /// Builds a new engine from the configured window sizes (§3.4
    /// `signals` section). Volatility is sampled per book update
    /// ([`VolSampling::Update`]); [`Self::from_config`] follows the config.
    #[must_use]
    #[allow(clippy::too_many_arguments)] // one positional arg per `signals` config key
    pub fn new(
        cum_delta_window_secs: u64,
        ofi_levels: usize,
        momentum_window_trades: usize,
        vol_window_size: usize,
        vol_sample_interval_secs: f64,
        large_print_threshold_eth: rust_decimal::Decimal,
        large_print_tail_window_secs: u64,
        large_print_tail_threshold: usize,
    ) -> Self {
        Self {
            cum_delta: CumulativeDelta::new(cum_delta_window_secs),
            ofi: OrderFlowImbalance::new(ofi_levels),
            momentum: TradeMomentum::new(momentum_window_trades),
            vol_accel: VolAcceleration::new(vol_window_size, vol_sample_interval_secs),
            venue_vols: None,
            large_print: LargePrintDetector::new(
                large_print_threshold_eth,
                large_print_tail_window_secs,
                large_print_tail_threshold,
            ),
        }
    }

    /// Feeds a trade into the cumulative delta, momentum, and large-print
    /// detectors.
    pub fn on_trade(&mut self, trade: &Trade) {
        self.cum_delta.on_trade(trade);
        self.momentum.on_trade(trade);
        self.large_print.on_trade(trade);
    }

    /// [`Self::on_trade`] with the local receive time given by the caller
    /// (the backtest's simulated clock, S3-B01).
    pub fn on_trade_at(&mut self, trade: &Trade, received_at: chrono::DateTime<chrono::Utc>) {
        self.cum_delta.on_trade_at(trade, received_at);
        self.momentum.on_trade(trade);
        self.large_print.on_trade_at(trade, received_at);
    }

    /// Feeds an orderbook update into the OFI and volatility-acceleration
    /// detectors and returns whether a large-print "tail" is currently
    /// active (for callers that want to surface it as an alert).
    pub fn on_orderbook(&mut self, orderbook: &Orderbook) {
        self.ofi.on_orderbook(orderbook);
        if let Some(mid) = orderbook.mid_price() {
            let mid = shared_core::math::to_f64(mid);
            match &mut self.venue_vols {
                Some(vols) => vols.observe(orderbook.venue, orderbook.timestamp.timestamp_micros(), mid),
                None => self.vol_accel.observe(mid),
            }
        }
    }

    /// The volatility readings in use. In time mode without a book yet these
    /// are the zeros of the unused tracker.
    fn vol(&self) -> &VolAcceleration {
        self.venue_vols.as_ref().and_then(VenueVols::reference).unwrap_or(&self.vol_accel)
    }

    /// Computes the current [`SignalState`] from accumulated state plus the
    /// latest orderbook (for `spread_bps`).
    #[must_use]
    pub fn compute(&mut self, orderbook: &Orderbook, now: chrono::DateTime<chrono::Utc>) -> SignalState {
        let spread_bps = orderbook
            .spread_bps()
            .map_or(0.0, shared_core::math::to_f64);

        SignalState {
            cum_delta: self.cum_delta.value(now),
            ofi: self.ofi.value(),
            momentum: self.momentum.value(),
            vol_accel: self.vol().value(),
            spread_bps,
            timestamp: now,
        }
    }

    /// Returns `true` if a large-print "tail" (cluster of large prints) is
    /// currently active (§5.2).
    #[must_use]
    pub fn large_print_tail_active(&self, now: chrono::DateTime<chrono::Utc>) -> bool {
        self.large_print.tail_active(now)
    }

    /// Returns the current annualized realized volatility (for
    /// [`crate::regime::features::SignalFeatures::realized_vol`]).
    #[must_use]
    pub fn realized_vol(&self) -> f64 {
        self.vol().realized_vol()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Duration, Utc};
    use rust_decimal::prelude::FromPrimitive;
    use rust_decimal::Decimal;
    use shared_core::types::{Level, Venue};

    /// Not on a whole second: real books never are.
    const START_MS: i64 = 1_700_000_000_037;

    fn at(ms: i64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(START_MS).unwrap() + Duration::milliseconds(ms)
    }

    fn book(venue: Venue, ms: i64, mid: f64) -> Orderbook {
        let level = |price: f64| vec![Level::new(Decimal::from_f64(price).unwrap(), Decimal::ONE)];
        Orderbook { venue, bids: level(mid - 0.05), asks: level(mid + 0.05), timestamp: at(ms), sequence: 0 }
    }

    /// A random walk of `n` mids, 0.2 bps a step, the same on every run.
    fn walk(n: usize) -> Vec<f64> {
        let (mut seed, mut mid) = (42_u64, 2_000.0_f64);
        (0..n)
            .map(|_| {
                // xorshift64
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                mid *= if seed & 1 == 0 { 1.000_02 } else { 0.999_98 };
                mid
            })
            .collect()
    }

    /// `vol_sampling: time`, one sample a second.
    fn engine(window: usize) -> SignalEngine {
        SignalEngine::from_config(&signals_config(window))
    }

    fn signals_config(window: usize) -> SignalsConfig {
        SignalsConfig {
            cum_delta_window_secs: 60,
            ofi_levels: 5,
            momentum_window_trades: 100,
            vol_window_size: window,
            vol_sample_interval_secs: 1.0,
            vol_sampling: VolSampling::Time,
            large_print_threshold_eth: Decimal::TEN,
            large_print_tail_window_secs: 60,
            large_print_tail_threshold: 3,
        }
    }

    /// Mids 100 ms apart, every `keep`-th one delivered.
    fn vol_at_rate(mut engine: SignalEngine, mids: &[f64], keep: usize) -> f64 {
        for (ms, mid) in (0_i64..).step_by(100).zip(mids).step_by(keep) {
            engine.on_orderbook(&book(Venue::Binance, ms, *mid));
        }
        engine.realized_vol()
    }

    #[test]
    fn should_give_the_same_volatility_at_100_ms_and_at_1_s() {
        let mids = walk(12_000);
        let (fast, slow) = (vol_at_rate(engine(900), &mids, 1), vol_at_rate(engine(900), &mids, 10));
        assert!((fast / slow - 1.0).abs() < 0.10, "100 ms: {fast:.4}, 1 s: {slow:.4}");
        // 0.2 bps every 100 ms, over a year.
        let truth = 0.000_02 * (365.0 * 86_400.0 * 10.0_f64).sqrt();
        assert!((fast / truth - 1.0).abs() < 0.10, "100 ms: {fast:.4}, the walk: {truth:.4}");
    }

    #[test]
    fn should_not_take_a_price_gap_between_venues_for_a_move() {
        let (mut one, mut two) = (engine(900), engine(900));
        for (ms, mid) in (0_i64..).step_by(1_000).zip(walk(1_200)) {
            one.on_orderbook(&book(Venue::Binance, ms, mid));
            two.on_orderbook(&book(Venue::Binance, ms, mid));
            two.on_orderbook(&book(Venue::Kraken, ms + 400, mid + 1.0));
        }
        let (one, two) = (one.realized_vol(), two.realized_vol());
        assert!(one > 0.0);
        assert!((two / one - 1.0).abs() < 1e-9, "one venue: {one:.4}, two venues: {two:.4}");
    }

    /// The lead venue goes away and comes back: the next one is read as soon as
    /// the lead is stale, and until the lead is warm again.
    #[test]
    fn should_read_another_venue_while_the_lead_one_is_not_warm() {
        const WINDOW: i64 = 20;
        let mut engine = engine(20);
        let mut feed = |secs: std::ops::Range<i64>, lead: bool| {
            for s in secs {
                // Binance moves 1 USD a second, Kraken 3 USD.
                let up = f64::from(s % 2 == 0);
                if lead {
                    engine.on_orderbook(&book(Venue::Binance, s * 1_000, 2_000.0 + up));
                }
                engine.on_orderbook(&book(Venue::Kraken, s * 1_000 + 10, 2_000.0 + 3.0 * up));
            }
            engine.realized_vol()
        };
        let calm = feed(0..60, true);
        assert_eq!(feed(60..64, false).to_bits(), calm.to_bits(), "a gap of under 5 s");
        let wild = feed(64..100, false);
        assert!((wild / calm - 3.0).abs() < 0.1, "{wild} after {calm}");
        let warming = feed(100..100 + WINDOW, true);
        assert!((warming / wild - 1.0).abs() < 0.1, "{warming}: the lead has less than a window");
        let back = feed(100 + WINDOW..102 + WINDOW, true);
        assert!((back / calm - 1.0).abs() < 0.1, "{back} is not {calm}");
    }

    #[test]
    fn should_read_zero_in_time_mode_before_the_first_sample() {
        let mut engine = engine(20);
        assert_eq!(engine.realized_vol().to_bits(), 0);
        let empty = Orderbook { bids: Vec::new(), ..book(Venue::Binance, 0, 2_000.0) };
        engine.on_orderbook(&empty);
        assert_eq!(engine.compute(&empty, at(0)).vol_accel.to_bits(), 0);
    }

    /// The default mode to the bit: these numbers are from the code before
    /// `vol_sampling` existed.
    #[test]
    fn should_keep_the_per_update_numbers_by_default() {
        assert_per_update_numbers(SignalEngine::new(60, 5, 100, 120, 1.0, Decimal::TEN, 60, 3));
        let mut config = signals_config(120);
        config.vol_sampling = VolSampling::default();
        assert_per_update_numbers(SignalEngine::from_config(&config));
    }

    fn assert_per_update_numbers(mut engine: SignalEngine) {
        let mut accel = 0.0;
        for (i, mid) in (0_i64..).zip(walk(500)) {
            let venue = Venue::ALL[usize::try_from(i % 3).unwrap()];
            let book = book(venue, i * 90, mid + 0.4 * f64::from(venue == Venue::Kraken));
            engine.on_orderbook(&book);
            accel += engine.compute(&book, at(i * 90)).vol_accel.abs();
        }
        assert_eq!((engine.realized_vol().to_bits(), accel.to_bits()), (4_606_532_487_260_757_799, 4_613_332_996_127_059_415));
    }
}
