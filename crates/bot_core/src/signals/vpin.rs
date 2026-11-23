//! VPIN over volume buckets (S2-T02): the order-flow toxicity measure of
//! Easley, Lopez de Prado and O'Hara, with buckets of fixed USD volume.
//!
//! ```text
//! bucket_i = |buy_volume - sell_volume| / bucket_usd      (a trade may span buckets)
//! VPIN     = mean of the last n completed buckets, in [0, 1]
//! ```
//!
//! The side of a trade is its aggressor side (as in the other signals).
//! `value()` is `None` until `n` buckets have completed.

use std::collections::VecDeque;

use shared_core::types::Side;

/// Rolling VPIN with fixed-notional buckets.
#[derive(Debug, Clone)]
pub struct Vpin {
    bucket: f64,
    n: usize,
    buy: f64,
    sell: f64,
    done: VecDeque<f64>,
}

impl Vpin {
    /// `bucket_usd` > 0 and `n` >= 1 (clamped to those minimums).
    #[must_use]
    pub fn new(bucket_usd: f64, n: usize) -> Self {
        let bucket = if bucket_usd.is_finite() && bucket_usd > 0.0 { bucket_usd } else { 1.0 };
        Self { bucket, n: n.max(1), buy: 0.0, sell: 0.0, done: VecDeque::new() }
    }

    /// Adds `notional` USD of aggressor volume on `side`; non-finite or
    /// non-positive volume is ignored.
    pub fn on_trade(&mut self, side: Side, notional: f64) {
        if !notional.is_finite() || notional <= 0.0 {
            return;
        }
        let mut left = self.take_into_current(side, notional);
        // Whole single-sided buckets: only the last `n` can matter.
        if left >= self.bucket {
            let whole = (left / self.bucket).floor();
            let keep = whole.min(self.n as f64) as usize;
            for _ in 0..keep {
                self.push_done(1.0);
            }
            left -= whole * self.bucket;
        }
        if left > 0.0 {
            left = self.take_into_current(side, left);
            debug_assert!(left < self.bucket);
        }
    }

    /// Fills the open bucket; completes it when full. Returns the volume
    /// that did not fit.
    fn take_into_current(&mut self, side: Side, volume: f64) -> f64 {
        let room = (self.bucket - self.buy - self.sell).max(0.0);
        let take = volume.min(room);
        match side {
            Side::Buy => self.buy += take,
            Side::Sell => self.sell += take,
        }
        if self.buy + self.sell >= self.bucket - 1e-9 {
            let imbalance = ((self.buy - self.sell).abs() / self.bucket).clamp(0.0, 1.0);
            self.push_done(imbalance);
            self.buy = 0.0;
            self.sell = 0.0;
        }
        volume - take
    }

    fn push_done(&mut self, imbalance: f64) {
        self.done.push_back(imbalance);
        while self.done.len() > self.n {
            self.done.pop_front();
        }
    }

    /// Mean imbalance of the last `n` completed buckets, `None` before `n` exist.
    #[must_use]
    pub fn value(&self) -> Option<f64> {
        (self.done.len() >= self.n).then(|| self.done.iter().sum::<f64>() / self.n as f64)
    }
}
