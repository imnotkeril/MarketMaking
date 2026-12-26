//! Tests of the SBE decoder and mapping (CODE-01).
//!
//! - Hand-built frames, byte by byte from the schema, one per message, with their decoded values and mappings.
//! - A test encoder written from the schema, checked against those bytes, then used for random round trips and to
//!   compare with the JSON parsers on the same data.
//! - Malformed frames: every truncation, bad ids, group overflow, short blocks, bad enum or UTF-8, trailing bytes,
//!   random mutations. None may panic.
//! - Schema drift: the layout read from the vendored `stream_1_0.xml` against the decoder's constants.
//! - `bench_sbe_vs_json` (ignored): per-call timing against the current JSON parse.

use std::str::FromStr;
use std::time::Instant;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use shared_core::market::{BookSnapshot, InstrumentId, MdPayload};
use shared_core::types::{Level, Side, Trade, Venue};

use super::decode::{
    template, BEST_BID_ASK_BLOCK, DEPTH_DIFF_BLOCK, DEPTH_SNAPSHOT_BLOCK, HEADER_LEN, LEVEL_ENTRY, SCHEMA_ID,
    TRADES_BLOCK, TRADE_ENTRY,
};
use super::*;
use crate::platform::connectors::binance_depth::{parse_diff, DepthDiff, DepthSnapshot};
use crate::platform::terminal::book::{DepthSync, Outcome};

// ---------------------------------------------------------------------------------------------------------------------
// Hand-built frames
// ---------------------------------------------------------------------------------------------------------------------

/// `TradesStreamEvent`: two trades of BTCUSDT.
#[rustfmt::skip]
pub(crate) const TRADES_FRAME: [u8; 90] = [
    // messageHeader
    0x12, 0x00, // blockLength 18
    0x10, 0x27, // templateId 10000
    0x01, 0x00, // schemaId 1
    0x00, 0x00, // version 0
    // root block
    0x40, 0x82, 0x55, 0xd0, 0x85, 0x46, 0x06, 0x00, // eventTime 1_766_390_400_123_456 us
    0x08, 0x82, 0x55, 0xd0, 0x85, 0x46, 0x06, 0x00, // transactTime 1_766_390_400_123_400 us
    0xfe, // priceExponent -2
    0xfb, // qtyExponent -5
    // trades: groupSizeEncoding
    0x19, 0x00, // blockLength 25
    0x02, 0x00, 0x00, 0x00, // numInGroup 2
    0x15, 0xbf, 0x61, 0x31, 0x01, 0x00, 0x00, 0x00, // id 5_123_456_789
    0xf8, 0xbf, 0x85, 0x00, 0x00, 0x00, 0x00, 0x00, // price 8_765_432 -> 87654.32
    0x96, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // qty 150 -> 0.00150
    0x01, // isBuyerMaker True
    0x16, 0xbf, 0x61, 0x31, 0x01, 0x00, 0x00, 0x00, // id 5_123_456_790
    0xf9, 0xbf, 0x85, 0x00, 0x00, 0x00, 0x00, 0x00, // price 8_765_433 -> 87654.33
    0xc4, 0x09, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // qty 2_500 -> 0.02500
    0x00, // isBuyerMaker False
    // symbol: varString8
    0x07, b'B', b'T', b'C', b'U', b'S', b'D', b'T',
];

/// `BestBidAskStreamEvent` of BTCUSDT.
#[rustfmt::skip]
pub(crate) const BBA_FRAME: [u8; 66] = [
    0x32, 0x00, // blockLength 50
    0x11, 0x27, // templateId 10001
    0x01, 0x00, // schemaId 1
    0x00, 0x00, // version 0
    0x40, 0x82, 0x55, 0xd0, 0x85, 0x46, 0x06, 0x00, // eventTime 1_766_390_400_123_456 us
    0x06, 0x80, 0xb2, 0xe6, 0x0e, 0x00, 0x00, 0x00, // bookUpdateId 64_000_000_006
    0xfe, // priceExponent -2
    0xf8, // qtyExponent -8
    0xf7, 0xbf, 0x85, 0x00, 0x00, 0x00, 0x00, 0x00, // bidPrice 8_765_431 -> 87654.31
    0x48, 0xe8, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, // bidQty 125_000 -> 0.00125000
    0xf8, 0xbf, 0x85, 0x00, 0x00, 0x00, 0x00, 0x00, // askPrice 8_765_432 -> 87654.32
    0xe0, 0x93, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, // askQty 300_000 -> 0.00300000
    0x07, b'B', b'T', b'C', b'U', b'S', b'D', b'T',
];

/// `DepthSnapshotStreamEvent` of BTCUSDT: two bids, one ask.
#[rustfmt::skip]
pub(crate) const SNAPSHOT_FRAME: [u8; 90] = [
    0x12, 0x00, // blockLength 18
    0x12, 0x27, // templateId 10002
    0x01, 0x00, // schemaId 1
    0x00, 0x00, // version 0
    0x40, 0x82, 0x55, 0xd0, 0x85, 0x46, 0x06, 0x00, // eventTime 1_766_390_400_123_456 us
    0x0a, 0x80, 0xb2, 0xe6, 0x0e, 0x00, 0x00, 0x00, // bookUpdateId 64_000_000_010
    0xfe, // priceExponent -2
    0xf8, // qtyExponent -8
    // bids: groupSize16Encoding
    0x10, 0x00, // blockLength 16
    0x02, 0x00, // numInGroup 2
    0xf7, 0xbf, 0x85, 0x00, 0x00, 0x00, 0x00, 0x00, // price 8_765_431 -> 87654.31
    0x48, 0xe8, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, // qty 125_000 -> 0.00125000
    0xf6, 0xbf, 0x85, 0x00, 0x00, 0x00, 0x00, 0x00, // price 8_765_430 -> 87654.30
    0x40, 0x9c, 0x71, 0x02, 0x00, 0x00, 0x00, 0x00, // qty 41_000_000 -> 0.41000000
    // asks: groupSize16Encoding
    0x10, 0x00, // blockLength 16
    0x01, 0x00, // numInGroup 1
    0xf8, 0xbf, 0x85, 0x00, 0x00, 0x00, 0x00, 0x00, // price 8_765_432 -> 87654.32
    0xe0, 0x93, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, // qty 300_000 -> 0.00300000
    0x07, b'B', b'T', b'C', b'U', b'S', b'D', b'T',
];

/// `DepthDiffStreamEvent` of BTCUSDT, update ids `64_000_000_001..=006`: one bid removed, two asks set.
#[rustfmt::skip]
pub(crate) const DIFF_FRAME: [u8; 98] = [
    0x1a, 0x00, // blockLength 26
    0x13, 0x27, // templateId 10003
    0x01, 0x00, // schemaId 1
    0x00, 0x00, // version 0
    0x40, 0x82, 0x55, 0xd0, 0x85, 0x46, 0x06, 0x00, // eventTime 1_766_390_400_123_456 us
    0x01, 0x80, 0xb2, 0xe6, 0x0e, 0x00, 0x00, 0x00, // firstBookUpdateId 64_000_000_001
    0x06, 0x80, 0xb2, 0xe6, 0x0e, 0x00, 0x00, 0x00, // lastBookUpdateId 64_000_000_006
    0xfe, // priceExponent -2
    0xf8, // qtyExponent -8
    // bids: groupSize16Encoding
    0x10, 0x00, // blockLength 16
    0x01, 0x00, // numInGroup 1
    0xf7, 0xbf, 0x85, 0x00, 0x00, 0x00, 0x00, 0x00, // price 8_765_431 -> 87654.31
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // qty 0: level removed
    // asks: groupSize16Encoding
    0x10, 0x00, // blockLength 16
    0x02, 0x00, // numInGroup 2
    0xf8, 0xbf, 0x85, 0x00, 0x00, 0x00, 0x00, 0x00, // price 8_765_432 -> 87654.32
    0xe0, 0x93, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, // qty 300_000 -> 0.00300000
    0xf9, 0xbf, 0x85, 0x00, 0x00, 0x00, 0x00, 0x00, // price 8_765_433 -> 87654.33
    0x9c, 0x7f, 0x39, 0x05, 0x00, 0x00, 0x00, 0x00, // qty 87_654_300 -> 0.87654300
    0x07, b'B', b'T', b'C', b'U', b'S', b'D', b'T',
];

const FIXTURES: [&[u8]; 4] = [&TRADES_FRAME, &BBA_FRAME, &SNAPSHOT_FRAME, &DIFF_FRAME];

/// 2025-12-22T08:00:00.123456Z, the `eventTime` of every fixture.
const EVENT_US: i64 = 1_766_390_400_123_456;

fn at(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

fn instrument() -> InstrumentId {
    "binance_spot:BTCUSDT:spot".parse().unwrap()
}

fn trades(frame: &[u8]) -> TradesEvent<'_> {
    match decode(frame).unwrap() {
        SbeMessage::Trades(m) => m,
        other => panic!("not trades: {other:?}"),
    }
}

fn bba(frame: &[u8]) -> BestBidAskEvent<'_> {
    match decode(frame).unwrap() {
        SbeMessage::BestBidAsk(m) => m,
        other => panic!("not best bid/ask: {other:?}"),
    }
}

fn snapshot(frame: &[u8]) -> DepthSnapshotEvent<'_> {
    match decode(frame).unwrap() {
        SbeMessage::DepthSnapshot(m) => m,
        other => panic!("not a snapshot: {other:?}"),
    }
}

fn diff(frame: &[u8]) -> DepthDiffEvent<'_> {
    match decode(frame).unwrap() {
        SbeMessage::DepthDiff(m) => m,
        other => panic!("not a diff: {other:?}"),
    }
}

/// `frame` with `bytes` written at `pos`.
fn patch(frame: &[u8], pos: usize, bytes: &[u8]) -> Vec<u8> {
    let mut f = frame.to_vec();
    f[pos..pos + bytes.len()].copy_from_slice(bytes);
    f
}

#[test]
fn should_read_the_header() {
    let h = MessageHeader::read(&DIFF_FRAME).unwrap();
    assert_eq!(h, MessageHeader { block_length: 26, template_id: 10_003, schema_id: 1, version: 0 });
    let m = decode(&DIFF_FRAME).unwrap();
    assert_eq!((m.symbol(), m.event_time_us()), ("BTCUSDT", EVENT_US));
}

#[test]
fn should_decode_trades_and_map_them_as_the_json_trade_feed_does() {
    let t = trades(&TRADES_FRAME);
    assert_eq!(
        (t.event_time_us, t.transact_time_us, t.price_exponent, t.qty_exponent),
        (EVENT_US, 1_766_390_400_123_400, -2, -5)
    );
    assert_eq!((t.symbol, t.trades.len(), t.trades.is_empty()), ("BTCUSDT", 2, false));
    assert_eq!(t.trades.get(0), Some(RawTrade { id: 5_123_456_789, price: 8_765_432, qty: 150, is_buyer_maker: true }));
    assert_eq!(
        t.trades.get(1),
        Some(RawTrade { id: 5_123_456_790, price: 8_765_433, qty: 2_500, is_buyer_maker: false })
    );
    assert_eq!(t.trades.get(2), None);
    assert_eq!(t.trades.iter().len(), 2);
    let ts = at("2025-12-22T08:00:00.123400Z");
    let trade = |trade_id: &str, side, size, price| Trade {
        trade_id: trade_id.into(),
        venue: Venue::Binance,
        side,
        size,
        price,
        timestamp: ts,
        is_our_fill: false,
    };
    let got = t.to_trades().unwrap();
    assert_eq!(
        got,
        vec![
            trade("5123456789", Side::Sell, dec!(0.00150), dec!(87654.32)),
            trade("5123456790", Side::Buy, dec!(0.02500), dec!(87654.33)),
        ]
    );
    // Same scale as the JSON string "0.00150".
    assert_eq!(got[0].size.to_string(), "0.00150");
    let prints = t.to_prints().unwrap();
    assert_eq!((prints[0].price, prints[0].qty, prints[0].aggressor), (dec!(87654.32), dec!(0.00150), Side::Sell));
    assert_eq!((prints[1].trade_id.as_str(), prints[1].aggressor), ("5123456790", Side::Buy));
}

#[test]
fn should_decode_best_bid_ask_as_the_book_ticker_parser_emits_it() {
    let b = bba(&BBA_FRAME);
    assert_eq!(
        b,
        BestBidAskEvent {
            event_time_us: EVENT_US,
            book_update_id: 64_000_000_006,
            price_exponent: -2,
            qty_exponent: -8,
            bid_price: 8_765_431,
            bid_qty: 125_000,
            ask_price: 8_765_432,
            ask_qty: 300_000,
            symbol: "BTCUSDT",
        }
    );
    let bbo = b.to_bbo().unwrap();
    assert_eq!(
        (bbo.bid, bbo.bid_size, bbo.ask, bbo.ask_size),
        (dec!(87654.31), dec!(0.00125), dec!(87654.32), dec!(0.003))
    );
    assert_eq!(bbo.ask_size.to_string(), "0.00300000");
    assert_eq!(
        b.to_top().unwrap(),
        BookSnapshot {
            bids: vec![Level::new(dec!(87654.31), dec!(0.00125000))],
            asks: vec![Level::new(dec!(87654.32), dec!(0.00300000))],
            sequence: Some(64_000_000_006),
        }
    );
    assert_eq!(b.event_time().unwrap(), at("2025-12-22T08:00:00.123456Z"));
}

#[test]
fn should_decode_a_depth_snapshot_into_book_events() {
    let s = snapshot(&SNAPSHOT_FRAME);
    assert_eq!((s.book_update_id, s.bids.len(), s.asks.len(), s.symbol), (64_000_000_010, 2, 1, "BTCUSDT"));
    assert_eq!(s.bids.get(1), Some(RawLevel { price: 8_765_430, qty: 41_000_000 }));
    let book = s.to_book().unwrap();
    assert_eq!(
        book,
        BookSnapshot {
            bids: vec![Level::new(dec!(87654.31), dec!(0.00125)), Level::new(dec!(87654.30), dec!(0.41))],
            asks: vec![Level::new(dec!(87654.32), dec!(0.003))],
            sequence: Some(64_000_000_010),
        }
    );
    let ob = s.to_orderbook().unwrap();
    assert_eq!(
        (ob.venue, ob.sequence, ob.timestamp),
        (Venue::Binance, 64_000_000_010, at("2025-12-22T08:00:00.123456Z"))
    );
    assert_eq!((&ob.bids, &ob.asks), (&book.bids, &book.asks));
    assert_eq!(ob.best_bid().map(|l| l.price), Some(dec!(87654.31)));
}

#[test]
fn should_decode_a_depth_diff_into_the_json_diff_type() {
    let d = diff(&DIFF_FRAME);
    assert_eq!(
        (d.first_book_update_id, d.last_book_update_id, d.price_exponent, d.qty_exponent),
        (64_000_000_001, 64_000_000_006, -2, -8)
    );
    assert_eq!(d.bids.iter().collect::<Vec<_>>(), vec![RawLevel { price: 8_765_431, qty: 0 }]);
    assert_eq!(d.asks.into_iter().map(|l| l.qty).collect::<Vec<_>>(), vec![300_000, 87_654_300]);
    assert_eq!(
        d.to_depth_diff().unwrap(),
        DepthDiff {
            first: 64_000_000_001,
            last: 64_000_000_006,
            prev: 64_000_000_000,
            ts: 1_766_390_400_123,
            bids: vec![(dec!(87654.31), dec!(0))],
            asks: vec![(dec!(87654.32), dec!(0.003)), (dec!(87654.33), dec!(0.876543))],
        }
    );
}

#[test]
fn should_push_platform_events_per_frame() {
    let id = instrument();
    let local = at("2025-12-22T08:00:01Z");
    let mut out = Vec::new();
    assert_eq!(decode(&TRADES_FRAME).unwrap().push_md_events(&id, local, &mut out), Ok(2));
    assert_eq!(decode(&BBA_FRAME).unwrap().push_md_events(&id, local, &mut out), Ok(1));
    assert_eq!(decode(&SNAPSHOT_FRAME).unwrap().push_md_events(&id, local, &mut out), Ok(1));
    assert_eq!(decode(&DIFF_FRAME).unwrap().push_md_events(&id, local, &mut out), Ok(0));
    assert_eq!(out.len(), 4);
    assert!(out.iter().all(|e| e.instrument == id && e.ts_local == local));
    assert_eq!(out[0].ts_exchange, at("2025-12-22T08:00:00.123400Z"));
    assert!(matches!(&out[1].payload, MdPayload::Trade(p) if p.trade_id == "5123456790"));
    assert!(matches!(&out[2].payload, MdPayload::Book(b) if b.sequence == Some(64_000_000_006) && b.bids.len() == 1));
    assert!(matches!(&out[3].payload, MdPayload::Book(b) if b.sequence == Some(64_000_000_010) && b.bids.len() == 2));
    assert_eq!(out[3].ts_exchange, at("2025-12-22T08:00:00.123456Z"));
    // A value that does not map leaves `out` as it was.
    let bad = patch(&TRADES_FRAME, 24, &[0xe3]); // priceExponent -29
    assert!(decode(&bad).unwrap().push_md_events(&id, local, &mut out).is_err());
    assert_eq!(out.len(), 4);
}

/// The spot SBE diffs through the platform book builder, which is not changed for them.
#[test]
fn should_drive_the_unchanged_book_builder_with_spot_diffs() {
    let mut sync = DepthSync::default();
    assert_eq!(sync.on_diff(diff(&DIFF_FRAME).to_depth_diff().unwrap()), Outcome::Buffered);
    let snap = DepthSnapshot {
        last_update_id: 64_000_000_003,
        ts: 0,
        bids: vec![(dec!(87654.31), dec!(1)), (dec!(87654.30), dec!(2))],
        asks: vec![(dec!(87654.32), dec!(1))],
    };
    // 001..=006 bridges the snapshot at 003.
    assert_eq!(sync.on_snapshot(&snap), Outcome::Synced);
    let next = DepthSpec { first: 64_000_000_007, last: 64_000_000_009, ..DepthSpec::small() };
    assert_eq!(sync.on_diff(diff(&next.encode_diff(&Ext::V0)).to_depth_diff().unwrap()), Outcome::Applied);
    let book = sync.book();
    assert_eq!(book.last_update_id(), 64_000_000_009);
    assert_eq!(book.level(true, dec!(87654.31)), dec!(0), "removed by the first diff");
    assert_eq!(book.level(true, dec!(87654.30)), dec!(2));
    assert_eq!(book.level(false, dec!(87654.33)), dec!(0.876543));
    assert_eq!(book.level(false, dec!(87654.34)), dec!(0.5), "set by the second diff");
    // 011 does not follow 009.
    let gap = DepthSpec { first: 64_000_000_011, last: 64_000_000_012, ..DepthSpec::small() };
    assert!(matches!(sync.on_diff(diff(&gap.encode_diff(&Ext::V0)).to_depth_diff().unwrap()), Outcome::Gap(_)));
}

// ---------------------------------------------------------------------------------------------------------------------
// Test encoder and owned message models
// ---------------------------------------------------------------------------------------------------------------------

/// Frame writer, from the schema and independent of the decoder.
#[derive(Default)]
struct Enc(Vec<u8>);

impl Enc {
    fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }

    fn i8(&mut self, v: i8) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    fn i64(&mut self, v: i64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.0.extend_from_slice(b);
        self
    }

    /// Bytes of fields newer than version 0.
    fn pad(&mut self, n: u16) -> &mut Self {
        self.0.resize(self.0.len() + usize::from(n), 0xee);
        self
    }

    fn header(&mut self, block: u16, template: u16, version: u16) -> &mut Self {
        self.u16(block).u16(template).u16(SCHEMA_ID).u16(version)
    }

    fn levels(&mut self, levels: &[RawLevel], extra: u16) -> &mut Self {
        self.u16(LEVEL_ENTRY + extra).u16(u16::try_from(levels.len()).unwrap());
        for l in levels {
            self.i64(l.price).i64(l.qty).pad(extra);
        }
        self
    }

    fn symbol(&mut self, s: &str) -> &mut Self {
        self.u8(u8::try_from(s.len()).unwrap()).bytes(s.as_bytes())
    }

    fn done(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0)
    }
}

/// How a frame of a newer schema version may differ: longer blocks and entries, var data after `symbol`.
pub(crate) struct Ext {
    version: u16,
    root: u16,
    entry: u16,
    tail: &'static [u8],
}

impl Ext {
    pub(crate) const V0: Self = Self { version: 0, root: 0, entry: 0, tail: &[] };
    const V1: Self = Self { version: 1, root: 5, entry: 3, tail: &[3, b'n', b'e', b'w'] };
}

#[derive(Debug, Clone)]
pub(crate) struct TradesSpec {
    pub(crate) event_us: i64,
    pub(crate) transact_us: i64,
    pub(crate) pe: i8,
    pub(crate) qe: i8,
    pub(crate) trades: Vec<RawTrade>,
    pub(crate) symbol: String,
}

impl TradesSpec {
    pub(crate) fn encode(&self, x: &Ext) -> Vec<u8> {
        let mut e = Enc::default();
        e.header(TRADES_BLOCK + x.root, template::TRADES, x.version);
        e.i64(self.event_us).i64(self.transact_us).i8(self.pe).i8(self.qe).pad(x.root);
        e.u16(TRADE_ENTRY + x.entry).u32(u32::try_from(self.trades.len()).unwrap());
        for t in &self.trades {
            e.i64(t.id).i64(t.price).i64(t.qty).u8(u8::from(t.is_buyer_maker)).pad(x.entry);
        }
        e.symbol(&self.symbol).bytes(x.tail).done()
    }

    fn check(&self, m: &TradesEvent<'_>) {
        assert_eq!(
            (m.event_time_us, m.transact_time_us, m.price_exponent, m.qty_exponent),
            (self.event_us, self.transact_us, self.pe, self.qe)
        );
        assert_eq!(m.trades.iter().collect::<Vec<_>>(), self.trades);
        assert_eq!(m.symbol, self.symbol);
    }

    /// The JSON `@trade` frame of trade `i`, as the spot socket sends it (times in ms).
    pub(crate) fn json(&self, i: usize) -> String {
        let t = self.trades[i];
        let ms = self.transact_us.div_euclid(1_000);
        format!(
            r#"{{"stream":"btcusdt@trade","data":{{"e":"trade","E":{},"s":"BTCUSDT","t":{},"p":"{}","q":"{}","T":{ms},"m":{},"M":true}}}}"#,
            self.event_us.div_euclid(1_000),
            t.id,
            dec_str(t.price, self.pe),
            dec_str(t.qty, self.qe),
            t.is_buyer_maker
        )
    }
}

#[derive(Debug, Clone)]
pub(crate) struct BbaSpec {
    pub(crate) event_us: i64,
    pub(crate) update_id: i64,
    pub(crate) pe: i8,
    pub(crate) qe: i8,
    pub(crate) bid: RawLevel,
    pub(crate) ask: RawLevel,
    pub(crate) symbol: String,
}

impl BbaSpec {
    pub(crate) fn encode(&self, x: &Ext) -> Vec<u8> {
        let mut e = Enc::default();
        e.header(BEST_BID_ASK_BLOCK + x.root, template::BEST_BID_ASK, x.version);
        e.i64(self.event_us).i64(self.update_id).i8(self.pe).i8(self.qe);
        e.i64(self.bid.price).i64(self.bid.qty).i64(self.ask.price).i64(self.ask.qty).pad(x.root);
        e.symbol(&self.symbol).bytes(x.tail).done()
    }

    fn check(&self, m: &BestBidAskEvent<'_>) {
        assert_eq!(
            (m.event_time_us, m.book_update_id, m.price_exponent, m.qty_exponent),
            (self.event_us, self.update_id, self.pe, self.qe)
        );
        assert_eq!(
            (m.bid_price, m.bid_qty, m.ask_price, m.ask_qty),
            (self.bid.price, self.bid.qty, self.ask.price, self.ask.qty)
        );
        assert_eq!(m.symbol, self.symbol);
    }

    /// The JSON `bookTicker` frame.
    pub(crate) fn json(&self) -> String {
        format!(
            r#"{{"u":{},"s":"BTCUSDT","b":"{}","B":"{}","a":"{}","A":"{}"}}"#,
            self.update_id,
            dec_str(self.bid.price, self.pe),
            dec_str(self.bid.qty, self.qe),
            dec_str(self.ask.price, self.pe),
            dec_str(self.ask.qty, self.qe)
        )
    }
}

/// A diff (`first..=last`) or a snapshot (`first` is its `bookUpdateId`).
#[derive(Debug, Clone)]
pub(crate) struct DepthSpec {
    pub(crate) event_us: i64,
    pub(crate) first: i64,
    pub(crate) last: i64,
    pub(crate) pe: i8,
    pub(crate) qe: i8,
    pub(crate) bids: Vec<RawLevel>,
    pub(crate) asks: Vec<RawLevel>,
    pub(crate) symbol: String,
}

impl DepthSpec {
    /// One bid and one ask near the fixtures' prices.
    pub(crate) fn small() -> Self {
        Self {
            event_us: EVENT_US,
            first: 1,
            last: 1,
            pe: -2,
            qe: -8,
            bids: vec![RawLevel { price: 8_765_429, qty: 0 }],
            asks: vec![RawLevel { price: 8_765_434, qty: 50_000_000 }],
            symbol: "BTCUSDT".into(),
        }
    }

    pub(crate) fn encode_diff(&self, x: &Ext) -> Vec<u8> {
        let mut e = Enc::default();
        e.header(DEPTH_DIFF_BLOCK + x.root, template::DEPTH_DIFF, x.version);
        e.i64(self.event_us).i64(self.first).i64(self.last).i8(self.pe).i8(self.qe).pad(x.root);
        e.levels(&self.bids, x.entry).levels(&self.asks, x.entry).symbol(&self.symbol).bytes(x.tail).done()
    }

    fn encode_snapshot(&self, x: &Ext) -> Vec<u8> {
        let mut e = Enc::default();
        e.header(DEPTH_SNAPSHOT_BLOCK + x.root, template::DEPTH_SNAPSHOT, x.version);
        e.i64(self.event_us).i64(self.first).i8(self.pe).i8(self.qe).pad(x.root);
        e.levels(&self.bids, x.entry).levels(&self.asks, x.entry).symbol(&self.symbol).bytes(x.tail).done()
    }

    fn check_diff(&self, m: &DepthDiffEvent<'_>) {
        assert_eq!(
            (m.event_time_us, m.first_book_update_id, m.last_book_update_id),
            (self.event_us, self.first, self.last)
        );
        assert_eq!((m.price_exponent, m.qty_exponent, m.symbol), (self.pe, self.qe, self.symbol.as_str()));
        assert_eq!(
            (m.bids.iter().collect::<Vec<_>>(), m.asks.iter().collect::<Vec<_>>()),
            (self.bids.clone(), self.asks.clone())
        );
    }

    fn check_snapshot(&self, m: &DepthSnapshotEvent<'_>) {
        assert_eq!(
            (m.event_time_us, m.book_update_id, m.price_exponent, m.qty_exponent),
            (self.event_us, self.first, self.pe, self.qe)
        );
        assert_eq!(m.symbol, self.symbol);
        assert_eq!(
            (m.bids.iter().collect::<Vec<_>>(), m.asks.iter().collect::<Vec<_>>()),
            (self.bids.clone(), self.asks.clone())
        );
    }

    fn json_levels(&self, levels: &[RawLevel]) -> String {
        let pairs: Vec<String> = levels
            .iter()
            .map(|l| format!(r#"["{}","{}"]"#, dec_str(l.price, self.pe), dec_str(l.qty, self.qe)))
            .collect();
        format!("[{}]", pairs.join(","))
    }

    /// The same diff in the JSON shape `binance_depth::parse_diff` reads (`pu` = `U - 1`, times in ms).
    fn usdm_json(&self) -> String {
        let ms = self.event_us.div_euclid(1_000);
        format!(
            r#"{{"stream":"btcusdt@depth","data":{{"e":"depthUpdate","E":{ms},"T":{ms},"s":"BTCUSDT","U":{},"u":{},"pu":{},"b":{},"a":{}}}}}"#,
            self.first,
            self.last,
            self.first - 1,
            self.json_levels(&self.bids),
            self.json_levels(&self.asks)
        )
    }

    /// The same diff as the spot `depth@100ms` socket sends it.
    pub(crate) fn spot_json(&self) -> String {
        format!(
            r#"{{"stream":"btcusdt@depth@100ms","data":{{"e":"depthUpdate","E":{},"s":"BTCUSDT","U":{},"u":{},"b":{},"a":{}}}}}"#,
            self.event_us.div_euclid(1_000),
            self.first,
            self.last,
            self.json_levels(&self.bids),
            self.json_levels(&self.asks)
        )
    }
}

/// `m * 10^e` written as the JSON feeds write a decimal string.
fn dec_str(m: i64, e: i8) -> String {
    let sign = if m < 0 { "-" } else { "" };
    let digits = m.unsigned_abs().to_string();
    let scale = usize::from(e.unsigned_abs());
    if e >= 0 {
        return format!("{sign}{digits}{}", "0".repeat(scale));
    }
    let padded = format!("{digits:0>width$}", width = scale + 1);
    let (int, frac) = padded.split_at(padded.len() - scale);
    format!("{sign}{int}.{frac}")
}

fn fixture_specs() -> (TradesSpec, BbaSpec, DepthSpec, DepthSpec) {
    let symbol = String::from("BTCUSDT");
    let trades = TradesSpec {
        event_us: EVENT_US,
        transact_us: 1_766_390_400_123_400,
        pe: -2,
        qe: -5,
        trades: vec![
            RawTrade { id: 5_123_456_789, price: 8_765_432, qty: 150, is_buyer_maker: true },
            RawTrade { id: 5_123_456_790, price: 8_765_433, qty: 2_500, is_buyer_maker: false },
        ],
        symbol: symbol.clone(),
    };
    let bba = BbaSpec {
        event_us: EVENT_US,
        update_id: 64_000_000_006,
        pe: -2,
        qe: -8,
        bid: RawLevel { price: 8_765_431, qty: 125_000 },
        ask: RawLevel { price: 8_765_432, qty: 300_000 },
        symbol: symbol.clone(),
    };
    let snap = DepthSpec {
        event_us: EVENT_US,
        first: 64_000_000_010,
        last: 64_000_000_010,
        pe: -2,
        qe: -8,
        bids: vec![RawLevel { price: 8_765_431, qty: 125_000 }, RawLevel { price: 8_765_430, qty: 41_000_000 }],
        asks: vec![RawLevel { price: 8_765_432, qty: 300_000 }],
        symbol: symbol.clone(),
    };
    let diff = DepthSpec {
        event_us: EVENT_US,
        first: 64_000_000_001,
        last: 64_000_000_006,
        pe: -2,
        qe: -8,
        bids: vec![RawLevel { price: 8_765_431, qty: 0 }],
        asks: vec![RawLevel { price: 8_765_432, qty: 300_000 }, RawLevel { price: 8_765_433, qty: 87_654_300 }],
        symbol,
    };
    (trades, bba, snap, diff)
}

#[test]
fn should_encode_the_hand_built_frames_byte_for_byte() {
    let (t, b, s, d) = fixture_specs();
    assert_eq!(t.encode(&Ext::V0), TRADES_FRAME);
    assert_eq!(b.encode(&Ext::V0), BBA_FRAME);
    assert_eq!(s.encode_snapshot(&Ext::V0), SNAPSHOT_FRAME);
    assert_eq!(d.encode_diff(&Ext::V0), DIFF_FRAME);
}

#[test]
fn should_read_newer_versions_with_longer_blocks_and_extra_var_data() {
    let (t, b, s, d) = fixture_specs();
    t.check(&trades(&t.encode(&Ext::V1)));
    b.check(&bba(&b.encode(&Ext::V1)));
    s.check_snapshot(&snapshot(&s.encode_snapshot(&Ext::V1)));
    d.check_diff(&diff(&d.encode_diff(&Ext::V1)));
    assert_eq!(diff(&d.encode_diff(&Ext::V1)).to_depth_diff(), diff(&DIFF_FRAME).to_depth_diff());
}

// ---------------------------------------------------------------------------------------------------------------------
// Round trips of random messages, and equality with the JSON parsers
// ---------------------------------------------------------------------------------------------------------------------

/// xorshift64: deterministic, no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// In `lo..=hi`; the span must fit `u64`.
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        let span = hi.abs_diff(lo) + 1;
        lo.wrapping_add_unsigned(self.next() % span)
    }

    fn coin(&mut self) -> bool {
        self.next() & 1 == 1
    }

    /// The venue's range of exponents, and a few positive ones.
    fn exponent(&mut self) -> i8 {
        self.range(-18, 4) as i8
    }

    fn mantissa(&mut self) -> i64 {
        match self.below(4) {
            0 => self.range(-1_000, 1_000),
            1 => self.range(0, 10_000_000_000),
            2 => self.next() as i64,
            _ => self.range(1, 99_999_999),
        }
    }

    fn time_us(&mut self) -> i64 {
        self.range(0, 4_102_444_800_000_000)
    }

    fn update_id(&mut self) -> i64 {
        self.range(1, i64::MAX / 2)
    }

    fn symbol(&mut self) -> String {
        const PARTS: [&str; 12] = ["BTC", "ETH", "USDT", "USDC", "A", "Z", "1", "0", "币", "安", "Ä", "é"];
        let n = 1 + self.below(8);
        (0..n).map(|_| PARTS[self.below(PARTS.len())]).collect()
    }

    fn levels(&mut self, max: usize) -> Vec<RawLevel> {
        let n = self.below(max + 1);
        (0..n).map(|_| RawLevel { price: self.mantissa(), qty: self.mantissa() }).collect()
    }

    fn trades(&mut self) -> TradesSpec {
        let n = self.below(9);
        let trades = (0..n)
            .map(|_| RawTrade {
                id: self.range(0, i64::MAX),
                price: self.mantissa(),
                qty: self.mantissa(),
                is_buyer_maker: self.coin(),
            })
            .collect();
        let event_us = self.time_us();
        TradesSpec {
            event_us,
            transact_us: event_us - self.range(0, 1_000),
            pe: self.exponent(),
            qe: self.exponent(),
            trades,
            symbol: self.symbol(),
        }
    }

    fn bba(&mut self) -> BbaSpec {
        BbaSpec {
            event_us: self.time_us(),
            update_id: self.update_id(),
            pe: self.exponent(),
            qe: self.exponent(),
            bid: RawLevel { price: self.mantissa(), qty: self.mantissa() },
            ask: RawLevel { price: self.mantissa(), qty: self.mantissa() },
            symbol: self.symbol(),
        }
    }

    fn depth(&mut self) -> DepthSpec {
        let first = self.update_id();
        DepthSpec {
            event_us: self.time_us(),
            first,
            last: first + self.range(0, 1_000),
            pe: self.exponent(),
            qe: self.exponent(),
            bids: self.levels(40),
            asks: self.levels(40),
            symbol: self.symbol(),
        }
    }
}

const ROUNDS: usize = 2_000;

#[test]
fn should_round_trip_random_messages() {
    let mut rng = Rng(0x5be0_c0de_0001);
    for _ in 0..ROUNDS {
        let t = rng.trades();
        t.check(&trades(&t.encode(&Ext::V0)));
        t.check(&trades(&t.encode(&Ext::V1)));
        let b = rng.bba();
        b.check(&bba(&b.encode(&Ext::V0)));
        let d = rng.depth();
        d.check_diff(&diff(&d.encode_diff(&Ext::V0)));
        d.check_diff(&diff(&d.encode_diff(&Ext::V1)));
        d.check_snapshot(&snapshot(&d.encode_snapshot(&Ext::V0)));
    }
}

#[test]
fn should_make_the_same_decimal_as_the_json_string() {
    let mut rng = Rng(0x5be0_c0de_0002);
    for _ in 0..20 * ROUNDS {
        let (m, e) = (rng.mantissa(), rng.exponent());
        let text = dec_str(m, e);
        let json = Decimal::from_str(&text).unwrap();
        let sbe = decimal(m, e).unwrap();
        assert_eq!((sbe, sbe.scale()), (json, json.scale()), "{m}e{e} = {text}");
    }
    assert_eq!(decimal(297_840, -2).unwrap().to_string(), "2978.40");
    assert_eq!(decimal(25, 3), Ok(dec!(25000)));
    assert_eq!(decimal(-7, 0), Ok(dec!(-7)));
    assert_eq!(decimal(i64::MIN, -28).unwrap(), Decimal::from_str("-0.0000000009223372036854775808").unwrap());
}

#[test]
fn should_map_like_the_json_parsers_on_the_same_data() {
    let mut rng = Rng(0x5be0_c0de_0003);
    for _ in 0..ROUNDS {
        let d = rng.depth();
        let sbe = diff(&d.encode_diff(&Ext::V0)).to_depth_diff().unwrap();
        assert_eq!(parse_diff(&d.usdm_json()), Some(sbe.clone()), "platform JSON parser");
        let (first, last, bids, asks) = json::legacy_depth(&d.spot_json());
        assert_eq!((first, last, bids, asks), (sbe.first, sbe.last, sbe.bids, sbe.asks), "legacy spot JSON parser");

        let t = rng.trades();
        let got = trades(&t.encode(&Ext::V0)).to_trades().unwrap();
        for (i, sbe) in got.iter().enumerate() {
            let json = json::legacy_trade(&t.json(i));
            assert_eq!(
                (&json.trade_id, json.side, json.size, json.price),
                (&sbe.trade_id, sbe.side, sbe.size, sbe.price)
            );
            // JSON times are ms, SBE times us.
            assert_eq!(json.timestamp.timestamp_millis(), sbe.timestamp.timestamp_millis());
        }

        let b = rng.bba();
        assert_eq!(json::book_ticker(&b.json()), bba(&b.encode(&Ext::V0)).to_top().unwrap(), "bookTicker parser");
    }
}

/// The JSON parse of the current feeds, for comparison: `market_data::binance` (an envelope with the payload as a JSON
/// value, then the payload; level prices stay strings until the book parses them) and the `bookTicker` parser of
/// `legacy_spot`. Copies, because both are private to their feeds.
mod json {
    use rust_decimal::Decimal;
    use serde::Deserialize;
    use shared_core::market::BookSnapshot;
    use shared_core::types::{Level, Side, Trade, Venue};

    #[derive(Deserialize)]
    struct CombinedEnvelope {
        #[allow(dead_code)] // read by serde only, as in the feed
        stream: String,
        data: serde_json::Value,
    }

    #[derive(Deserialize)]
    struct RawTrade {
        #[serde(rename = "t")]
        trade_id: u64,
        #[serde(rename = "p")]
        price: Decimal,
        #[serde(rename = "q")]
        qty: Decimal,
        #[serde(rename = "T")]
        trade_time: i64,
        #[serde(rename = "m")]
        is_buyer_maker: bool,
    }

    #[derive(Deserialize)]
    struct RawDiffDepth {
        #[serde(rename = "U")]
        first_update_id: u64,
        #[serde(rename = "u")]
        final_update_id: u64,
        #[serde(rename = "b")]
        bids: Vec<[String; 2]>,
        #[serde(rename = "a")]
        asks: Vec<[String; 2]>,
    }

    #[derive(Deserialize)]
    struct RawTicker {
        u: u64,
        #[serde(rename = "b")]
        bid: Decimal,
        #[serde(rename = "B")]
        bid_size: Decimal,
        #[serde(rename = "a")]
        ask: Decimal,
        #[serde(rename = "A")]
        ask_size: Decimal,
    }

    pub fn legacy_trade(text: &str) -> Trade {
        let envelope: CombinedEnvelope = serde_json::from_str(text).unwrap();
        let raw: RawTrade = serde_json::from_value(envelope.data).unwrap();
        Trade {
            trade_id: raw.trade_id.to_string(),
            venue: Venue::Binance,
            side: if raw.is_buyer_maker { Side::Sell } else { Side::Buy },
            size: raw.qty,
            price: raw.price,
            timestamp: chrono::DateTime::from_timestamp_millis(raw.trade_time).unwrap_or_else(chrono::Utc::now),
            is_our_fill: false,
        }
    }

    type Pairs = Vec<(Decimal, Decimal)>;

    /// `(U, u, bids, asks)` with the levels parsed as the book's `apply_level` parses them.
    pub fn legacy_depth(text: &str) -> (u64, u64, Pairs, Pairs) {
        let envelope: CombinedEnvelope = serde_json::from_str(text).unwrap();
        let raw: RawDiffDepth = serde_json::from_value(envelope.data).unwrap();
        let parse = |side: &[[String; 2]]| -> Pairs {
            side.iter().filter_map(|[p, q]| Some((p.parse::<Decimal>().ok()?, q.parse::<Decimal>().ok()?))).collect()
        };
        (raw.first_update_id, raw.final_update_id, parse(&raw.bids), parse(&raw.asks))
    }

    pub fn book_ticker(text: &str) -> BookSnapshot {
        let t: RawTicker = serde_json::from_str(text).unwrap();
        BookSnapshot {
            bids: vec![Level::new(t.bid, t.bid_size)],
            asks: vec![Level::new(t.ask, t.ask_size)],
            sequence: Some(t.u),
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Malformed frames
// ---------------------------------------------------------------------------------------------------------------------

#[test]
fn should_reject_every_truncation() {
    for f in FIXTURES {
        assert!(decode(f).is_ok());
        for n in 0..f.len() {
            assert!(decode(&f[..n]).is_err(), "{n} of {} bytes", f.len());
        }
    }
    assert!(matches!(decode(&TRADES_FRAME[..7]), Err(SbeError::Truncated { what: "message header", .. })));
    assert!(matches!(decode(&BBA_FRAME[..20]), Err(SbeError::Truncated { what: "BestBidAskStreamEvent", .. })));
    assert!(matches!(decode(&BBA_FRAME[..58]), Err(SbeError::Truncated { what: "symbol length", .. })));
    assert!(matches!(decode(&BBA_FRAME[..60]), Err(SbeError::Truncated { what: "symbol", need: 66, have: 60 })));
}

#[test]
fn should_reject_unknown_schema_and_template_ids() {
    assert_eq!(
        decode(&patch(&TRADES_FRAME, 2, &9_999u16.to_le_bytes())).unwrap_err(),
        SbeError::UnknownTemplate(9_999)
    );
    assert_eq!(
        decode(&patch(&TRADES_FRAME, 2, &10_004u16.to_le_bytes())).unwrap_err(),
        SbeError::UnknownTemplate(10_004)
    );
    assert_eq!(decode(&patch(&TRADES_FRAME, 4, &2u16.to_le_bytes())).unwrap_err(), SbeError::SchemaId(2));
    assert_eq!(decode(&patch(&DIFF_FRAME, 4, &0u16.to_le_bytes())).unwrap_err(), SbeError::SchemaId(0));
}

#[test]
fn should_reject_groups_longer_than_the_frame() {
    for count in [3, 1_000_000, 2_147_483_647, 0x8000_0000, u32::MAX] {
        let f = patch(&TRADES_FRAME, 28, &u32::to_le_bytes(count));
        assert!(
            matches!(decode(&f), Err(SbeError::GroupOverflow { what: "trades", count: c, block: 25, .. }) if c == count),
            "{count}"
        );
    }
    let f = patch(&DIFF_FRAME, 36, &u16::MAX.to_le_bytes());
    assert!(matches!(decode(&f), Err(SbeError::GroupOverflow { what: "bids", count: 65_535, block: 16, left: 60 })));
    let f = patch(&DIFF_FRAME, 56, &3u16.to_le_bytes());
    assert!(matches!(decode(&f), Err(SbeError::GroupOverflow { what: "asks", count: 3, left: 40, .. })));
    // A huge entry length with a count that would fit an empty group.
    let f = patch(&SNAPSHOT_FRAME, 26, &u16::MAX.to_le_bytes());
    assert!(matches!(decode(&f), Err(SbeError::GroupOverflow { what: "bids", block: 65_535, .. })));
}

#[test]
fn should_reject_blocks_shorter_than_their_fields() {
    let cases: [(&[u8], u16, &str); 4] = [
        (&TRADES_FRAME, 17, "TradesStreamEvent"),
        (&BBA_FRAME, 49, "BestBidAskStreamEvent"),
        (&SNAPSHOT_FRAME, 17, "DepthSnapshotStreamEvent"),
        (&DIFF_FRAME, 25, "DepthDiffStreamEvent"),
    ];
    for (frame, short, name) in cases {
        for got in [0, short] {
            let f = patch(frame, 0, &got.to_le_bytes());
            assert_eq!(decode(&f).unwrap_err(), SbeError::BlockLength { what: name, got, min: short + 1 });
        }
    }
    for got in [0, 24] {
        let f = patch(&TRADES_FRAME, 26, &u16::to_le_bytes(got));
        assert_eq!(decode(&f).unwrap_err(), SbeError::BlockLength { what: "trades", got, min: 25 });
    }
    let f = patch(&DIFF_FRAME, 54, &15u16.to_le_bytes());
    assert_eq!(decode(&f).unwrap_err(), SbeError::BlockLength { what: "asks", got: 15, min: 16 });
}

#[test]
fn should_reject_bad_enum_bytes_and_bad_utf8() {
    for (pos, value) in [(56, 2), (56, 255), (81, 2)] {
        assert_eq!(
            decode(&patch(&TRADES_FRAME, pos, &[value])).unwrap_err(),
            SbeError::Enum { field: "isBuyerMaker", value }
        );
    }
    assert_eq!(decode(&patch(&BBA_FRAME, 59, &[0xff])).unwrap_err(), SbeError::Utf8);
    assert_eq!(decode(&patch(&DIFF_FRAME, 91, &[0xc3, 0x28])).unwrap_err(), SbeError::Utf8);
    // An empty symbol is well formed.
    let mut f = BBA_FRAME[..58].to_vec();
    f.push(0);
    assert_eq!(bba(&f).symbol, "");
}

#[test]
fn should_reject_trailing_bytes_of_a_version_0_frame_only() {
    for f in FIXTURES {
        let mut longer = f.to_vec();
        longer.push(0);
        assert_eq!(decode(&longer).unwrap_err(), SbeError::Trailing(1));
        let newer = patch(&longer, 6, &1u16.to_le_bytes());
        assert!(decode(&newer).is_ok());
    }
}

#[test]
fn should_reject_values_that_do_not_map() {
    for (m, e) in [(1, -29), (1, i8::MIN), (1, 29), (i64::MAX, 10), (2, 38), (1, 39), (1, i8::MAX)] {
        assert_eq!(decimal(m, e), Err(SbeError::Decimal { mantissa: m, exponent: e }), "{m}e{e}");
    }
    assert_eq!(decimal(1, 28), Ok(Decimal::from_str("10000000000000000000000000000").unwrap()));
    assert_eq!(decimal(i64::MAX, 9).unwrap().to_string(), "9223372036854775807000000000");
    let b = patch(&BBA_FRAME, 16, &(-1i64).to_le_bytes());
    assert_eq!(bba(&b).to_top(), Err(SbeError::Range { field: "bookUpdateId", value: -1 }));
    let t = patch(&TRADES_FRAME, 16, &i64::MAX.to_le_bytes());
    assert_eq!(trades(&t).to_trades(), Err(SbeError::Range { field: "transactTime", value: i64::MAX }));
    assert!(trades(&t).to_prints().is_ok(), "prints carry no time");
    let d = patch(&DIFF_FRAME, 16, &0i64.to_le_bytes());
    assert_eq!(diff(&d).to_depth_diff(), Err(SbeError::Range { field: "firstBookUpdateId", value: 0 }));
    let d = patch(&DIFF_FRAME, 16, &64_000_000_007i64.to_le_bytes());
    assert_eq!(diff(&d).to_depth_diff(), Err(SbeError::Range { field: "lastBookUpdateId", value: 64_000_000_006 }));
    let s = patch(&SNAPSHOT_FRAME, 8, &i64::MIN.to_le_bytes());
    assert_eq!(snapshot(&s).to_orderbook(), Err(SbeError::Range { field: "eventTime", value: i64::MIN }));
}

/// Calls every mapping of a decoded frame; results are not checked, only that nothing panics.
fn exercise(m: &SbeMessage<'_>) {
    let mut out = Vec::new();
    let _ = m.push_md_events(&instrument(), DateTime::UNIX_EPOCH, &mut out);
    match m {
        SbeMessage::Trades(t) => {
            let _ = (t.to_trades(), t.to_prints(), t.trades.iter().count(), t.trades.get(usize::MAX));
        }
        SbeMessage::BestBidAsk(b) => {
            let _ = (b.to_bbo(), b.to_top(), b.event_time());
        }
        SbeMessage::DepthSnapshot(s) => {
            let _ = (s.to_book(), s.to_orderbook(), s.bids.get(usize::MAX / 8), s.asks.iter().count());
        }
        SbeMessage::DepthDiff(d) => {
            let _ = (d.to_depth_diff(), d.bids.iter().count(), d.asks.get(usize::MAX));
        }
    }
}

#[test]
fn should_never_panic_on_random_mutations() {
    let mut rng = Rng(0x5be0_c0de_0004);
    let mut seeds: Vec<Vec<u8>> = FIXTURES.iter().map(|f| f.to_vec()).collect();
    for _ in 0..8 {
        seeds.push(rng.trades().encode(&Ext::V0));
        seeds.push(rng.bba().encode(&Ext::V1));
        seeds.push(rng.depth().encode_diff(&Ext::V0));
        seeds.push(rng.depth().encode_snapshot(&Ext::V1));
    }
    let (mut ok, mut bad) = (0, 0);
    for _ in 0..50_000 {
        let mut f = seeds[rng.below(seeds.len())].clone();
        match rng.below(5) {
            0 => {
                for _ in 0..=rng.below(4) {
                    let i = rng.below(f.len());
                    f[i] ^= 1 << rng.below(8);
                }
            }
            1 => f.truncate(rng.below(f.len())),
            2 => f.extend((0..=rng.below(16)).map(|_| rng.next() as u8)),
            3 => {
                // A random u16 over a length or a count.
                let i = rng.below(f.len() - 1);
                f[i..i + 2].copy_from_slice(&(rng.next() as u16).to_le_bytes());
            }
            _ => {
                // A valid header in front of random bytes.
                let body: Vec<u8> = (0..rng.below(200)).map(|_| rng.next() as u8).collect();
                f.truncate(HEADER_LEN);
                f.extend(body);
            }
        }
        match decode(&f) {
            Ok(m) => {
                ok += 1;
                exercise(&m);
            }
            Err(_) => bad += 1,
        }
    }
    assert!(ok > 1_000 && bad > 1_000, "ok {ok}, bad {bad}");
}

// ---------------------------------------------------------------------------------------------------------------------
// Schema drift
// ---------------------------------------------------------------------------------------------------------------------

/// Value of ` key="..."` in one XML tag line.
fn attr<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!(" {key}=\"");
    let rest = &line[line.find(&pat)? + pat.len()..];
    rest.split('"').next()
}

/// Bytes of a field type of the schema.
fn type_size(ty: &str) -> u16 {
    match ty {
        "utcTimestampUs" | "updateId" | "tradeId" | "mantissa64" => 8,
        "exponent8" | "boolEnum" => 1,
        other => panic!("type {other} is new: teach the decoder and this test"),
    }
}

/// One message as the schema states it: id, root field names in order, root bytes, groups (name, dimension, bytes).
struct Layout<'a> {
    id: u16,
    root_fields: Vec<&'a str>,
    root: u16,
    groups: Vec<(&'a str, &'a str, u16)>,
}

fn layout<'a>(xml: &'a str, name: &str) -> Layout<'a> {
    let head = format!("<sbe:message name=\"{name}\"");
    let body = &xml[xml.find(&head).unwrap_or_else(|| panic!("{name} not in the schema"))..];
    let body = &body[..body.find("</sbe:message>").unwrap()];
    let mut lines = body.lines().map(str::trim);
    let id = attr(lines.next().unwrap(), "id").unwrap().parse().unwrap();
    let mut out = Layout { id, root_fields: Vec::new(), root: 0, groups: Vec::new() };
    let mut open: Option<(&str, &str, u16)> = None;
    for line in lines {
        if line.starts_with("<group") {
            open = Some((attr(line, "name").unwrap(), attr(line, "dimensionType").unwrap_or("groupSizeEncoding"), 0));
        } else if line.starts_with("</group>") {
            out.groups.push(open.take().unwrap());
        } else if line.starts_with("<field") && attr(line, "presence") != Some("constant") {
            let size = type_size(attr(line, "type").unwrap());
            if let Some(g) = open.as_mut() {
                g.2 += size;
            } else {
                out.root_fields.push(attr(line, "name").unwrap());
                out.root += size;
            }
        }
    }
    out
}

/// Message name, template id, root field names, root bytes, groups (name, dimension, entry bytes).
type Expected<'a> = (&'a str, u16, &'a [&'a str], u16, &'a [(&'a str, &'a str, u16)]);

#[test]
fn should_match_the_vendored_schema() {
    let xml = include_str!("stream_1_0.xml");
    let schema = &xml[xml.find("<sbe:messageSchema").unwrap()..];
    let schema = &schema[..schema.find('>').unwrap()];
    assert_eq!(attr(schema, "id"), Some("1"));
    assert_eq!(attr(schema, "version"), Some("0"));
    assert_eq!(attr(schema, "byteOrder"), Some("littleEndian"));
    let compact: String = xml.split_whitespace().collect::<Vec<_>>().join(" ");
    for composite in [
        r#"<composite name="messageHeader" description="Template ID and length of message root"> <type name="blockLength" primitiveType="uint16"/> <type name="templateId" primitiveType="uint16"/> <type name="schemaId" primitiveType="uint16"/> <type name="version" primitiveType="uint16"/> </composite>"#,
        r#"<type name="blockLength" primitiveType="uint16"/> <type name="numInGroup" primitiveType="uint32" maxValue="2147483647"/>"#,
        r#"<composite name="groupSize16Encoding" description="Repeating group dimensions."> <type name="blockLength" primitiveType="uint16"/> <type name="numInGroup" primitiveType="uint16"/>"#,
        r#"<type name="length" primitiveType="uint8"/> <type name="varData" length="0" primitiveType="uint8" characterEncoding="UTF-8"/>"#,
        r#"<validValue name="False">0</validValue> <validValue name="True">1</validValue>"#,
    ] {
        assert!(compact.contains(composite), "schema changed: {composite}");
    }
    assert_eq!(xml.matches("<sbe:message ").count(), 4, "a message was added or removed");
    let levels = [("bids", "groupSize16Encoding", LEVEL_ENTRY), ("asks", "groupSize16Encoding", LEVEL_ENTRY)];
    let expected: [Expected<'_>; 4] = [
        (
            "TradesStreamEvent",
            template::TRADES,
            &["eventTime", "transactTime", "priceExponent", "qtyExponent"],
            TRADES_BLOCK,
            &[("trades", "groupSizeEncoding", TRADE_ENTRY)],
        ),
        (
            "BestBidAskStreamEvent",
            template::BEST_BID_ASK,
            &["eventTime", "bookUpdateId", "priceExponent", "qtyExponent", "bidPrice", "bidQty", "askPrice", "askQty"],
            BEST_BID_ASK_BLOCK,
            &[],
        ),
        (
            "DepthSnapshotStreamEvent",
            template::DEPTH_SNAPSHOT,
            &["eventTime", "bookUpdateId", "priceExponent", "qtyExponent"],
            DEPTH_SNAPSHOT_BLOCK,
            &levels,
        ),
        (
            "DepthDiffStreamEvent",
            template::DEPTH_DIFF,
            &["eventTime", "firstBookUpdateId", "lastBookUpdateId", "priceExponent", "qtyExponent"],
            DEPTH_DIFF_BLOCK,
            &levels,
        ),
    ];
    for (name, id, fields, block, groups) in expected {
        let l = layout(xml, name);
        assert_eq!((l.id, l.root_fields.as_slice(), l.root), (id, fields, block), "{name}");
        assert_eq!(l.groups, groups, "{name}");
    }
    // Group entry fields in order: trade id, price, qty, isBuyerMaker; levels price, qty.
    assert!(compact.contains(
        r#"<group id="100" name="trades"> <field id="1" name="id" type="tradeId"/> <field id="2" name="price""#
    ));
    assert!(compact.contains(r#"name="qty" type="mantissa64" mbx:exponent="qtyExponent"/> <field id="4" name="isBuyerMaker" type="boolEnum"/>"#));
    assert_eq!(compact.matches(r#"<field id="1" name="price" type="mantissa64" mbx:exponent="priceExponent"/> <field id="2" name="qty""#).count(), 4);
    assert_eq!(compact.matches(r#"<data id="200" name="symbol" type="varString8"/> </sbe:message>"#).count(), 4);
}

// ---------------------------------------------------------------------------------------------------------------------
// Micro-bench
// ---------------------------------------------------------------------------------------------------------------------

/// Per-call ns at p50, p90, p99 of `calls` single calls after a warm-up.
fn time<T>(calls: usize, mut f: impl FnMut() -> T) -> [u64; 3] {
    for _ in 0..calls / 10 {
        std::hint::black_box(f());
    }
    let mut ns = Vec::with_capacity(calls);
    for _ in 0..calls {
        let t = Instant::now();
        std::hint::black_box(f());
        ns.push(t.elapsed().as_nanos() as u64);
    }
    ns.sort_unstable();
    [0.5, 0.9, 0.99].map(|q| ns[((calls - 1) as f64 * q) as usize])
}

/// An ETH-like diff: `n` changed levels per side, 0.01 ticks around 2000, sizes to 4 decimals.
fn eth_depth(n: i64) -> DepthSpec {
    let level = |price: i64, i: i64| RawLevel { price, qty: if i % 7 == 0 { 0 } else { 1_000 + 137 * i } };
    DepthSpec {
        event_us: EVENT_US,
        first: 64_000_000_001,
        last: 64_000_000_001 + n,
        pe: -2,
        qe: -4,
        bids: (0..n).map(|i| level(200_000 - i, i)).collect(),
        asks: (0..n).map(|i| level(200_001 + i, i)).collect(),
        symbol: "ETHUSDC".into(),
    }
}

#[test]
#[ignore = "micro-bench: cargo test --release -p bot_core --features sbe --lib binance_sbe -- --ignored --nocapture"]
fn bench_sbe_vs_json() {
    const CALLS: usize = 100_000;
    let mut rows: Vec<(String, [u64; 3])> = vec![("control/clock".into(), time(CALLS, || ()))];
    for n in [20, 100] {
        let d = eth_depth(n);
        let (frame, spot, usdm) = (d.encode_diff(&Ext::V0), d.spot_json(), d.usdm_json());
        assert_eq!(parse_diff(&usdm), Some(diff(&frame).to_depth_diff().unwrap()));
        rows.push((format!("json/spot_depth_{n} (legacy two-step)"), time(CALLS, || json::legacy_depth(&spot))));
        rows.push((format!("json/platform_depth_{n} (parse_diff)"), time(CALLS, || parse_diff(&usdm))));
        rows.push((
            format!("sbe/depth_{n} decode only"),
            time(CALLS, || match decode(&frame) {
                Ok(SbeMessage::DepthDiff(m)) => {
                    m.bids.iter().chain(m.asks.iter()).map(|l| l.price ^ l.qty).sum::<i64>()
                }
                _ => 0,
            }),
        ));
        rows.push((format!("sbe/depth_{n} -> DepthDiff"), time(CALLS, || diff(&frame).to_depth_diff())));
    }
    let (t, b, _, _) = fixture_specs();
    let t = TradesSpec { trades: t.trades[..1].to_vec(), ..t };
    let (trade_frame, trade_json) = (t.encode(&Ext::V0), t.json(0));
    rows.push(("json/spot_trade -> Trade".into(), time(CALLS, || json::legacy_trade(&trade_json))));
    rows.push(("sbe/trade -> Trade".into(), time(CALLS, || trades(&trade_frame).to_trades())));
    let (bba_frame, bba_json) = (b.encode(&Ext::V0), b.json());
    rows.push(("json/bookTicker -> top".into(), time(CALLS, || json::book_ticker(&bba_json))));
    rows.push(("sbe/bestBidAsk -> top".into(), time(CALLS, || bba(&bba_frame).to_top())));
    println!("{:<44} {:>8} {:>8} {:>8}   ({CALLS} single calls each)", "case", "p50 ns", "p90 ns", "p99 ns");
    for (name, [p50, p90, p99]) in &rows {
        println!("{name:<44} {p50:>8} {p90:>8} {p99:>8}");
    }
}
