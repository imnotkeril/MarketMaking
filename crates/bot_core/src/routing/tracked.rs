//! Shared view of the orders the router believes are resting, per venue
//! (R-29): the router writes it after every change, the reconciler compares it
//! with what the venues report.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};

use shared_core::types::Venue;

/// Cheap-to-clone handle on the per-venue set of tracked order ids.
#[derive(Debug, Clone, Default)]
pub struct TrackedOrders(Arc<RwLock<HashMap<Venue, HashSet<String>>>>);

impl TrackedOrders {
    /// Replaces the tracked ids of `venue`.
    pub fn set(&self, venue: Venue, ids: HashSet<String>) {
        if let Ok(mut map) = self.0.write() {
            map.insert(venue, ids);
        }
    }

    /// The tracked ids of `venue` (empty when none).
    #[must_use]
    pub fn get(&self, venue: Venue) -> HashSet<String> {
        self.0.read().ok().and_then(|map| map.get(&venue).cloned()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_share_state_and_unknown_venues_are_empty() {
        let a = TrackedOrders::default();
        let b = a.clone();
        assert!(b.get(Venue::Kraken).is_empty());
        a.set(Venue::Kraken, ["x".to_string()].into_iter().collect());
        assert!(b.get(Venue::Kraken).contains("x"));
        assert!(b.get(Venue::Binance).is_empty());
    }
}
