//! Per-venue L2 orderbook store (§5.1).
//!
//! Holds the latest [`Orderbook`] snapshot for each venue plus the
//! wall-clock time it was last updated, used for staleness detection
//! (§5.1/§7.3: "no update >500ms -> alert + pause quotes").

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use shared_core::types::{Level, Orderbook, Venue};

/// In-memory store of the latest per-venue orderbook plus last-update time.
///
/// Last-update time is tracked separately from `Orderbook::timestamp`
/// (venue-reported) because reconnect/staleness detection (§7.3) is a
/// wall-clock concern: a venue that stops sending updates entirely never
/// produces a new `timestamp` to compare against `now`.
#[derive(Debug, Default)]
pub struct OrderbookStore {
    books: HashMap<Venue, Orderbook>,
    last_update: HashMap<Venue, DateTime<Utc>>,
}

impl OrderbookStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the stored book for `orderbook.venue` and records `now` as
    /// the last-update time.
    pub fn update(&mut self, orderbook: Orderbook, now: DateTime<Utc>) {
        let venue = orderbook.venue;
        self.books.insert(venue, orderbook);
        self.last_update.insert(venue, now);
    }

    /// Applies incremental level updates (price -> new size; `size == 0`
    /// removes the level) to the resting book for `venue`, re-sorting and
    /// truncating to `depth` levels. Used by exchanges whose WS feed sends
    /// deltas rather than full snapshots (e.g. Coinbase `l2update`, Kraken
    /// `book` channel updates after the initial snapshot).
    ///
    /// No-op if `venue` has no existing book (caller should seed via
    /// [`OrderbookStore::update`] with a REST/WS snapshot first).
    pub fn apply_deltas(
        &mut self,
        venue: Venue,
        bid_deltas: &[Level],
        ask_deltas: &[Level],
        sequence: u64,
        depth: usize,
        now: DateTime<Utc>,
    ) {
        let Some(book) = self.books.get_mut(&venue) else {
            return;
        };

        apply_side_deltas(&mut book.bids, bid_deltas, true, depth);
        apply_side_deltas(&mut book.asks, ask_deltas, false, depth);
        book.sequence = sequence;
        book.timestamp = now;
        self.last_update.insert(venue, now);
    }

    /// Returns the latest stored book for `venue`, if any.
    #[must_use]
    pub fn get(&self, venue: Venue) -> Option<&Orderbook> {
        self.books.get(&venue)
    }

    /// Returns the age (in milliseconds) since the last update for `venue`,
    /// or `None` if no update has ever been received.
    #[must_use]
    pub fn age_ms(&self, venue: Venue, now: DateTime<Utc>) -> Option<u64> {
        let last = self.last_update.get(&venue)?;
        Some((now - *last).num_milliseconds().max(0) as u64)
    }

    /// Returns `true` if `venue` is stale: either no data has ever been
    /// received, or the last update is older than `threshold_ms` (§5.1).
    #[must_use]
    pub fn is_stale(&self, venue: Venue, now: DateTime<Utc>, threshold_ms: u64) -> bool {
        match self.age_ms(venue, now) {
            Some(age) => age > threshold_ms,
            None => true,
        }
    }

    /// Returns all venues with a stored book.
    #[must_use]
    pub fn venues(&self) -> Vec<Venue> {
        self.books.keys().copied().collect()
    }
}

/// Applies a set of `(price, size)` deltas to one side of a book.
///
/// `size == 0` removes the level; otherwise the level is inserted/replaced.
/// The side is re-sorted (`descending` for bids, ascending for asks) and
/// truncated to `depth` after applying all deltas.
fn apply_side_deltas(side: &mut Vec<Level>, deltas: &[Level], descending: bool, depth: usize) {
    for delta in deltas {
        side.retain(|level| level.price != delta.price);
        if !delta.size.is_zero() {
            side.push(*delta);
        }
    }

    if descending {
        side.sort_by_key(|l| std::cmp::Reverse(l.price));
    } else {
        side.sort_by_key(|l| l.price);
    }

    if side.len() > depth {
        side.truncate(depth);
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use rust_decimal::Decimal;
    use rust_decimal_macros::dec;

    use super::*;

    fn book(venue: Venue, ts: DateTime<Utc>) -> Orderbook {
        Orderbook {
            venue,
            bids: vec![Level::new(dec!(2978.40), dec!(1.5))],
            asks: vec![Level::new(dec!(2980.10), dec!(2.0))],
            timestamp: ts,
            sequence: 1,
        }
    }

    #[test]
    fn fresh_update_is_not_stale() {
        let mut store = OrderbookStore::new();
        let now = Utc::now();
        store.update(book(Venue::Binance, now), now);
        assert!(!store.is_stale(Venue::Binance, now, 500));
    }

    #[test]
    fn old_update_is_stale() {
        let mut store = OrderbookStore::new();
        let now = Utc::now();
        store.update(book(Venue::Binance, now), now);

        let later = now + chrono::Duration::milliseconds(600);
        assert!(store.is_stale(Venue::Binance, later, 500));
    }

    #[test]
    fn unknown_venue_is_stale() {
        let store = OrderbookStore::new();
        assert!(store.is_stale(Venue::Kraken, Utc::now(), 500));
        assert_eq!(store.age_ms(Venue::Kraken, Utc::now()), None);
    }

    #[test]
    fn apply_deltas_inserts_and_removes_levels() {
        let mut store = OrderbookStore::new();
        let now = Utc::now();
        store.update(book(Venue::Binance, now), now);

        // Insert a new bid level above the existing one, and remove the
        // existing ask (size 0).
        store.apply_deltas(
            Venue::Binance,
            &[Level::new(dec!(2978.50), dec!(0.5))],
            &[Level::new(dec!(2980.10), dec!(0))],
            2,
            20,
            now,
        );

        let updated = store.get(Venue::Binance).expect("book present");
        assert_eq!(updated.bids[0].price, dec!(2978.50)); // highest bid first
        assert!(updated.asks.is_empty());
        assert_eq!(updated.sequence, 2);
    }

    #[test]
    fn apply_deltas_truncates_to_depth() {
        let mut store = OrderbookStore::new();
        let now = Utc::now();
        store.update(book(Venue::Binance, now), now);

        let deltas: Vec<Level> = (0..5)
            .map(|i| Level::new(dec!(2978.40) - Decimal::from(i), dec!(1)))
            .collect();
        store.apply_deltas(Venue::Binance, &deltas, &[], 2, 3, now);

        let updated = store.get(Venue::Binance).expect("book present");
        assert_eq!(updated.bids.len(), 3);
    }
}
