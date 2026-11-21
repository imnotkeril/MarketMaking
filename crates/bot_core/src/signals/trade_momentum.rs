//! Trade Momentum (§5.2):
//! `momentum = (aggressive_buys - aggressive_sells) / total_trades`,
//! over a rolling window of the last `N` trades, in `[-1.0, +1.0]`.

use std::collections::VecDeque;

use shared_core::types::{Side, Trade};

/// Tracks aggressor side over a rolling window of the last `N` trades.
pub struct TradeMomentum {
    window_size: usize,
    /// `true` = buy aggressor, `false` = sell aggressor.
    buffer: VecDeque<bool>,
    buy_count: usize,
}

impl TradeMomentum {
    /// `window_size` = number of most recent trades to consider
    /// (§3.4 `signals.momentum_window_trades`).
    #[must_use]
    pub fn new(window_size: usize) -> Self {
        Self {
            window_size,
            buffer: VecDeque::with_capacity(window_size),
            buy_count: 0,
        }
    }

    /// Records a trade's aggressor side.
    pub fn on_trade(&mut self, trade: &Trade) {
        let is_buy = trade.side == Side::Buy;

        if self.buffer.len() == self.window_size {
            if let Some(evicted) = self.buffer.pop_front() {
                if evicted {
                    self.buy_count -= 1;
                }
            }
        }

        self.buffer.push_back(is_buy);
        if is_buy {
            self.buy_count += 1;
        }
    }

    /// Returns `(aggressive_buys - aggressive_sells) / total_trades`, or
    /// `0.0` if no trades have been observed.
    #[must_use]
    pub fn value(&self) -> f64 {
        let total = self.buffer.len();
        if total == 0 {
            return 0.0;
        }
        let sell_count = total - self.buy_count;
        (self.buy_count as f64 - sell_count as f64) / total as f64
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use chrono::Utc;
    use rust_decimal_macros::dec;
    use shared_core::types::Venue;

    fn trade(side: Side) -> Trade {
        Trade {
            trade_id: "t1".to_string(),
            venue: Venue::Binance,
            side,
            size: dec!(1),
            price: dec!(2000),
            timestamp: Utc::now(),
            is_our_fill: false,
        }
    }

    #[test]
    fn empty_window_is_zero() {
        let m = TradeMomentum::new(10);
        assert!((m.value() - 0.0).abs() < 1e-9);
    }

    #[test]
    fn all_buys_is_positive_one() {
        let mut m = TradeMomentum::new(10);
        for _ in 0..5 {
            m.on_trade(&trade(Side::Buy));
        }
        assert!((m.value() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn all_sells_is_negative_one() {
        let mut m = TradeMomentum::new(10);
        for _ in 0..5 {
            m.on_trade(&trade(Side::Sell));
        }
        assert!((m.value() - (-1.0)).abs() < 1e-9);
    }

    #[test]
    fn mixed_trades_average_correctly() {
        let mut m = TradeMomentum::new(10);
        m.on_trade(&trade(Side::Buy));
        m.on_trade(&trade(Side::Buy));
        m.on_trade(&trade(Side::Sell));
        m.on_trade(&trade(Side::Sell));
        assert!((m.value() - 0.0).abs() < 1e-9);
    }

    #[test]
    fn window_evicts_oldest_trades() {
        let mut m = TradeMomentum::new(2);
        m.on_trade(&trade(Side::Buy)); // evicted
        m.on_trade(&trade(Side::Sell));
        m.on_trade(&trade(Side::Sell));
        // window now [Sell, Sell] -> -1.0
        assert!((m.value() - (-1.0)).abs() < 1e-9);
    }
}
