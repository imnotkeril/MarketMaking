//! Densities on the ladder (F2-07): rows whose resting size is far above
//! normal. Thresholds are automatic (k x median row size, or k x average
//! traded volume per minute over the last 5 min) or manual sizes. Each
//! density keeps how often price traded into it (touches).

use std::collections::{BTreeMap, VecDeque};

use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use super::Print;

/// How big / huge are decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DensityMode {
    /// `big = k_big x median row size`, `huge = k_huge x median`.
    Median { k_big: Decimal, k_huge: Decimal },
    /// `k x average traded volume per minute` over the last 5 min.
    Volume { k_big: Decimal, k_huge: Decimal },
    /// Fixed sizes (base asset).
    Manual { big: Decimal, huge: Decimal },
}

impl Default for DensityMode {
    fn default() -> Self {
        Self::Median { k_big: dec!(20), k_huge: dec!(60) }
    }
}

/// Resolved thresholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Thresholds {
    pub big: Decimal,
    pub huge: Decimal,
    /// Median row size used (0 when not the median mode).
    pub median: Decimal,
}

/// Median of the sizes (`0` when empty).
#[must_use]
pub fn median(sizes: &[Decimal]) -> Decimal {
    let mut v: Vec<Decimal> = sizes.iter().copied().filter(|s| *s > Decimal::ZERO).collect();
    if v.is_empty() {
        return Decimal::ZERO;
    }
    v.sort();
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / dec!(2)
    }
}

/// Thresholds for `mode` given the visible row sizes and the traded
/// volume per minute (5-min average).
#[must_use]
pub fn thresholds(mode: DensityMode, sizes: &[Decimal], vol_per_min: Decimal) -> Thresholds {
    match mode {
        DensityMode::Median { k_big, k_huge } => {
            let m = median(sizes);
            Thresholds { big: m * k_big, huge: m * k_huge, median: m }
        }
        DensityMode::Volume { k_big, k_huge } => Thresholds { big: vol_per_min * k_big, huge: vol_per_min * k_huge, median: Decimal::ZERO },
        DensityMode::Manual { big, huge } => Thresholds { big, huge, median: Decimal::ZERO },
    }
}

/// A density as published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Density {
    pub price: Decimal,
    pub size: Decimal,
    pub bid: bool,
    pub huge: bool,
    /// Resting since (ms, oldest level of the row).
    pub since: i64,
    pub touches: u32,
}

#[derive(Debug, Clone, Copy, Default)]
struct Track {
    touches: u32,
    last_touch: i64,
}

/// Rolling traded volume (5 min) and per-density touch counts.
#[derive(Debug, Clone, Default)]
pub struct DensityTracker {
    /// `(ts, qty)` of recent prints.
    window: VecDeque<(i64, Decimal)>,
    vol: Decimal,
    /// Densities seen at the last evaluation, keyed by `(bid, price)`.
    live: BTreeMap<(bool, Decimal), Track>,
}

/// Prints within this time on the same density count as one touch.
pub const TOUCH_GAP_MS: i64 = 1_000;
/// Traded volume is averaged over this window.
pub const VOL_WINDOW_MS: i64 = 300_000;

impl DensityTracker {
    /// Average traded volume per minute over the window.
    #[must_use]
    pub fn vol_per_min(&self) -> Decimal {
        self.vol / dec!(5)
    }

    /// Feeds a print; `bucket_bid` / `bucket_ask` are the row prices the
    /// print falls into on the bid (floor) and ask (ceil) ladders.
    pub fn on_print(&mut self, p: &Print, bucket_bid: Decimal, bucket_ask: Decimal) {
        self.window.push_back((p.ts, p.qty));
        self.vol += p.qty;
        while self.window.front().is_some_and(|(t, _)| *t < p.ts - VOL_WINDOW_MS) {
            if let Some((_, q)) = self.window.pop_front() {
                self.vol -= q;
            }
        }
        // A sell aggressor trades into bids, a buy aggressor into asks.
        let key = if p.buy { (false, bucket_ask) } else { (true, bucket_bid) };
        if let Some(t) = self.live.get_mut(&key) {
            if t.touches == 0 || p.ts - t.last_touch > TOUCH_GAP_MS {
                t.touches += 1;
            }
            t.last_touch = p.ts;
        }
    }

    /// Classifies rows (`(price, size, since)` per side) and returns the
    /// densities; densities that are gone forget their touches.
    pub fn evaluate(&mut self, bids: &[(Decimal, Decimal, i64)], asks: &[(Decimal, Decimal, i64)], thr: Thresholds) -> Vec<Density> {
        let mut out = Vec::new();
        let mut next = BTreeMap::new();
        if thr.big > Decimal::ZERO {
            for (bid, rows) in [(true, bids), (false, asks)] {
                for &(price, size, since) in rows {
                    if size >= thr.big {
                        let t = self.live.get(&(bid, price)).copied().unwrap_or_default();
                        next.insert((bid, price), t);
                        out.push(Density { price, size, bid, huge: thr.huge > Decimal::ZERO && size >= thr.huge, since, touches: t.touches });
                    }
                }
            }
        }
        self.live = next;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::indicators::testutil::p;

    #[test]
    fn should_derive_thresholds_by_mode() {
        let sizes = [dec!(1), dec!(2), dec!(3), dec!(100)];
        assert_eq!(median(&sizes), dec!(2.5));
        let t = thresholds(DensityMode::Median { k_big: dec!(5), k_huge: dec!(15) }, &sizes, dec!(0));
        assert_eq!((t.big, t.huge, t.median), (dec!(12.5), dec!(37.5), dec!(2.5)));
        let t = thresholds(DensityMode::Volume { k_big: dec!(2), k_huge: dec!(4) }, &sizes, dec!(10));
        assert_eq!((t.big, t.huge), (dec!(20), dec!(40)));
        let t = thresholds(DensityMode::Manual { big: dec!(50), huge: dec!(200) }, &sizes, dec!(10));
        assert_eq!((t.big, t.huge), (dec!(50), dec!(200)));
    }

    #[test]
    fn should_classify_and_count_touches_per_density() {
        let mut d = DensityTracker::default();
        let thr = Thresholds { big: dec!(10), huge: dec!(50), median: dec!(2) };
        let bids = [(dec!(99), dec!(60), 5), (dec!(98), dec!(3), 7)];
        let asks = [(dec!(101), dec!(12), 9)];
        let v = d.evaluate(&bids, &asks, thr);
        assert_eq!(v.len(), 2);
        assert!(v[0].bid && v[0].huge && v[0].since == 5);
        assert!(!v[1].bid && !v[1].huge);
        // Two sells into 99 within 1 s = one touch; a third 2 s later = two. Buys into 101 touch the ask.
        d.on_print(&p(1_000, "99", "1", false), dec!(99), dec!(100));
        d.on_print(&p(1_500, "99", "1", false), dec!(99), dec!(100));
        d.on_print(&p(3_000, "99", "1", false), dec!(99), dec!(100));
        d.on_print(&p(3_100, "101", "2", true), dec!(101), dec!(101));
        d.on_print(&p(3_200, "98", "2", false), dec!(98), dec!(98)); // not a density
        let v = d.evaluate(&bids, &asks, thr);
        assert_eq!(v.iter().map(|x| x.touches).collect::<Vec<_>>(), vec![2, 1]);
        assert_eq!(d.vol_per_min(), dec!(1.4), "7 traded / 5 min");
        // 99 is gone -> its touches are forgotten when it comes back.
        let v = d.evaluate(&[(dec!(99), dec!(1), 5)], &asks, thr);
        assert_eq!(v.len(), 1);
        let v = d.evaluate(&bids, &asks, thr);
        assert_eq!(v[0].touches, 0);
    }
}
