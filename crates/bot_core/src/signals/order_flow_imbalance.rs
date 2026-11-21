//! Order Flow Imbalance (§5.2):
//! `OFI = (bid_volume_top_N - ask_volume_top_N) / total_volume_top_N`,
//! clamped to `[-1.0, +1.0]`.

use shared_core::math::to_f64;
use shared_core::types::Orderbook;

/// Computes OFI from the top `N` levels of each side of the book.
pub struct OrderFlowImbalance {
    levels: usize,
    last_value: f64,
}

impl OrderFlowImbalance {
    /// `levels` = number of top-of-book levels per side to sum
    /// (§3.4 `signals.ofi_levels`).
    #[must_use]
    pub fn new(levels: usize) -> Self {
        Self {
            levels,
            last_value: 0.0,
        }
    }

    /// Recomputes OFI from the latest orderbook snapshot.
    pub fn on_orderbook(&mut self, orderbook: &Orderbook) {
        let bid_vol: f64 = orderbook
            .bids
            .iter()
            .take(self.levels)
            .map(|l| to_f64(l.size))
            .sum();
        let ask_vol: f64 = orderbook
            .asks
            .iter()
            .take(self.levels)
            .map(|l| to_f64(l.size))
            .sum();

        let total = bid_vol + ask_vol;
        self.last_value = if total <= 0.0 {
            0.0
        } else {
            ((bid_vol - ask_vol) / total).clamp(-1.0, 1.0)
        };
    }

    /// Returns the most recently computed OFI value, in `[-1.0, +1.0]`.
    #[must_use]
    pub fn value(&self) -> f64 {
        self.last_value
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use chrono::Utc;
    use shared_core::types::{Level, Venue};

    fn book(bids: Vec<(f64, f64)>, asks: Vec<(f64, f64)>) -> Orderbook {
        Orderbook {
            venue: Venue::Binance,
            bids: bids
                .into_iter()
                .map(|(p, s)| Level::new(rust_decimal::Decimal::try_from(p).unwrap(), rust_decimal::Decimal::try_from(s).unwrap()))
                .collect(),
            asks: asks
                .into_iter()
                .map(|(p, s)| Level::new(rust_decimal::Decimal::try_from(p).unwrap(), rust_decimal::Decimal::try_from(s).unwrap()))
                .collect(),
            timestamp: Utc::now(),
            sequence: 1,
        }
    }

    #[test]
    fn balanced_book_is_zero() {
        let mut ofi = OrderFlowImbalance::new(2);
        ofi.on_orderbook(&book(
            vec![(100.0, 1.0), (99.0, 1.0)],
            vec![(101.0, 1.0), (102.0, 1.0)],
        ));
        assert!((ofi.value() - 0.0).abs() < 1e-9);
    }

    #[test]
    fn bid_heavy_book_is_positive() {
        let mut ofi = OrderFlowImbalance::new(2);
        ofi.on_orderbook(&book(
            vec![(100.0, 3.0), (99.0, 1.0)],
            vec![(101.0, 1.0), (102.0, 1.0)],
        ));
        // (4 - 2) / 6 = 0.3333
        assert!((ofi.value() - (1.0 / 3.0)).abs() < 1e-9);
    }

    #[test]
    fn ask_heavy_book_is_negative() {
        let mut ofi = OrderFlowImbalance::new(1);
        ofi.on_orderbook(&book(vec![(100.0, 1.0)], vec![(101.0, 3.0)]));
        // (1 - 3) / 4 = -0.5
        assert!((ofi.value() - (-0.5)).abs() < 1e-9);
    }

    #[test]
    fn empty_book_is_zero() {
        let mut ofi = OrderFlowImbalance::new(5);
        ofi.on_orderbook(&book(vec![], vec![]));
        assert!((ofi.value() - 0.0).abs() < 1e-9);
    }

    #[test]
    fn only_top_n_levels_considered() {
        let mut ofi = OrderFlowImbalance::new(1);
        // Top-1 only: bid 1.0 vs ask 1.0 -> 0, even though deeper levels are
        // imbalanced.
        ofi.on_orderbook(&book(
            vec![(100.0, 1.0), (99.0, 100.0)],
            vec![(101.0, 1.0), (102.0, 100.0)],
        ));
        assert!((ofi.value() - 0.0).abs() < 1e-9);
    }

    #[test]
    fn initial_value_is_zero() {
        let ofi = OrderFlowImbalance::new(5);
        assert!((ofi.value() - 0.0).abs() < 1e-9);
    }
}
