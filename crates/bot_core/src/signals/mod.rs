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

use cumulative_delta::CumulativeDelta;
use large_print::LargePrintDetector;
use order_flow_imbalance::OrderFlowImbalance;
use trade_momentum::TradeMomentum;
use vol_acceleration::VolAcceleration;

/// Stateful signal engine. Owns rolling windows for each sub-signal and is
/// fed every trade and orderbook update; call [`SignalEngine::compute`] on
/// each orderbook tick to produce the current [`SignalState`].
pub struct SignalEngine {
    cum_delta: CumulativeDelta,
    ofi: OrderFlowImbalance,
    momentum: TradeMomentum,
    vol_accel: VolAcceleration,
    large_print: LargePrintDetector,
}

impl SignalEngine {
    /// Builds a new engine from the configured window sizes (§3.4
    /// `signals` section).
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
            self.vol_accel.observe(shared_core::math::to_f64(mid));
        }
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
            vol_accel: self.vol_accel.value(),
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
        self.vol_accel.realized_vol()
    }
}
