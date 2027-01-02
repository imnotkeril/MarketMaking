//! In-memory scripted FIX acceptor (test only): the only [`FixTransport`].
//!
//! It speaks the Binance side of the protocol well enough to script logon,
//! acks, fills, rejects, cancel rejects, sequence gaps, maintenance news and
//! disconnects, and it checks what the client sends (sequence numbers,
//! `CompIDs`, the logon signature) into `violations`.

use std::collections::{HashMap, VecDeque};

use rust_decimal::Decimal;
use rust_decimal_macros::dec;

use super::codec::{decode, frame_len, parse_decimal, parse_u64, tag, Encoder, FixMessage};
use super::signer::logon_payload;
use super::signer::test_signers::TestSigner;
use super::transport::{FixTransport, TransportError};

/// How the acceptor answers a logon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogonScript {
    Accept,
    /// `Logout <5>` with this text.
    Refuse(String),
    /// No answer.
    Silent,
}

/// How the acceptor answers the next new order (`D`, or the new half of `XCN`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrderScript {
    Ack,
    /// Ack, then these fills: `(qty, price, taker)`.
    AckThenFill(Vec<(Decimal, Decimal, bool)>),
    /// `ExecutionReport` with `ExecType = REJECTED`.
    Reject { code: i64, text: String },
    /// `Reject <3>` of the message.
    SessionReject(String),
    Silent,
}

/// How the acceptor answers the next cancel (`F`, or the cancel half of `XCN`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelScript {
    Ack,
    Reject { code: i64, text: String },
    Silent,
}

/// One message the client sent, decoded and owned.
#[derive(Debug, Clone)]
pub struct Received {
    pub msg_type: String,
    pub seq: u32,
    pub fields: Vec<(u32, String)>,
}

impl Received {
    pub fn get(&self, t: u32) -> Option<&str> {
        self.fields.iter().find(|(k, _)| *k == t).map(|(_, v)| v.as_str())
    }
}

#[derive(Debug, Clone)]
struct MockOrder {
    order_id: u64,
    cl_ord_id: String,
    symbol: String,
    side: String,
    qty: Decimal,
    price: Option<Decimal>,
    cum: Decimal,
    cum_quote: Decimal,
    done: bool,
}

/// The acceptor.
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // scripting switches of a test double
pub struct MockAcceptor {
    pub connected: bool,
    pub refuse_connect: bool,
    pub logon: LogonScript,
    pub orders: VecDeque<OrderScript>,
    pub cancels: VecDeque<CancelScript>,
    /// Every message received, across connections.
    pub received: Vec<Received>,
    /// Protocol violations by the client.
    pub violations: Vec<String>,
    pub connections: u32,
    /// Answer `Logout` with a `Logout` acknowledgment.
    pub ack_logout: bool,
    /// Link up, peer silent: frames are produced (sequence numbers move) but
    /// never delivered.
    pub mute: bool,
    client_comp: String,
    expected_in: u32,
    out_seq: u32,
    from_client: Vec<u8>,
    to_client: Vec<u8>,
    book: HashMap<String, MockOrder>,
    next_order_id: u64,
    next_exec_id: u64,
    /// The last frame sent, for duplicate scripting.
    last_frame: Vec<u8>,
}

impl Default for MockAcceptor {
    fn default() -> Self {
        Self {
            connected: false,
            refuse_connect: false,
            logon: LogonScript::Accept,
            orders: VecDeque::new(),
            cancels: VecDeque::new(),
            received: Vec::new(),
            violations: Vec::new(),
            connections: 0,
            ack_logout: true,
            mute: false,
            client_comp: String::new(),
            expected_in: 1,
            out_seq: 1,
            from_client: Vec::new(),
            to_client: Vec::new(),
            book: HashMap::new(),
            next_order_id: 100,
            next_exec_id: 1,
            last_frame: Vec::new(),
        }
    }
}

const TS: &str = "20240611-09:01:46.228950";

impl MockAcceptor {
    /// Messages of one type the client sent, in order.
    pub fn sent_by_client(&self, mt: &str) -> Vec<&Received> {
        self.received.iter().filter(|r| r.msg_type == mt).collect()
    }

    /// Writes one acceptor message (header + `fields`) to the client.
    pub fn push(&mut self, mt: &str, fields: &[(u32, String)]) {
        self.push_with_seq(mt, self.out_seq, fields);
        self.out_seq = self.out_seq.wrapping_add(1);
    }

    /// Writes one acceptor message with an explicit `MsgSeqNum` (resends,
    /// gap fills); the running sequence number is not moved.
    pub fn push_at(&mut self, seq: u32, mt: &str, fields: &[(u32, String)]) {
        self.push_with_seq(mt, seq, fields);
    }

    /// Breaks the checksum of the last frame queued for the client.
    pub fn corrupt_last_checksum(&mut self) {
        let n = self.to_client.len();
        if n >= 2 {
            let d = &mut self.to_client[n - 2];
            *d = if *d == b'9' { b'0' } else { *d + 1 };
        }
    }

    fn push_with_seq(&mut self, mt: &str, seq: u32, fields: &[(u32, String)]) {
        let mut enc = Encoder::new();
        enc.begin(mt.as_bytes())
            .uint(tag::MSG_SEQ_NUM, u64::from(seq))
            .str(tag::SENDER_COMP_ID, "SPOT")
            .str(tag::SENDING_TIME, TS)
            .str(tag::TARGET_COMP_ID, &self.client_comp);
        for (t, v) in fields {
            enc.str(*t, v);
        }
        let mut frame = Vec::new();
        enc.finish(&mut frame).expect("mock frame encodes");
        if !self.mute {
            self.to_client.extend_from_slice(&frame);
        }
        self.last_frame = frame;
    }

    /// Raw bytes to the client (garbage, partial frames...).
    pub fn push_raw(&mut self, bytes: &[u8]) {
        self.to_client.extend_from_slice(bytes);
    }

    /// Re-sends the last frame byte for byte (same `MsgSeqNum`).
    pub fn repeat_last_frame(&mut self) {
        let f = self.last_frame.clone();
        self.to_client.extend_from_slice(&f);
    }

    /// Skips `n` outbound sequence numbers: the client sees a gap.
    pub fn skip_seq(&mut self, n: u32) {
        self.out_seq = self.out_seq.wrapping_add(n);
    }

    /// Drops the connection (pending bytes to the client are lost).
    pub fn drop_connection(&mut self) {
        self.connected = false;
        self.to_client.clear();
        self.from_client.clear();
    }

    fn on_connect(&mut self) {
        self.connected = true;
        self.connections += 1;
        self.expected_in = 1;
        self.out_seq = 1;
        self.from_client.clear();
        self.to_client.clear();
    }

    fn on_bytes(&mut self, bytes: &[u8]) {
        self.from_client.extend_from_slice(bytes);
        loop {
            let n = match frame_len(&self.from_client) {
                Ok(Some(n)) => n,
                Ok(None) => break,
                Err(e) => {
                    self.violations.push(format!("framing: {e}"));
                    self.from_client.clear();
                    break;
                }
            };
            let frame: Vec<u8> = self.from_client.drain(..n).collect();
            match decode(&frame) {
                Ok(msg) => self.on_message(&msg),
                Err(e) => self.violations.push(format!("decode: {e}")),
            }
        }
    }

    fn record(&mut self, msg: &FixMessage<'_>) -> Received {
        let fields = msg
            .fields()
            .map_while(Result::ok)
            .map(|f| (f.tag, String::from_utf8_lossy(f.value).into_owned()))
            .collect();
        let rec = Received {
            msg_type: String::from_utf8_lossy(msg.msg_type()).into_owned(),
            seq: msg.seq_num().unwrap_or(0),
            fields,
        };
        self.received.push(rec.clone());
        rec
    }

    fn on_message(&mut self, msg: &FixMessage<'_>) {
        let rec = self.record(msg);
        if rec.msg_type == "A" {
            self.expected_in = 1;
            self.client_comp = rec.get(tag::SENDER_COMP_ID).unwrap_or_default().to_string();
        }
        if rec.seq != self.expected_in {
            self.violations.push(format!("{} seq {} expected {}", rec.msg_type, rec.seq, self.expected_in));
        }
        self.expected_in = rec.seq.wrapping_add(1);
        if rec.get(tag::TARGET_COMP_ID) != Some("SPOT") || rec.get(tag::SENDER_COMP_ID) != Some(&self.client_comp) {
            self.violations.push(format!("CompIDs of {}", rec.msg_type));
        }
        match rec.msg_type.as_str() {
            "A" => self.on_logon(&rec),
            "1" => {
                let id = rec.get(tag::TEST_REQ_ID).unwrap_or_default().to_string();
                self.push("0", &[(tag::TEST_REQ_ID, id)]);
            }
            "5" if self.ack_logout => self.push("5", &[(tag::TEXT, "Logout acknowledgment.".into())]),
            "D" => {
                let script = self.orders.pop_front().unwrap_or(OrderScript::Ack);
                self.new_order(&rec, &script);
            }
            "F" => self.cancel(&rec),
            "XCN" => self.cancel_replace(&rec),
            _ => {}
        }
    }

    fn on_logon(&mut self, rec: &Received) {
        let mut payload = Vec::new();
        let ts = rec.get(tag::SENDING_TIME).unwrap_or_default();
        logon_payload(&mut payload, &self.client_comp, "SPOT", rec.seq, ts.as_bytes());
        let signature = rec.get(tag::RAW_DATA).unwrap_or_default();
        if signature != TestSigner::expected(&payload) {
            self.violations.push("logon signature".into());
        }
        if rec.get(tag::RAW_DATA_LENGTH).and_then(|v| v.parse::<usize>().ok()) != Some(signature.len()) {
            self.violations.push("RawDataLength".into());
        }
        for (t, want) in [(tag::ENCRYPT_METHOD, "0"), (tag::RESET_SEQ_NUM_FLAG, "Y")] {
            if rec.get(t) != Some(want) {
                self.violations.push(format!("logon tag {t}"));
            }
        }
        match self.logon.clone() {
            LogonScript::Accept => {
                let hb = rec.get(tag::HEART_BT_INT).unwrap_or("30").to_string();
                self.push(
                    "A",
                    &[(tag::ENCRYPT_METHOD, "0".into()), (tag::HEART_BT_INT, hb), (tag::UUID, "mock-uuid".into())],
                );
            }
            LogonScript::Refuse(text) => self.push("5", &[(tag::TEXT, text)]),
            LogonScript::Silent => {}
        }
    }

    fn exec_id(&mut self) -> String {
        self.next_exec_id += 1;
        self.next_exec_id.to_string()
    }

    /// An `ExecutionReport` for `o`, with optional extra fields.
    fn report(&mut self, o: &MockOrder, cl: &str, orig: Option<&str>, exec_type: &str, status: &str, extra: &[(u32, String)]) {
        let mut f = vec![(tag::CL_ORD_ID, cl.to_string()), (tag::CUM_QTY, o.cum.to_string()), (tag::EXEC_ID, self.exec_id())];
        if !extra.iter().any(|(t, _)| *t == tag::LAST_QTY) {
            f.push((tag::LAST_QTY, "0".into()));
        }
        f.push((tag::ORDER_ID, o.order_id.to_string()));
        f.push((tag::ORDER_QTY, o.qty.to_string()));
        f.push((tag::ORD_STATUS, status.into()));
        if let Some(orig) = orig {
            f.push((tag::ORIG_CL_ORD_ID, orig.into()));
        }
        if let Some(px) = o.price {
            f.push((tag::PRICE, px.to_string()));
        }
        f.push((tag::SIDE, o.side.clone()));
        f.push((tag::SYMBOL, o.symbol.clone()));
        f.push((tag::TRANSACT_TIME, "20240611-09:01:46.228000".into()));
        f.push((tag::EXEC_TYPE, exec_type.into()));
        f.push((tag::LEAVES_QTY, if o.done { "0".into() } else { (o.qty - o.cum).to_string() }));
        f.push((tag::CUM_QUOTE_QTY, o.cum_quote.to_string()));
        f.extend_from_slice(extra);
        self.push("8", &f);
    }

    fn new_order(&mut self, rec: &Received, script: &OrderScript) {
        let cl = rec.get(tag::CL_ORD_ID).unwrap_or_default().to_string();
        let mut o = MockOrder {
            order_id: self.next_order_id,
            cl_ord_id: cl.clone(),
            symbol: rec.get(tag::SYMBOL).unwrap_or_default().to_string(),
            side: rec.get(tag::SIDE).unwrap_or("1").to_string(),
            qty: rec.get(tag::ORDER_QTY).and_then(|v| parse_decimal(v.as_bytes())).unwrap_or_default(),
            price: rec.get(tag::PRICE).and_then(|v| parse_decimal(v.as_bytes())),
            cum: Decimal::ZERO,
            cum_quote: Decimal::ZERO,
            done: false,
        };
        self.next_order_id += 1;
        match script {
            OrderScript::Ack | OrderScript::AckThenFill(_) => {
                self.report(&o, &cl, None, "0", "0", &[]);
                self.book.insert(cl.clone(), o.clone());
                if let OrderScript::AckThenFill(fills) = script {
                    for (qty, px, taker) in fills {
                        self.fill(&cl, *qty, *px, *taker);
                    }
                }
            }
            OrderScript::Reject { code, text } => {
                o.done = true;
                self.report(&o, &cl, None, "8", "8", &[(tag::ERROR_CODE, code.to_string()), (tag::TEXT, text.clone())]);
            }
            OrderScript::SessionReject(text) => {
                let fields = [
                    (tag::REF_SEQ_NUM, rec.seq.to_string()),
                    (tag::REF_MSG_TYPE, rec.msg_type.clone()),
                    (tag::SESSION_REJECT_REASON, "5".into()),
                    (tag::ERROR_CODE, "-1102".into()),
                    (tag::TEXT, text.clone()),
                ];
                self.push("3", &fields);
            }
            OrderScript::Silent => {
                self.book.insert(cl, o);
            }
        }
    }

    /// Fills `qty` of a resting order at `price`; the fee is 0.1 % in quote.
    pub fn fill(&mut self, cl_ord_id: &str, qty: Decimal, price: Decimal, taker: bool) {
        let Some(mut o) = self.book.get(cl_ord_id).cloned() else {
            self.violations.push(format!("fill of unknown order {cl_ord_id}"));
            return;
        };
        o.cum += qty;
        o.cum_quote += qty * price;
        o.done = o.cum >= o.qty;
        let status = if o.done { "2" } else { "1" };
        let fee = (qty * price * dec!(0.001)).normalize();
        let extra = [
            (tag::LAST_PX, price.to_string()),
            (tag::LAST_QTY, qty.to_string()),
            (tag::NO_MISC_FEES, "1".into()),
            (tag::MISC_FEE_AMT, fee.to_string()),
            (tag::MISC_FEE_CURR, "USDT".into()),
            (tag::MISC_FEE_TYPE, "4".into()),
            (tag::AGGRESSOR_INDICATOR, if taker { "Y" } else { "N" }.into()),
        ];
        self.report(&o, cl_ord_id, None, "F", status, &extra);
        self.book.insert(cl_ord_id.to_string(), o);
    }

    /// Finds the resting order a cancel names (by `OrderID`, then `OrigClOrdID`).
    fn target(&self, rec: &Received) -> Option<MockOrder> {
        let by_id = rec.get(tag::ORDER_ID).and_then(|v| parse_u64(v.as_bytes()));
        let by_cl = rec.get(tag::ORIG_CL_ORD_ID);
        self.book
            .values()
            .find(|o| by_id.map_or_else(|| Some(o.cl_ord_id.as_str()) == by_cl, |id| id == o.order_id))
            .filter(|o| !o.done)
            .cloned()
    }

    fn cancel_reject(&mut self, cl: &str, rec: &Received, code: i64, text: &str) {
        let mut f = vec![(tag::CL_ORD_ID, cl.to_string())];
        if let Some(id) = rec.get(tag::ORDER_ID) {
            f.push((tag::ORDER_ID, id.into()));
        }
        if let Some(orig) = rec.get(tag::ORIG_CL_ORD_ID) {
            f.push((tag::ORIG_CL_ORD_ID, orig.into()));
        }
        f.push((tag::SYMBOL, rec.get(tag::SYMBOL).unwrap_or_default().into()));
        f.push((tag::TEXT, text.into()));
        f.push((tag::CXL_REJ_RESPONSE_TO, "1".into()));
        f.push((tag::ERROR_CODE, code.to_string()));
        self.push("9", &f);
    }

    /// Runs the cancel half; `true` when the order was canceled.
    fn do_cancel(&mut self, cancel_cl: &str, rec: &Received) -> bool {
        let script = self.cancels.pop_front().unwrap_or(CancelScript::Ack);
        match (script, self.target(rec)) {
            (CancelScript::Silent, _) => false,
            (CancelScript::Reject { code, text }, _) => {
                self.cancel_reject(cancel_cl, rec, code, &text);
                false
            }
            (CancelScript::Ack, None) => {
                self.cancel_reject(cancel_cl, rec, -1013, "Unknown order sent.");
                false
            }
            (CancelScript::Ack, Some(mut o)) => {
                o.done = true;
                let orig = o.cl_ord_id.clone();
                self.report(&o, cancel_cl, Some(&orig), "4", "4", &[]);
                self.book.insert(orig, o);
                true
            }
        }
    }

    fn cancel(&mut self, rec: &Received) {
        let cl = rec.get(tag::CL_ORD_ID).unwrap_or_default().to_string();
        self.do_cancel(&cl, rec);
    }

    fn cancel_replace(&mut self, rec: &Received) {
        let cancel_cl = rec.get(tag::CANCEL_CL_ORD_ID).unwrap_or_default().to_string();
        if self.do_cancel(&cancel_cl, rec) {
            let script = self.orders.pop_front().unwrap_or(OrderScript::Ack);
            self.new_order(rec, &script);
        }
    }
}

/// [`FixTransport`] backed by a [`MockAcceptor`].
#[derive(Debug, Default)]
pub struct MockTransport {
    pub acceptor: MockAcceptor,
}

impl FixTransport for MockTransport {
    fn connect(&mut self) -> Result<(), TransportError> {
        if self.acceptor.refuse_connect {
            return Err(TransportError::Refused("mock refuses".into()));
        }
        self.acceptor.on_connect();
        Ok(())
    }

    fn send(&mut self, bytes: &[u8]) -> Result<(), TransportError> {
        if !self.acceptor.connected {
            return Err(TransportError::Closed);
        }
        self.acceptor.on_bytes(bytes);
        Ok(())
    }

    fn recv(&mut self, buf: &mut Vec<u8>) -> Result<usize, TransportError> {
        if !self.acceptor.connected {
            return Err(TransportError::Closed);
        }
        let n = self.acceptor.to_client.len();
        buf.append(&mut self.acceptor.to_client);
        Ok(n)
    }

    fn close(&mut self) {
        self.acceptor.connected = false;
        self.acceptor.to_client.clear();
    }
}
