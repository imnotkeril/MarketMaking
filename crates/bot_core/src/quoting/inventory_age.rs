//! Inventory age limit (PROPOSALS T-09): a position held on one side for too
//! long is worked off at the touch. Skew alone moves the reducing quote by at
//! most `max_skew_bps`, which in a slow drift can leave the bot carrying the
//! same inventory for many minutes. Once `|net| >= min_frac x max_position`
//! has held on one side for `limit_secs`, the reducing side joins its own
//! touch (best ask when long, best bid when short) until the position drops
//! back under the threshold or flips. The increasing side is not touched.
//! `limit_secs = 0` disables the feature.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::types::Side;

/// Tracks how long the position has stayed large on one side.
#[derive(Debug, Clone)]
pub struct InventoryAge {
    limit_secs: u64,
    min_frac: Decimal,
    /// `(long, since)`: side of the large position and when it became large.
    since: Option<(bool, DateTime<Utc>)>,
}

impl InventoryAge {
    /// `limit_secs = 0` = off; `min_frac` is the share of the max position
    /// (0, 1] above which the clock runs.
    #[must_use]
    pub fn new(limit_secs: u64, min_frac: Decimal) -> Self {
        Self { limit_secs, min_frac, since: None }
    }

    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.limit_secs > 0
    }

    /// Feeds the current position; returns the side to post at its touch
    /// (`Sell` when an aged long, `Buy` when an aged short), else `None`.
    pub fn update(&mut self, net: Decimal, max_position: Decimal, now: DateTime<Utc>) -> Option<Side> {
        if !self.is_enabled() || max_position <= Decimal::ZERO {
            self.since = None;
            return None;
        }
        if net.abs() < self.min_frac * max_position {
            self.since = None;
            return None;
        }
        let long = net > Decimal::ZERO;
        let since = match self.since {
            Some((side, t)) if side == long => t,
            _ => {
                self.since = Some((long, now));
                now
            }
        };
        let limit_ms = i64::try_from(self.limit_secs.saturating_mul(1000)).unwrap_or(i64::MAX);
        if (now - since).num_milliseconds() < limit_ms {
            return None;
        }
        Some(if long { Side::Sell } else { Side::Buy })
    }
}

#[cfg(test)]
mod tests {
    use chrono::Duration;
    use rust_decimal_macros::dec;

    use super::*;

    fn t0() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-26T04:00:00Z").unwrap().with_timezone(&Utc)
    }

    #[test]
    fn should_stay_inert_when_disabled() {
        let mut a = InventoryAge::new(0, dec!(0.5));
        assert_eq!(a.update(dec!(2), dec!(2), t0()), None);
        assert_eq!(a.update(dec!(2), dec!(2), t0() + Duration::hours(1)), None);
    }

    #[test]
    fn should_push_the_sell_side_after_a_long_is_held_past_the_limit() {
        let mut a = InventoryAge::new(60, dec!(0.5));
        assert_eq!(a.update(dec!(1.2), dec!(2), t0()), None);
        assert_eq!(a.update(dec!(1.5), dec!(2), t0() + Duration::seconds(59)), None);
        assert_eq!(a.update(dec!(1.1), dec!(2), t0() + Duration::seconds(60)), Some(Side::Sell));
    }

    #[test]
    fn should_push_the_buy_side_for_an_aged_short() {
        let mut a = InventoryAge::new(30, dec!(0.25));
        a.update(dec!(-0.6), dec!(2), t0());
        assert_eq!(a.update(dec!(-0.6), dec!(2), t0() + Duration::seconds(31)), Some(Side::Buy));
    }

    #[test]
    fn should_restart_the_clock_when_the_position_shrinks_or_flips() {
        let mut a = InventoryAge::new(60, dec!(0.5));
        a.update(dec!(1.5), dec!(2), t0());
        // dips under the threshold: clock resets
        assert_eq!(a.update(dec!(0.5), dec!(2), t0() + Duration::seconds(30)), None);
        assert_eq!(a.update(dec!(1.5), dec!(2), t0() + Duration::seconds(70)), None);
        // flips to a large short: a new clock
        assert_eq!(a.update(dec!(-1.5), dec!(2), t0() + Duration::seconds(135)), None);
        assert_eq!(a.update(dec!(-1.5), dec!(2), t0() + Duration::seconds(196)), Some(Side::Buy));
    }

    #[test]
    fn should_ignore_an_unknown_max_position() {
        let mut a = InventoryAge::new(1, dec!(0.5));
        a.update(dec!(1), dec!(0), t0());
        assert_eq!(a.update(dec!(1), dec!(0), t0() + Duration::seconds(10)), None);
    }
}
