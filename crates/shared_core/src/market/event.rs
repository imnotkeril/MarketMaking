//! Normalized public market-data events.

use std::fmt;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use super::ids::InstrumentId;
use crate::types::{Level, Side};

/// A public stream a connector can provide.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stream {
    /// Top-N book snapshots.
    Book,
    /// Best bid / offer.
    Bbo,
    Trades,
    Funding,
    /// Mark and index price.
    Mark,
    OpenInterest,
    Liquidations,
}

impl Stream {
    /// Every stream, in display order.
    pub const ALL: [Self; 7] = [
        Self::Book,
        Self::Bbo,
        Self::Trades,
        Self::Funding,
        Self::Mark,
        Self::OpenInterest,
        Self::Liquidations,
    ];

    /// Snake-case name used in metrics, the DB and the API.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Book => "book",
            Self::Bbo => "bbo",
            Self::Trades => "trades",
            Self::Funding => "funding",
            Self::Mark => "mark",
            Self::OpenInterest => "open_interest",
            Self::Liquidations => "liquidations",
        }
    }
}

impl fmt::Display for Stream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One normalized event.
///
/// `ts_exchange` is the venue's event time already corrected to the
/// exchange clock (falls back to `ts_local + clock offset` when the venue
/// sends no time); `ts_local` is the host receive time. Staleness checks use
/// `ts_local` (known trap: the host clock drifts from the exchange clock).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MdEvent {
    pub instrument: InstrumentId,
    pub ts_exchange: DateTime<Utc>,
    pub ts_local: DateTime<Utc>,
    pub payload: MdPayload,
}

impl MdEvent {
    /// The stream this event belongs to; `None` for [`MdPayload::Gap`].
    #[must_use]
    pub const fn stream(&self) -> Option<Stream> {
        match &self.payload {
            MdPayload::Book(_) => Some(Stream::Book),
            MdPayload::Bbo(_) => Some(Stream::Bbo),
            MdPayload::Trade(_) => Some(Stream::Trades),
            MdPayload::Funding(_) => Some(Stream::Funding),
            MdPayload::Mark(_) => Some(Stream::Mark),
            MdPayload::OpenInterest(_) => Some(Stream::OpenInterest),
            MdPayload::Liquidation(_) => Some(Stream::Liquidations),
            MdPayload::Gap(_) => None,
        }
    }
}

/// Event body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MdPayload {
    Book(BookSnapshot),
    Bbo(Bbo),
    Trade(TradePrint),
    Funding(Funding),
    Mark(Mark),
    OpenInterest(OpenInterest),
    Liquidation(Liquidation),
    /// Data-quality marker: the stream lost continuity (reconnect, sequence
    /// gap, resync). Consumers must not bridge the gap.
    Gap(StreamGap),
}

/// Top-N book, bids descending / asks ascending, venue units.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BookSnapshot {
    pub bids: Vec<Level>,
    pub asks: Vec<Level>,
    /// Venue update id / sequence when provided.
    pub sequence: Option<u64>,
}

impl BookSnapshot {
    /// Mid price, if both sides are present.
    #[must_use]
    pub fn mid(&self) -> Option<Decimal> {
        match (self.bids.first(), self.asks.first()) {
            (Some(b), Some(a)) => Some((b.price + a.price) / Decimal::TWO),
            _ => None,
        }
    }
}

/// Best bid and offer.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bbo {
    pub bid: Decimal,
    pub bid_size: Decimal,
    pub ask: Decimal,
    pub ask_size: Decimal,
}

/// One public print.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TradePrint {
    pub price: Decimal,
    /// Venue units (see [`super::Instrument`]).
    pub qty: Decimal,
    /// Side of the taker (aggressor). Venues differ: Binance `m=true` means
    /// the aggressor sold; Coinbase reports the maker side.
    pub aggressor: Side,
    pub trade_id: String,
}

/// Funding rate of a perp.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Funding {
    /// Rate per funding interval as a fraction (0.0001 = 0.01 %).
    pub rate: Decimal,
    /// When this rate is settled.
    pub funding_time: Option<DateTime<Utc>>,
    /// `true` for the current predicted / estimated rate, `false` for a
    /// settled one.
    pub predicted: bool,
}

/// Mark and index price.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub mark: Decimal,
    pub index: Option<Decimal>,
}

/// Open interest.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OpenInterest {
    /// In venue units (contracts or base coin).
    pub qty: Decimal,
    /// In quote units when the venue reports it.
    pub notional: Option<Decimal>,
}

/// A forced liquidation order.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Liquidation {
    /// Side of the liquidation ORDER (`Sell` = a long was liquidated).
    pub side: Side,
    pub price: Decimal,
    pub qty: Decimal,
}

/// Why a stream lost continuity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StreamGap {
    pub stream: Stream,
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::{Kind, VenueId};
    use rust_decimal_macros::dec;

    fn ev(payload: MdPayload) -> MdEvent {
        let t = DateTime::parse_from_rfc3339("2026-12-07T10:00:00.123Z").unwrap().with_timezone(&Utc);
        MdEvent {
            instrument: InstrumentId::new(VenueId::new("binance_usdm").unwrap(), "BTCUSDT", Kind::Perp).unwrap(),
            ts_exchange: t,
            ts_local: t,
            payload,
        }
    }

    #[test]
    fn should_round_trip_every_payload_through_json_and_msgpack() {
        let payloads = vec![
            MdPayload::Book(BookSnapshot {
                bids: vec![Level::new(dec!(100000.1), dec!(1.234))],
                asks: vec![Level::new(dec!(100000.2), dec!(0.5))],
                sequence: Some(42),
            }),
            MdPayload::Bbo(Bbo { bid: dec!(1), bid_size: dec!(2), ask: dec!(1.01), ask_size: dec!(3) }),
            MdPayload::Trade(TradePrint { price: dec!(100000.1), qty: dec!(0.001), aggressor: Side::Sell, trade_id: "9".into() }),
            MdPayload::Funding(Funding { rate: dec!(0.0001), funding_time: None, predicted: true }),
            MdPayload::Mark(Mark { mark: dec!(100000.15), index: Some(dec!(100001)) }),
            MdPayload::OpenInterest(OpenInterest { qty: dec!(81234.5), notional: None }),
            MdPayload::Liquidation(Liquidation { side: Side::Sell, price: dec!(99000), qty: dec!(0.25) }),
            MdPayload::Gap(StreamGap { stream: Stream::Book, reason: "reconnect".into() }),
        ];
        for p in payloads {
            let e = ev(p);
            let json: MdEvent = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
            assert_eq!(json, e);
            let mp: MdEvent = rmp_serde::from_slice(&rmp_serde::to_vec_named(&e).unwrap()).unwrap();
            assert_eq!(mp, e);
        }
    }

    #[test]
    fn should_map_payloads_to_streams() {
        let e = ev(MdPayload::Mark(Mark { mark: dec!(1), index: None }));
        assert_eq!(e.stream(), Some(Stream::Mark));
        let g = ev(MdPayload::Gap(StreamGap { stream: Stream::Trades, reason: "seq".into() }));
        assert_eq!(g.stream(), None);
        assert_eq!(Stream::OpenInterest.to_string(), "open_interest");
    }

    #[test]
    fn should_compute_mid_only_with_both_sides() {
        let mut b = BookSnapshot { bids: vec![Level::new(dec!(10), dec!(1))], asks: vec![Level::new(dec!(11), dec!(1))], sequence: None };
        assert_eq!(b.mid(), Some(dec!(10.5)));
        b.asks.clear();
        assert_eq!(b.mid(), None);
    }
}
