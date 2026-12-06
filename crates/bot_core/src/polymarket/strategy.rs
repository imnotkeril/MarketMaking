//! Rewards-maker strategy (S5-Q01): where to quote, how much inventory to
//! allow, and when to step away.
//!
//! Quotes: bid / ask `offset_c` cents from the size-adjusted mid, rounded away
//! from the mid to the tick, never crossing the touch, and only while inside
//! the reward band (`dist < v`): outside the band a quote earns nothing.
//!
//! Inventory: a prediction-market position can go to 0 or 1 in one print. A
//! long YES of `q` shares loses `q x p` if it resolves NO; a long NO (short
//! YES on the unified book) loses `q x (1 - p)` if it resolves YES. The side
//! that would push this worst case past `max_worst_loss_usd` stops quoting;
//! the reducing side always quotes.
//!
//! Jump guard: pull both sides for `cooldown_s` on a mid move larger than
//! `jump_c` within `jump_window_s`, or a print burst (`burst_prints` prints or
//! `burst_shares` shares within `burst_window_s`); stay out while the book is
//! stale, the mid is outside `[mid_min, mid_max]`, or the end date is within
//! `resolve_buffer_h` hours.

use std::collections::VecDeque;

use chrono::{DateTime, Utc};
use rust_decimal::prelude::{FromPrimitive, ToPrimitive};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::Deserialize;

use super::book::YesBook;
use super::types::{BookSide, PmMarket};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StrategyConfig {
    /// Quote distance from the adjusted mid, cents.
    pub offset_c: f64,
    /// Quote size = `size_mult` x max(rewards min size, min order size).
    pub size_mult: f64,
    /// Worst-case loss allowed per market (position to 0 or 1), USD.
    pub max_worst_loss_usd: f64,
    /// Placement latency of the paper venue, ms.
    pub latency_ms: i64,
    pub jump_c: f64,
    pub jump_window_s: i64,
    pub burst_prints: usize,
    pub burst_shares: f64,
    pub burst_window_s: i64,
    pub cooldown_s: i64,
    pub stale_book_s: i64,
    pub mid_min: f64,
    pub mid_max: f64,
    pub resolve_buffer_h: i64,
}

impl Default for StrategyConfig {
    fn default() -> Self {
        Self {
            offset_c: 1.0,
            size_mult: 1.0,
            max_worst_loss_usd: 300.0,
            latency_ms: 500,
            jump_c: 3.0,
            jump_window_s: 60,
            burst_prints: 8,
            burst_shares: 5000.0,
            burst_window_s: 30,
            cooldown_s: 300,
            stale_book_s: 120,
            mid_min: 0.10,
            mid_max: 0.90,
            resolve_buffer_h: 48,
        }
    }
}

impl StrategyConfig {
    /// # Errors
    /// A description of the first out-of-range field.
    pub fn validate(&self) -> Result<(), String> {
        let checks: [(bool, &str); 9] = [
            (self.offset_c >= 0.0, "offset_c >= 0"),
            (self.size_mult >= 1.0, "size_mult >= 1 (below the min size nothing scores)"),
            (self.max_worst_loss_usd > 0.0, "max_worst_loss_usd > 0"),
            (self.latency_ms >= 0, "latency_ms >= 0"),
            (self.jump_c > 0.0 && self.jump_window_s > 0, "jump_c, jump_window_s > 0"),
            (self.burst_window_s > 0 && self.burst_prints > 0, "burst_window_s, burst_prints > 0"),
            (self.cooldown_s >= 0 && self.stale_book_s > 0, "cooldown_s >= 0, stale_book_s > 0"),
            (0.0 < self.mid_min && self.mid_min < self.mid_max && self.mid_max < 1.0, "0 < mid_min < mid_max < 1"),
            (self.resolve_buffer_h >= 0, "resolve_buffer_h >= 0"),
        ];
        match checks.iter().find(|(ok, _)| !ok) {
            Some((_, what)) => Err(format!("polymarket strategy: {what}")),
            None => Ok(()),
        }
    }
}

/// Why a market is not quoted (both sides pulled).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PullReason {
    Jump,
    Burst,
    StaleBook,
    MidOutOfBand,
    NearResolution,
    NoBook,
}

impl PullReason {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Jump => "jump",
            Self::Burst => "print_burst",
            Self::StaleBook => "stale_book",
            Self::MidOutOfBand => "mid_out_of_band",
            Self::NearResolution => "near_resolution",
            Self::NoBook => "no_book",
        }
    }
}

/// A guard trigger worth recording (timed pulls only; the state-based reasons
/// are reported as the market state).
#[derive(Debug, Clone, PartialEq)]
pub struct GuardTrigger {
    pub reason: PullReason,
    pub detail: String,
}

/// Per-market jump guard.
#[derive(Debug, Clone, Default)]
pub struct Guard {
    mids: VecDeque<(i64, f64)>,
    prints: VecDeque<(i64, f64)>,
    pulled_until_ms: i64,
    timed_reason: Option<PullReason>,
}

impl Guard {
    fn trip(&mut self, now_ms: i64, cfg: &StrategyConfig, reason: PullReason, detail: String) -> Option<GuardTrigger> {
        let fresh = now_ms >= self.pulled_until_ms;
        self.pulled_until_ms = now_ms + cfg.cooldown_s * 1000;
        self.timed_reason = Some(reason.clone());
        // A trigger inside a running cooldown extends it without a new event.
        fresh.then_some(GuardTrigger { reason, detail })
    }

    /// Feeds a new mid; trips on a move > `jump_c` within the window.
    pub fn on_mid(&mut self, now_ms: i64, mid: f64, cfg: &StrategyConfig) -> Option<GuardTrigger> {
        let horizon = now_ms - cfg.jump_window_s * 1000;
        while self.mids.front().is_some_and(|(t, _)| *t < horizon) {
            self.mids.pop_front();
        }
        self.mids.push_back((now_ms, mid));
        let (lo, hi) = self.mids.iter().fold((f64::MAX, f64::MIN), |(lo, hi), (_, m)| (lo.min(*m), hi.max(*m)));
        let move_c = (hi - lo) * 100.0;
        if move_c > cfg.jump_c {
            self.mids.clear();
            self.mids.push_back((now_ms, mid));
            return self.trip(now_ms, cfg, PullReason::Jump, format!("mid moved {move_c:.1} c in {} s", cfg.jump_window_s));
        }
        None
    }

    /// Feeds a print; trips on a burst of prints or shares.
    pub fn on_print(&mut self, now_ms: i64, size: f64, cfg: &StrategyConfig) -> Option<GuardTrigger> {
        let horizon = now_ms - cfg.burst_window_s * 1000;
        while self.prints.front().is_some_and(|(t, _)| *t < horizon) {
            self.prints.pop_front();
        }
        self.prints.push_back((now_ms, size));
        let n = self.prints.len();
        let shares: f64 = self.prints.iter().map(|(_, s)| s).sum();
        if n >= cfg.burst_prints || shares >= cfg.burst_shares {
            self.prints.clear();
            return self.trip(
                now_ms,
                cfg,
                PullReason::Burst,
                format!("{n} prints / {shares:.0} shares in {} s", cfg.burst_window_s),
            );
        }
        None
    }

    /// Current reason to stay out, if any.
    #[must_use]
    pub fn pull_reason(
        &self,
        now_ms: i64,
        book: &YesBook,
        mid: Option<f64>,
        end_date: Option<DateTime<Utc>>,
        cfg: &StrategyConfig,
    ) -> Option<PullReason> {
        if now_ms < self.pulled_until_ms {
            return self.timed_reason.clone();
        }
        if let Some(end) = end_date {
            if end.timestamp_millis() - now_ms < cfg.resolve_buffer_h * 3_600_000 {
                return Some(PullReason::NearResolution);
            }
        }
        if !book.has_snapshot {
            return Some(PullReason::NoBook);
        }
        if now_ms - book.last_update_ms > cfg.stale_book_s * 1000 {
            return Some(PullReason::StaleBook);
        }
        match mid {
            None => Some(PullReason::NoBook),
            Some(m) if m < cfg.mid_min || m > cfg.mid_max => Some(PullReason::MidOutOfBand),
            Some(_) => None,
        }
    }
}

/// Worst-case loss of a YES position (`inv` > 0 long YES, < 0 long NO) marked
/// at `mid`: the position resolving against us.
#[must_use]
pub fn worst_loss(inv: f64, mid: f64) -> f64 {
    if inv >= 0.0 {
        inv * mid
    } else {
        -inv * (1.0 - mid)
    }
}

/// Desired quote on one side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Target {
    pub price: Decimal,
    pub size: Decimal,
}

/// Desired quotes; `None` = no order on that side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Targets {
    pub bid: Option<Target>,
    pub ask: Option<Target>,
}

/// Quote size for a market: `size_mult` x the larger minimum, whole shares.
#[must_use]
pub fn quote_size(m: &PmMarket, cfg: &StrategyConfig) -> Decimal {
    let base = m.rewards.min_size.max(m.min_order_size);
    let mult = Decimal::from_f64(cfg.size_mult).unwrap_or(Decimal::ONE);
    (base * mult).round_dp_with_strategy(0, RoundingStrategy::AwayFromZero)
}

/// Targets for one market given its book and our YES inventory (shares).
/// The caller has already checked the guard.
#[must_use]
pub fn targets(m: &PmMarket, book: &YesBook, inv: Decimal, cfg: &StrategyConfig) -> Targets {
    let (Some(mid), Some(bb), Some(ba)) = (book.adj_mid(m.rewards.min_size), book.best_bid(), book.best_ask()) else {
        return Targets::default();
    };
    if bb >= ba || m.tick <= Decimal::ZERO {
        return Targets::default();
    }
    let offset = Decimal::from_f64(cfg.offset_c / 100.0).unwrap_or_default();
    let tick = m.tick;
    let v = m.rewards.max_spread_c / Decimal::ONE_HUNDRED;
    let size = quote_size(m, cfg);
    let mid_f = mid.to_f64().unwrap_or(0.5);
    let inv_f = inv.to_f64().unwrap_or(0.0);
    let size_f = size.to_f64().unwrap_or(0.0);
    let one_side = |side: BookSide| -> Option<Target> {
        let price = match side {
            BookSide::Bid => {
                let p = ((mid - offset) / tick).floor() * tick;
                p.min(ba - tick)
            }
            BookSide::Ask => {
                let p = ((mid + offset) / tick).ceil() * tick;
                p.max(bb + tick)
            }
        };
        let dist = match side {
            BookSide::Bid => mid - price,
            BookSide::Ask => price - mid,
        };
        if price <= Decimal::ZERO || price >= Decimal::ONE || dist < Decimal::ZERO || dist >= v {
            return None;
        }
        let after = match side {
            BookSide::Bid => inv_f + size_f,
            BookSide::Ask => inv_f - size_f,
        };
        let grows = worst_loss(after, mid_f) > worst_loss(inv_f, mid_f);
        if grows && worst_loss(after, mid_f) > cfg.max_worst_loss_usd {
            return None;
        }
        Some(Target { price: price.normalize(), size })
    };
    Targets { bid: one_side(BookSide::Bid), ask: one_side(BookSide::Ask) }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    use super::*;
    use crate::polymarket::types::RewardParams;

    fn market(tick: Decimal) -> PmMarket {
        PmMarket {
            condition_id: "c".into(),
            question: "q".into(),
            slug: "s".into(),
            yes_token: "Y".into(),
            no_token: "N".into(),
            outcomes: ["Yes".into(), "No".into()],
            tick,
            min_order_size: dec!(5),
            rewards: RewardParams { rate_per_day: 500.0, min_size: dec!(100), max_spread_c: dec!(3) },
            end_date: None,
            price: 0.5,
            volume_24h: 0.0,
            competitiveness: 0.0,
            one_day_change: 0.0,
        }
    }

    fn book(bid: Decimal, ask: Decimal) -> YesBook {
        let mut b = YesBook::default();
        b.snapshot(&[(bid, dec!(500))], &[(ask, dec!(500))], 0);
        b
    }

    #[test]
    fn quotes_one_cent_out_on_the_tick() {
        let t = targets(&market(dec!(0.01)), &book(dec!(0.45), dec!(0.49)), Decimal::ZERO, &StrategyConfig::default());
        assert_eq!(t.bid, Some(Target { price: dec!(0.46), size: dec!(100) }));
        assert_eq!(t.ask, Some(Target { price: dec!(0.48), size: dec!(100) }));
    }

    #[test]
    fn quotes_never_cross_the_touch() {
        // Touch 0.47/0.48, mid 0.475, offset 0 -> raw 0.47 / 0.48 (round away), not crossing.
        let cfg = StrategyConfig { offset_c: 0.0, ..StrategyConfig::default() };
        let t = targets(&market(dec!(0.01)), &book(dec!(0.47), dec!(0.48)), Decimal::ZERO, &cfg);
        assert_eq!(t.bid.expect("bid").price, dec!(0.47));
        assert_eq!(t.ask.expect("ask").price, dec!(0.48));
        // Fine tick, 1 c offset on a 0.1 c spread: bid stays below the ask.
        let t = targets(&market(dec!(0.001)), &book(dec!(0.500), dec!(0.501)), Decimal::ZERO, &StrategyConfig::default());
        assert!(t.bid.expect("bid").price < dec!(0.501));
        assert_eq!(t.bid.expect("bid").price, dec!(0.49));
    }

    #[test]
    fn no_quote_outside_the_reward_band() {
        // v = 3 c; offset 3 c is not strictly inside.
        let cfg = StrategyConfig { offset_c: 3.0, ..StrategyConfig::default() };
        let t = targets(&market(dec!(0.01)), &book(dec!(0.45), dec!(0.55)), Decimal::ZERO, &cfg);
        assert_eq!(t, Targets::default());
    }

    #[test]
    fn worst_case_cap_stops_only_the_growing_side() {
        // mid 0.47, size 100; cap 300.
        let m = market(dec!(0.01));
        let b = book(dec!(0.45), dec!(0.49));
        let cfg = StrategyConfig::default();
        // Long 600 YES: worst 282; +100 -> 329 > 300 -> no bid; the ask reduces -> quotes.
        let t = targets(&m, &b, dec!(600), &cfg);
        assert!(t.bid.is_none());
        assert!(t.ask.is_some());
        // Long 500 NO (inv -500): worst 265; -100 -> 318 > 300 -> no ask.
        let t = targets(&m, &b, dec!(-500), &cfg);
        assert!(t.ask.is_none());
        assert!(t.bid.is_some());
    }

    #[test]
    fn worst_loss_is_the_position_resolving_against_us() {
        assert!((worst_loss(100.0, 0.3) - 30.0).abs() < 1e-9);
        assert!((worst_loss(-100.0, 0.3) - 70.0).abs() < 1e-9);
    }

    #[test]
    fn jump_trips_and_cooldown_expires() {
        let cfg = StrategyConfig::default();
        let b = book(dec!(0.45), dec!(0.49));
        let mut g = Guard::default();
        assert!(g.on_mid(0, 0.47, &cfg).is_none());
        assert!(g.on_mid(10_000, 0.49, &cfg).is_none());
        let trig = g.on_mid(20_000, 0.505, &cfg).expect("3.5 c move trips");
        assert_eq!(trig.reason, PullReason::Jump);
        assert_eq!(g.pull_reason(20_000, &b, Some(0.47), None, &cfg), Some(PullReason::Jump));
        // A second trigger during the cooldown extends it without a new event.
        assert!(g.on_mid(30_000, 0.40, &cfg).is_none());
        let until = 30_000 + cfg.cooldown_s * 1000;
        let mut fresh = b.clone();
        fresh.last_update_ms = until;
        assert_eq!(g.pull_reason(until - 1, &fresh, Some(0.47), None, &cfg), Some(PullReason::Jump));
        assert_eq!(g.pull_reason(until, &fresh, Some(0.47), None, &cfg), None);
    }

    #[test]
    fn slow_drift_does_not_trip() {
        let cfg = StrategyConfig::default();
        let mut g = Guard::default();
        for i in 0..10 {
            // 1 c per 70 s: never more than 1 c inside a 60 s window.
            assert!(g.on_mid(i * 70_000, 0.40 + 0.01 * i as f64, &cfg).is_none());
        }
    }

    #[test]
    fn print_burst_trips() {
        let cfg = StrategyConfig::default();
        let mut g = Guard::default();
        for i in 0..7 {
            assert!(g.on_print(i * 1000, 10.0, &cfg).is_none());
        }
        assert_eq!(g.on_print(7000, 10.0, &cfg).expect("8th print").reason, PullReason::Burst);
        let mut g = Guard::default();
        assert_eq!(g.on_print(0, 6000.0, &cfg).expect("one big print").reason, PullReason::Burst);
    }

    #[test]
    fn state_reasons() {
        let cfg = StrategyConfig::default();
        let g = Guard::default();
        let mut b = book(dec!(0.45), dec!(0.49));
        b.last_update_ms = 1_000_000;
        assert_eq!(g.pull_reason(1_000_000, &b, Some(0.05), None, &cfg), Some(PullReason::MidOutOfBand));
        assert_eq!(g.pull_reason(1_000_000 + 121_000, &b, Some(0.47), None, &cfg), Some(PullReason::StaleBook));
        let end = Utc.timestamp_millis_opt(1_000_000 + 47 * 3_600_000).single().expect("ts");
        assert_eq!(g.pull_reason(1_000_000, &b, Some(0.47), Some(end), &cfg), Some(PullReason::NearResolution));
        assert_eq!(g.pull_reason(1_000_000, &YesBook::default(), None, None, &cfg), Some(PullReason::NoBook));
        assert_eq!(g.pull_reason(1_000_000, &b, Some(0.47), None, &cfg), None);
    }

    #[test]
    fn default_config_is_valid_and_bad_values_are_named() {
        assert!(StrategyConfig::default().validate().is_ok());
        let bad = StrategyConfig { size_mult: 0.5, ..StrategyConfig::default() };
        assert!(bad.validate().expect_err("bad").contains("size_mult"));
    }
}
