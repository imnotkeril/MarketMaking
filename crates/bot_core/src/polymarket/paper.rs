//! Paper Polymarket venue (S5-V01): our resting quotes on one market and the
//! queue-aware fill rules of the S4-H01 honest profile, applied to the YES
//! book and the YES-mapped tape:
//!
//! - an order is live `latency_ms` after placement; when it goes live it joins
//!   the BACK of the displayed size at its price;
//! - a print at our price first eats the queue ahead, the rest fills us;
//! - the queue ahead shrinks when the displayed level drops below it (cancels
//!   ahead of us);
//! - a print through our price fills us, capped at the print's size (S4-L01:
//!   a fill larger than the print over-states the market's volume);
//! - maker fee 0 (docs.polymarket.com/trading/fees, checked 2026-12-06).
//!
//! Replacing an order (new price or size) loses the queue place.

use rust_decimal::Decimal;

use super::book::YesBook;
use super::types::{BookSide, YesTrade};

#[derive(Debug, Clone, PartialEq)]
pub struct PaperOrder {
    pub id: u64,
    pub side: BookSide,
    pub price: Decimal,
    /// Remaining size (shares).
    pub size: Decimal,
    pub placed_ms: i64,
    pub live_at_ms: i64,
    /// Displayed size ahead of us; set when the order goes live.
    pub ahead: Decimal,
    pub live: bool,
}

/// A simulated fill of one of our quotes.
#[derive(Debug, Clone, PartialEq)]
pub struct PaperFill {
    pub order_id: u64,
    pub side: BookSide,
    pub price: Decimal,
    pub size: Decimal,
    pub ts_ms: i64,
    /// Filled by a print through our price (not at it).
    pub through: bool,
}

/// Our two quotes on one market.
#[derive(Debug, Clone, Default)]
pub struct PaperQuotes {
    pub bid: Option<PaperOrder>,
    pub ask: Option<PaperOrder>,
    next_id: u64,
}

impl PaperQuotes {
    fn slot(&mut self, side: BookSide) -> &mut Option<PaperOrder> {
        match side {
            BookSide::Bid => &mut self.bid,
            BookSide::Ask => &mut self.ask,
        }
    }

    #[must_use]
    pub fn get(&self, side: BookSide) -> Option<&PaperOrder> {
        match side {
            BookSide::Bid => self.bid.as_ref(),
            BookSide::Ask => self.ask.as_ref(),
        }
    }

    /// Places (or replaces) the quote on `side`. Returns the new order id.
    pub fn place(&mut self, side: BookSide, price: Decimal, size: Decimal, now_ms: i64, latency_ms: i64) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        *self.slot(side) = Some(PaperOrder {
            id,
            side,
            price,
            size,
            placed_ms: now_ms,
            live_at_ms: now_ms + latency_ms,
            ahead: Decimal::ZERO,
            live: false,
        });
        id
    }

    pub fn cancel(&mut self, side: BookSide) -> Option<PaperOrder> {
        self.slot(side).take()
    }

    pub fn cancel_all(&mut self) {
        self.bid = None;
        self.ask = None;
    }

    /// Activates orders whose latency has passed (joining the back of the
    /// displayed queue) and shrinks the queue ahead to what is displayed.
    /// Call on every book update and before every print.
    pub fn on_book(&mut self, book: &YesBook, now_ms: i64) {
        for o in [&mut self.bid, &mut self.ask].into_iter().flatten() {
            let shown = book.level(o.side, o.price);
            if !o.live {
                if now_ms >= o.live_at_ms {
                    o.live = true;
                    o.ahead = shown;
                }
            } else if shown < o.ahead {
                o.ahead = shown;
            }
        }
    }

    /// Applies one YES print; returns our fills.
    pub fn on_trade(&mut self, book: &YesBook, t: &YesTrade, now_ms: i64) -> Vec<PaperFill> {
        self.on_book(book, now_ms);
        let side = t.taker.hits();
        let slot = self.slot(side);
        let Some(o) = slot.as_mut() else { return Vec::new() };
        if !o.live {
            return Vec::new();
        }
        let through = match side {
            BookSide::Bid => t.price < o.price,
            BookSide::Ask => t.price > o.price,
        };
        let q = if through {
            o.size.min(t.size)
        } else if t.price == o.price {
            let eat = t.size.min(o.ahead);
            o.ahead -= eat;
            o.size.min(t.size - eat)
        } else {
            Decimal::ZERO
        };
        if q <= Decimal::ZERO {
            return Vec::new();
        }
        let fill = PaperFill { order_id: o.id, side, price: o.price, size: q, ts_ms: now_ms, through };
        o.size -= q;
        if o.size <= Decimal::ZERO {
            *slot = None;
        }
        vec![fill]
    }
}

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;

    use super::*;
    use crate::polymarket::types::TakerSide;

    fn book(bid_lvl: Decimal) -> YesBook {
        let mut b = YesBook::default();
        b.snapshot(&[(dec!(0.40), bid_lvl), (dec!(0.39), dec!(1000))], &[(dec!(0.42), dec!(300))], 0);
        b
    }

    fn sell(price: Decimal, size: Decimal) -> YesTrade {
        YesTrade { price, size, taker: TakerSide::Sell, ts_ms: 0, from_no: false }
    }

    #[test]
    fn order_is_not_live_before_its_latency() {
        let b = book(dec!(100));
        let mut q = PaperQuotes::default();
        q.place(BookSide::Bid, dec!(0.40), dec!(50), 0, 500);
        assert!(q.on_trade(&b, &sell(dec!(0.39), dec!(500)), 400).is_empty());
        assert!(!q.bid.as_ref().expect("bid").live);
    }

    #[test]
    fn prints_at_our_price_eat_the_queue_first() {
        let b = book(dec!(100));
        let mut q = PaperQuotes::default();
        q.place(BookSide::Bid, dec!(0.40), dec!(50), 0, 500);
        q.on_book(&b, 600);
        assert_eq!(q.bid.as_ref().expect("bid").ahead, dec!(100));
        assert!(q.on_trade(&b, &sell(dec!(0.40), dec!(80)), 700).is_empty());
        assert_eq!(q.bid.as_ref().expect("bid").ahead, dec!(20));
        let f = q.on_trade(&b, &sell(dec!(0.40), dec!(40)), 800);
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].size, f[0].through), (dec!(20), false));
        assert_eq!(q.bid.as_ref().expect("bid").size, dec!(30));
    }

    #[test]
    fn cancels_ahead_shrink_the_queue() {
        let mut b = book(dec!(100));
        let mut q = PaperQuotes::default();
        q.place(BookSide::Bid, dec!(0.40), dec!(50), 0, 0);
        q.on_book(&b, 0);
        b.apply(BookSide::Bid, dec!(0.40), dec!(30), 1);
        q.on_book(&b, 1);
        assert_eq!(q.bid.as_ref().expect("bid").ahead, dec!(30));
        // A larger level later (others joining behind us) does not grow it.
        b.apply(BookSide::Bid, dec!(0.40), dec!(500), 2);
        q.on_book(&b, 2);
        assert_eq!(q.bid.as_ref().expect("bid").ahead, dec!(30));
    }

    #[test]
    fn a_print_through_fills_but_never_more_than_the_print() {
        let b = book(dec!(100));
        let mut q = PaperQuotes::default();
        q.place(BookSide::Bid, dec!(0.40), dec!(50), 0, 0);
        let f = q.on_trade(&b, &sell(dec!(0.39), dec!(20)), 1);
        assert_eq!((f[0].size, f[0].through, f[0].price), (dec!(20), true, dec!(0.40)));
        let f = q.on_trade(&b, &sell(dec!(0.38), dec!(500)), 2);
        assert_eq!(f[0].size, dec!(30));
        assert!(q.bid.is_none(), "fully filled order is removed");
    }

    #[test]
    fn prints_away_from_us_or_on_the_other_side_do_nothing() {
        let b = book(dec!(100));
        let mut q = PaperQuotes::default();
        q.place(BookSide::Bid, dec!(0.40), dec!(50), 0, 0);
        q.place(BookSide::Ask, dec!(0.42), dec!(50), 0, 0);
        assert!(q.on_trade(&b, &sell(dec!(0.41), dec!(500)), 1).is_empty());
        // A taker BUY at 0.41 is below our ask: no fill.
        let buy = YesTrade { price: dec!(0.41), size: dec!(500), taker: TakerSide::Buy, ts_ms: 1, from_no: true };
        assert!(q.on_trade(&b, &buy, 1).is_empty());
        // A taker BUY at 0.43 lifts through our ask.
        let buy = YesTrade { price: dec!(0.43), ..buy };
        assert_eq!(q.on_trade(&b, &buy, 2)[0].side, BookSide::Ask);
    }

    #[test]
    fn replacing_an_order_loses_the_queue_place() {
        let b = book(dec!(100));
        let mut q = PaperQuotes::default();
        let a = q.place(BookSide::Bid, dec!(0.40), dec!(50), 0, 0);
        q.on_book(&b, 0);
        let b2 = q.place(BookSide::Bid, dec!(0.40), dec!(60), 1, 500);
        assert_ne!(a, b2);
        assert!(!q.bid.as_ref().expect("bid").live);
    }
}
