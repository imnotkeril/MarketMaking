//! Toxicity-adaptive spread (S2-T02, PROPOSALS T-02).
//!
//! Widens the half-spread when flow looks informed, and widens only the side
//! the flow runs into when order flow and trade momentum agree on a direction.
//!
//! ```text
//! m = clamp(EWMA_5s_adverse_bps / markout_ref_bps, 0, 1)             (own fills, decays with a half-life)
//! v = clamp((VPIN - vpin_low) / (vpin_high - vpin_low), 0, 1)         (Binance trades, USD volume buckets)
//! l = 1 if the large-print tail is active else 0                      (signals::large_print)
//! score  = min(1, 0.5 m + 0.3 v + 0.2 l)
//! factor = 1 + (max_factor - 1) * score, rounded to 0.05, in [1, max_factor]
//!
//! hit side (|OFI_norm| >= dir_ofi_threshold and |momentum| >= dir_momentum_threshold, same sign):
//!     buy flow  -> the ask is at risk,  sell flow -> the bid is at risk
//!     held for dir_hold_ms after the last trigger, then restored
//! mult(side) = factor * (dir_widen_mult if side is the hit side else 1)
//! half_spread(side) = half_spread * mult(side)
//! ```
//!
//! A multiplier is never below 1, so a quote only moves away from the fair
//! value: it can neither narrow the spread nor step inside the touch. The
//! markout of a fill is `side.sign() * (agg_mid(t+5s) - fill_price)` in bps
//! (`shared_core::math::markout`, adverse = its negative); the mid at +5 s is
//! read on the next quoting cycle at or after the horizon (<= one cycle late).
//! With `enabled: false` nothing here runs and the quotes are unchanged.

use std::collections::VecDeque;

use chrono::{DateTime, Duration, Utc};
use rust_decimal::Decimal;
use shared_core::math::markout::markout;
use shared_core::math::to_f64;
use shared_core::types::{Side, Trade};

use crate::config::{SignalsConfig, ToxicityConfig};
use crate::signals::large_print::LargePrintDetector;
use crate::signals::trade_momentum::TradeMomentum;
use crate::signals::vpin::Vpin;

/// Markout horizon of the toxicity estimate.
pub const MARKOUT_HORIZON_MS: i64 = 5_000;
/// A horizon whose mid is older than this relative to the due time is dropped
/// (feed gap / paused engine) instead of measuring a different interval.
const MAX_LATE_MS: i64 = 2_500;
/// Pending fills kept (a burst larger than this loses the oldest).
const PENDING_CAP: usize = 1_000;
/// Weights of the score components (sum 1).
const W_MARKOUT: f64 = 0.5;
const W_VPIN: f64 = 0.3;
const W_PRINT: f64 = 0.2;
/// The factor is rounded to this grid so a drifting score does not requote every cycle.
const FACTOR_STEP: f64 = 0.05;

/// Plain-data settings of the toxicity layer.
#[derive(Debug, Clone)]
pub struct ToxicitySettings {
    pub enabled: bool,
    pub max_factor: f64,
    pub markout_ewma_alpha: f64,
    pub markout_decay_secs: f64,
    pub markout_ref_bps: f64,
    pub vpin_bucket_usd: f64,
    pub vpin_buckets: usize,
    pub vpin_low: f64,
    pub vpin_high: f64,
    pub dir_ofi_threshold: f64,
    pub dir_momentum_threshold: f64,
    pub dir_widen_mult: f64,
    pub dir_hold_ms: u64,
    pub large_print_threshold: Decimal,
    pub large_print_tail_window_secs: u64,
    pub large_print_tail_threshold: usize,
    pub momentum_window_trades: usize,
}

impl Default for ToxicitySettings {
    fn default() -> Self {
        let c = ToxicityConfig::default();
        Self {
            enabled: c.enabled,
            max_factor: c.max_factor,
            markout_ewma_alpha: c.markout_ewma_alpha,
            markout_decay_secs: c.markout_decay_secs,
            markout_ref_bps: c.markout_ref_bps,
            vpin_bucket_usd: c.vpin_bucket_usd,
            vpin_buckets: c.vpin_buckets,
            vpin_low: c.vpin_low,
            vpin_high: c.vpin_high,
            dir_ofi_threshold: c.dir_ofi_threshold,
            dir_momentum_threshold: c.dir_momentum_threshold,
            dir_widen_mult: c.dir_widen_mult,
            dir_hold_ms: c.dir_hold_ms,
            large_print_threshold: Decimal::from(10),
            large_print_tail_window_secs: 60,
            large_print_tail_threshold: 3,
            momentum_window_trades: 100,
        }
    }
}

impl ToxicitySettings {
    /// Builds the settings from `quoting.toxicity` plus the `signals` section
    /// (large-print and momentum parameters are reused, not duplicated).
    #[must_use]
    pub fn from_config(c: &ToxicityConfig, s: &SignalsConfig) -> Self {
        Self {
            enabled: c.enabled,
            max_factor: c.max_factor,
            markout_ewma_alpha: c.markout_ewma_alpha,
            markout_decay_secs: c.markout_decay_secs,
            markout_ref_bps: c.markout_ref_bps,
            vpin_bucket_usd: c.vpin_bucket_usd,
            vpin_buckets: c.vpin_buckets,
            vpin_low: c.vpin_low,
            vpin_high: c.vpin_high,
            dir_ofi_threshold: c.dir_ofi_threshold,
            dir_momentum_threshold: c.dir_momentum_threshold,
            dir_widen_mult: c.dir_widen_mult,
            dir_hold_ms: c.dir_hold_ms,
            large_print_threshold: s.large_print_threshold_eth,
            large_print_tail_window_secs: s.large_print_tail_window_secs,
            large_print_tail_threshold: s.large_print_tail_threshold,
            momentum_window_trades: s.momentum_window_trades.max(1),
        }
    }
}

/// `score` in `[0, 1]` from the three components (each clamped to `[0, 1]`).
#[must_use]
pub fn toxicity_score(markout_c: f64, vpin_c: f64, print_c: f64) -> f64 {
    let c = |x: f64| if x.is_finite() { x.clamp(0.0, 1.0) } else { 0.0 };
    (W_MARKOUT * c(markout_c) + W_VPIN * c(vpin_c) + W_PRINT * c(print_c)).clamp(0.0, 1.0)
}

/// `factor = 1 + (max_factor - 1) * score` on a 0.05 grid, always in
/// `[1, max(max_factor, 1)]` and non-decreasing in `score`.
#[must_use]
pub fn toxicity_factor(score: f64, max_factor: f64) -> f64 {
    let max = if max_factor.is_finite() { max_factor.max(1.0) } else { 1.0 };
    let s = if score.is_finite() { score.clamp(0.0, 1.0) } else { 0.0 };
    let raw = 1.0 + (max - 1.0) * s;
    ((raw / FACTOR_STEP).round() * FACTOR_STEP).clamp(1.0, max)
}

/// EWMA of adverse markout (bps) that decays toward 0 with a half-life while
/// no new sample arrives, so a quiet market cannot keep the spread wide.
#[derive(Debug, Clone)]
pub struct DecayingEwma {
    alpha: f64,
    half_life_s: f64,
    value: f64,
    at: Option<DateTime<Utc>>,
}

impl DecayingEwma {
    #[must_use]
    pub fn new(alpha: f64, half_life_s: f64) -> Self {
        Self { alpha: alpha.clamp(f64::MIN_POSITIVE, 1.0), half_life_s: half_life_s.max(1e-3), value: 0.0, at: None }
    }

    /// The value at `now`, decayed by `0.5^(elapsed / half_life)`.
    #[must_use]
    pub fn value_at(&self, now: DateTime<Utc>) -> f64 {
        let Some(at) = self.at else { return 0.0 };
        let dt = (now - at).num_milliseconds().max(0) as f64 / 1000.0;
        self.value * 0.5_f64.powf(dt / self.half_life_s)
    }

    /// `ewma = alpha * x + (1 - alpha) * decayed_previous` (first sample = x).
    pub fn update(&mut self, x: f64, now: DateTime<Utc>) {
        if !x.is_finite() {
            return;
        }
        self.value = if self.at.is_none() { x } else { self.alpha * x + (1.0 - self.alpha) * self.value_at(now) };
        self.at = Some(now);
    }
}

#[derive(Debug, Clone, Copy)]
struct PendingFill {
    at: DateTime<Utc>,
    side: Side,
    price: Decimal,
}

/// What the quoting engine applies this cycle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToxicityView {
    /// Both-sides factor in `[1, max_factor]`.
    pub factor: f64,
    pub score: f64,
    /// Quote side that flow is running into (`Buy` = the bid, `Sell` = the ask).
    pub hit_side: Option<Side>,
    pub bid_mult: f64,
    pub ask_mult: f64,
}

impl ToxicityView {
    /// No widening: both multipliers exactly 1.
    pub const NEUTRAL: Self = Self { factor: 1.0, score: 0.0, hit_side: None, bid_mult: 1.0, ask_mult: 1.0 };
}

/// All state of the toxicity layer; every time input is injected.
pub struct ToxicityState {
    s: ToxicitySettings,
    pending: VecDeque<PendingFill>,
    markout: DecayingEwma,
    vpin: Vpin,
    momentum: TradeMomentum,
    large: LargePrintDetector,
    /// Last directional trigger: side at risk and when it fired.
    trigger: Option<(Side, DateTime<Utc>)>,
}

impl ToxicityState {
    #[must_use]
    pub fn new(s: ToxicitySettings) -> Self {
        Self {
            pending: VecDeque::new(),
            markout: DecayingEwma::new(s.markout_ewma_alpha, s.markout_decay_secs),
            vpin: Vpin::new(s.vpin_bucket_usd, s.vpin_buckets),
            momentum: TradeMomentum::new(s.momentum_window_trades),
            large: LargePrintDetector::new(
                s.large_print_threshold,
                s.large_print_tail_window_secs,
                s.large_print_tail_threshold,
            ),
            trigger: None,
            s,
        }
    }

    #[must_use]
    pub const fn enabled(&self) -> bool {
        self.s.enabled
    }

    #[must_use]
    pub const fn settings(&self) -> &ToxicitySettings {
        &self.s
    }

    /// Registers one of our fills; its 5 s markout is taken by [`Self::poll_markouts`].
    pub fn on_fill(&mut self, side: Side, price: Decimal, at: DateTime<Utc>) {
        if !self.s.enabled {
            return;
        }
        if self.pending.len() >= PENDING_CAP {
            self.pending.pop_front();
        }
        self.pending.push_back(PendingFill { at, side, price });
    }

    /// Takes the +5 s markout of every fill whose horizon has elapsed, using
    /// `mid` (the aggregated mid now). A horizon more than 2.5 s late, or
    /// without a usable mid, is dropped.
    pub fn poll_markouts(&mut self, now: DateTime<Utc>, mid: Option<Decimal>) {
        if !self.s.enabled {
            return;
        }
        while let Some(p) = self.pending.front().copied() {
            let due = p.at + Duration::milliseconds(MARKOUT_HORIZON_MS);
            if due > now {
                break;
            }
            self.pending.pop_front();
            let Some(mid) = mid.filter(|m| *m > Decimal::ZERO) else { continue };
            if (now - due).num_milliseconds() > MAX_LATE_MS {
                continue;
            }
            let bps = to_f64(markout(p.side, p.price, Decimal::ONE, mid).bps);
            // Adverse selection = the negative of the markout.
            self.markout.update(-bps, now);
        }
    }

    /// Feeds a public trade of the lead venue (VPIN, momentum, large prints).
    pub fn on_trade(&mut self, trade: &Trade, received_at: DateTime<Utc>) {
        if !self.s.enabled || trade.is_our_fill {
            return;
        }
        self.vpin.on_trade(trade.side, to_f64(trade.size * trade.price));
        self.momentum.on_trade(trade);
        self.large.on_trade_at(trade, received_at);
    }

    /// Current score components `(markout, vpin, large print)`, each in `[0, 1]`.
    #[must_use]
    pub fn components(&self, now: DateTime<Utc>) -> (f64, f64, f64) {
        let m = (self.markout.value_at(now) / self.s.markout_ref_bps).clamp(0.0, 1.0);
        let v = self.vpin.value().map_or(0.0, |x| {
            ((x - self.s.vpin_low) / (self.s.vpin_high - self.s.vpin_low)).clamp(0.0, 1.0)
        });
        let l = if self.large.tail_active(now) { 1.0 } else { 0.0 };
        (m, v, l)
    }

    /// The trigger of this instant, if any: `ofi_norm` is the lead-venue
    /// normalised 1 s OFI (`None` during warm-up).
    fn directional_now(&self, ofi_norm: Option<f64>) -> Option<Side> {
        let ofi = ofi_norm.filter(|x| x.is_finite())?;
        let mom = self.momentum.value();
        if ofi >= self.s.dir_ofi_threshold && mom >= self.s.dir_momentum_threshold {
            Some(Side::Sell) // buy flow lifts the ask
        } else if ofi <= -self.s.dir_ofi_threshold && mom <= -self.s.dir_momentum_threshold {
            Some(Side::Buy) // sell flow hits the bid
        } else {
            None
        }
    }

    /// Evaluates the layer for one quoting cycle.
    pub fn evaluate(&mut self, now: DateTime<Utc>, ofi_norm: Option<f64>) -> ToxicityView {
        if !self.s.enabled {
            return ToxicityView::NEUTRAL;
        }
        let (m, v, l) = self.components(now);
        let score = toxicity_score(m, v, l);
        let factor = toxicity_factor(score, self.s.max_factor);

        if let Some(side) = self.directional_now(ofi_norm) {
            self.trigger = Some((side, now));
        }
        let hold = Duration::milliseconds(i64::try_from(self.s.dir_hold_ms).unwrap_or(i64::MAX));
        let hit_side = match self.trigger {
            Some((side, at)) if now - at <= hold => Some(side),
            Some(_) => {
                self.trigger = None; // hold expired: restored
                None
            }
            None => None,
        };
        let dir = self.s.dir_widen_mult.max(1.0);
        let side_mult = |s: Side| if hit_side == Some(s) { factor * dir } else { factor };
        ToxicityView { factor, score, hit_side, bid_mult: side_mult(Side::Buy), ask_mult: side_mult(Side::Sell) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal_macros::dec;
    use shared_core::types::Venue;

    fn t0() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-23T10:00:00Z").unwrap().with_timezone(&Utc)
    }

    fn at(ms: i64) -> DateTime<Utc> {
        t0() + Duration::milliseconds(ms)
    }

    fn on() -> ToxicitySettings {
        ToxicitySettings { enabled: true, ..ToxicitySettings::default() }
    }

    fn trade(side: Side, size: Decimal, price: Decimal) -> Trade {
        Trade {
            trade_id: "t".to_string(),
            venue: Venue::Binance,
            side,
            size,
            price,
            timestamp: t0(),
            is_our_fill: false,
        }
    }

    #[test]
    fn factor_is_never_below_one_or_above_max() {
        for max in [1.0, 1.5, 2.0, 5.0] {
            for i in -20..=140 {
                let f = toxicity_factor(f64::from(i) / 100.0, max);
                assert!(f >= 1.0 && f <= max + 1e-12, "score {i} max {max} -> {f}");
            }
        }
        assert!((toxicity_factor(0.0, 2.0) - 1.0).abs() < 1e-12);
        assert!((toxicity_factor(1.0, 2.0) - 2.0).abs() < 1e-12);
        // garbage in -> neutral
        assert!((toxicity_factor(f64::NAN, 2.0) - 1.0).abs() < 1e-12);
        assert!((toxicity_factor(0.5, f64::NAN) - 1.0).abs() < 1e-12);
        assert!((toxicity_factor(0.5, 0.3) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn factor_is_monotone_in_score() {
        let mut prev = 1.0;
        for i in 0..=100 {
            let f = toxicity_factor(f64::from(i) / 100.0, 2.0);
            assert!(f >= prev - 1e-12);
            prev = f;
        }
    }

    #[test]
    fn score_is_a_bounded_weighted_sum() {
        assert!((toxicity_score(0.0, 0.0, 0.0)).abs() < 1e-12);
        assert!((toxicity_score(1.0, 1.0, 1.0) - 1.0).abs() < 1e-12);
        assert!((toxicity_score(1.0, 0.0, 0.0) - 0.5).abs() < 1e-12);
        assert!((toxicity_score(0.0, 1.0, 0.0) - 0.3).abs() < 1e-12);
        assert!((toxicity_score(0.0, 0.0, 1.0) - 0.2).abs() < 1e-12);
        // out-of-range inputs are clamped
        assert!((toxicity_score(9.0, -3.0, f64::NAN) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn ewma_math_first_sample_then_blend_and_decay() {
        let mut e = DecayingEwma::new(0.2, 60.0);
        assert!(e.value_at(at(0)).abs() < 1e-12);
        e.update(4.0, at(0));
        assert!((e.value_at(at(0)) - 4.0).abs() < 1e-12);
        // same instant: 0.2 * 9 + 0.8 * 4 = 5.0
        e.update(9.0, at(0));
        assert!((e.value_at(at(0)) - 5.0).abs() < 1e-12);
        // one half-life later the value halved
        assert!((e.value_at(at(60_000)) - 2.5).abs() < 1e-9);
        // the blend uses the decayed previous value: 0.2 * 0 + 0.8 * 2.5 = 2.0
        e.update(0.0, at(60_000));
        assert!((e.value_at(at(60_000)) - 2.0).abs() < 1e-9);
        // NaN is ignored
        e.update(f64::NAN, at(60_000));
        assert!((e.value_at(at(60_000)) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn markout_of_an_adverse_fill_feeds_the_ewma_after_5s() {
        let mut st = ToxicityState::new(on());
        // we bought at 2000, the mid fell to 1999 five seconds later: -5 bps markout = 5 bps adverse
        st.on_fill(Side::Buy, dec!(2000), at(0));
        st.poll_markouts(at(4_900), Some(dec!(1999)));
        assert!(st.components(at(4_900)).0.abs() < 1e-12, "horizon not elapsed yet");
        st.poll_markouts(at(5_100), Some(dec!(1999)));
        // 5 bps adverse / ref 2 bps saturates the component
        assert!((st.components(at(5_100)).0 - 1.0).abs() < 1e-9);
        // a favourable markout later pulls the EWMA down (alpha 0.2): 0.2*(-5) + 0.8*5 = 3 bps -> 1.0 (clamped)
        st.on_fill(Side::Buy, dec!(2000), at(6_000));
        st.poll_markouts(at(11_100), Some(dec!(2001)));
        let m = st.components(at(11_100)).0;
        assert!(m > 0.0 && m <= 1.0);
    }

    #[test]
    fn late_or_midless_markout_horizons_are_dropped() {
        let mut st = ToxicityState::new(on());
        st.on_fill(Side::Sell, dec!(2000), at(0));
        st.poll_markouts(at(9_000), Some(dec!(2010))); // 4 s late
        assert!(st.components(at(9_000)).0.abs() < 1e-12);
        st.on_fill(Side::Sell, dec!(2000), at(10_000));
        st.poll_markouts(at(15_100), None);
        assert!(st.components(at(15_100)).0.abs() < 1e-12);
        assert!(st.pending.is_empty());
    }

    #[test]
    fn favourable_markouts_never_widen() {
        let mut st = ToxicityState::new(on());
        st.on_fill(Side::Buy, dec!(2000), at(0));
        st.poll_markouts(at(5_100), Some(dec!(2002))); // +10 bps for us
        assert!(st.components(at(5_100)).0.abs() < 1e-12);
    }

    #[test]
    fn vpin_buckets_split_trades_and_average_imbalance() {
        let mut v = Vpin::new(1000.0, 2);
        assert_eq!(v.value(), None);
        v.on_trade(Side::Buy, 1000.0); // bucket 1: |1000-0|/1000 = 1
        assert_eq!(v.value(), None, "needs 2 buckets");
        v.on_trade(Side::Buy, 500.0);
        v.on_trade(Side::Sell, 500.0); // bucket 2: balanced = 0
        assert!((v.value().unwrap() - 0.5).abs() < 1e-12);
        // one 2500 sell spans: fills 2 buckets of 1000 sell and leaves 500 open
        v.on_trade(Side::Sell, 2500.0);
        assert!((v.value().unwrap() - 1.0).abs() < 1e-12);
        // the open 500 sell completes with 500 buy -> balanced bucket joins
        v.on_trade(Side::Buy, 500.0);
        assert!((v.value().unwrap() - 0.5).abs() < 1e-12);
        // junk is ignored
        v.on_trade(Side::Buy, f64::NAN);
        v.on_trade(Side::Buy, -5.0);
        assert!((v.value().unwrap() - 0.5).abs() < 1e-12);
    }

    #[test]
    fn vpin_huge_trade_terminates_and_saturates() {
        let mut v = Vpin::new(1000.0, 3);
        v.on_trade(Side::Sell, 1e12);
        assert!((v.value().unwrap() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn vpin_component_maps_between_low_and_high() {
        let mut st = ToxicityState::new(ToxicitySettings {
            vpin_bucket_usd: 1000.0,
            vpin_buckets: 2,
            vpin_low: 0.4,
            vpin_high: 0.8,
            ..on()
        });
        // two buckets of imbalance 0.6 -> (0.6 - 0.4) / 0.4 = 0.5
        for _ in 0..2 {
            st.on_trade(&trade(Side::Buy, dec!(0.4), dec!(2000)), at(0)); // 800
            st.on_trade(&trade(Side::Sell, dec!(0.1), dec!(2000)), at(0)); // 200 -> |800-200|/1000
        }
        assert!((st.components(at(0)).1 - 0.5).abs() < 1e-9);
    }

    #[test]
    fn large_print_tail_sets_the_print_component() {
        let mut st = ToxicityState::new(ToxicitySettings {
            large_print_threshold: dec!(10),
            large_print_tail_threshold: 1,
            ..on()
        });
        st.on_trade(&trade(Side::Buy, dec!(15), dec!(2000)), at(0));
        assert!(st.components(at(100)).2 < 0.5, "one print is not a tail");
        st.on_trade(&trade(Side::Buy, dec!(15), dec!(2000)), at(200));
        assert!((st.components(at(300)).2 - 1.0).abs() < 1e-12);
        assert!(st.components(at(200 + 61_000)).2 < 0.5, "tail expires");
    }

    fn feed_momentum(st: &mut ToxicityState, side: Side, n: usize) {
        for _ in 0..n {
            st.on_trade(&trade(side, dec!(0.1), dec!(2000)), at(0));
        }
    }

    #[test]
    fn buy_flow_widens_the_ask_side_only() {
        let mut st = ToxicityState::new(on());
        feed_momentum(&mut st, Side::Buy, 20);
        let v = st.evaluate(at(1_000), Some(2.0));
        assert_eq!(v.hit_side, Some(Side::Sell));
        assert!((v.bid_mult - v.factor).abs() < 1e-12);
        assert!((v.ask_mult - v.factor * 1.5).abs() < 1e-12);
    }

    #[test]
    fn sell_flow_widens_the_bid_side_only() {
        let mut st = ToxicityState::new(on());
        feed_momentum(&mut st, Side::Sell, 20);
        let v = st.evaluate(at(1_000), Some(-2.0));
        assert_eq!(v.hit_side, Some(Side::Buy));
        assert!((v.ask_mult - v.factor).abs() < 1e-12);
        assert!((v.bid_mult - v.factor * 1.5).abs() < 1e-12);
    }

    #[test]
    fn disagreeing_or_weak_signals_do_not_trigger() {
        let mut st = ToxicityState::new(on());
        feed_momentum(&mut st, Side::Buy, 20);
        // OFI says sell, momentum says buy
        assert_eq!(st.evaluate(at(0), Some(-2.0)).hit_side, None);
        // OFI below the threshold
        assert_eq!(st.evaluate(at(0), Some(0.5)).hit_side, None);
        // OFI in warm-up
        assert_eq!(st.evaluate(at(0), None).hit_side, None);
        // momentum below the threshold (balanced trades)
        let mut st2 = ToxicityState::new(on());
        feed_momentum(&mut st2, Side::Buy, 10);
        feed_momentum(&mut st2, Side::Sell, 10);
        assert_eq!(st2.evaluate(at(0), Some(2.0)).hit_side, None);
    }

    #[test]
    fn hold_timer_expires_and_restores_the_side() {
        let mut st = ToxicityState::new(ToxicitySettings { dir_hold_ms: 3_000, ..on() });
        feed_momentum(&mut st, Side::Buy, 20);
        assert_eq!(st.evaluate(at(0), Some(2.0)).hit_side, Some(Side::Sell));
        // signal gone, still inside the hold
        assert_eq!(st.evaluate(at(2_900), Some(0.0)).hit_side, Some(Side::Sell));
        // hold over: restored to the plain factor on both sides
        let v = st.evaluate(at(3_100), Some(0.0));
        assert_eq!(v.hit_side, None);
        assert!((v.ask_mult - v.factor).abs() < 1e-12 && (v.bid_mult - v.factor).abs() < 1e-12);
        // a new trigger starts a fresh hold
        assert_eq!(st.evaluate(at(4_000), Some(2.0)).hit_side, Some(Side::Sell));
    }

    #[test]
    fn zero_hold_widens_only_while_the_signal_holds() {
        let mut st = ToxicityState::new(ToxicitySettings { dir_hold_ms: 0, ..on() });
        feed_momentum(&mut st, Side::Buy, 20);
        assert_eq!(st.evaluate(at(0), Some(2.0)).hit_side, Some(Side::Sell));
        assert_eq!(st.evaluate(at(1), Some(0.0)).hit_side, None);
    }

    #[test]
    fn disabled_state_is_inert_and_neutral() {
        let mut st = ToxicityState::new(ToxicitySettings::default());
        assert!(!st.enabled());
        feed_momentum(&mut st, Side::Buy, 50);
        st.on_fill(Side::Buy, dec!(2000), at(0));
        st.poll_markouts(at(6_000), Some(dec!(1000)));
        assert_eq!(st.evaluate(at(6_000), Some(9.0)), ToxicityView::NEUTRAL);
        assert!(st.pending.is_empty());
    }

    #[test]
    fn multipliers_are_never_below_one() {
        let mut st = ToxicityState::new(on());
        feed_momentum(&mut st, Side::Sell, 20);
        st.on_fill(Side::Sell, dec!(2000), at(0));
        st.poll_markouts(at(5_100), Some(dec!(1990)));
        for ms in [0, 1_000, 5_000, 60_000] {
            let v = st.evaluate(at(5_100 + ms), Some(-3.0));
            assert!(v.bid_mult >= 1.0 && v.ask_mult >= 1.0 && v.factor >= 1.0 && v.factor <= 2.0);
        }
    }
}
