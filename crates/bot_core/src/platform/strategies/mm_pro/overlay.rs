//! The arithmetic of the parts: plain functions and windows, no orders.

use std::collections::VecDeque;

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use shared_core::market::BookSnapshot;
use shared_core::types::Side;

use super::pro::{Imbalance, Ladder, Toxic};

const BPS: Decimal = Decimal::from_parts(10_000, 0, 0, false, 0);

/// Size imbalance of the first `levels` levels, -1 (all asks) .. 1 (all bids).
pub fn imbalance(book: &BookSnapshot, levels: usize) -> Option<Decimal> {
    let bids: Decimal = book.bids.iter().take(levels).map(|l| l.size).sum();
    let asks: Decimal = book.asks.iter().take(levels).map(|l| l.size).sum();
    let total = bids + asks;
    (total > Decimal::ZERO).then(|| (bids - asks) / total)
}

/// Touch microprice minus mid, bps of mid: positive when the bid is the heavier side.
pub fn micro_offset_bps(book: &BookSnapshot) -> Option<Decimal> {
    let (bid, ask) = (book.bids.first()?, book.asks.first()?);
    let sizes = bid.size + ask.size;
    let mid = (bid.price + ask.price) / Decimal::TWO;
    if sizes <= Decimal::ZERO || mid <= Decimal::ZERO {
        return None;
    }
    let micro = (bid.price * ask.size + ask.price * bid.size) / sizes;
    Some((micro - mid) / mid * BPS)
}

/// Price and size of one quote after the imbalance part; a post-only price
/// that would cross after the shift joins its own touch.
pub fn shift_and_tilt(cfg: &Imbalance, book: &BookSnapshot, side: Side, price: Decimal, size: Decimal) -> (Decimal, Decimal) {
    let (Some(imb), Some(best_bid), Some(best_ask)) = (imbalance(book, cfg.levels), book.bids.first(), book.asks.first()) else {
        return (price, size);
    };
    let shift = cfg.shift_bps * imb + cfg.micro_weight * micro_offset_bps(book).unwrap_or_default();
    let mut shifted = price * (Decimal::ONE + shift / BPS);
    match side {
        Side::Buy if shifted >= best_ask.price => shifted = best_bid.price,
        Side::Sell if shifted <= best_bid.price => shifted = best_ask.price,
        _ => {}
    }
    let tilt = Decimal::ONE + cfg.size_mult * imb * Decimal::from(side.sign());
    (shifted, (size * tilt).max(Decimal::ZERO))
}

/// Prices of the deeper levels behind a quote at `price`, nearest first.
pub fn ladder_prices(cfg: &Ladder, side: Side, price: Decimal) -> Vec<Decimal> {
    (1..cfg.levels)
        .map(|k| {
            let away = cfg.step_bps * Decimal::from(k) / BPS;
            match side {
                Side::Buy => price * (Decimal::ONE - away),
                Side::Sell => price * (Decimal::ONE + away),
            }
        })
        .collect()
}

/// A resting order at `resting` still serves for a wanted price `wanted`.
pub fn within_band(resting: Decimal, wanted: Decimal, band_bps: Decimal) -> bool {
    (resting - wanted).abs() <= wanted.abs() * band_bps / BPS
}

/// Sum of values over a sliding time window.
#[derive(Debug, Default)]
pub struct Window {
    items: VecDeque<(DateTime<Utc>, Decimal)>,
    pub sum: Decimal,
}

impl Window {
    pub fn push(&mut self, at: DateTime<Utc>, v: Decimal, span: Duration) {
        self.items.push_back((at, v));
        self.sum += v;
        self.expire(at, span);
    }

    pub fn expire(&mut self, now: DateTime<Utc>, span: Duration) {
        while self.items.front().is_some_and(|(at, _)| now - *at > span) {
            if let Some((_, v)) = self.items.pop_front() {
                self.sum -= v;
            }
        }
    }
}

/// Toxic-flow detector: decides which side is pulled and until when.
#[derive(Debug)]
pub struct Pulls {
    cfg: Toxic,
    /// Signed USD of prints, + = buyer aggressor.
    flow: Window,
    /// Own fills per side: index 0 buy, 1 sell.
    fills: [Window; 2],
    until: [Option<DateTime<Utc>>; 2],
    /// Pulls started, per side.
    pub count: [u64; 2],
}

const fn slot(side: Side) -> usize {
    match side {
        Side::Buy => 0,
        Side::Sell => 1,
    }
}

impl Pulls {
    pub fn new(cfg: Toxic) -> Self {
        Self { cfg, flow: Window::default(), fills: [Window::default(), Window::default()], until: [None, None], count: [0, 0] }
    }

    fn span(&self) -> Duration {
        Duration::milliseconds(self.cfg.window_ms)
    }

    /// Side pulled at `now`.
    pub fn pulled(&self, side: Side, now: DateTime<Utc>) -> bool {
        self.until[slot(side)].is_some_and(|u| now < u)
    }

    /// Starts or extends a pull; true when the side was not pulled before.
    fn pull(&mut self, side: Side, now: DateTime<Utc>) -> bool {
        let fresh = !self.pulled(side, now);
        self.until[slot(side)] = Some(now + Duration::milliseconds(self.cfg.hold_ms));
        if fresh {
            self.count[slot(side)] += 1;
        }
        fresh
    }

    /// A print; returns the side newly pulled. Buyers lifting the asks pull the asks.
    pub fn on_print(&mut self, aggressor: Side, usd: Decimal, now: DateTime<Utc>) -> Option<Side> {
        if self.cfg.flow_usd <= Decimal::ZERO {
            return None;
        }
        let span = self.span();
        self.flow.push(now, usd * Decimal::from(aggressor.sign()), span);
        let hit = if self.flow.sum >= self.cfg.flow_usd {
            Side::Sell
        } else if -self.flow.sum >= self.cfg.flow_usd {
            Side::Buy
        } else {
            return None;
        };
        self.pull(hit, now).then_some(hit)
    }

    /// An own fill of a quote on `side`; returns the side newly pulled.
    pub fn on_fill(&mut self, side: Side, now: DateTime<Utc>) -> Option<Side> {
        if self.cfg.fill_burst == 0 {
            return None;
        }
        let span = self.span();
        let w = &mut self.fills[slot(side)];
        w.push(now, Decimal::ONE, span);
        (w.sum >= Decimal::from(self.cfg.fill_burst) && self.pull(side, now)).then_some(side)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::Level;

    fn book(bids: &[(Decimal, Decimal)], asks: &[(Decimal, Decimal)]) -> BookSnapshot {
        let side = |l: &[(Decimal, Decimal)]| l.iter().map(|(p, s)| Level::new(*p, *s)).collect();
        BookSnapshot { bids: side(bids), asks: side(asks), sequence: None }
    }

    fn at(ms: i64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(1_800_000_000_000 + ms).unwrap()
    }

    #[test]
    fn should_measure_imbalance_and_microprice() {
        let b = book(&[(dec!(99), dec!(3)), (dec!(98), dec!(1))], &[(dec!(101), dec!(1)), (dec!(102), dec!(3))]);
        assert_eq!(imbalance(&b, 1), Some(dec!(0.5)));
        assert_eq!(imbalance(&b, 2), Some(dec!(0)));
        // micro = (99 * 1 + 101 * 3) / 4 = 100.5, mid 100: +50 bps.
        assert_eq!(micro_offset_bps(&b), Some(dec!(50)));
        assert_eq!(imbalance(&book(&[], &[]), 5), None);
    }

    #[test]
    fn should_shift_toward_the_heavy_side_and_tilt_sizes() {
        let cfg = Imbalance { enabled: true, levels: 1, shift_bps: dec!(10), micro_weight: dec!(0), size_mult: dec!(0.5) };
        let b = book(&[(dec!(9990), dec!(3))], &[(dec!(10010), dec!(1))]); // imbalance 0.5
        let (bid, bid_size) = shift_and_tilt(&cfg, &b, Side::Buy, dec!(9980), dec!(1));
        assert_eq!(bid, dec!(9984.99)); // +5 bps
        assert_eq!(bid_size, dec!(1.25));
        let (ask, ask_size) = shift_and_tilt(&cfg, &b, Side::Sell, dec!(10020), dec!(1));
        assert_eq!(ask, dec!(10025.01));
        assert_eq!(ask_size, dec!(0.75));
    }

    #[test]
    fn should_join_the_own_touch_instead_of_crossing() {
        let cfg = Imbalance { enabled: true, levels: 1, shift_bps: dec!(50), micro_weight: dec!(0), size_mult: dec!(0) };
        let b = book(&[(dec!(9999), dec!(1))], &[(dec!(10001), dec!(0))]); // imbalance 1, +50 bps
        assert_eq!(shift_and_tilt(&cfg, &b, Side::Buy, dec!(9999), dec!(1)).0, dec!(9999));
        let down = book(&[(dec!(9999), dec!(0))], &[(dec!(10001), dec!(1))]);
        assert_eq!(shift_and_tilt(&cfg, &down, Side::Sell, dec!(10001), dec!(1)).0, dec!(10001));
    }

    #[test]
    fn should_place_ladder_levels_away_from_the_touch() {
        let cfg = Ladder { levels: 3, step_bps: dec!(10), size_mult: dec!(1) };
        assert_eq!(ladder_prices(&cfg, Side::Buy, dec!(1000)), vec![dec!(999), dec!(998)]);
        assert_eq!(ladder_prices(&cfg, Side::Sell, dec!(1000)), vec![dec!(1001), dec!(1002)]);
        assert!(ladder_prices(&Ladder { levels: 1, ..cfg }, Side::Buy, dec!(1000)).is_empty());
    }

    #[test]
    fn should_keep_within_the_band_only() {
        assert!(within_band(dec!(100), dec!(100), dec!(0)));
        assert!(!within_band(dec!(100.01), dec!(100), dec!(0)));
        assert!(within_band(dec!(100.01), dec!(100), dec!(1)));
        assert!(!within_band(dec!(100.02), dec!(100), dec!(1)));
    }

    fn toxic(flow: Decimal, burst: u32) -> Toxic {
        Toxic { enabled: true, window_ms: 1_000, flow_usd: flow, fill_burst: burst, hold_ms: 500 }
    }

    #[test]
    fn should_pull_the_ask_on_buying_flow_for_the_hold_only() {
        let mut p = Pulls::new(toxic(dec!(100), 0));
        assert_eq!(p.on_print(Side::Buy, dec!(60), at(0)), None);
        assert_eq!(p.on_print(Side::Buy, dec!(60), at(100)), Some(Side::Sell));
        assert!(p.pulled(Side::Sell, at(599)) && !p.pulled(Side::Buy, at(599)));
        assert!(!p.pulled(Side::Sell, at(600)));
        // The first print left the window: 60 + 30 < 100.
        assert_eq!(p.on_print(Side::Buy, dec!(30), at(1_050)), None);
        assert_eq!(p.on_print(Side::Sell, dec!(300), at(1_060)), Some(Side::Buy));
        assert_eq!(p.count, [1, 1]);
    }

    #[test]
    fn should_pull_a_side_on_a_burst_of_own_fills() {
        let mut p = Pulls::new(toxic(dec!(0), 2));
        assert_eq!(p.on_print(Side::Buy, dec!(1_000_000), at(0)), None);
        assert_eq!(p.on_fill(Side::Buy, at(0)), None);
        assert_eq!(p.on_fill(Side::Buy, at(900)), Some(Side::Buy));
        // Still pulled: extended, not counted again.
        assert_eq!(p.on_fill(Side::Buy, at(950)), None);
        assert!(p.pulled(Side::Buy, at(1_400)));
        assert_eq!(p.count, [1, 0]);
    }
}
