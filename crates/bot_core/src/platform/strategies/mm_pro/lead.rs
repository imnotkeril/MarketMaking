//! LEAD-01: quoting off a leading market. The leader (e.g. Binance USD-M perps)
//! moves first and a slow follower (MEXC spot) copies it within ~0.25-0.5 s
//! (`research/lead_01/REPORT.md`). The part keeps a slow basis between the two
//! mids; a leader move the follower has not made yet is the gap
//! `leader mid x basis - follower mid` in bps. A gap of at least `move_bps`
//! pulls the side the follower is about to run into (gap up: the asks), and
//! `skew` shifts both quotes by that share of the gap. Plain arithmetic, no orders.

use chrono::{DateTime, Duration, Utc};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use shared_core::types::Side;

/// Parameters (`lead_*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeadCfg {
    pub enabled: bool,
    /// The leader's price comes from its prints (`true`) or its BBO.
    pub trades: bool,
    /// Gap that pulls a side, bps.
    pub move_bps: Decimal,
    /// Time constant of the basis average, ms.
    pub basis_ms: i64,
    /// How long a pulled side stays out after the last gap that pulled it, ms.
    pub hold_ms: i64,
    /// Share of the gap added to both quotes (0 = no skew).
    pub skew: Decimal,
    /// Largest skew, bps.
    pub skew_cap_bps: Decimal,
}

/// A leader price older than this is not used.
const STALE_MS: i64 = 2_000;

const fn slot(side: Side) -> usize {
    match side {
        Side::Buy => 0,
        Side::Sell => 1,
    }
}

/// Leader state.
#[derive(Debug)]
pub struct Lead {
    pub cfg: LeadCfg,
    /// ln(leader price) and when it was seen.
    leader: Option<(f64, DateTime<Utc>)>,
    /// Average of ln(follower mid) - ln(leader price) and when it was updated.
    basis: Option<(f64, DateTime<Utc>)>,
    until: [Option<DateTime<Utc>>; 2],
    /// Pulls started: buy side, sell side.
    pub count: [u64; 2],
}

fn ln(x: Decimal) -> Option<f64> {
    let v = x.to_f64()?;
    (v > 0.0 && v.is_finite()).then(|| v.ln())
}

impl Lead {
    pub const fn new(cfg: LeadCfg) -> Self {
        Self { cfg, leader: None, basis: None, until: [None, None], count: [0, 0] }
    }

    /// The leader is stale or gone: forget its price and the basis.
    pub fn reset(&mut self) {
        self.leader = None;
        self.basis = None;
    }

    /// A new leader price; `follower` is the follower's mid now. Returns the side to pull, if a new pull starts.
    pub fn on_leader(&mut self, price: Decimal, follower: Option<Decimal>, now: DateTime<Utc>) -> Option<Side> {
        let x = ln(price)?;
        self.leader = Some((x, now));
        let f = follower.and_then(ln)?;
        let sample = f - x;
        self.basis = Some(match self.basis {
            None => (sample, now),
            Some((b, at)) => {
                #[allow(clippy::cast_precision_loss)]
                let dt = (now - at).num_milliseconds().max(0) as f64;
                #[allow(clippy::cast_precision_loss)]
                let alpha = 1.0 - (-dt / self.cfg.basis_ms.max(1) as f64).exp();
                (b + alpha * (sample - b), now)
            }
        });
        self.check(follower, now)
    }

    /// Gap in bps: how far the follower's mid is still to go to the leader; `None` without a fresh leader.
    pub fn gap_bps(&self, follower: Option<Decimal>, now: DateTime<Utc>) -> Option<f64> {
        let (x, seen) = self.leader?;
        let (b, _) = self.basis?;
        if now - seen > Duration::milliseconds(STALE_MS) {
            return None;
        }
        Some((x + b - follower.and_then(ln)?) * 1e4)
    }

    /// Starts or extends a pull when the gap is large enough; returns the side when a new pull starts.
    pub fn check(&mut self, follower: Option<Decimal>, now: DateTime<Utc>) -> Option<Side> {
        let gap = self.gap_bps(follower, now)?;
        let k = self.cfg.move_bps.to_f64()?;
        let side = if gap >= k {
            Side::Sell
        } else if gap <= -k {
            Side::Buy
        } else {
            return None;
        };
        let started = !self.pulled(side, now);
        self.until[slot(side)] = Some(now + Duration::milliseconds(self.cfg.hold_ms));
        if started {
            self.count[slot(side)] += 1;
        }
        started.then_some(side)
    }

    pub fn pulled(&self, side: Side, now: DateTime<Utc>) -> bool {
        self.until[slot(side)].is_some_and(|u| now < u)
    }

    /// Skew of both quotes, bps (+ = up), from the gap now.
    pub fn skew_bps(&self, follower: Option<Decimal>, now: DateTime<Utc>) -> Decimal {
        if self.cfg.skew.is_zero() {
            return Decimal::ZERO;
        }
        let Some(gap) = self.gap_bps(follower, now).and_then(Decimal::from_f64_retain) else { return Decimal::ZERO };
        let cap = self.cfg.skew_cap_bps;
        (gap * self.cfg.skew).round_dp(4).clamp(-cap, cap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::runtime::testkit::t;
    use rust_decimal_macros::dec;

    fn cfg() -> LeadCfg {
        LeadCfg { enabled: true, trades: true, move_bps: dec!(2), basis_ms: 30_000, hold_ms: 500, skew: dec!(0.5), skew_cap_bps: dec!(3) }
    }

    #[test]
    fn should_learn_the_basis_and_pull_the_side_the_follower_runs_into() {
        let mut l = Lead::new(cfg());
        // Follower trades 10 bps under the leader: that is the basis, no gap.
        assert_eq!(l.on_leader(dec!(100.10), Some(dec!(100)), t(0)), None);
        assert!(l.gap_bps(Some(dec!(100)), t(10)).unwrap().abs() < 1e-9);
        // Leader up 3 bps, follower still there: the asks are pulled for hold_ms.
        assert_eq!(l.on_leader(dec!(100.13), Some(dec!(100)), t(100)), Some(Side::Sell));
        assert!(l.pulled(Side::Sell, t(599)) && !l.pulled(Side::Buy, t(100)));
        assert!(!l.pulled(Side::Sell, t(600)));
        assert_eq!(l.count, [0, 1]);
        // The follower caught up: no gap.
        assert_eq!(l.check(Some(dec!(100.03)), t(200)), None);
        // Leader back down 3 bps, follower still up: the bids.
        assert_eq!(l.on_leader(dec!(100.10), Some(dec!(100.03)), t(300)), Some(Side::Buy));
        assert_eq!(l.count, [1, 1]);
    }

    #[test]
    fn should_extend_a_pull_without_counting_it_again() {
        let mut l = Lead::new(cfg());
        l.on_leader(dec!(100), Some(dec!(100)), t(0));
        assert_eq!(l.on_leader(dec!(100.05), Some(dec!(100)), t(100)), Some(Side::Sell));
        assert_eq!(l.on_leader(dec!(100.05), Some(dec!(100)), t(400)), None, "still pulled: extended");
        assert!(l.pulled(Side::Sell, t(899)));
        assert_eq!(l.count, [0, 1]);
    }

    #[test]
    fn should_ignore_a_stale_or_unknown_leader() {
        let mut l = Lead::new(cfg());
        assert_eq!(l.check(Some(dec!(100)), t(0)), None, "nothing seen");
        assert_eq!(l.on_leader(dec!(100), None, t(0)), None, "no follower mid: no basis");
        assert_eq!(l.gap_bps(Some(dec!(100)), t(0)), None);
        l.on_leader(dec!(100), Some(dec!(100)), t(0));
        assert!(l.gap_bps(Some(dec!(99)), t(2_000)).is_some());
        assert_eq!(l.gap_bps(Some(dec!(99)), t(2_001)), None, "leader older than 2 s");
        l.reset();
        assert_eq!(l.gap_bps(Some(dec!(99)), t(0)), None);
    }

    #[test]
    fn should_skew_by_a_share_of_the_gap_within_the_cap() {
        let mut l = Lead::new(cfg());
        l.on_leader(dec!(100), Some(dec!(100)), t(0));
        l.on_leader(dec!(100.02), Some(dec!(100)), t(10));
        let s = l.skew_bps(Some(dec!(100)), t(10));
        assert!((s - dec!(1)).abs() < dec!(0.01), "{s}");
        l.on_leader(dec!(100.20), Some(dec!(100)), t(20));
        assert_eq!(l.skew_bps(Some(dec!(100)), t(20)), dec!(3), "capped");
        assert_eq!(Lead::new(LeadCfg { skew: Decimal::ZERO, ..cfg() }).skew_bps(Some(dec!(100)), t(20)), Decimal::ZERO);
    }
}
