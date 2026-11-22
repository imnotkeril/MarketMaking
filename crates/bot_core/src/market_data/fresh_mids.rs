//! Per-venue latest mid prices with local receive times, so a venue whose
//! feed died stops contributing to the mark (R-08).

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::types::Venue;

/// Latest mid per venue plus the local time it was received.
#[derive(Debug, Default)]
pub struct FreshMids {
    mids: HashMap<Venue, (Decimal, DateTime<Utc>)>,
}

impl FreshMids {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores `mid` for `venue`, received at `received_at` (local clock).
    pub fn update(&mut self, venue: Venue, mid: Decimal, received_at: DateTime<Utc>) {
        self.mids.insert(venue, (mid, received_at));
    }

    /// The venue's mid if it was received within `stale_ms` of `now`.
    #[must_use]
    pub fn fresh_mid(&self, venue: Venue, now: DateTime<Utc>, stale_ms: u64) -> Option<Decimal> {
        let (mid, at) = self.mids.get(&venue)?;
        let age_ms = (now - *at).num_milliseconds();
        (age_ms <= i64::try_from(stale_ms).unwrap_or(i64::MAX)).then_some(*mid)
    }

    /// Mean of the fresh mids; `Decimal::ZERO` when none is fresh.
    #[must_use]
    pub fn aggregate(&self, now: DateTime<Utc>, stale_ms: u64) -> Decimal {
        let fresh: Vec<Decimal> = [Venue::Binance, Venue::Coinbase, Venue::Kraken]
            .into_iter()
            .filter_map(|v| self.fresh_mid(v, now, stale_ms))
            .collect();
        if fresh.is_empty() {
            Decimal::ZERO
        } else {
            fresh.iter().copied().sum::<Decimal>() / Decimal::from(fresh.len())
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::Duration;
    use rust_decimal_macros::dec;

    use super::*;

    #[test]
    fn should_average_only_fresh_venues() {
        let now = Utc::now();
        let mut m = FreshMids::new();
        m.update(Venue::Binance, dec!(1800), now);
        m.update(Venue::Coinbase, dec!(1802), now - Duration::milliseconds(100));
        // Kraken's feed died long ago at 2000.
        m.update(Venue::Kraken, dec!(2000), now - Duration::seconds(30));
        assert_eq!(m.aggregate(now, 500), dec!(1801));
    }

    #[test]
    fn should_return_zero_when_every_mid_is_stale() {
        let now = Utc::now();
        let mut m = FreshMids::new();
        m.update(Venue::Binance, dec!(1800), now - Duration::seconds(5));
        assert_eq!(m.aggregate(now, 500), Decimal::ZERO);
        assert_eq!(FreshMids::new().aggregate(now, 500), Decimal::ZERO);
    }

    #[test]
    fn should_expose_per_venue_freshness() {
        let now = Utc::now();
        let mut m = FreshMids::new();
        m.update(Venue::Binance, dec!(1800), now);
        m.update(Venue::Kraken, dec!(2000), now - Duration::seconds(30));
        assert_eq!(m.fresh_mid(Venue::Binance, now, 500), Some(dec!(1800)));
        assert_eq!(m.fresh_mid(Venue::Kraken, now, 500), None);
        assert_eq!(m.fresh_mid(Venue::Coinbase, now, 500), None);
    }

    #[test]
    fn should_recover_when_a_dead_venue_ticks_again() {
        let now = Utc::now();
        let mut m = FreshMids::new();
        m.update(Venue::Kraken, dec!(2000), now - Duration::seconds(30));
        m.update(Venue::Kraken, dec!(1790), now);
        assert_eq!(m.aggregate(now, 500), dec!(1790));
    }
}
