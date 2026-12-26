//! Zero-copy decoder of the four messages of the vendored schema `stream_1_0.xml` (schema id 1, version 0, little endian).
//!
//! A frame is the 8-byte `messageHeader`, the root block (`blockLength` bytes), the repeating groups of the message, then
//! `symbol` (`varString8`: one length byte, UTF-8). [`decode`] checks the whole frame once: header, schema id, template
//! id, every block length against the fields this decoder reads, every group's dimensions against the bytes that are
//! left, the enum bytes and the symbol's UTF-8. What it returns borrows the frame: a group is a slice read entry by entry
//! on iteration and the symbol is a `&str` into the frame. Nothing is allocated, and no input makes it panic.
//!
//! Schema evolution follows the SBE rules. A newer version may grow a block (a `blockLength` above the known one: the
//! extra bytes are skipped) or append var data after `symbol` (skipped). Bytes after `symbol` in a version-0 frame are an
//! error, as is a block shorter than the fields it must hold.

/// `messageSchema id` of the spot stream schema.
pub const SCHEMA_ID: u16 = 1;
/// `messageSchema version` this decoder was written against.
pub const SCHEMA_VERSION: u16 = 0;
/// Bytes of `messageHeader`: `blockLength`, `templateId`, `schemaId`, `version`, all `uint16`.
pub const HEADER_LEN: usize = 8;

/// Template ids (`sbe:message id`).
pub mod template {
    /// `TradesStreamEvent`, stream `<symbol>@trade`.
    pub const TRADES: u16 = 10_000;
    /// `BestBidAskStreamEvent`, stream `<symbol>@bestBidAsk`.
    pub const BEST_BID_ASK: u16 = 10_001;
    /// `DepthSnapshotStreamEvent`, stream `<symbol>@depth20`.
    pub const DEPTH_SNAPSHOT: u16 = 10_002;
    /// `DepthDiffStreamEvent`, stream `<symbol>@depth`.
    pub const DEPTH_DIFF: u16 = 10_003;
}

/// Root block of `TradesStreamEvent`: `eventTime`, `transactTime` (int64), two `int8` exponents.
pub const TRADES_BLOCK: u16 = 18;
/// Root block of `BestBidAskStreamEvent`: `eventTime`, `bookUpdateId`, two exponents, four `int64` mantissas.
pub const BEST_BID_ASK_BLOCK: u16 = 50;
/// Root block of `DepthSnapshotStreamEvent`: `eventTime`, `bookUpdateId`, two exponents.
pub const DEPTH_SNAPSHOT_BLOCK: u16 = 18;
/// Root block of `DepthDiffStreamEvent`: `eventTime`, `firstBookUpdateId`, `lastBookUpdateId`, two exponents.
pub const DEPTH_DIFF_BLOCK: u16 = 26;
/// Entry of the `trades` group: `id`, `price`, `qty` (int64), `isBuyerMaker` (uint8). `isBestMatch` is a constant and
/// takes no bytes.
pub const TRADE_ENTRY: u16 = 25;
/// Entry of the `bids` / `asks` groups: `price`, `qty` (int64).
pub const LEVEL_ENTRY: u16 = 16;
/// `maxValue` of `groupSizeEncoding.numInGroup`.
const MAX_NUM_IN_GROUP: u32 = 2_147_483_647;

/// Why a frame (or a value in it) cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SbeError {
    #[error("{what}: needs {need} bytes, frame has {have}")]
    Truncated { what: &'static str, need: usize, have: usize },
    #[error("schema id {0}, expected 1")]
    SchemaId(u16),
    #[error("unknown template id {0}")]
    UnknownTemplate(u16),
    #[error("{what}: block length {got} below {min}")]
    BlockLength { what: &'static str, got: u16, min: u16 },
    #[error("{what}: {count} entries of {block} bytes, {left} bytes left")]
    GroupOverflow { what: &'static str, count: u32, block: u16, left: usize },
    #[error("{field}: invalid enum value {value}")]
    Enum { field: &'static str, value: u8 },
    #[error("symbol is not UTF-8")]
    Utf8,
    #[error("{0} bytes after the last field of a version-0 frame")]
    Trailing(usize),
    #[error("{mantissa}e{exponent} does not fit a decimal")]
    Decimal { mantissa: i64, exponent: i8 },
    #[error("{field}: {value} out of range")]
    Range { field: &'static str, value: i64 },
}

/// `messageHeader`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageHeader {
    pub block_length: u16,
    pub template_id: u16,
    pub schema_id: u16,
    pub version: u16,
}

impl MessageHeader {
    /// Reads the header at the start of `frame`.
    ///
    /// # Errors
    /// [`SbeError::Truncated`] when the frame is shorter than [`HEADER_LEN`].
    pub fn read(frame: &[u8]) -> Result<Self, SbeError> {
        let h = Cursor::new(frame).take(HEADER_LEN, "message header")?;
        Ok(Self {
            block_length: u16_at(h, 0),
            template_id: u16_at(h, 2),
            schema_id: u16_at(h, 4),
            version: u16_at(h, 6),
        })
    }
}

/// One decoded frame.
#[derive(Debug, Clone, Copy)]
pub enum SbeMessage<'a> {
    Trades(TradesEvent<'a>),
    BestBidAsk(BestBidAskEvent<'a>),
    DepthSnapshot(DepthSnapshotEvent<'a>),
    DepthDiff(DepthDiffEvent<'a>),
}

impl<'a> SbeMessage<'a> {
    /// `symbol` of the frame, uppercase as the venue sends it.
    pub const fn symbol(&self) -> &'a str {
        match self {
            Self::Trades(m) => m.symbol,
            Self::BestBidAsk(m) => m.symbol,
            Self::DepthSnapshot(m) => m.symbol,
            Self::DepthDiff(m) => m.symbol,
        }
    }

    /// `eventTime`, microseconds.
    pub const fn event_time_us(&self) -> i64 {
        match self {
            Self::Trades(m) => m.event_time_us,
            Self::BestBidAsk(m) => m.event_time_us,
            Self::DepthSnapshot(m) => m.event_time_us,
            Self::DepthDiff(m) => m.event_time_us,
        }
    }
}

/// `TradesStreamEvent`: one or more trades of one match, prices and sizes as mantissas.
#[derive(Debug, Clone, Copy)]
pub struct TradesEvent<'a> {
    pub event_time_us: i64,
    pub transact_time_us: i64,
    pub price_exponent: i8,
    pub qty_exponent: i8,
    pub trades: Trades<'a>,
    pub symbol: &'a str,
}

/// `BestBidAskStreamEvent`: the touch at `book_update_id` (the `u` of the JSON `bookTicker`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BestBidAskEvent<'a> {
    pub event_time_us: i64,
    pub book_update_id: i64,
    pub price_exponent: i8,
    pub qty_exponent: i8,
    pub bid_price: i64,
    pub bid_qty: i64,
    pub ask_price: i64,
    pub ask_qty: i64,
    pub symbol: &'a str,
}

/// `DepthSnapshotStreamEvent`: the top 20 levels per side at `book_update_id`.
#[derive(Debug, Clone, Copy)]
pub struct DepthSnapshotEvent<'a> {
    pub event_time_us: i64,
    pub book_update_id: i64,
    pub price_exponent: i8,
    pub qty_exponent: i8,
    pub bids: Levels<'a>,
    pub asks: Levels<'a>,
    pub symbol: &'a str,
}

/// `DepthDiffStreamEvent`: changed levels (absolute sizes, 0 = removed) for update ids `first..=last`.
#[derive(Debug, Clone, Copy)]
pub struct DepthDiffEvent<'a> {
    pub event_time_us: i64,
    pub first_book_update_id: i64,
    pub last_book_update_id: i64,
    pub price_exponent: i8,
    pub qty_exponent: i8,
    pub bids: Levels<'a>,
    pub asks: Levels<'a>,
    pub symbol: &'a str,
}

/// One entry of the `trades` group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawTrade {
    pub id: i64,
    /// Mantissa; the exponent is the event's `price_exponent`.
    pub price: i64,
    /// Mantissa; the exponent is the event's `qty_exponent`.
    pub qty: i64,
    /// `true`: the buyer was the maker, so the aggressor sold.
    pub is_buyer_maker: bool,
}

impl RawTrade {
    /// `entry` is at least [`TRADE_ENTRY`] bytes and its enum byte was checked by [`decode`].
    fn read(entry: &[u8]) -> Self {
        Self { id: i64_at(entry, 0), price: i64_at(entry, 8), qty: i64_at(entry, 16), is_buyer_maker: entry[24] == 1 }
    }
}

/// One entry of a `bids` / `asks` group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawLevel {
    /// Mantissa; the exponent is the event's `price_exponent`.
    pub price: i64,
    /// Mantissa; the exponent is the event's `qty_exponent`.
    pub qty: i64,
}

impl RawLevel {
    /// `entry` is at least [`LEVEL_ENTRY`] bytes.
    fn read(entry: &[u8]) -> Self {
        Self { price: i64_at(entry, 0), qty: i64_at(entry, 8) }
    }
}

/// The `trades` group, read in place.
#[derive(Debug, Clone, Copy)]
pub struct Trades<'a>(Group<'a>);

impl<'a> Trades<'a> {
    pub const fn len(&self) -> usize {
        self.0.len
    }

    pub const fn is_empty(&self) -> bool {
        self.0.len == 0
    }

    pub fn get(&self, i: usize) -> Option<RawTrade> {
        self.0.entry(i).map(RawTrade::read)
    }

    pub fn iter(&self) -> TradeIter<'a> {
        TradeIter(self.0.chunks())
    }
}

impl<'a> IntoIterator for Trades<'a> {
    type Item = RawTrade;
    type IntoIter = TradeIter<'a>;

    fn into_iter(self) -> TradeIter<'a> {
        self.iter()
    }
}

impl<'a> IntoIterator for &Trades<'a> {
    type Item = RawTrade;
    type IntoIter = TradeIter<'a>;

    fn into_iter(self) -> TradeIter<'a> {
        self.iter()
    }
}

/// Iterator over [`Trades`].
#[derive(Debug, Clone)]
pub struct TradeIter<'a>(std::slice::ChunksExact<'a, u8>);

impl Iterator for TradeIter<'_> {
    type Item = RawTrade;

    fn next(&mut self) -> Option<RawTrade> {
        self.0.next().map(RawTrade::read)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl ExactSizeIterator for TradeIter<'_> {}

/// A `bids` or `asks` group, read in place, in the venue's order (bids best first, asks best first).
#[derive(Debug, Clone, Copy)]
pub struct Levels<'a>(Group<'a>);

impl<'a> Levels<'a> {
    pub const fn len(&self) -> usize {
        self.0.len
    }

    pub const fn is_empty(&self) -> bool {
        self.0.len == 0
    }

    pub fn get(&self, i: usize) -> Option<RawLevel> {
        self.0.entry(i).map(RawLevel::read)
    }

    pub fn iter(&self) -> LevelIter<'a> {
        LevelIter(self.0.chunks())
    }
}

impl<'a> IntoIterator for Levels<'a> {
    type Item = RawLevel;
    type IntoIter = LevelIter<'a>;

    fn into_iter(self) -> LevelIter<'a> {
        self.iter()
    }
}

impl<'a> IntoIterator for &Levels<'a> {
    type Item = RawLevel;
    type IntoIter = LevelIter<'a>;

    fn into_iter(self) -> LevelIter<'a> {
        self.iter()
    }
}

/// Iterator over [`Levels`].
#[derive(Debug, Clone)]
pub struct LevelIter<'a>(std::slice::ChunksExact<'a, u8>);

impl Iterator for LevelIter<'_> {
    type Item = RawLevel;

    fn next(&mut self) -> Option<RawLevel> {
        self.0.next().map(RawLevel::read)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl ExactSizeIterator for LevelIter<'_> {}

/// A repeating group as it sits in the frame: `len` entries, `stride` bytes apart, `stride` at least the entry this
/// decoder reads (so never 0) and `data` exactly `len * stride` bytes.
#[derive(Debug, Clone, Copy)]
struct Group<'a> {
    data: &'a [u8],
    stride: usize,
    len: usize,
}

impl<'a> Group<'a> {
    fn entry(&self, i: usize) -> Option<&'a [u8]> {
        let start = i.checked_mul(self.stride)?;
        self.data.get(start..start.checked_add(self.stride)?)
    }

    fn chunks(&self) -> std::slice::ChunksExact<'a, u8> {
        self.data.chunks_exact(self.stride)
    }
}

/// Dimension encoding of a group.
#[derive(Debug, Clone, Copy)]
enum Dim {
    /// `groupSizeEncoding`: `blockLength` uint16, `numInGroup` uint32.
    U32,
    /// `groupSize16Encoding`: `blockLength` uint16, `numInGroup` uint16.
    U16,
}

/// Reads a frame. See the module doc for what is checked.
///
/// # Errors
/// Any [`SbeError`] but [`SbeError::Decimal`] and [`SbeError::Range`], which only the mapping returns.
pub fn decode(frame: &[u8]) -> Result<SbeMessage<'_>, SbeError> {
    let header = MessageHeader::read(frame)?;
    if header.schema_id != SCHEMA_ID {
        return Err(SbeError::SchemaId(header.schema_id));
    }
    let mut cur = Cursor { buf: frame, pos: HEADER_LEN };
    let block = header.block_length;
    let msg = match header.template_id {
        template::TRADES => SbeMessage::Trades(trades(&mut cur, block)?),
        template::BEST_BID_ASK => SbeMessage::BestBidAsk(best_bid_ask(&mut cur, block)?),
        template::DEPTH_SNAPSHOT => SbeMessage::DepthSnapshot(depth_snapshot(&mut cur, block)?),
        template::DEPTH_DIFF => SbeMessage::DepthDiff(depth_diff(&mut cur, block)?),
        other => return Err(SbeError::UnknownTemplate(other)),
    };
    let left = cur.left();
    // Var data appended by a newer version is skipped; in a frame of this version it is junk.
    let newer = header.version > SCHEMA_VERSION;
    if left > 0 && !newer {
        return Err(SbeError::Trailing(left));
    }
    Ok(msg)
}

fn trades<'a>(cur: &mut Cursor<'a>, block: u16) -> Result<TradesEvent<'a>, SbeError> {
    let root = root(cur, block, TRADES_BLOCK, "TradesStreamEvent")?;
    let group = group(cur, Dim::U32, TRADE_ENTRY, "trades")?;
    for entry in group.chunks() {
        let value = entry[24];
        if value > 1 {
            return Err(SbeError::Enum { field: "isBuyerMaker", value });
        }
    }
    Ok(TradesEvent {
        event_time_us: i64_at(root, 0),
        transact_time_us: i64_at(root, 8),
        price_exponent: i8_at(root, 16),
        qty_exponent: i8_at(root, 17),
        trades: Trades(group),
        symbol: symbol(cur)?,
    })
}

fn best_bid_ask<'a>(cur: &mut Cursor<'a>, block: u16) -> Result<BestBidAskEvent<'a>, SbeError> {
    let root = root(cur, block, BEST_BID_ASK_BLOCK, "BestBidAskStreamEvent")?;
    Ok(BestBidAskEvent {
        event_time_us: i64_at(root, 0),
        book_update_id: i64_at(root, 8),
        price_exponent: i8_at(root, 16),
        qty_exponent: i8_at(root, 17),
        bid_price: i64_at(root, 18),
        bid_qty: i64_at(root, 26),
        ask_price: i64_at(root, 34),
        ask_qty: i64_at(root, 42),
        symbol: symbol(cur)?,
    })
}

fn depth_snapshot<'a>(cur: &mut Cursor<'a>, block: u16) -> Result<DepthSnapshotEvent<'a>, SbeError> {
    let root = root(cur, block, DEPTH_SNAPSHOT_BLOCK, "DepthSnapshotStreamEvent")?;
    let bids = Levels(group(cur, Dim::U16, LEVEL_ENTRY, "bids")?);
    let asks = Levels(group(cur, Dim::U16, LEVEL_ENTRY, "asks")?);
    Ok(DepthSnapshotEvent {
        event_time_us: i64_at(root, 0),
        book_update_id: i64_at(root, 8),
        price_exponent: i8_at(root, 16),
        qty_exponent: i8_at(root, 17),
        bids,
        asks,
        symbol: symbol(cur)?,
    })
}

fn depth_diff<'a>(cur: &mut Cursor<'a>, block: u16) -> Result<DepthDiffEvent<'a>, SbeError> {
    let root = root(cur, block, DEPTH_DIFF_BLOCK, "DepthDiffStreamEvent")?;
    let bids = Levels(group(cur, Dim::U16, LEVEL_ENTRY, "bids")?);
    let asks = Levels(group(cur, Dim::U16, LEVEL_ENTRY, "asks")?);
    Ok(DepthDiffEvent {
        event_time_us: i64_at(root, 0),
        first_book_update_id: i64_at(root, 8),
        last_book_update_id: i64_at(root, 16),
        price_exponent: i8_at(root, 24),
        qty_exponent: i8_at(root, 25),
        bids,
        asks,
        symbol: symbol(cur)?,
    })
}

/// The root block, at least `min` bytes; the bytes of newer fields beyond `min` are skipped with it.
fn root<'a>(cur: &mut Cursor<'a>, block: u16, min: u16, what: &'static str) -> Result<&'a [u8], SbeError> {
    if block < min {
        return Err(SbeError::BlockLength { what, got: block, min });
    }
    cur.take(usize::from(block), what)
}

fn group<'a>(cur: &mut Cursor<'a>, dim: Dim, min: u16, what: &'static str) -> Result<Group<'a>, SbeError> {
    let (block, count) = match dim {
        Dim::U32 => {
            let h = cur.take(6, what)?;
            (u16_at(h, 0), u32_at(h, 2))
        }
        Dim::U16 => {
            let h = cur.take(4, what)?;
            (u16_at(h, 0), u32::from(u16_at(h, 2)))
        }
    };
    if block < min {
        return Err(SbeError::BlockLength { what, got: block, min });
    }
    let left = cur.left();
    let overflow = SbeError::GroupOverflow { what, count, block, left };
    if count > MAX_NUM_IN_GROUP {
        return Err(overflow);
    }
    let len = usize::try_from(count).map_err(|_| overflow)?;
    let stride = usize::from(block);
    let total = len.checked_mul(stride).ok_or(overflow)?;
    if total > left {
        return Err(overflow);
    }
    Ok(Group { data: cur.take(total, what)?, stride, len })
}

fn symbol<'a>(cur: &mut Cursor<'a>) -> Result<&'a str, SbeError> {
    let len = cur.take(1, "symbol length")?[0];
    let bytes = cur.take(usize::from(len), "symbol")?;
    std::str::from_utf8(bytes).map_err(|_| SbeError::Utf8)
}

/// Read position in a frame; `pos <= buf.len()` always.
struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    const fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    const fn left(&self) -> usize {
        self.buf.len() - self.pos
    }

    fn take(&mut self, n: usize, what: &'static str) -> Result<&'a [u8], SbeError> {
        if n > self.left() {
            return Err(SbeError::Truncated { what, need: self.pos.saturating_add(n), have: self.buf.len() });
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
}

// The readers below index slices whose length the caller has checked (a block of at least its known size, a group
// entry of at least its stride).

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn i8_at(b: &[u8], at: usize) -> i8 {
    i8::from_le_bytes([b[at]])
}

fn i64_at(b: &[u8], at: usize) -> i64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[at..at + 8]);
    i64::from_le_bytes(a)
}
