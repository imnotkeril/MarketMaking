//! Polymarket liquidity-rewards scoring (docs.polymarket.com, liquidity
//! rewards, checked 2026-12-06), as in `research/s4_polymarket/paper_mm.py`:
//!
//! - an order within `v` cents of the size-cutoff-adjusted mid scores
//!   `S = ((v - s) / v)^2 x size`, `s` = its distance from that mid in cents;
//! - `Q_one` = scores of the bids, `Q_two` = scores of the asks (a NO bid is a
//!   YES ask on the unified book);
//! - `Q_min = max(min(Q1, Q2), max(Q1, Q2) / 3)` when the mid is in
//!   [0.10, 0.90] (one-sided quoting earns a third), else `min(Q1, Q2)`;
//! - the market samples once a minute at a random second; a maker's share of a
//!   sample is its `Q_min` over the sum of everyone's.
//!
//! The crowd is the displayed book scored as ONE maker. The sum of per-maker
//! minima is <= the minimum of the sums, so the crowd is over-stated and our
//! share (and reward) is a lower bound.

/// Score of resting levels `(price, size)` on one side: `sum S x size` over
/// levels within `v_c` cents of `mid` (a level on the wrong side of the mid
/// does not score).
pub fn score_side(levels: impl IntoIterator<Item = (f64, f64)>, mid: f64, v_c: f64, bid: bool) -> f64 {
    if v_c <= 0.0 {
        return 0.0;
    }
    levels
        .into_iter()
        .map(|(p, s)| {
            let dist = if bid { mid - p } else { p - mid } * 100.0;
            // Rounding guard: a level exactly on the mid can come out at -1e-15.
            let dist = if dist > -1e-9 { dist.max(0.0) } else { dist };
            if (0.0..v_c).contains(&dist) {
                ((v_c - dist) / v_c).powi(2) * s
            } else {
                0.0
            }
        })
        .sum()
}

/// `Q_min` of one maker from its bid / ask scores.
#[must_use]
pub fn qmin(q_bid: f64, q_ask: f64, mid: f64) -> f64 {
    let (lo, hi) = if q_bid < q_ask { (q_bid, q_ask) } else { (q_ask, q_bid) };
    if (0.10..=0.90).contains(&mid) {
        lo.max(hi / 3.0)
    } else {
        lo
    }
}

/// Our share of a sample.
#[must_use]
pub fn share(ours: f64, crowd: f64) -> f64 {
    let total = ours + crowd;
    if total > 0.0 {
        ours / total
    } else {
        0.0
    }
}

/// USD accrued by one minute sample: the daily pool over 1440 samples.
#[must_use]
pub fn accrual(rate_per_day: f64, share: f64) -> f64 {
    rate_per_day * share / 1440.0
}

/// Once-a-minute sampler at a random second (deterministic `SplitMix64`).
#[derive(Debug, Clone)]
pub struct Sampler {
    state: u64,
    next_ms: Option<i64>,
}

impl Sampler {
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self { state: seed, next_ms: None }
    }

    fn rand_ms(&mut self) -> i64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z % 60_000) as i64
    }

    fn schedule_after(&mut self, t_ms: i64) {
        let next_minute = (t_ms.div_euclid(60_000) + 1) * 60_000;
        self.next_ms = Some(next_minute + self.rand_ms());
    }

    /// Number of samples due at `now_ms` (0 or more; > 1 only after a stall).
    /// The first call only schedules (the first sample is in the next minute).
    pub fn due(&mut self, now_ms: i64) -> u32 {
        let Some(mut next) = self.next_ms else {
            self.schedule_after(now_ms);
            return 0;
        };
        let mut n = 0;
        while now_ms >= next {
            n += 1;
            self.schedule_after(next);
            next = self.next_ms.unwrap_or(i64::MAX);
        }
        n
    }

    #[must_use]
    pub fn next_ms(&self) -> Option<i64> {
        self.next_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn score_falls_with_the_square_of_the_distance() {
        // v = 3 c, mid 0.50: bid 0.49 is 1 c away -> (2/3)^2 x 100.
        assert!(close(score_side([(0.49, 100.0)], 0.50, 3.0, true), 100.0 * 4.0 / 9.0));
        // At the mid -> full size; at v or beyond -> 0; wrong side -> 0.
        assert!(close(score_side([(0.50, 100.0)], 0.50, 3.0, true), 100.0));
        assert!(close(score_side([(0.47, 100.0)], 0.50, 3.0, true), 0.0));
        assert!(close(score_side([(0.51, 100.0)], 0.50, 3.0, true), 0.0));
        // Asks measure the other way.
        assert!(close(score_side([(0.52, 90.0)], 0.50, 3.0, false), 90.0 / 9.0));
    }

    #[test]
    fn qmin_rewards_two_sided_quotes() {
        // Inside [0.10, 0.90]: one-sided earns a third.
        assert!(close(qmin(90.0, 0.0, 0.5), 30.0));
        assert!(close(qmin(90.0, 60.0, 0.5), 60.0));
        // Outside: strictly the minimum.
        assert!(close(qmin(90.0, 0.0, 0.95), 0.0));
        assert!(close(qmin(90.0, 60.0, 0.05), 60.0));
    }

    #[test]
    fn share_and_accrual() {
        assert!(close(share(1.0, 3.0), 0.25));
        assert!(close(share(0.0, 0.0), 0.0));
        // A $1440/day pool at 10 % share pays $0.10 per minute sample.
        assert!(close(accrual(1440.0, 0.10), 0.10));
    }

    #[test]
    fn s4_python_score_on_a_fixture() {
        // Same numbers through paper_mm.py's score()/qmin() (Python, 2026-12-06):
        // mid 0.165, v 4.5, ours bid 0.155 x 600 / ask 0.175 x 600, crowd book below.
        let mid = 0.165;
        let ours = qmin(
            score_side([(0.155, 600.0)], mid, 4.5, true),
            score_side([(0.175, 600.0)], mid, 4.5, false),
            mid,
        );
        let crowd = qmin(
            score_side([(0.16, 200.0), (0.15, 1000.0), (0.13, 5000.0)], mid, 4.5, true),
            score_side([(0.17, 150.0), (0.19, 3000.0)], mid, 4.5, false),
            mid,
        );
        // Python: 362.96296296296276 711.1111111111113 0.3379310344827584
        assert!((ours - 362.962_962_962_962_76).abs() < 1e-6, "{ours}");
        assert!((crowd - 711.111_111_111_111_3).abs() < 1e-6, "{crowd}");
        assert!((share(ours, crowd) - 0.337_931_034_482_758_4).abs() < 1e-9);
    }

    #[test]
    fn sampler_fires_once_per_minute_at_a_random_second() {
        let mut s = Sampler::new(7);
        assert_eq!(s.due(30_000), 0);
        let first = s.next_ms().expect("scheduled");
        assert!((60_000..120_000).contains(&first));
        assert_eq!(s.due(first - 1), 0);
        assert_eq!(s.due(first), 1);
        let second = s.next_ms().expect("scheduled");
        assert!((120_000..180_000).contains(&second));
        // A 5-minute stall catches up minute by minute.
        assert!(s.due(first + 300_000) >= 4);
    }
}
