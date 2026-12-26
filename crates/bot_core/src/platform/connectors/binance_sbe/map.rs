//! From decoded frames to the types the JSON feeds already produce, so nothing downstream changes:
//!
//! | SBE message | JSON counterpart | Produces |
//! |---|---|---|
//! | `TradesStreamEvent` | `@trade` of `market_data::binance` | [`Trade`] per trade (legacy bus), [`TradePrint`] (platform) |
//! | `BestBidAskStreamEvent` | `@bookTicker` of `legacy_spot` | one-level [`BookSnapshot`] with the update id (what its ticker parser hands to the relay), [`Bbo`] |
//! | `DepthDiffStreamEvent` | `depth@100ms` | [`DepthDiff`] for `platform::terminal::book::DepthBook` |
//! | `DepthSnapshotStreamEvent` | `@depth20` | [`BookSnapshot`] (platform), [`Orderbook`] (legacy bus) |
//!
//! A price is `mantissa * 10^exponent`, made exact with [`decimal`]: exponent -2 and mantissa 297840 is the same
//! [`Decimal`] (`2978.40`, scale 2) as the JSON string `"2978.40"`. SBE times are microseconds; [`DepthDiff::ts`] stays in
//! milliseconds as in JSON, the `DateTime`s keep the microseconds.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::market::{Bbo, BookSnapshot, InstrumentId, MdEvent, MdPayload, TradePrint};
use shared_core::types::{Level, Orderbook, Side, Trade, Venue};

use super::decode::{
    BestBidAskEvent, DepthDiffEvent, DepthSnapshotEvent, Levels, RawLevel, RawTrade, SbeError, SbeMessage, TradesEvent,
};
use crate::platform::connectors::binance_depth::DepthDiff;

/// `mantissa * 10^exponent` as an exact decimal. Exponent 0 and below keep the scale (`-exponent`, at most 28);
/// a positive exponent is multiplied out.
///
/// # Errors
/// [`SbeError::Decimal`] when the value or the scale does not fit a [`Decimal`].
pub fn decimal(mantissa: i64, exponent: i8) -> Result<Decimal, SbeError> {
    let err = SbeError::Decimal { mantissa, exponent };
    let digits = u32::from(exponent.unsigned_abs());
    if exponent <= 0 {
        return Decimal::try_new(mantissa, digits).map_err(|_| err);
    }
    let factor = 10_i128.checked_pow(digits).ok_or(err)?;
    let value = i128::from(mantissa).checked_mul(factor).ok_or(err)?;
    Decimal::try_from_i128_with_scale(value, 0).map_err(|_| err)
}

fn time_us(field: &'static str, us: i64) -> Result<DateTime<Utc>, SbeError> {
    DateTime::from_timestamp_micros(us).ok_or(SbeError::Range { field, value: us })
}

fn update_id(field: &'static str, id: i64) -> Result<u64, SbeError> {
    u64::try_from(id).map_err(|_| SbeError::Range { field, value: id })
}

impl RawLevel {
    /// `(price, size)` with the event's exponents.
    ///
    /// # Errors
    /// [`SbeError::Decimal`].
    pub fn to_pair(self, price_exponent: i8, qty_exponent: i8) -> Result<(Decimal, Decimal), SbeError> {
        Ok((decimal(self.price, price_exponent)?, decimal(self.qty, qty_exponent)?))
    }
}

fn pairs(levels: &Levels<'_>, pe: i8, qe: i8) -> Result<Vec<(Decimal, Decimal)>, SbeError> {
    levels.iter().map(|l| l.to_pair(pe, qe)).collect()
}

fn book_levels(levels: &Levels<'_>, pe: i8, qe: i8) -> Result<Vec<Level>, SbeError> {
    levels.iter().map(|l| l.to_pair(pe, qe).map(|(p, q)| Level::new(p, q))).collect()
}

impl RawTrade {
    /// Aggressor side, as the JSON feed reads `m`: buyer is maker -> the aggressor sold.
    pub const fn aggressor(self) -> Side {
        if self.is_buyer_maker {
            Side::Sell
        } else {
            Side::Buy
        }
    }
}

impl TradesEvent<'_> {
    /// `transactTime`: when the trades matched.
    ///
    /// # Errors
    /// [`SbeError::Range`] for a time `chrono` cannot hold.
    pub fn transact_time(&self) -> Result<DateTime<Utc>, SbeError> {
        time_us("transactTime", self.transact_time_us)
    }

    /// The trades as `market_data::binance` publishes a JSON `@trade` on the legacy bus.
    ///
    /// # Errors
    /// [`SbeError::Decimal`], [`SbeError::Range`]; nothing is returned in part.
    pub fn to_trades(&self) -> Result<Vec<Trade>, SbeError> {
        let timestamp = self.transact_time()?;
        self.trades
            .iter()
            .map(|t| {
                Ok(Trade {
                    trade_id: t.id.to_string(),
                    venue: Venue::Binance,
                    side: t.aggressor(),
                    size: decimal(t.qty, self.qty_exponent)?,
                    price: decimal(t.price, self.price_exponent)?,
                    timestamp,
                    is_our_fill: false,
                })
            })
            .collect()
    }

    /// The trades as platform prints.
    ///
    /// # Errors
    /// [`SbeError::Decimal`]; nothing is returned in part.
    pub fn to_prints(&self) -> Result<Vec<TradePrint>, SbeError> {
        self.trades
            .iter()
            .map(|t| {
                Ok(TradePrint {
                    price: decimal(t.price, self.price_exponent)?,
                    qty: decimal(t.qty, self.qty_exponent)?,
                    aggressor: t.aggressor(),
                    trade_id: t.id.to_string(),
                })
            })
            .collect()
    }
}

impl BestBidAskEvent<'_> {
    /// `eventTime`.
    ///
    /// # Errors
    /// [`SbeError::Range`].
    pub fn event_time(&self) -> Result<DateTime<Utc>, SbeError> {
        time_us("eventTime", self.event_time_us)
    }

    /// `bookUpdateId`, the counter `depth` diffs use too.
    ///
    /// # Errors
    /// [`SbeError::Range`] when negative.
    pub fn update_id(&self) -> Result<u64, SbeError> {
        update_id("bookUpdateId", self.book_update_id)
    }

    /// Best bid and offer.
    ///
    /// # Errors
    /// [`SbeError::Decimal`].
    pub fn to_bbo(&self) -> Result<Bbo, SbeError> {
        let (pe, qe) = (self.price_exponent, self.qty_exponent);
        Ok(Bbo {
            bid: decimal(self.bid_price, pe)?,
            bid_size: decimal(self.bid_qty, qe)?,
            ask: decimal(self.ask_price, pe)?,
            ask_size: decimal(self.ask_qty, qe)?,
        })
    }

    /// A one-level book carrying the update id: what `legacy_spot`'s `bookTicker` parser emits, so its relay can order
    /// the touch against the depth stream unchanged.
    ///
    /// # Errors
    /// [`SbeError::Decimal`], [`SbeError::Range`].
    pub fn to_top(&self) -> Result<BookSnapshot, SbeError> {
        let b = self.to_bbo()?;
        Ok(BookSnapshot {
            bids: vec![Level::new(b.bid, b.bid_size)],
            asks: vec![Level::new(b.ask, b.ask_size)],
            sequence: Some(self.update_id()?),
        })
    }
}

impl DepthSnapshotEvent<'_> {
    /// `eventTime`.
    ///
    /// # Errors
    /// [`SbeError::Range`].
    pub fn event_time(&self) -> Result<DateTime<Utc>, SbeError> {
        time_us("eventTime", self.event_time_us)
    }

    /// The top-20 book as a platform book event.
    ///
    /// # Errors
    /// [`SbeError::Decimal`], [`SbeError::Range`].
    pub fn to_book(&self) -> Result<BookSnapshot, SbeError> {
        let (pe, qe) = (self.price_exponent, self.qty_exponent);
        Ok(BookSnapshot {
            bids: book_levels(&self.bids, pe, qe)?,
            asks: book_levels(&self.asks, pe, qe)?,
            sequence: Some(update_id("bookUpdateId", self.book_update_id)?),
        })
    }

    /// The top-20 book as the legacy bus carries a book (venue time instead of receive time).
    ///
    /// # Errors
    /// [`SbeError::Decimal`], [`SbeError::Range`].
    pub fn to_orderbook(&self) -> Result<Orderbook, SbeError> {
        let book = self.to_book()?;
        Ok(Orderbook {
            venue: Venue::Binance,
            bids: book.bids,
            asks: book.asks,
            timestamp: self.event_time()?,
            sequence: book.sequence.unwrap_or_default(),
        })
    }
}

impl DepthDiffEvent<'_> {
    /// The diff for the book builder (`DepthSync::on_diff`).
    ///
    /// Spot diffs chain by `U == previous u + 1` and carry no `pu`; `prev` is set to `U - 1`, so the builder's check
    /// `pu == last u` is exactly the spot rule. `ts` is `eventTime` in milliseconds (spot diffs have no transaction time).
    ///
    /// # Errors
    /// [`SbeError::Decimal`]; [`SbeError::Range`] for an update id below 1 or a last id below the first.
    pub fn to_depth_diff(&self) -> Result<DepthDiff, SbeError> {
        let first = update_id("firstBookUpdateId", self.first_book_update_id)?;
        let last = update_id("lastBookUpdateId", self.last_book_update_id)?;
        let prev = first.checked_sub(1).ok_or(SbeError::Range { field: "firstBookUpdateId", value: 0 })?;
        if last < first {
            return Err(SbeError::Range { field: "lastBookUpdateId", value: self.last_book_update_id });
        }
        let (pe, qe) = (self.price_exponent, self.qty_exponent);
        Ok(DepthDiff {
            first,
            last,
            prev,
            ts: self.event_time_us.div_euclid(1_000),
            bids: pairs(&self.bids, pe, qe)?,
            asks: pairs(&self.asks, pe, qe)?,
        })
    }
}

impl SbeMessage<'_> {
    /// Appends this frame's platform events for `instrument` to `out` and returns how many: one
    /// [`MdPayload::Trade`] per trade (`ts_exchange` = `transactTime`), one [`MdPayload::Book`] for a best bid/ask
    /// (one level with its update id, see [`BestBidAskEvent::to_top`]) or a top-20 snapshot (`ts_exchange` =
    /// `eventTime`). A depth diff makes no event: it goes to the book builder through
    /// [`DepthDiffEvent::to_depth_diff`], which publishes the book.
    ///
    /// # Errors
    /// [`SbeError::Decimal`], [`SbeError::Range`]; `out` is then unchanged.
    pub fn push_md_events(
        &self,
        instrument: &InstrumentId,
        ts_local: DateTime<Utc>,
        out: &mut Vec<MdEvent>,
    ) -> Result<usize, SbeError> {
        let event = |ts_exchange, payload| MdEvent { instrument: instrument.clone(), ts_exchange, ts_local, payload };
        match self {
            Self::Trades(t) => {
                let ts = t.transact_time()?;
                let prints = t.to_prints()?;
                let n = prints.len();
                out.extend(prints.into_iter().map(|p| event(ts, MdPayload::Trade(p))));
                Ok(n)
            }
            Self::BestBidAsk(b) => {
                out.push(event(b.event_time()?, MdPayload::Book(b.to_top()?)));
                Ok(1)
            }
            Self::DepthSnapshot(s) => {
                out.push(event(s.event_time()?, MdPayload::Book(s.to_book()?)));
                Ok(1)
            }
            Self::DepthDiff(_) => Ok(0),
        }
    }
}
