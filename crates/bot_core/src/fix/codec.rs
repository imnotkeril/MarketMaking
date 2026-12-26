//! FIX 4.4 `tag=value` codec: SOH framing, `BodyLength (9)`, `CheckSum (10)`.
//!
//! The decoder is zero-copy: [`FixMessage`] borrows the frame and yields
//! `(tag, &[u8])` fields. The [`Encoder`] keeps its body buffer between
//! messages, so a steady-state encode allocates nothing. Malformed input of
//! any shape returns a [`DecodeError`]; nothing here panics on wire bytes.

use std::fmt;
use std::io::Write as _;

use chrono::{DateTime, Datelike, NaiveDate, Timelike, Utc};
use rust_decimal::Decimal;

/// Field delimiter.
pub const SOH: u8 = 0x01;
/// Every frame starts with `8=FIX.4.4|9=`.
const FRAME_PREFIX: &[u8] = b"8=FIX.4.4\x019=";
/// Largest body accepted from the wire or produced by the encoder.
pub const MAX_BODY_LEN: usize = 64 * 1024;
/// Most `BodyLength` digits accepted (the exchange zero-pads to 7).
const MAX_LEN_DIGITS: usize = 7;
/// `10=NNN|`.
const TRAILER_LEN: usize = 7;

/// Tag numbers used by this client.
pub mod tag {
    pub const BEGIN_SEQ_NO: u32 = 7;
    pub const BODY_LENGTH: u32 = 9;
    pub const CHECKSUM: u32 = 10;
    pub const CL_ORD_ID: u32 = 11;
    pub const CUM_QTY: u32 = 14;
    pub const END_SEQ_NO: u32 = 16;
    pub const EXEC_ID: u32 = 17;
    pub const EXEC_INST: u32 = 18;
    pub const LAST_PX: u32 = 31;
    pub const LAST_QTY: u32 = 32;
    pub const MSG_SEQ_NUM: u32 = 34;
    pub const MSG_TYPE: u32 = 35;
    pub const NEW_SEQ_NO: u32 = 36;
    pub const ORDER_ID: u32 = 37;
    pub const ORDER_QTY: u32 = 38;
    pub const ORD_STATUS: u32 = 39;
    pub const ORD_TYPE: u32 = 40;
    pub const ORIG_CL_ORD_ID: u32 = 41;
    pub const POSS_DUP_FLAG: u32 = 43;
    pub const PRICE: u32 = 44;
    pub const REF_SEQ_NUM: u32 = 45;
    pub const SENDER_COMP_ID: u32 = 49;
    pub const SENDING_TIME: u32 = 52;
    pub const SIDE: u32 = 54;
    pub const SYMBOL: u32 = 55;
    pub const TARGET_COMP_ID: u32 = 56;
    pub const TEXT: u32 = 58;
    pub const TIME_IN_FORCE: u32 = 59;
    pub const TRANSACT_TIME: u32 = 60;
    pub const RAW_DATA_LENGTH: u32 = 95;
    pub const RAW_DATA: u32 = 96;
    pub const ENCRYPT_METHOD: u32 = 98;
    pub const HEART_BT_INT: u32 = 108;
    pub const MAX_FLOOR: u32 = 111;
    pub const TEST_REQ_ID: u32 = 112;
    pub const ORIG_SENDING_TIME: u32 = 122;
    pub const GAP_FILL_FLAG: u32 = 123;
    pub const NO_MISC_FEES: u32 = 136;
    pub const MISC_FEE_AMT: u32 = 137;
    pub const MISC_FEE_CURR: u32 = 138;
    pub const MISC_FEE_TYPE: u32 = 139;
    pub const RESET_SEQ_NUM_FLAG: u32 = 141;
    pub const HEADLINE: u32 = 148;
    pub const EXEC_TYPE: u32 = 150;
    pub const LEAVES_QTY: u32 = 151;
    pub const REF_TAG_ID: u32 = 371;
    pub const REF_MSG_TYPE: u32 = 372;
    pub const SESSION_REJECT_REASON: u32 = 373;
    pub const CXL_REJ_RESPONSE_TO: u32 = 434;
    pub const USERNAME: u32 = 553;
    pub const AGGRESSOR_INDICATOR: u32 = 1057;
    pub const TRIGGER_TYPE: u32 = 1100;
    pub const TRIGGER_ACTION: u32 = 1101;
    pub const TRIGGER_PRICE: u32 = 1102;
    pub const TRIGGER_PRICE_TYPE: u32 = 1107;
    pub const TRIGGER_PRICE_DIRECTION: u32 = 1109;
    pub const RECV_WINDOW: u32 = 25000;
    pub const ERROR_CODE: u32 = 25016;
    pub const CUM_QUOTE_QTY: u32 = 25017;
    pub const CANCEL_REPLACE_MODE: u32 = 25033;
    pub const CANCEL_CL_ORD_ID: u32 = 25034;
    pub const MESSAGE_HANDLING: u32 = 25035;
    pub const RESPONSE_MODE: u32 = 25036;
    pub const UUID: u32 = 25037;
}

/// `MsgType (35)` values used by this client.
pub mod msg_type {
    pub const HEARTBEAT: &[u8] = b"0";
    pub const TEST_REQUEST: &[u8] = b"1";
    pub const RESEND_REQUEST: &[u8] = b"2";
    pub const REJECT: &[u8] = b"3";
    pub const SEQUENCE_RESET: &[u8] = b"4";
    pub const LOGOUT: &[u8] = b"5";
    pub const EXECUTION_REPORT: &[u8] = b"8";
    pub const ORDER_CANCEL_REJECT: &[u8] = b"9";
    pub const LOGON: &[u8] = b"A";
    pub const NEWS: &[u8] = b"B";
    pub const NEW_ORDER_SINGLE: &[u8] = b"D";
    pub const ORDER_CANCEL_REQUEST: &[u8] = b"F";
    pub const CANCEL_REPLACE: &[u8] = b"XCN";
}

/// Why wire bytes could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodeError {
    /// The frame does not start with `8=FIX.4.4|9=`.
    BadBeginString,
    /// `BodyLength (9)` is missing, empty, too long or not a number.
    BadBodyLength,
    /// `BodyLength (9)` is above [`MAX_BODY_LEN`].
    BodyTooLong(usize),
    /// The bytes do not hold one complete frame.
    Truncated,
    /// Bytes follow the trailer of a single-frame decode.
    TrailingBytes,
    /// `10=NNN|` is not where `BodyLength` says it is.
    BadTrailer,
    /// The trailer's checksum disagrees with the bytes.
    ChecksumMismatch { declared: u16, computed: u8 },
    /// `MsgType (35)` is not the third field.
    MissingMsgType,
    /// A field is not `tag=value|` (offset into the body).
    MalformedField { offset: usize },
    /// A field holds a value of the wrong type.
    BadValue { tag: u32 },
    /// A required field is absent.
    MissingField { tag: u32 },
    /// A repeating group's `NumInGroup` disagrees with its entries.
    GroupCount { tag: u32 },
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadBeginString => f.write_str("frame does not start with 8=FIX.4.4|9="),
            Self::BadBodyLength => f.write_str("bad BodyLength(9)"),
            Self::BodyTooLong(n) => write!(f, "BodyLength {n} above {MAX_BODY_LEN}"),
            Self::Truncated => f.write_str("incomplete frame"),
            Self::TrailingBytes => f.write_str("bytes after the trailer"),
            Self::BadTrailer => f.write_str("CheckSum(10) not where BodyLength(9) points"),
            Self::ChecksumMismatch { declared, computed } => {
                write!(f, "checksum {declared:03} declared, {computed:03} computed")
            }
            Self::MissingMsgType => f.write_str("MsgType(35) is not the third field"),
            Self::MalformedField { offset } => write!(f, "malformed field at body offset {offset}"),
            Self::BadValue { tag } => write!(f, "bad value in tag {tag}"),
            Self::MissingField { tag } => write!(f, "required tag {tag} missing"),
            Self::GroupCount { tag } => write!(f, "repeating group {tag} count mismatch"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Why a message could not be encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeError {
    /// Empty value, or a byte outside printable ASCII (SOH would break framing).
    InvalidValue { tag: u32 },
    /// The body grew past [`MAX_BODY_LEN`].
    TooLong,
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidValue { tag } => write!(f, "tag {tag}: empty or non-printable value"),
            Self::TooLong => write!(f, "body longer than {MAX_BODY_LEN} bytes"),
        }
    }
}

impl std::error::Error for EncodeError {}

/// `CheckSum (10)`: sum of every byte before the trailer, modulo 256.
#[must_use]
pub fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |acc, b| acc.wrapping_add(*b))
}

/// Length of the first complete frame at the start of `buf`.
///
/// `Ok(None)`: the bytes so far are a valid start, more are needed.
/// `Err`: the stream is not FIX (the connection should be dropped).
pub fn frame_len(buf: &[u8]) -> Result<Option<usize>, DecodeError> {
    let n = buf.len().min(FRAME_PREFIX.len());
    if buf[..n] != FRAME_PREFIX[..n] {
        return Err(DecodeError::BadBeginString);
    }
    if buf.len() < FRAME_PREFIX.len() {
        return Ok(None);
    }
    let rest = &buf[FRAME_PREFIX.len()..];
    let mut len = 0usize;
    let mut digits = 0usize;
    let mut terminated = false;
    for &b in rest {
        if b == SOH {
            terminated = true;
            break;
        }
        if !b.is_ascii_digit() || digits == MAX_LEN_DIGITS {
            return Err(DecodeError::BadBodyLength);
        }
        len = len * 10 + usize::from(b - b'0');
        digits += 1;
    }
    if !terminated {
        return Ok(None);
    }
    if digits == 0 {
        return Err(DecodeError::BadBodyLength);
    }
    if len > MAX_BODY_LEN {
        return Err(DecodeError::BodyTooLong(len));
    }
    let total = FRAME_PREFIX.len() + digits + 1 + len + TRAILER_LEN;
    Ok((buf.len() >= total).then_some(total))
}

/// Decodes exactly one frame (use [`frame_len`] to cut it from a stream).
///
/// Checks `BeginString`, `BodyLength`, the trailer position, `CheckSum`, that
/// `MsgType` is the third field, and that every field is well formed.
pub fn decode(raw: &[u8]) -> Result<FixMessage<'_>, DecodeError> {
    let total = frame_len(raw)?.ok_or(DecodeError::Truncated)?;
    if total != raw.len() {
        return Err(DecodeError::TrailingBytes);
    }
    let len_end = FRAME_PREFIX.len()
        + raw[FRAME_PREFIX.len()..].iter().position(|&b| b == SOH).ok_or(DecodeError::BadBodyLength)?;
    let body_start = len_end + 1;
    let body_end = total - TRAILER_LEN;
    let trailer = &raw[body_end..];
    if &trailer[..3] != b"10=" || trailer[6] != SOH || !trailer[3..6].iter().all(u8::is_ascii_digit) {
        return Err(DecodeError::BadTrailer);
    }
    let declared = trailer[3..6].iter().fold(0u16, |acc, b| acc * 10 + u16::from(b - b'0'));
    let computed = checksum(&raw[..body_end]);
    if declared != u16::from(computed) {
        return Err(DecodeError::ChecksumMismatch { declared, computed });
    }
    let body = &raw[body_start..body_end];
    let Some(after) = body.strip_prefix(b"35=") else {
        return Err(DecodeError::MissingMsgType);
    };
    let mt_len = after.iter().position(|&b| b == SOH).ok_or(DecodeError::MissingMsgType)?;
    if mt_len == 0 {
        return Err(DecodeError::MissingMsgType);
    }
    let msg_type = &after[..mt_len];
    for field in FieldIter::new(body) {
        field?;
    }
    Ok(FixMessage { raw, body, msg_type })
}

/// One `tag=value` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field<'a> {
    pub tag: u32,
    pub value: &'a [u8],
}

/// Length-tag -> data-tag pairs whose data may contain SOH.
const DATA_PAIRS: [(u32, u32); 3] = [(90, 91), (95, 96), (212, 213)];

/// Iterator over the fields of a body. Stops after the first error.
#[derive(Debug, Clone)]
pub struct FieldIter<'a> {
    buf: &'a [u8],
    pos: usize,
    /// `(data tag, length)` announced by the previous length field.
    pending_data: Option<(u32, usize)>,
    failed: bool,
}

impl<'a> FieldIter<'a> {
    #[must_use]
    pub const fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0, pending_data: None, failed: false }
    }

    /// Byte offset of the next field.
    #[must_use]
    pub const fn offset(&self) -> usize {
        self.pos
    }

    fn fail(&mut self) -> DecodeError {
        self.failed = true;
        DecodeError::MalformedField { offset: self.pos }
    }
}

impl<'a> Iterator for FieldIter<'a> {
    type Item = Result<Field<'a>, DecodeError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed || self.pos >= self.buf.len() {
            return None;
        }
        let rest = &self.buf[self.pos..];
        let Some(eq) = rest.iter().position(|&b| b == b'=') else {
            return Some(Err(self.fail()));
        };
        let Some(tag) = parse_tag(&rest[..eq]) else {
            return Some(Err(self.fail()));
        };
        let value_start = eq + 1;
        let pending = self.pending_data.take();
        let value_end = match pending {
            Some((data_tag, len)) if data_tag == tag => {
                let end = value_start.saturating_add(len);
                if end >= rest.len() || rest[end] != SOH {
                    return Some(Err(self.fail()));
                }
                end
            }
            _ => match rest[value_start..].iter().position(|&b| b == SOH) {
                Some(p) => value_start + p,
                None => return Some(Err(self.fail())),
            },
        };
        let value = &rest[value_start..value_end];
        if value.is_empty() {
            return Some(Err(self.fail()));
        }
        if let Some(&(_, data_tag)) = DATA_PAIRS.iter().find(|(len_tag, _)| *len_tag == tag) {
            match parse_u64(value).and_then(|n| usize::try_from(n).ok()) {
                Some(n) => self.pending_data = Some((data_tag, n)),
                None => return Some(Err(self.fail())),
            }
        }
        self.pos += value_end + 1;
        Some(Ok(Field { tag, value }))
    }
}

/// A decoded, validated frame. Field lookups are linear scans of the body.
#[derive(Debug, Clone, Copy)]
pub struct FixMessage<'a> {
    raw: &'a [u8],
    body: &'a [u8],
    msg_type: &'a [u8],
}

impl<'a> FixMessage<'a> {
    /// The whole frame, `8=` to the trailer.
    #[must_use]
    pub const fn raw(&self) -> &'a [u8] {
        self.raw
    }

    /// `MsgType (35)`.
    #[must_use]
    pub const fn msg_type(&self) -> &'a [u8] {
        self.msg_type
    }

    /// The body bytes: from `35=` up to (not including) `10=`.
    #[must_use]
    pub const fn body(&self) -> &'a [u8] {
        self.body
    }

    /// The fields from `35=` up to (not including) `10=`.
    #[must_use]
    pub const fn fields(&self) -> FieldIter<'a> {
        FieldIter::new(self.body)
    }

    /// First value of `tag`.
    #[must_use]
    pub fn get(&self, tag: u32) -> Option<&'a [u8]> {
        self.fields().map_while(Result::ok).find(|f| f.tag == tag).map(|f| f.value)
    }

    /// First value of `tag` as text.
    #[must_use]
    pub fn get_str(&self, tag: u32) -> Option<&'a str> {
        self.get(tag).and_then(|v| std::str::from_utf8(v).ok())
    }

    /// `tag` as an unsigned integer; `Ok(None)` when absent.
    pub fn get_u64(&self, tag: u32) -> Result<Option<u64>, DecodeError> {
        self.get(tag).map(|v| parse_u64(v).ok_or(DecodeError::BadValue { tag })).transpose()
    }

    /// `MsgSeqNum (34)`, required in every message.
    pub fn seq_num(&self) -> Result<u32, DecodeError> {
        let v = self.get(tag::MSG_SEQ_NUM).ok_or(DecodeError::MissingField { tag: tag::MSG_SEQ_NUM })?;
        parse_u64(v).and_then(|n| u32::try_from(n).ok()).ok_or(DecodeError::BadValue { tag: tag::MSG_SEQ_NUM })
    }

    /// `PossDupFlag (43) = Y`.
    #[must_use]
    pub fn poss_dup(&self) -> bool {
        self.get(tag::POSS_DUP_FLAG) == Some(b"Y")
    }
}

fn parse_tag(digits: &[u8]) -> Option<u32> {
    if digits.is_empty() || digits.len() > 9 || digits[0] == b'0' {
        return None;
    }
    let n = parse_u64(digits)?;
    u32::try_from(n).ok()
}

/// Unsigned decimal integer; `None` on anything else or overflow.
#[must_use]
pub fn parse_u64(v: &[u8]) -> Option<u64> {
    if v.is_empty() {
        return None;
    }
    v.iter().try_fold(0u64, |acc, &b| {
        if b.is_ascii_digit() {
            acc.checked_mul(10)?.checked_add(u64::from(b - b'0'))
        } else {
            None
        }
    })
}

/// Signed decimal integer.
#[must_use]
pub fn parse_i64(v: &[u8]) -> Option<i64> {
    match v.split_first() {
        Some((b'-', digits)) => {
            let n = parse_u64(digits)?;
            if n == 1u64 << 63 {
                Some(i64::MIN)
            } else {
                i64::try_from(n).ok().map(|x| -x)
            }
        }
        _ => i64::try_from(parse_u64(v)?).ok(),
    }
}

/// `PRICE` / `QTY` / `FLOAT`.
#[must_use]
pub fn parse_decimal(v: &[u8]) -> Option<Decimal> {
    let s = std::str::from_utf8(v).ok()?;
    if !s.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b'-') {
        return None;
    }
    s.parse().ok()
}

/// `BOOLEAN`.
#[must_use]
pub fn parse_bool(v: &[u8]) -> Option<bool> {
    match v {
        b"Y" => Some(true),
        b"N" => Some(false),
        _ => None,
    }
}

/// `UTCTIMESTAMP`: `YYYYMMDD-HH:MM:SS[.f{1,9}]`.
#[must_use]
pub fn parse_utc_timestamp(v: &[u8]) -> Option<DateTime<Utc>> {
    if v.len() < 17 || v[8] != b'-' || v[11] != b':' || v[14] != b':' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| parse_u64(&v[r]).and_then(|n| u32::try_from(n).ok());
    let year = i32::try_from(num(0..4)?).ok()?;
    let date = NaiveDate::from_ymd_opt(year, num(4..6)?, num(6..8)?)?;
    let mut nanos = 0u32;
    if v.len() > 17 {
        let frac = &v[18..];
        if v[17] != b'.' || frac.is_empty() || frac.len() > 9 {
            return None;
        }
        let digits = u32::try_from(parse_u64(frac)?).ok()?;
        nanos = digits * 10u32.pow(9 - frac.len() as u32);
    }
    let t = date.and_hms_nano_opt(num(9..11)?, num(12..14)?, num(15..17)?, nanos)?;
    Some(t.and_utc())
}

/// Writes `ts` as `YYYYMMDD-HH:MM:SS.sss` (millisecond precision, 21 bytes).
pub fn write_utc_timestamp_ms(out: &mut Vec<u8>, ts: DateTime<Utc>) {
    let year = u32::try_from(ts.year()).unwrap_or(0).min(9999);
    push_padded(out, year, 4);
    push_padded(out, ts.month(), 2);
    push_padded(out, ts.day(), 2);
    out.push(b'-');
    push_padded(out, ts.hour(), 2);
    out.push(b':');
    push_padded(out, ts.minute(), 2);
    out.push(b':');
    push_padded(out, ts.second().min(59), 2);
    out.push(b'.');
    push_padded(out, (ts.nanosecond() / 1_000_000).min(999), 3);
}

/// Writes `value` zero-padded to `width` digits (more digits if it needs them).
pub fn push_padded(out: &mut Vec<u8>, value: u32, width: usize) {
    let mut digits = [0u8; 10];
    let mut n = value;
    let mut len = 0;
    loop {
        digits[len] = b'0' + (n % 10) as u8;
        len += 1;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    for _ in len..width {
        out.push(b'0');
    }
    out.extend(digits[..len].iter().rev());
}

/// Writes `value` in decimal.
pub fn push_u64(out: &mut Vec<u8>, value: u64) {
    let mut digits = [0u8; 20];
    let mut n = value;
    let mut len = 0;
    loop {
        digits[len] = b'0' + (n % 10) as u8;
        len += 1;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend(digits[..len].iter().rev());
}

/// Builds one message: [`Encoder::begin`], fields in wire order, then
/// [`Encoder::finish`] writes `8`, `9`, the body and `10` into the output.
///
/// The first invalid value is remembered and returned by `finish`, so field
/// calls chain without `?`.
#[derive(Debug, Default)]
pub struct Encoder {
    body: Vec<u8>,
    error: Option<EncodeError>,
}

impl Encoder {
    #[must_use]
    pub fn new() -> Self {
        Self { body: Vec::with_capacity(512), error: None }
    }

    /// Starts a message with `MsgType (35)`.
    pub fn begin(&mut self, msg_type: &[u8]) -> &mut Self {
        self.body.clear();
        self.error = None;
        self.raw_field(tag::MSG_TYPE, msg_type)
    }

    fn tag_eq(&mut self, tag: u32) {
        push_u64(&mut self.body, u64::from(tag));
        self.body.push(b'=');
    }

    fn raw_field(&mut self, tag: u32, value: &[u8]) -> &mut Self {
        if value.is_empty() || !value.iter().all(|b| (0x20..=0x7e).contains(b)) {
            self.error.get_or_insert(EncodeError::InvalidValue { tag });
            return self;
        }
        self.tag_eq(tag);
        self.body.extend_from_slice(value);
        self.body.push(SOH);
        self
    }

    /// A `STRING` field (printable ASCII, non-empty).
    pub fn str(&mut self, tag: u32, value: &str) -> &mut Self {
        self.raw_field(tag, value.as_bytes())
    }

    /// A `CHAR` field.
    pub fn char(&mut self, tag: u32, value: u8) -> &mut Self {
        self.raw_field(tag, &[value])
    }

    /// A `BOOLEAN` field.
    pub fn bool(&mut self, tag: u32, value: bool) -> &mut Self {
        self.raw_field(tag, if value { b"Y" } else { b"N" })
    }

    /// An unsigned integer field.
    pub fn uint(&mut self, tag: u32, value: u64) -> &mut Self {
        self.tag_eq(tag);
        push_u64(&mut self.body, value);
        self.body.push(SOH);
        self
    }

    /// A signed integer field.
    pub fn int(&mut self, tag: u32, value: i64) -> &mut Self {
        self.tag_eq(tag);
        if value < 0 {
            self.body.push(b'-');
        }
        push_u64(&mut self.body, value.unsigned_abs());
        self.body.push(SOH);
        self
    }

    /// A `PRICE` / `QTY` field, trailing zeros dropped (`5.00` -> `5`).
    pub fn decimal(&mut self, tag: u32, value: Decimal) -> &mut Self {
        self.tag_eq(tag);
        let _ = write!(self.body, "{}", value.normalize());
        self.body.push(SOH);
        self
    }

    /// A `UTCTIMESTAMP` field at millisecond precision.
    pub fn timestamp(&mut self, tag: u32, ts: DateTime<Utc>) -> &mut Self {
        self.tag_eq(tag);
        write_utc_timestamp_ms(&mut self.body, ts);
        self.body.push(SOH);
        self
    }

    /// Appends the framed message to `out`; returns its length.
    pub fn finish(&mut self, out: &mut Vec<u8>) -> Result<usize, EncodeError> {
        if let Some(e) = self.error.take() {
            return Err(e);
        }
        if self.body.len() > MAX_BODY_LEN {
            return Err(EncodeError::TooLong);
        }
        let start = out.len();
        out.extend_from_slice(FRAME_PREFIX);
        push_u64(out, self.body.len() as u64);
        out.push(SOH);
        out.extend_from_slice(&self.body);
        let sum = checksum(&out[start..]);
        out.extend_from_slice(b"10=");
        push_padded(out, u32::from(sum), 3);
        out.push(SOH);
        Ok(out.len() - start)
    }
}

/// Doc examples write SOH as `|`; this turns them back into wire bytes.
#[cfg(test)]
pub fn wire(doc: &str) -> Vec<u8> {
    doc.bytes().map(|b| if b == b'|' { SOH } else { b }).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    /// Binance FIX API docs, sample messages whose `BodyLength` and `CheckSum`
    /// are consistent (verified independently of this codec).
    const GOLDEN_OK: [(&str, &[u8]); 6] = [
        ("8=FIX.4.4|9=247|35=A|34=1|49=EXAMPLE|52=20240627-11:17:25.223|56=SPOT|95=88|96=4MHXelVVcpkdwuLbl6n73HQUXUf1dse2PCgT1DYqW9w8AVZ1RACFGM+5UdlGPrQHrgtS3CvsRURC1oj73j8gCA==|98=0|108=30|141=Y|553=sBRXrJx2DsOraMXOaUovEhgVRcjOvCtQwnWj8VxkOh1xqboS02SPGfKi2h8spZJb|25035=2|10=227|", b"A"),
        ("8=FIX.4.4|9=113|35=A|34=1|49=SPOT|52=20240612-08:52:21.636837|56=5JQmUOsm|98=0|108=30|25037=4392a152-3481-4499-921a-6d42c50702e2|10=051|", b"A"),
        ("8=FIX.4.4|9=55|35=5|34=3|49=GhQHzrLR|52=20240611-09:44:25.543|56=SPOT|10=249|", b"5"),
        ("8=FIX.4.4|9=84|35=5|34=4|49=SPOT|52=20240611-09:44:25.544001|56=GhQHzrLR|58=Logout acknowledgment.|10=212|", b"5"),
        ("8=FIX.4.4|9=0000113|35=B|49=SPOT|56=OE|34=4|52=20240924-21:07:35.773537|148=Your connection is about to be closed. Please reconnect.|10=165|", b"B"),
        ("8=FIX.4.4|9=95|35=q|34=2|49=dpYPesqv|52=20240613-01:24:36.948|56=SPOT|11=1718241876901971671|55=BTCUSDT|530=1|10=243|", b"q"),
    ];

    /// Doc samples with a correct `BodyLength` whose printed `CheckSum` is
    /// off by exactly 32 (one letter's case changed after the sum was taken):
    /// `(doc text, printed sum, true sum)`.
    const GOLDEN_BAD_SUM: [(&str, u16, u8); 5] = [
        ("8=FIX.4.4|9=114|35=D|34=2|49=qNXO12fH|52=20240611-09:01:46.228|56=SPOT|11=1718096506197867067|38=5|40=2|44=10|54=1|55=LTCBNB|59=4|10=016|", 16, 48),
        ("8=FIX.4.4|9=330|35=8|34=2|49=SPOT|52=20240611-09:01:46.228950|56=qNXO12fH|11=1718096506197867067|14=0.00000000|17=144|32=0.00000000|37=76|38=5.00000000|39=0|40=2|44=10.00000000|54=1|55=LTCBNB|59=4|60=20240611-09:01:46.228000|150=0|151=5.00000000|636=Y|1057=Y|25001=1|25017=0.00000000|25018=20240611-09:01:46.228000|25023=20240611-09:01:46.228000|10=095|", 95, 127),
        ("8=FIX.4.4|9=93|35=F|34=2|49=ieBwvCKy|52=20240613-01:11:13.784|56=SPOT|11=1718241073695674483|37=2|55=LTCBNB|10=210|", 210, 242),
        ("8=FIX.4.4|9=137|35=9|34=2|49=SPOT|52=20240613-01:12:41.320869|56=OlZb8ht8|11=1718241161272843932|37=2|55=LTCBNB|58=Unknown order sent.|434=1|25016=-1013|10=087|", 87, 119),
        ("8=FIX.4.4|9=160|35=XCN|34=2|49=JS8iiXK6|52=20240613-02:31:53.753|56=SPOT|11=1718245913721036458|37=8|38=5|40=2|44=4|54=1|55=LTCBNB|59=1|111=1|25033=1|25034=1718245913721036819|10=229|", 229, 5),
    ];

    /// Replaces the trailer of a doc sample with the true checksum.
    pub(crate) fn with_true_sum(doc: &str) -> Vec<u8> {
        let mut raw = wire(doc);
        let body_end = raw.len() - TRAILER_LEN;
        let sum = checksum(&raw[..body_end]);
        raw.truncate(body_end);
        raw.extend_from_slice(b"10=");
        push_padded(&mut raw, u32::from(sum), 3);
        raw.push(SOH);
        raw
    }

    #[test]
    fn golden_doc_messages_decode() {
        for (doc, mt) in GOLDEN_OK {
            let raw = wire(doc);
            let msg = decode(&raw).unwrap_or_else(|e| panic!("{doc}: {e}"));
            assert_eq!(msg.msg_type(), mt);
            assert_eq!(frame_len(&raw), Ok(Some(raw.len())));
        }
    }

    #[test]
    fn doc_samples_with_wrong_printed_sum_are_rejected_then_accepted_when_fixed() {
        for (doc, printed, real) in GOLDEN_BAD_SUM {
            let raw = wire(doc);
            assert_eq!(
                decode(&raw).err(),
                Some(DecodeError::ChecksumMismatch { declared: printed, computed: real }),
                "{doc}"
            );
            assert_eq!(u16::from(real).wrapping_sub(printed) % 256, 32);
            let fixed = with_true_sum(doc);
            assert!(decode(&fixed).is_ok(), "{doc}");
        }
    }

    #[test]
    fn data_field_may_hold_soh() {
        let mut enc = Encoder::new();
        enc.begin(b"A").uint(34, 1);
        // RawData(96) holding an SOH, built by hand: 95=3|96=a<SOH>b|
        let mut body_extra = b"95=3\x0196=a\x01b\x01".to_vec();
        enc.body.append(&mut body_extra);
        let mut out = Vec::new();
        enc.finish(&mut out).unwrap();
        let msg = decode(&out).unwrap();
        assert_eq!(msg.get(96), Some(&b"a\x01b"[..]));
        // A length pointing past the next SOH is malformed.
        let mut enc = Encoder::new();
        enc.begin(b"A");
        enc.body.extend_from_slice(b"95=9\x0196=a\x01b\x01");
        let mut out = Vec::new();
        enc.finish(&mut out).unwrap();
        assert!(matches!(decode(&out), Err(DecodeError::MalformedField { .. })));
    }

    #[test]
    fn checksum_is_zero_padded_and_wraps() {
        assert_eq!(checksum(&[]), 0);
        assert_eq!(checksum(&[255, 1]), 0);
        assert_eq!(checksum(&[200, 100]), 44);
        // Search a few bodies for sums below 10 and below 100: the trailer is
        // always three digits.
        let mut seen_small = (false, false);
        for i in 0..512u32 {
            let mut enc = Encoder::new();
            enc.begin(b"0").uint(34, u64::from(i));
            let mut out = Vec::new();
            enc.finish(&mut out).unwrap();
            let sum = checksum(&out[..out.len() - TRAILER_LEN]);
            seen_small.0 |= sum < 10;
            seen_small.1 |= (10..100).contains(&sum);
            assert_eq!(&out[out.len() - 7..out.len() - 4], b"10=");
            assert!(decode(&out).is_ok());
        }
        assert_eq!(seen_small, (true, true));
    }

    #[test]
    fn body_length_edges() {
        let good = wire("8=FIX.4.4|9=55|35=5|34=3|49=GhQHzrLR|52=20240611-09:44:25.543|56=SPOT|10=249|");
        // Off by one either way: the trailer is not where 9 points.
        for wrong in ["54", "56"] {
            let s = String::from_utf8(good.clone()).unwrap().replacen("9=55", &format!("9={wrong}"), 1);
            let raw = s.into_bytes();
            let r = frame_len(&raw).and_then(|_| decode(&raw).map(|_| ()));
            assert!(r.is_err(), "9={wrong}");
        }
        // Zero padding up to 7 digits is accepted, 8 digits are not.
        assert!(frame_len(b"8=FIX.4.4\x019=0000055\x01").unwrap().is_none());
        assert_eq!(frame_len(b"8=FIX.4.4\x019=00000055\x01"), Err(DecodeError::BadBodyLength));
        assert_eq!(frame_len(b"8=FIX.4.4\x019=\x01"), Err(DecodeError::BadBodyLength));
        assert_eq!(frame_len(b"8=FIX.4.4\x019=5x\x01"), Err(DecodeError::BadBodyLength));
        assert_eq!(frame_len(b"8=FIX.4.4\x019=9999999\x01"), Err(DecodeError::BodyTooLong(9_999_999)));
        assert_eq!(frame_len(b"8=FIX.4.2\x019=5\x01"), Err(DecodeError::BadBeginString));
        assert_eq!(frame_len(b"9=5\x01"), Err(DecodeError::BadBeginString));
        assert_eq!(decode(&good[..good.len() - 1]).err(), Some(DecodeError::Truncated));
        let mut two = good.clone();
        two.extend_from_slice(&good);
        assert_eq!(frame_len(&two), Ok(Some(good.len())));
        assert_eq!(decode(&two).err(), Some(DecodeError::TrailingBytes));
    }

    #[test]
    fn every_prefix_of_a_frame_asks_for_more() {
        let raw = wire(GOLDEN_OK[0].0);
        for n in 0..raw.len() {
            assert_eq!(frame_len(&raw[..n]), Ok(None), "prefix {n}");
        }
    }

    #[test]
    fn malformed_fields_are_errors() {
        for body in ["35=0|34=|", "35=0|034=1|", "35=0|x=1|", "35=0|34", "35=0|0=1|", "35=|", "34=1|35=0|"] {
            let mut enc = Encoder::new();
            enc.body.extend_from_slice(&wire(body));
            let mut out = Vec::new();
            enc.finish(&mut out).unwrap();
            assert!(decode(&out).is_err(), "{body}");
        }
    }

    #[test]
    fn mutated_and_random_bytes_never_panic() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let samples: Vec<Vec<u8>> = GOLDEN_OK.iter().map(|(d, _)| wire(d)).collect();
        for i in 0..20_000 {
            let mut raw = samples[i % samples.len()].clone();
            match rnd() % 4 {
                0 => {
                    let at = (rnd() as usize) % raw.len();
                    raw[at] = rnd() as u8;
                }
                1 => raw.truncate((rnd() as usize) % raw.len()),
                2 => {
                    let at = (rnd() as usize) % raw.len();
                    raw.insert(at, if rnd() % 2 == 0 { SOH } else { b'=' });
                }
                _ => raw = (0..(rnd() % 300)).map(|_| rnd() as u8).collect(),
            }
            let _ = frame_len(&raw);
            if let Ok(msg) = decode(&raw) {
                let _ = msg.seq_num();
                let _ = msg.fields().count();
            }
        }
    }

    #[test]
    fn encoder_refuses_soh_and_empty_values() {
        let mut enc = Encoder::new();
        enc.begin(b"D").str(55, "BTC\x01USDT").str(11, "x");
        assert_eq!(enc.finish(&mut Vec::new()), Err(EncodeError::InvalidValue { tag: 55 }));
        enc.begin(b"D").str(58, "");
        assert_eq!(enc.finish(&mut Vec::new()), Err(EncodeError::InvalidValue { tag: 58 }));
        // The error does not leak into the next message.
        enc.begin(b"0");
        assert!(enc.finish(&mut Vec::new()).is_ok());
    }

    #[test]
    fn numbers_and_decimals() {
        assert_eq!(parse_u64(b"18446744073709551615"), Some(u64::MAX));
        assert_eq!(parse_u64(b"18446744073709551616"), None);
        assert_eq!(parse_i64(b"-1013"), Some(-1013));
        assert_eq!(parse_i64(b"-9223372036854775808"), Some(i64::MIN));
        assert_eq!(parse_i64(b"9223372036854775808"), None);
        assert_eq!(parse_i64(b"-"), None);
        assert_eq!(parse_decimal(b"0.00000000"), Some(dec!(0)));
        assert_eq!(parse_decimal(b"5.10000000"), Some(dec!(5.1)));
        assert_eq!(parse_decimal(b"1e5"), None);
        assert_eq!(parse_decimal(b""), None);
        let mut enc = Encoder::new();
        enc.begin(b"D").decimal(38, dec!(5.000)).decimal(44, dec!(0.00012300)).int(25016, -1013);
        let mut out = Vec::new();
        enc.finish(&mut out).unwrap();
        let msg = decode(&out).unwrap();
        assert_eq!(msg.get(38), Some(&b"5"[..]));
        assert_eq!(msg.get(44), Some(&b"0.000123"[..]));
        assert_eq!(msg.get(25016), Some(&b"-1013"[..]));
    }

    #[test]
    fn timestamps_round_trip() {
        let ts = Utc.with_ymd_and_hms(2024, 6, 27, 11, 17, 25).unwrap() + chrono::TimeDelta::milliseconds(223);
        let mut out = Vec::new();
        write_utc_timestamp_ms(&mut out, ts);
        assert_eq!(out, b"20240627-11:17:25.223");
        assert_eq!(parse_utc_timestamp(&out), Some(ts));
        let micros = parse_utc_timestamp(b"20240612-08:52:21.636837").unwrap();
        assert_eq!(micros.timestamp_subsec_micros(), 636_837);
        assert!(parse_utc_timestamp(b"20240612-08:52:21").is_some());
        for bad in [&b"20241312-08:52:21"[..], b"20240230-08:52:21", b"20240612-25:00:00", b"20240612 08:52:21", b"20240612-08:52:21.", b"20240612-08:52:21.1234567890", b"2024"] {
            assert_eq!(parse_utc_timestamp(bad), None, "{}", String::from_utf8_lossy(bad));
        }
    }
}
