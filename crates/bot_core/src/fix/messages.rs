//! Binance spot FIX messages: outbound bodies and borrowed inbound views.
//!
//! Outbound bodies write their fields in ascending tag order, as the Binance
//! samples do, so encodes compare byte for byte with the documentation.
//! Inbound views ([`ExecReport`], [`CancelReject`], [`SessionReject`]) are
//! parsed in one pass over the fields and borrow from the frame.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::types::Side;

use super::codec::{
    parse_bool, parse_decimal, parse_i64, parse_u64, parse_utc_timestamp, tag, DecodeError, Encoder, FieldIter,
    FixMessage,
};

/// `MessageHandling (25035)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageHandling {
    /// The exchange may reorder in-flight messages (faster).
    Unordered = 1,
    /// Processed in `MsgSeqNum` order.
    Sequential = 2,
}

/// `ResponseMode (25036)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseMode {
    /// Every execution report of the account (default).
    Everything = 1,
    /// Only the answers to this session's requests.
    OnlyAcks = 2,
}

/// `OrdType (40)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrdType {
    Market,
    Limit,
    /// `STOP_LOSS` / `TAKE_PROFIT`: a market order once triggered.
    Stop,
    StopLimit,
}

impl OrdType {
    const fn code(self) -> u8 {
        match self {
            Self::Market => b'1',
            Self::Limit => b'2',
            Self::Stop => b'3',
            Self::StopLimit => b'4',
        }
    }
}

/// `TimeInForce (59)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeInForce {
    Gtc,
    Ioc,
    Fok,
}

impl TimeInForce {
    const fn code(self) -> u8 {
        match self {
            Self::Gtc => b'1',
            Self::Ioc => b'3',
            Self::Fok => b'4',
        }
    }
}

/// `TriggerPriceDirection (1109)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerDirection {
    Up,
    Down,
}

/// Price trigger of a stop order (`1100=4|1101=1|1102=..|1107=2|1109=U/D`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trigger {
    pub price: Decimal,
    pub direction: TriggerDirection,
}

const fn side_code(side: Side) -> u8 {
    match side {
        Side::Buy => b'1',
        Side::Sell => b'2',
    }
}

/// `Logon <A>` body.
#[derive(Debug, Clone, Copy)]
pub struct LogonBody<'a> {
    /// `RawData (96)`: base64 signature of the logon payload.
    pub raw_data: &'a str,
    pub heartbeat_secs: u32,
    /// `Username (553)`: the API key (public part).
    pub username: &'a str,
    pub message_handling: MessageHandling,
    pub response_mode: Option<ResponseMode>,
}

impl LogonBody<'_> {
    pub fn write(&self, enc: &mut Encoder) {
        enc.uint(tag::RAW_DATA_LENGTH, self.raw_data.len() as u64)
            .str(tag::RAW_DATA, self.raw_data)
            .uint(tag::ENCRYPT_METHOD, 0)
            .uint(tag::HEART_BT_INT, u64::from(self.heartbeat_secs))
            .bool(tag::RESET_SEQ_NUM_FLAG, true)
            .str(tag::USERNAME, self.username)
            .uint(tag::MESSAGE_HANDLING, self.message_handling as u64);
        if let Some(mode) = self.response_mode {
            enc.uint(tag::RESPONSE_MODE, mode as u64);
        }
    }
}

/// New-order fields shared by `NewOrderSingle <D>` and `XCN`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewOrder<'a> {
    pub cl_ord_id: &'a str,
    pub symbol: &'a str,
    pub side: Side,
    pub ord_type: OrdType,
    pub qty: Decimal,
    pub price: Option<Decimal>,
    pub tif: Option<TimeInForce>,
    /// `ExecInst (18) = 6`: `LIMIT_MAKER` (post-only).
    pub post_only: bool,
    /// `MaxFloor (111)`: iceberg visible size.
    pub max_floor: Option<Decimal>,
    pub trigger: Option<Trigger>,
}

/// The cancel half of `OrderCancelRequestAndNewOrderSingle <XCN>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CancelPart<'a> {
    /// `OrderID (37)` of the order to cancel (the faster lookup).
    pub order_id: Option<u64>,
    /// `OrigClOrdID (41)` of the order to cancel.
    pub orig_cl_ord_id: Option<&'a str>,
    /// `CancelClOrdID (25034)`.
    pub cancel_cl_ord_id: Option<&'a str>,
    /// `25033`: `true` = `STOP_ON_FAILURE` (1), `false` = `ALLOW_FAILURE` (2).
    pub stop_on_failure: bool,
}

impl NewOrder<'_> {
    /// `NewOrderSingle <D>` body.
    pub fn write(&self, enc: &mut Encoder) {
        self.write_with(enc, None);
    }

    /// `XCN` body: the new order with the cancel fields merged in tag order.
    pub fn write_cancel_replace(&self, enc: &mut Encoder, cancel: &CancelPart<'_>) {
        self.write_with(enc, Some(cancel));
    }

    fn write_with(&self, enc: &mut Encoder, cancel: Option<&CancelPart<'_>>) {
        enc.str(tag::CL_ORD_ID, self.cl_ord_id);
        if self.post_only {
            enc.char(tag::EXEC_INST, b'6');
        }
        if let Some(id) = cancel.and_then(|c| c.order_id) {
            enc.uint(tag::ORDER_ID, id);
        }
        enc.decimal(tag::ORDER_QTY, self.qty).char(tag::ORD_TYPE, self.ord_type.code());
        if let Some(orig) = cancel.and_then(|c| c.orig_cl_ord_id) {
            enc.str(tag::ORIG_CL_ORD_ID, orig);
        }
        if let Some(px) = self.price {
            enc.decimal(tag::PRICE, px);
        }
        enc.char(tag::SIDE, side_code(self.side)).str(tag::SYMBOL, self.symbol);
        if let Some(tif) = self.tif {
            enc.char(tag::TIME_IN_FORCE, tif.code());
        }
        if let Some(floor) = self.max_floor {
            enc.decimal(tag::MAX_FLOOR, floor);
        }
        if let Some(t) = self.trigger {
            enc.char(tag::TRIGGER_TYPE, b'4')
                .char(tag::TRIGGER_ACTION, b'1')
                .decimal(tag::TRIGGER_PRICE, t.price)
                .char(tag::TRIGGER_PRICE_TYPE, b'2')
                .char(
                    tag::TRIGGER_PRICE_DIRECTION,
                    match t.direction {
                        TriggerDirection::Up => b'U',
                        TriggerDirection::Down => b'D',
                    },
                );
        }
        if let Some(c) = cancel {
            enc.uint(tag::CANCEL_REPLACE_MODE, if c.stop_on_failure { 1 } else { 2 });
            if let Some(id) = c.cancel_cl_ord_id {
                enc.str(tag::CANCEL_CL_ORD_ID, id);
            }
        }
    }
}

/// `OrderCancelRequest <F>` body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CancelRequest<'a> {
    pub cl_ord_id: &'a str,
    pub order_id: Option<u64>,
    pub orig_cl_ord_id: Option<&'a str>,
    pub symbol: &'a str,
}

impl CancelRequest<'_> {
    pub fn write(&self, enc: &mut Encoder) {
        enc.str(tag::CL_ORD_ID, self.cl_ord_id);
        if let Some(id) = self.order_id {
            enc.uint(tag::ORDER_ID, id);
        }
        if let Some(orig) = self.orig_cl_ord_id {
            enc.str(tag::ORIG_CL_ORD_ID, orig);
        }
        enc.str(tag::SYMBOL, self.symbol);
    }
}

/// `ExecType (150)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecType {
    New,
    Canceled,
    Replaced,
    Rejected,
    Trade,
    Expired,
    Other(u8),
}

impl ExecType {
    const fn from_code(c: u8) -> Self {
        match c {
            b'0' => Self::New,
            b'4' => Self::Canceled,
            b'5' => Self::Replaced,
            b'8' => Self::Rejected,
            b'F' => Self::Trade,
            b'C' => Self::Expired,
            other => Self::Other(other),
        }
    }
}

/// `OrdStatus (39)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrdStatus {
    New,
    PartiallyFilled,
    Filled,
    Canceled,
    PendingCancel,
    Rejected,
    PendingNew,
    Expired,
    Other(u8),
}

impl OrdStatus {
    const fn from_code(c: u8) -> Self {
        match c {
            b'0' => Self::New,
            b'1' => Self::PartiallyFilled,
            b'2' => Self::Filled,
            b'4' => Self::Canceled,
            b'6' => Self::PendingCancel,
            b'8' => Self::Rejected,
            b'A' => Self::PendingNew,
            b'C' => Self::Expired,
            other => Self::Other(other),
        }
    }
}

/// One entry of the `NoMiscFees (136)` group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MiscFee<'a> {
    pub amount: Decimal,
    pub currency: &'a str,
    pub fee_type: u64,
}

/// The `NoMiscFees (136)` group, validated at parse time, read lazily.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MiscFees<'a> {
    raw: &'a [u8],
}

impl<'a> MiscFees<'a> {
    /// The fee entries in wire order.
    pub fn entries(&self) -> impl Iterator<Item = MiscFee<'a>> + 'a {
        let mut fields = FieldIter::new(self.raw).map_while(Result::ok).peekable();
        std::iter::from_fn(move || {
            let first = fields.next()?;
            let mut fee = MiscFee { amount: parse_decimal(first.value)?, currency: "", fee_type: 0 };
            while let Some(f) = fields.next_if(|f| f.tag != tag::MISC_FEE_AMT) {
                match f.tag {
                    tag::MISC_FEE_CURR => fee.currency = std::str::from_utf8(f.value).ok()?,
                    tag::MISC_FEE_TYPE => fee.fee_type = parse_u64(f.value)?,
                    _ => {}
                }
            }
            Some(fee)
        })
    }
}

fn utf8(tag: u32, v: &[u8]) -> Result<&str, DecodeError> {
    std::str::from_utf8(v).map_err(|_| DecodeError::BadValue { tag })
}

fn dec(tag: u32, v: &[u8]) -> Result<Decimal, DecodeError> {
    parse_decimal(v).ok_or(DecodeError::BadValue { tag })
}

fn single_char(tag: u32, v: &[u8]) -> Result<u8, DecodeError> {
    match v {
        [c] => Ok(*c),
        _ => Err(DecodeError::BadValue { tag }),
    }
}

/// `ExecutionReport <8>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecReport<'a> {
    pub cl_ord_id: Option<&'a str>,
    pub orig_cl_ord_id: Option<&'a str>,
    pub order_id: Option<u64>,
    pub exec_id: Option<&'a str>,
    pub exec_type: ExecType,
    pub ord_status: OrdStatus,
    pub side: Side,
    pub symbol: &'a str,
    pub order_qty: Option<Decimal>,
    pub price: Option<Decimal>,
    pub cum_qty: Decimal,
    pub leaves_qty: Option<Decimal>,
    pub cum_quote_qty: Option<Decimal>,
    pub last_px: Option<Decimal>,
    pub last_qty: Decimal,
    /// `AggressorIndicator (1057)`: `true` = this order took liquidity.
    pub aggressor: Option<bool>,
    pub transact_time: Option<DateTime<Utc>>,
    pub error_code: Option<i64>,
    pub text: Option<&'a str>,
    pub fees: MiscFees<'a>,
}

/// Fields collected by the one-pass [`ExecReport::parse`].
#[derive(Default)]
struct ErFields<'a> {
    exec_type: Option<u8>,
    ord_status: Option<u8>,
    side: Option<Side>,
    symbol: Option<&'a str>,
    cum_qty: Option<Decimal>,
    last_qty: Option<Decimal>,
}

impl<'a> ExecReport<'a> {
    const fn blank() -> Self {
        ExecReport {
            cl_ord_id: None,
            orig_cl_ord_id: None,
            order_id: None,
            exec_id: None,
            exec_type: ExecType::Other(0),
            ord_status: OrdStatus::Other(0),
            side: Side::Buy,
            symbol: "",
            order_qty: None,
            price: None,
            cum_qty: Decimal::ZERO,
            leaves_qty: None,
            cum_quote_qty: None,
            last_px: None,
            last_qty: Decimal::ZERO,
            aggressor: None,
            transact_time: None,
            error_code: None,
            text: None,
            fees: MiscFees { raw: &[] },
        }
    }

    /// Parses an `ExecutionReport <8>`. Required: 150, 39, 54, 55, 14, 32.
    pub fn parse(msg: &FixMessage<'a>) -> Result<Self, DecodeError> {
        let mut r = ErFields::default();
        let mut er = Self::blank();
        let mut fields = msg.fields();
        while let Some(field) = fields.next() {
            let f = field?;
            let v = f.value;
            match f.tag {
                tag::CL_ORD_ID => er.cl_ord_id = Some(utf8(f.tag, v)?),
                tag::ORIG_CL_ORD_ID => er.orig_cl_ord_id = Some(utf8(f.tag, v)?),
                tag::ORDER_ID => er.order_id = Some(parse_u64(v).ok_or(DecodeError::BadValue { tag: f.tag })?),
                tag::EXEC_ID => er.exec_id = Some(utf8(f.tag, v)?),
                tag::EXEC_TYPE => r.exec_type = Some(single_char(f.tag, v)?),
                tag::ORD_STATUS => r.ord_status = Some(single_char(f.tag, v)?),
                tag::SIDE => {
                    r.side = Some(match v {
                        b"1" => Side::Buy,
                        b"2" => Side::Sell,
                        _ => return Err(DecodeError::BadValue { tag: f.tag }),
                    });
                }
                tag::SYMBOL => r.symbol = Some(utf8(f.tag, v)?),
                tag::ORDER_QTY => er.order_qty = Some(dec(f.tag, v)?),
                tag::PRICE => er.price = Some(dec(f.tag, v)?),
                tag::CUM_QTY => r.cum_qty = Some(dec(f.tag, v)?),
                tag::LEAVES_QTY => er.leaves_qty = Some(dec(f.tag, v)?),
                tag::CUM_QUOTE_QTY => er.cum_quote_qty = Some(dec(f.tag, v)?),
                tag::LAST_PX => er.last_px = Some(dec(f.tag, v)?),
                tag::LAST_QTY => r.last_qty = Some(dec(f.tag, v)?),
                tag::AGGRESSOR_INDICATOR => {
                    er.aggressor = Some(parse_bool(v).ok_or(DecodeError::BadValue { tag: f.tag })?);
                }
                tag::TRANSACT_TIME => {
                    er.transact_time = Some(parse_utc_timestamp(v).ok_or(DecodeError::BadValue { tag: f.tag })?);
                }
                tag::ERROR_CODE => er.error_code = Some(parse_i64(v).ok_or(DecodeError::BadValue { tag: f.tag })?),
                tag::TEXT => er.text = Some(utf8(f.tag, v)?),
                tag::NO_MISC_FEES => {
                    let count = parse_u64(v).ok_or(DecodeError::BadValue { tag: f.tag })?;
                    let group_start = fields.offset();
                    let raw = &msg.body()[group_start..];
                    let (len, entries) = scan_fee_group(raw)?;
                    if entries != count {
                        return Err(DecodeError::GroupCount { tag: tag::NO_MISC_FEES });
                    }
                    er.fees = MiscFees { raw: &raw[..len] };
                    // Skip the group's fields in the outer pass.
                    while fields.offset() < group_start + len {
                        if fields.next().transpose()?.is_none() {
                            break;
                        }
                    }
                }
                tag::MISC_FEE_AMT | tag::MISC_FEE_CURR | tag::MISC_FEE_TYPE => {
                    return Err(DecodeError::GroupCount { tag: tag::NO_MISC_FEES });
                }
                _ => {}
            }
        }
        er.exec_type = ExecType::from_code(r.exec_type.ok_or(DecodeError::MissingField { tag: tag::EXEC_TYPE })?);
        er.ord_status = OrdStatus::from_code(r.ord_status.ok_or(DecodeError::MissingField { tag: tag::ORD_STATUS })?);
        er.side = r.side.ok_or(DecodeError::MissingField { tag: tag::SIDE })?;
        er.symbol = r.symbol.ok_or(DecodeError::MissingField { tag: tag::SYMBOL })?;
        er.cum_qty = r.cum_qty.ok_or(DecodeError::MissingField { tag: tag::CUM_QTY })?;
        er.last_qty = r.last_qty.ok_or(DecodeError::MissingField { tag: tag::LAST_QTY })?;
        Ok(er)
    }
}

/// Scans a fee group from its first entry: returns `(byte length, entries)`.
/// Each entry starts with 137 and must carry 138 and 139.
fn scan_fee_group(raw: &[u8]) -> Result<(usize, u64), DecodeError> {
    let mut fields = FieldIter::new(raw);
    let mut entries = 0u64;
    let mut have = (false, false);
    let mut len = 0;
    while let Some(field) = fields.next() {
        let f = field?;
        match f.tag {
            tag::MISC_FEE_AMT => {
                if entries > 0 && have != (true, true) {
                    return Err(DecodeError::GroupCount { tag: tag::NO_MISC_FEES });
                }
                parse_decimal(f.value).ok_or(DecodeError::BadValue { tag: f.tag })?;
                entries += 1;
                have = (false, false);
            }
            tag::MISC_FEE_CURR if entries > 0 => {
                utf8(f.tag, f.value)?;
                have.0 = true;
            }
            tag::MISC_FEE_TYPE if entries > 0 => {
                parse_u64(f.value).ok_or(DecodeError::BadValue { tag: f.tag })?;
                have.1 = true;
            }
            _ => break,
        }
        len = fields.offset();
    }
    if entries > 0 && have != (true, true) {
        return Err(DecodeError::GroupCount { tag: tag::NO_MISC_FEES });
    }
    Ok((len, entries))
}

/// `OrderCancelReject <9>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CancelReject<'a> {
    /// `ClOrdID (11)` of the cancel request.
    pub cl_ord_id: &'a str,
    pub orig_cl_ord_id: Option<&'a str>,
    pub order_id: Option<u64>,
    pub error_code: Option<i64>,
    pub text: Option<&'a str>,
}

impl<'a> CancelReject<'a> {
    pub fn parse(msg: &FixMessage<'a>) -> Result<Self, DecodeError> {
        let mut out = CancelReject { cl_ord_id: "", orig_cl_ord_id: None, order_id: None, error_code: None, text: None };
        let mut have_id = false;
        for field in msg.fields() {
            let f = field?;
            match f.tag {
                tag::CL_ORD_ID => {
                    out.cl_ord_id = utf8(f.tag, f.value)?;
                    have_id = true;
                }
                tag::ORIG_CL_ORD_ID => out.orig_cl_ord_id = Some(utf8(f.tag, f.value)?),
                tag::ORDER_ID => out.order_id = Some(parse_u64(f.value).ok_or(DecodeError::BadValue { tag: f.tag })?),
                tag::ERROR_CODE => {
                    out.error_code = Some(parse_i64(f.value).ok_or(DecodeError::BadValue { tag: f.tag })?);
                }
                tag::TEXT => out.text = Some(utf8(f.tag, f.value)?),
                _ => {}
            }
        }
        if !have_id {
            return Err(DecodeError::MissingField { tag: tag::CL_ORD_ID });
        }
        Ok(out)
    }
}

/// Session-level `Reject <3>`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionReject<'a> {
    pub ref_seq_num: Option<u64>,
    pub ref_tag_id: Option<u64>,
    pub ref_msg_type: Option<&'a str>,
    pub reason: Option<u64>,
    pub error_code: Option<i64>,
    pub text: Option<&'a str>,
}

impl<'a> SessionReject<'a> {
    pub fn parse(msg: &FixMessage<'a>) -> Result<Self, DecodeError> {
        let mut out = SessionReject::default();
        for field in msg.fields() {
            let f = field?;
            let bad = DecodeError::BadValue { tag: f.tag };
            match f.tag {
                tag::REF_SEQ_NUM => out.ref_seq_num = Some(parse_u64(f.value).ok_or(bad)?),
                tag::REF_TAG_ID => out.ref_tag_id = Some(parse_u64(f.value).ok_or(bad)?),
                tag::REF_MSG_TYPE => out.ref_msg_type = Some(utf8(f.tag, f.value)?),
                tag::SESSION_REJECT_REASON => out.reason = Some(parse_u64(f.value).ok_or(bad)?),
                tag::ERROR_CODE => out.error_code = Some(parse_i64(f.value).ok_or(bad)?),
                tag::TEXT => out.text = Some(utf8(f.tag, f.value)?),
                _ => {}
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::super::codec::tests::with_true_sum;
    use super::super::codec::decode;
    use super::*;
    use chrono::TimeZone;
    use rust_decimal_macros::dec;

    fn header(enc: &mut Encoder, mt: &[u8], seq: u64, sender: &str, ts: &str) {
        enc.begin(mt).uint(tag::MSG_SEQ_NUM, seq).str(tag::SENDER_COMP_ID, sender).str(tag::SENDING_TIME, ts).str(
            tag::TARGET_COMP_ID,
            "SPOT",
        );
    }

    fn limit(cl: &str) -> NewOrder<'_> {
        NewOrder {
            cl_ord_id: cl,
            symbol: "LTCBNB",
            side: Side::Buy,
            ord_type: OrdType::Limit,
            qty: dec!(5),
            price: Some(dec!(10)),
            tif: Some(TimeInForce::Fok),
            post_only: false,
            max_floor: None,
            trigger: None,
        }
    }

    #[test]
    fn new_order_single_matches_doc_sample() {
        let mut enc = Encoder::new();
        header(&mut enc, b"D", 2, "qNXO12fH", "20240611-09:01:46.228");
        limit("1718096506197867067").write(&mut enc);
        let mut out = Vec::new();
        enc.finish(&mut out).unwrap();
        // The doc prints CheckSum 016; the bytes sum to 048 (see codec tests).
        let doc = "8=FIX.4.4|9=114|35=D|34=2|49=qNXO12fH|52=20240611-09:01:46.228|56=SPOT|11=1718096506197867067|38=5|40=2|44=10|54=1|55=LTCBNB|59=4|10=016|";
        assert_eq!(out, with_true_sum(doc));
    }

    #[test]
    fn cancel_request_matches_doc_sample() {
        let mut enc = Encoder::new();
        header(&mut enc, b"F", 2, "ieBwvCKy", "20240613-01:11:13.784");
        CancelRequest { cl_ord_id: "1718241073695674483", order_id: Some(2), orig_cl_ord_id: None, symbol: "LTCBNB" }
            .write(&mut enc);
        let mut out = Vec::new();
        enc.finish(&mut out).unwrap();
        let doc = "8=FIX.4.4|9=93|35=F|34=2|49=ieBwvCKy|52=20240613-01:11:13.784|56=SPOT|11=1718241073695674483|37=2|55=LTCBNB|10=210|";
        assert_eq!(out, with_true_sum(doc));
    }

    #[test]
    fn cancel_replace_matches_doc_sample() {
        let mut enc = Encoder::new();
        header(&mut enc, b"XCN", 2, "JS8iiXK6", "20240613-02:31:53.753");
        let new = NewOrder {
            price: Some(dec!(4)),
            tif: Some(TimeInForce::Gtc),
            max_floor: Some(dec!(1)),
            ..limit("1718245913721036458")
        };
        let cancel = CancelPart {
            order_id: Some(8),
            orig_cl_ord_id: None,
            cancel_cl_ord_id: Some("1718245913721036819"),
            stop_on_failure: true,
        };
        new.write_cancel_replace(&mut enc, &cancel);
        let mut out = Vec::new();
        enc.finish(&mut out).unwrap();
        let doc = "8=FIX.4.4|9=160|35=XCN|34=2|49=JS8iiXK6|52=20240613-02:31:53.753|56=SPOT|11=1718245913721036458|37=8|38=5|40=2|44=4|54=1|55=LTCBNB|59=1|111=1|25033=1|25034=1718245913721036819|10=229|";
        assert_eq!(out, with_true_sum(doc));
    }

    #[test]
    fn limit_maker_and_stop_fields() {
        let mut enc = Encoder::new();
        enc.begin(b"D");
        NewOrder { post_only: true, tif: None, ..limit("a") }.write(&mut enc);
        let mut out = Vec::new();
        enc.finish(&mut out).unwrap();
        assert!(out.windows(10).any(|w| w == b"\x0111=a\x0118=6"), "{}", String::from_utf8_lossy(&out));
        assert!(decode(&out).unwrap().get(tag::TIME_IN_FORCE).is_none());
        enc.begin(b"D");
        let stop = Trigger { price: dec!(9.5), direction: TriggerDirection::Down };
        NewOrder { ord_type: OrdType::Stop, price: None, tif: None, trigger: Some(stop), side: Side::Sell, ..limit("b") }
            .write(&mut enc);
        out.clear();
        enc.finish(&mut out).unwrap();
        let s = String::from_utf8(out.iter().map(|&b| if b == 1 { b'|' } else { b }).collect()).unwrap();
        assert!(s.contains("|40=3|54=2|55=LTCBNB|1100=4|1101=1|1102=9.5|1107=2|1109=D|"), "{s}");
    }

    #[test]
    fn execution_report_doc_sample_parses() {
        let doc = "8=FIX.4.4|9=330|35=8|34=2|49=SPOT|52=20240611-09:01:46.228950|56=qNXO12fH|11=1718096506197867067|14=0.00000000|17=144|32=0.00000000|37=76|38=5.00000000|39=0|40=2|44=10.00000000|54=1|55=LTCBNB|59=4|60=20240611-09:01:46.228000|150=0|151=5.00000000|636=Y|1057=Y|25001=1|25017=0.00000000|25018=20240611-09:01:46.228000|25023=20240611-09:01:46.228000|10=095|";
        let raw = with_true_sum(doc);
        let msg = decode(&raw).unwrap();
        let er = ExecReport::parse(&msg).unwrap();
        assert_eq!(er.cl_ord_id, Some("1718096506197867067"));
        assert_eq!(er.order_id, Some(76));
        assert_eq!(er.exec_id, Some("144"));
        assert_eq!(er.exec_type, ExecType::New);
        assert_eq!(er.ord_status, OrdStatus::New);
        assert_eq!(er.side, Side::Buy);
        assert_eq!(er.symbol, "LTCBNB");
        assert_eq!(er.order_qty, Some(dec!(5)));
        assert_eq!(er.leaves_qty, Some(dec!(5)));
        assert_eq!(er.aggressor, Some(true));
        let ts = Utc.with_ymd_and_hms(2024, 6, 11, 9, 1, 46).unwrap() + chrono::TimeDelta::milliseconds(228);
        assert_eq!(er.transact_time, Some(ts));
        assert_eq!(er.fees.entries().count(), 0);
    }

    fn er_with(extra: &str) -> Vec<u8> {
        let mut enc = Encoder::new();
        enc.begin(b"8").uint(34, 3);
        for part in extra.split('|').filter(|p| !p.is_empty()) {
            let (t, v) = part.split_once('=').unwrap();
            enc.str(t.parse().unwrap(), v);
        }
        let mut out = Vec::new();
        enc.finish(&mut out).unwrap();
        out
    }

    #[test]
    fn misc_fee_group_is_validated_and_read() {
        let base = "11=a|14=1|31=100|32=1|39=2|54=2|55=BTCUSDT|150=F|";
        let raw = er_with(&format!("{base}136=2|137=0.1|138=USDT|139=4|137=0.001|138=BNB|139=4|1057=N|"));
        let msg = decode(&raw).unwrap();
        let er = ExecReport::parse(&msg).unwrap();
        let fees: Vec<_> = er.fees.entries().collect();
        assert_eq!(fees.len(), 2);
        assert_eq!((fees[0].amount, fees[0].currency, fees[0].fee_type), (dec!(0.1), "USDT", 4));
        assert_eq!((fees[1].amount, fees[1].currency), (dec!(0.001), "BNB"));
        assert_eq!(er.aggressor, Some(false), "fields after the group are still read");
        for bad in [
            "136=2|137=0.1|138=USDT|139=4|",
            "136=1|137=0.1|138=USDT|",
            "136=1|138=USDT|139=4|",
            "137=0.1|138=USDT|139=4|",
            "136=x|",
            "136=1|137=abc|138=USDT|139=4|",
        ] {
            let raw = er_with(&format!("{base}{bad}"));
            let msg = decode(&raw).unwrap();
            assert!(ExecReport::parse(&msg).is_err(), "{bad}");
        }
    }

    #[test]
    fn execution_report_required_fields() {
        let full = "14=0|32=0|39=0|54=1|55=X|150=0|";
        assert!(ExecReport::parse(&decode(&er_with(full)).unwrap()).is_ok());
        for drop in ["14=0|", "32=0|", "39=0|", "54=1|", "55=X|", "150=0|"] {
            let raw = er_with(&full.replace(drop, ""));
            assert!(matches!(ExecReport::parse(&decode(&raw).unwrap()), Err(DecodeError::MissingField { .. })), "{drop}");
        }
        for bad in ["54=3|", "150=00|", "14=x|", "37=-1|", "60=2024|", "1057=T|"] {
            let raw = er_with(&format!("{full}{bad}"));
            assert!(ExecReport::parse(&decode(&raw).unwrap()).is_err(), "{bad}");
        }
    }

    #[test]
    fn cancel_reject_doc_sample_parses() {
        let doc = "8=FIX.4.4|9=137|35=9|34=2|49=SPOT|52=20240613-01:12:41.320869|56=OlZb8ht8|11=1718241161272843932|37=2|55=LTCBNB|58=Unknown order sent.|434=1|25016=-1013|10=087|";
        let raw = with_true_sum(doc);
        let r = CancelReject::parse(&decode(&raw).unwrap()).unwrap();
        assert_eq!(r.cl_ord_id, "1718241161272843932");
        assert_eq!(r.order_id, Some(2));
        assert_eq!(r.error_code, Some(-1013));
        assert_eq!(r.text, Some("Unknown order sent."));
        let mut enc = Encoder::new();
        enc.begin(b"9").uint(34, 2).str(58, "x");
        let mut out = Vec::new();
        enc.finish(&mut out).unwrap();
        assert_eq!(CancelReject::parse(&decode(&out).unwrap()).err(), Some(DecodeError::MissingField { tag: 11 }));
    }

    #[test]
    fn session_reject_parses() {
        let mut enc = Encoder::new();
        enc.begin(b"3").uint(34, 2).uint(45, 7).uint(371, 38).str(372, "D").uint(373, 5).int(25016, -1102).str(58, "bad qty");
        let mut out = Vec::new();
        enc.finish(&mut out).unwrap();
        let r = SessionReject::parse(&decode(&out).unwrap()).unwrap();
        assert_eq!(r.ref_seq_num, Some(7));
        assert_eq!(r.ref_tag_id, Some(38));
        assert_eq!(r.ref_msg_type, Some("D"));
        assert_eq!(r.reason, Some(5));
        assert_eq!(r.error_code, Some(-1102));
        assert_eq!(r.text, Some("bad qty"));
    }
}
