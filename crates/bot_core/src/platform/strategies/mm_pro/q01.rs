//! MM-Q01: four quoting changes on top of the engine's quotes, each behind its own flag (all off by default).
//!
//! - **`as_skew`**: both quotes follow a short-horizon signal, the signed print flow of all venues in a window
//!   and the touch microprice of the quoted venue (the engine quotes around a mid that lags both);
//! - **`vol_widen`**: both quotes move away from the mid when the mid of the venue has moved more than a
//!   threshold within a window (a toxic, fast market), in proportion to the excess;
//! - **`inv_asym`**: the side that would add to the inventory is quoted further away, the other side stays
//!   (the engine's own skew moves both quotes together);
//! - **`flip_cancel`**: a side of a venue is taken off when the top of that venue's book leans against it
//!   (bids thin, asks heavy -> the bid is about to be run over), for a hold time.
//!
//! Plain functions and small windows, no orders: `mod.rs` applies them.

use std::collections::VecDeque;

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use shared_core::market::BookSnapshot;
use shared_core::types::{Side, Venue};

use super::overlay::{imbalance, micro_offset_bps, Window};

const BPS: Decimal = Decimal::from_parts(10_000, 0, 0, false, 0);

/// Short-horizon signal skew.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AsSkew {
    pub enabled: bool,
    pub window_ms: i64,
    /// Net signed print flow (all venues) at which the flow part of the shift is full, USD.
    pub flow_usd: Decimal,
    /// Largest flow part of the shift, bps.
    pub flow_bps: Decimal,
    /// Multiple of the touch-microprice offset added to the shift.
    pub micro_weight: Decimal,
}

/// Widening in a fast market.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VolWiden {
    pub enabled: bool,
    pub window_ms: i64,
    /// Range of the venue's mid in the window above which the quotes widen, bps.
    pub range_bps: Decimal,
    /// Distance added per side per unit of (range / threshold - 1), bps.
    pub widen_bps: Decimal,
    /// Largest multiple of `widen_bps`.
    pub cap: Decimal,
}

/// Wider quotes on the inventory-adding side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvAsym {
    pub enabled: bool,
    /// Distance added at a full position, bps.
    pub bps: Decimal,
}

/// Cancel on a book-pressure flip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlipCancel {
    pub enabled: bool,
    pub levels: usize,
    /// Imbalance (-1..1) beyond which the endangered side is pulled.
    pub threshold: Decimal,
    pub hold_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Q01 {
    pub as_skew: AsSkew,
    pub vol_widen: VolWiden,
    pub inv_asym: InvAsym,
    pub flip: FlipCancel,
}

impl Q01 {
    pub const fn any(&self) -> bool {
        self.as_skew.enabled || self.vol_widen.enabled || self.inv_asym.enabled || self.flip.enabled
    }
}

/// Distance of a price from the mid it was derived from does not matter here: shifts are relative to the price.
fn moved(price: Decimal, bps: Decimal) -> Decimal {
    price * (Decimal::ONE + bps / BPS)
}

/// Shift (bps, + = up) of both quotes from the signal: flow part plus microprice part.
pub fn skew_bps(cfg: &AsSkew, flow_usd: Decimal, book: &BookSnapshot) -> Decimal {
    let flow = if cfg.flow_usd > Decimal::ZERO && cfg.flow_bps > Decimal::ZERO {
        cfg.flow_bps * (flow_usd / cfg.flow_usd).clamp(-Decimal::ONE, Decimal::ONE)
    } else {
        Decimal::ZERO
    };
    flow + cfg.micro_weight * micro_offset_bps(book).unwrap_or_default()
}

/// Extra distance (bps) of both quotes from the mid range of the window.
pub fn widen_bps(cfg: &VolWiden, range_bps: Decimal) -> Decimal {
    if cfg.range_bps <= Decimal::ZERO || range_bps <= cfg.range_bps {
        return Decimal::ZERO;
    }
    cfg.widen_bps * (range_bps / cfg.range_bps - Decimal::ONE).min(cfg.cap)
}

/// Extra distance (bps) of the quote on `side` from the inventory: `net_usd` > 0 long.
pub fn asym_bps(cfg: &InvAsym, side: Side, net_usd: Decimal, max_usd: Decimal) -> Decimal {
    if max_usd <= Decimal::ZERO {
        return Decimal::ZERO;
    }
    // Long: the bid adds. Short: the ask adds.
    let adding = match side {
        Side::Buy => net_usd,
        Side::Sell => -net_usd,
    };
    cfg.bps * (adding / max_usd).clamp(Decimal::ZERO, Decimal::ONE)
}

/// Quote price after `bps` of signed shift, widen (away from the touch) and asymmetry. A skew that would cross
/// the own touch joins it instead (post-only).
pub fn place(book: &BookSnapshot, side: Side, price: Decimal, skew: Decimal, away: Decimal) -> Decimal {
    let sign = Decimal::from(side.sign());
    let shifted = moved(price, skew - sign * away);
    match (side, book.bids.first(), book.asks.first()) {
        (Side::Buy, Some(bid), Some(ask)) if shifted >= ask.price => bid.price,
        (Side::Sell, Some(bid), Some(ask)) if shifted <= bid.price => ask.price,
        _ => shifted,
    }
}

/// The side a book leans against, if any: heavy asks endanger the bid, heavy bids the ask.
pub fn flip_side(cfg: &FlipCancel, book: &BookSnapshot) -> Option<Side> {
    let imb = imbalance(book, cfg.levels)?;
    if imb <= -cfg.threshold {
        Some(Side::Buy)
    } else if imb >= cfg.threshold {
        Some(Side::Sell)
    } else {
        None
    }
}

/// Mid samples of one venue, oldest first.
type MidWindow = VecDeque<(DateTime<Utc>, Decimal)>;

/// State read by the quotes: print flow, mid history per venue, flip holds.
#[derive(Debug, Default)]
pub struct State {
    flow: Window,
    /// Per venue (three at most, so a list).
    mids: Vec<(Venue, MidWindow)>,
    until: Vec<((Venue, bool), DateTime<Utc>)>,
    /// Pulls started by the flip part.
    pub flips: u64,
}

impl State {
    pub fn on_print(&mut self, cfg: &AsSkew, aggressor: Side, usd: Decimal, now: DateTime<Utc>) {
        self.flow.push(now, usd * Decimal::from(aggressor.sign()), Duration::milliseconds(cfg.window_ms));
    }

    /// Signed flow of the window at `now`, USD.
    pub fn flow(&mut self, cfg: &AsSkew, now: DateTime<Utc>) -> Decimal {
        self.flow.expire(now, Duration::milliseconds(cfg.window_ms));
        self.flow.sum
    }

    pub fn on_mid(&mut self, cfg: &VolWiden, venue: Venue, mid: Decimal, now: DateTime<Utc>) {
        let i = self.mids.iter().position(|(v, _)| *v == venue).unwrap_or_else(|| {
            self.mids.push((venue, VecDeque::new()));
            self.mids.len() - 1
        });
        let w = &mut self.mids[i].1;
        // One sample per 100 ms is enough for a range.
        if w.back().is_none_or(|(at, _)| now - *at >= Duration::milliseconds(100)) {
            w.push_back((now, mid));
        }
        while w.front().is_some_and(|(at, _)| now - *at > Duration::milliseconds(cfg.window_ms)) {
            w.pop_front();
        }
    }

    /// High minus low of the venue's mid over the window, bps of the latest mid.
    pub fn range_bps(&self, venue: Venue) -> Decimal {
        let Some((_, w)) = self.mids.iter().find(|(v, _)| *v == venue) else { return Decimal::ZERO };
        let (Some(hi), Some(lo), Some((_, last))) = (w.iter().map(|x| x.1).max(), w.iter().map(|x| x.1).min(), w.back()) else {
            return Decimal::ZERO;
        };
        if *last <= Decimal::ZERO {
            return Decimal::ZERO;
        }
        (hi - lo) / *last * BPS
    }

    /// Starts or extends a hold; true when it was not held before.
    pub fn hold(&mut self, venue: Venue, side: Side, hold_ms: i64, now: DateTime<Utc>) -> bool {
        let fresh = !self.held(venue, side, now);
        let (key, until) = ((venue, side == Side::Buy), now + Duration::milliseconds(hold_ms));
        match self.until.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = until,
            None => self.until.push((key, until)),
        }
        if fresh {
            self.flips += 1;
        }
        fresh
    }

    pub fn held(&self, venue: Venue, side: Side, now: DateTime<Utc>) -> bool {
        self.until.iter().any(|(k, u)| *k == (venue, side == Side::Buy) && now < *u)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::Level;

    fn book(bid: (Decimal, Decimal), ask: (Decimal, Decimal)) -> BookSnapshot {
        BookSnapshot { bids: vec![Level::new(bid.0, bid.1)], asks: vec![Level::new(ask.0, ask.1)], sequence: None }
    }

    fn at(ms: i64) -> DateTime<Utc> {
        DateTime::from_timestamp_millis(1_800_000_000_000 + ms).unwrap()
    }

    const SKEW: AsSkew = AsSkew { enabled: true, window_ms: 1_000, flow_usd: dec!(100), flow_bps: dec!(2), micro_weight: dec!(0) };

    #[test]
    fn should_follow_the_flow_up_to_its_cap_and_the_microprice() {
        let b = book((dec!(99), dec!(3)), (dec!(101), dec!(1))); // micro 100.5 -> +50 bps
        assert_eq!(skew_bps(&SKEW, dec!(50), &b), dec!(1));
        assert_eq!(skew_bps(&SKEW, dec!(-500), &b), dec!(-2));
        assert_eq!(skew_bps(&AsSkew { micro_weight: dec!(0.1), ..SKEW }, dec!(0), &b), dec!(5));
        assert_eq!(skew_bps(&AsSkew { flow_usd: dec!(0), ..SKEW }, dec!(500), &b), dec!(0));
    }

    #[test]
    fn should_widen_only_above_the_range_threshold_and_cap_it() {
        let cfg = VolWiden { enabled: true, window_ms: 5_000, range_bps: dec!(4), widen_bps: dec!(1), cap: dec!(3) };
        assert_eq!(widen_bps(&cfg, dec!(4)), dec!(0));
        assert_eq!(widen_bps(&cfg, dec!(6)), dec!(0.5));
        assert_eq!(widen_bps(&cfg, dec!(400)), dec!(3));
    }

    #[test]
    fn should_widen_the_side_that_adds_inventory_only() {
        let cfg = InvAsym { enabled: true, bps: dec!(4) };
        assert_eq!(asym_bps(&cfg, Side::Buy, dec!(2500), dec!(5000)), dec!(2));
        assert_eq!(asym_bps(&cfg, Side::Sell, dec!(2500), dec!(5000)), dec!(0));
        assert_eq!(asym_bps(&cfg, Side::Sell, dec!(-9000), dec!(5000)), dec!(4));
        assert_eq!(asym_bps(&cfg, Side::Buy, dec!(-9000), dec!(5000)), dec!(0));
        assert_eq!(asym_bps(&cfg, Side::Buy, dec!(100), dec!(0)), dec!(0));
    }

    #[test]
    fn should_move_quotes_away_and_not_cross_the_touch() {
        let b = book((dec!(9999), dec!(1)), (dec!(10001), dec!(1)));
        assert_eq!(place(&b, Side::Buy, dec!(10000), dec!(0), dec!(10)), dec!(9990));
        assert_eq!(place(&b, Side::Sell, dec!(10000), dec!(0), dec!(10)), dec!(10010));
        assert_eq!(place(&b, Side::Buy, dec!(10000), dec!(5), dec!(0)), dec!(9999), "a skew through the ask joins the own bid");
        assert_eq!(place(&b, Side::Sell, dec!(10000), dec!(-5), dec!(0)), dec!(10001));
    }

    #[test]
    fn should_find_the_side_a_book_leans_against() {
        let cfg = FlipCancel { enabled: true, levels: 1, threshold: dec!(0.5), hold_ms: 100 };
        assert_eq!(flip_side(&cfg, &book((dec!(99), dec!(1)), (dec!(101), dec!(4)))), Some(Side::Buy));
        assert_eq!(flip_side(&cfg, &book((dec!(99), dec!(4)), (dec!(101), dec!(1)))), Some(Side::Sell));
        assert_eq!(flip_side(&cfg, &book((dec!(99), dec!(2)), (dec!(101), dec!(2)))), None);
    }

    #[test]
    fn should_hold_for_the_hold_time_and_count_a_fresh_hold_once() {
        let mut s = State::default();
        assert!(s.hold(Venue::Binance, Side::Buy, 500, at(0)));
        assert!(!s.hold(Venue::Binance, Side::Buy, 500, at(100)));
        assert!(s.held(Venue::Binance, Side::Buy, at(599)) && !s.held(Venue::Binance, Side::Sell, at(100)));
        assert!(!s.held(Venue::Binance, Side::Buy, at(600)));
        assert_eq!(s.flips, 1);
    }

    #[test]
    fn should_measure_the_mid_range_and_the_flow_of_the_window() {
        let w = VolWiden { enabled: true, window_ms: 1_000, range_bps: dec!(1), widen_bps: dec!(1), cap: dec!(1) };
        let mut s = State::default();
        s.on_mid(&w, Venue::Binance, dec!(10000), at(0));
        s.on_mid(&w, Venue::Binance, dec!(10010), at(200));
        let r = s.range_bps(Venue::Binance); // 10 / 10010 * 1e4 bps
        assert!(r > dec!(9.99) && r < dec!(9.991), "{r}");
        s.on_mid(&w, Venue::Binance, dec!(10010), at(1_300));
        assert_eq!(s.range_bps(Venue::Binance), dec!(0), "the old samples left the window");
        assert_eq!(s.range_bps(Venue::Kraken), dec!(0));
        s.on_print(&SKEW, Side::Buy, dec!(60), at(0));
        s.on_print(&SKEW, Side::Sell, dec!(10), at(500));
        assert_eq!(s.flow(&SKEW, at(900)), dec!(50));
        assert_eq!(s.flow(&SKEW, at(1_200)), dec!(-10));
    }
}
