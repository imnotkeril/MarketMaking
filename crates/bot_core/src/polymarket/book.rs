//! YES-unified order book of one market. Polymarket shows one book per
//! market: a NO bid at `q` is a YES ask at `1 - q`, and every `price_change`
//! carries both mirrored legs, so the YES token's `book` snapshot plus the
//! YES legs of `price_change` keep the whole book.

use std::collections::BTreeMap;

use rust_decimal::Decimal;

use super::types::BookSide;

/// `(price, size)` levels, best first.
pub type Levels = Vec<(Decimal, Decimal)>;

#[derive(Debug, Clone, Default)]
pub struct YesBook {
    bids: BTreeMap<Decimal, Decimal>,
    asks: BTreeMap<Decimal, Decimal>,
    /// Local receive time (ms) of the last snapshot or delta.
    pub last_update_ms: i64,
    /// `true` once a snapshot has been applied on this connection.
    pub has_snapshot: bool,
}

impl YesBook {
    /// Replaces the book with a snapshot (levels of size 0 are dropped).
    pub fn snapshot(&mut self, bids: &[(Decimal, Decimal)], asks: &[(Decimal, Decimal)], now_ms: i64) {
        self.bids = bids.iter().filter(|(_, s)| *s > Decimal::ZERO).copied().collect();
        self.asks = asks.iter().filter(|(_, s)| *s > Decimal::ZERO).copied().collect();
        self.last_update_ms = now_ms;
        self.has_snapshot = true;
    }

    /// Sets one level to an absolute size (0 removes it).
    pub fn apply(&mut self, side: BookSide, price: Decimal, size: Decimal, now_ms: i64) {
        let book = match side {
            BookSide::Bid => &mut self.bids,
            BookSide::Ask => &mut self.asks,
        };
        if size <= Decimal::ZERO {
            book.remove(&price);
        } else {
            book.insert(price, size);
        }
        self.last_update_ms = now_ms;
    }

    /// Forgets everything (on a reconnect, until the next snapshot).
    pub fn clear(&mut self) {
        self.bids.clear();
        self.asks.clear();
        self.has_snapshot = false;
    }

    #[must_use]
    pub fn best_bid(&self) -> Option<Decimal> {
        self.bids.keys().next_back().copied()
    }

    #[must_use]
    pub fn best_ask(&self) -> Option<Decimal> {
        self.asks.keys().next().copied()
    }

    /// Plain mid of the touch; `None` if a side is empty or the book is crossed.
    #[must_use]
    pub fn mid(&self) -> Option<Decimal> {
        match (self.best_bid(), self.best_ask()) {
            (Some(b), Some(a)) if b < a => Some((b + a) / Decimal::TWO),
            _ => None,
        }
    }

    /// The rewards "size-cutoff-adjusted midpoint": mid of the best bid and
    /// ask whose size reaches `min_size`; falls back to the plain mid.
    #[must_use]
    pub fn adj_mid(&self, min_size: Decimal) -> Option<Decimal> {
        let bb = self.bids.iter().rev().find(|(_, s)| **s >= min_size).map(|(p, _)| *p);
        let ba = self.asks.iter().find(|(_, s)| **s >= min_size).map(|(p, _)| *p);
        match (bb, ba) {
            (Some(b), Some(a)) if b < a => Some((b + a) / Decimal::TWO),
            _ => self.mid(),
        }
    }

    /// Displayed size at a price (0 if no level).
    #[must_use]
    pub fn level(&self, side: BookSide, price: Decimal) -> Decimal {
        let book = match side {
            BookSide::Bid => &self.bids,
            BookSide::Ask => &self.asks,
        };
        book.get(&price).copied().unwrap_or(Decimal::ZERO)
    }

    /// Levels of one side, best first.
    pub fn levels(&self, side: BookSide) -> Box<dyn Iterator<Item = (Decimal, Decimal)> + '_> {
        match side {
            BookSide::Bid => Box::new(self.bids.iter().rev().map(|(p, s)| (*p, *s))),
            BookSide::Ask => Box::new(self.asks.iter().map(|(p, s)| (*p, *s))),
        }
    }

    /// Best `n` levels of each side, best first.
    #[must_use]
    pub fn top(&self, n: usize) -> (Levels, Levels) {
        (self.levels(BookSide::Bid).take(n).collect(), self.levels(BookSide::Ask).take(n).collect())
    }
}

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;

    use super::*;

    fn book() -> YesBook {
        let mut b = YesBook::default();
        b.snapshot(
            &[(dec!(0.15), dec!(50)), (dec!(0.14), dec!(500)), (dec!(0.10), dec!(0))],
            &[(dec!(0.17), dec!(20)), (dec!(0.18), dec!(300))],
            1,
        );
        b
    }

    #[test]
    fn snapshot_drops_empty_levels_and_finds_the_touch() {
        let b = book();
        assert_eq!(b.best_bid(), Some(dec!(0.15)));
        assert_eq!(b.best_ask(), Some(dec!(0.17)));
        assert_eq!(b.level(BookSide::Bid, dec!(0.10)), Decimal::ZERO);
        assert_eq!(b.mid(), Some(dec!(0.16)));
    }

    #[test]
    fn adjusted_mid_skips_levels_below_the_min_size() {
        let b = book();
        // min size 100: best qualifying bid 0.14, ask 0.18.
        assert_eq!(b.adj_mid(dec!(100)), Some(dec!(0.16)));
        // min size 400: bid 0.14 qualifies, no ask does -> plain mid.
        assert_eq!(b.adj_mid(dec!(400)), Some(dec!(0.16)));
        assert_eq!(b.adj_mid(dec!(30)), Some(dec!(0.165)));
    }

    #[test]
    fn deltas_set_absolute_sizes() {
        let mut b = book();
        b.apply(BookSide::Ask, dec!(0.17), dec!(0), 2);
        assert_eq!(b.best_ask(), Some(dec!(0.18)));
        b.apply(BookSide::Bid, dec!(0.16), dec!(10), 3);
        assert_eq!(b.best_bid(), Some(dec!(0.16)));
        assert_eq!(b.last_update_ms, 3);
        let (bids, asks) = b.top(2);
        assert_eq!(bids, vec![(dec!(0.16), dec!(10)), (dec!(0.15), dec!(50))]);
        assert_eq!(asks, vec![(dec!(0.18), dec!(300))]);
    }

    #[test]
    fn crossed_book_has_no_mid() {
        let mut b = book();
        b.apply(BookSide::Bid, dec!(0.17), dec!(5), 2);
        assert_eq!(b.mid(), None);
    }
}
