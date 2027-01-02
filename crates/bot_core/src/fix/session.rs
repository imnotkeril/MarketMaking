//! FIX 4.4 session layer, sans-IO and clock-explicit.
//!
//! The caller passes `now` to every call (ADR-P2 determinism, like
//! `shared_core::market::Execution`), feeds decoded inbound frames to
//! [`Session::on_message`], drives timers with [`Session::poll`], and sends
//! whatever the session appended to the `out` buffer. Nothing here reads the
//! wall clock or touches a socket.
//!
//! Binance specifics: `ResetSeqNumFlag (141) = Y` on every logon (both sides
//! restart at 1), `ResendRequest <2>` is not supported by the exchange, so the
//! default [`GapPolicy::Reconnect`] ends the session on an inbound gap and the
//! client reconciles; [`GapPolicy::RequestResend`] implements the standard
//! FIX recovery for acceptors that do support it. A `ResendRequest` from the
//! peer is always answered with a `SequenceReset-GapFill`: orders are never
//! re-sent (G3/G4: a lost order is an unknown outcome, not something to
//! replay blindly).

use std::fmt;

use chrono::{DateTime, TimeDelta, Utc};

use super::codec::{msg_type, parse_u64, tag, write_utc_timestamp_ms, EncodeError, Encoder, FixMessage};
use super::messages::{LogonBody, MessageHandling, ResponseMode, SessionReject};
use super::signer::{logon_payload, LogonSigner, SignError};

/// What to do when an inbound `MsgSeqNum` skips ahead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GapPolicy {
    /// Deliver the message, log out, reconnect and reconcile (Binance: the
    /// exchange does not support `ResendRequest`).
    Reconnect,
    /// Send `ResendRequest` and accept the resent or gap-filled range.
    RequestResend,
}

/// Session parameters.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// `SenderCompID (49)`: `^[a-zA-Z0-9-_]{1,8}$`, unique per account session.
    pub sender_comp_id: String,
    /// `TargetCompID (56)`: `SPOT` on Binance.
    pub target_comp_id: String,
    /// `HeartBtInt (108)`, 5..=60 seconds.
    pub heartbeat_secs: u32,
    pub message_handling: MessageHandling,
    pub response_mode: Option<ResponseMode>,
    /// `RecvWindow (25000)` on application messages, at most 60 000 ms.
    pub recv_window_ms: Option<u32>,
    pub gap_policy: GapPolicy,
    /// Logon answer deadline.
    pub logon_timeout: TimeDelta,
    /// Logout answer deadline.
    pub logout_timeout: TimeDelta,
}

impl SessionConfig {
    /// Binance spot order-entry defaults.
    #[must_use]
    pub fn binance(sender_comp_id: &str) -> Self {
        Self {
            sender_comp_id: sender_comp_id.to_string(),
            target_comp_id: "SPOT".to_string(),
            heartbeat_secs: 30,
            message_handling: MessageHandling::Unordered,
            response_mode: None,
            recv_window_ms: None,
            gap_policy: GapPolicy::Reconnect,
            logon_timeout: TimeDelta::seconds(10),
            logout_timeout: TimeDelta::seconds(5),
        }
    }

    fn validate(&self) -> Result<(), SessionError> {
        let comp_ok = |s: &str| {
            (1..=8).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        };
        if !comp_ok(&self.sender_comp_id) || !comp_ok(&self.target_comp_id) {
            return Err(SessionError::Config("CompID must match ^[a-zA-Z0-9-_]{1,8}$"));
        }
        if !(5..=60).contains(&self.heartbeat_secs) {
            return Err(SessionError::Config("HeartBtInt must be within 5..=60 s"));
        }
        if self.recv_window_ms.is_some_and(|ms| ms > 60_000) {
            return Err(SessionError::Config("RecvWindow is at most 60000 ms"));
        }
        Ok(())
    }

    fn heartbeat(&self) -> TimeDelta {
        TimeDelta::seconds(i64::from(self.heartbeat_secs))
    }
}

/// Session state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Disconnected,
    AwaitingLogon,
    Active,
    AwaitingLogout,
}

/// Why the session ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    LogonTimeout,
    LogoutTimeout,
    /// No `Heartbeat` answered our `TestRequest` within `HeartBtInt`.
    TestRequestTimeout,
    /// The acceptor answered the logon with `Logout` or `Reject`.
    LogonRefused,
    /// The acceptor logged us out.
    PeerLogout,
    /// Our logout was acknowledged.
    LogoutComplete,
    /// An inbound `MsgSeqNum` was lower than expected without `PossDupFlag`.
    SequenceTooLow { expected: u32, received: u32 },
    /// The acceptor broke the protocol.
    Protocol(&'static str),
}

/// An inbound `MsgSeqNum` gap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gap {
    pub expected: u32,
    pub received: u32,
}

/// Session-level outcome of one inbound message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice<'a> {
    LoggedOn,
    /// `Reject <3>`: one of our messages was refused before processing.
    Rejected(SessionReject<'a>),
    /// `News <B>`: the server is entering maintenance; reconnect.
    Maintenance(&'a str),
    /// The session is over (after any answer was written to `out`).
    Ended { reason: EndReason, text: Option<&'a str> },
}

/// Result of [`Session::on_message`].
#[derive(Debug, Clone, Copy, Default)]
pub struct Inbound<'a> {
    /// An application message for the order layer.
    pub app: Option<FixMessage<'a>>,
    /// An inbound gap was seen (handled per [`GapPolicy`]).
    pub gap: Option<Gap>,
    pub notice: Option<Notice<'a>>,
}

/// Session API misuse or local failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionError {
    Config(&'static str),
    /// The call needs another state.
    WrongState(SessionState),
    Encode(EncodeError),
    Sign(SignError),
}

impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(why) => write!(f, "session config: {why}"),
            Self::WrongState(s) => write!(f, "not allowed in session state {s:?}"),
            Self::Encode(e) => write!(f, "encode: {e}"),
            Self::Sign(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for SessionError {}

impl From<EncodeError> for SessionError {
    fn from(e: EncodeError) -> Self {
        Self::Encode(e)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SeqOrder {
    InOrder,
    Ahead,
    Behind,
}

/// `SEQNUM` rolls over to 0 after `u32::MAX`; compare on the circle.
const fn seq_order(received: u32, expected: u32) -> SeqOrder {
    let d = received.wrapping_sub(expected);
    if d == 0 {
        SeqOrder::InOrder
    } else if d < 1 << 31 {
        SeqOrder::Ahead
    } else {
        SeqOrder::Behind
    }
}

/// Inbound range still owed by a `ResendRequest` (inclusive).
#[derive(Debug, Clone, Copy)]
struct ResendWindow {
    next: u32,
    end: u32,
}

impl ResendWindow {
    fn contains(self, seq: u32) -> bool {
        seq.wrapping_sub(self.next) <= self.end.wrapping_sub(self.next)
    }
}

/// One FIX session (one logon to one TCP connection).
#[derive(Debug)]
pub struct Session {
    cfg: SessionConfig,
    state: SessionState,
    state_since: DateTime<Utc>,
    next_out: u32,
    expected_in: u32,
    last_sent: DateTime<Utc>,
    last_recv: DateTime<Utc>,
    /// Our outstanding `TestRequest`: `(TestReqID, sent at)`.
    test_request: Option<(u64, DateTime<Utc>)>,
    test_request_counter: u64,
    resend: Option<ResendWindow>,
    server_uuid: Option<String>,
    enc: Encoder,
    scratch: Vec<u8>,
}

impl Session {
    pub fn new(cfg: SessionConfig) -> Result<Self, SessionError> {
        cfg.validate()?;
        Ok(Self {
            cfg,
            state: SessionState::Disconnected,
            state_since: DateTime::<Utc>::UNIX_EPOCH,
            next_out: 1,
            expected_in: 1,
            last_sent: DateTime::<Utc>::UNIX_EPOCH,
            last_recv: DateTime::<Utc>::UNIX_EPOCH,
            test_request: None,
            test_request_counter: 0,
            resend: None,
            server_uuid: None,
            enc: Encoder::new(),
            scratch: Vec::with_capacity(64),
        })
    }

    #[must_use]
    pub const fn state(&self) -> SessionState {
        self.state
    }

    #[must_use]
    pub const fn config(&self) -> &SessionConfig {
        &self.cfg
    }

    /// `MsgSeqNum` of the next message we send.
    #[must_use]
    pub const fn next_out_seq(&self) -> u32 {
        self.next_out
    }

    /// `MsgSeqNum` we expect next from the acceptor.
    #[must_use]
    pub const fn expected_in_seq(&self) -> u32 {
        self.expected_in
    }

    /// `UUID (25037)` of the serving FIX API instance, after logon.
    #[must_use]
    pub fn server_uuid(&self) -> Option<&str> {
        self.server_uuid.as_deref()
    }

    fn set_state(&mut self, state: SessionState, now: DateTime<Utc>) {
        self.state = state;
        self.state_since = now;
    }

    /// Writes the `Logon <A>` for a fresh connection (sequence numbers reset to 1).
    pub fn logon(&mut self, now: DateTime<Utc>, signer: &dyn LogonSigner, out: &mut Vec<u8>) -> Result<(), SessionError> {
        if self.state != SessionState::Disconnected {
            return Err(SessionError::WrongState(self.state));
        }
        // The signed payload and the header carry the same SendingTime bytes.
        let mut ts = Vec::with_capacity(21);
        write_utc_timestamp_ms(&mut ts, now);
        let sending_time = std::str::from_utf8(&ts).map_err(|_| SessionError::Config("timestamp"))?;
        logon_payload(&mut self.scratch, &self.cfg.sender_comp_id, &self.cfg.target_comp_id, 1, &ts);
        let signature = signer.sign(&self.scratch).map_err(SessionError::Sign)?;
        self.enc
            .begin(msg_type::LOGON)
            .uint(tag::MSG_SEQ_NUM, 1)
            .str(tag::SENDER_COMP_ID, &self.cfg.sender_comp_id)
            .str(tag::SENDING_TIME, sending_time)
            .str(tag::TARGET_COMP_ID, &self.cfg.target_comp_id);
        LogonBody {
            raw_data: &signature,
            heartbeat_secs: self.cfg.heartbeat_secs,
            username: signer.username(),
            message_handling: self.cfg.message_handling,
            response_mode: self.cfg.response_mode,
        }
        .write(&mut self.enc);
        self.enc.finish(out)?;
        self.next_out = 2;
        self.expected_in = 1;
        self.test_request = None;
        self.resend = None;
        self.server_uuid = None;
        self.last_sent = now;
        self.last_recv = now;
        self.set_state(SessionState::AwaitingLogon, now);
        Ok(())
    }

    fn header(&mut self, mt: &[u8], seq: u32, now: DateTime<Utc>, poss_dup: bool) {
        self.enc.begin(mt).uint(tag::MSG_SEQ_NUM, u64::from(seq));
        if poss_dup {
            self.enc.bool(tag::POSS_DUP_FLAG, true);
        }
        self.enc
            .str(tag::SENDER_COMP_ID, &self.cfg.sender_comp_id)
            .timestamp(tag::SENDING_TIME, now)
            .str(tag::TARGET_COMP_ID, &self.cfg.target_comp_id);
        if poss_dup {
            self.enc.timestamp(tag::ORIG_SENDING_TIME, now);
        }
    }

    /// Writes one message with the next sequence number.
    fn send(
        &mut self,
        now: DateTime<Utc>,
        mt: &[u8],
        recv_window: bool,
        body: impl FnOnce(&mut Encoder),
        out: &mut Vec<u8>,
    ) -> Result<u32, SessionError> {
        let seq = self.next_out;
        self.header(mt, seq, now, false);
        if recv_window {
            if let Some(ms) = self.cfg.recv_window_ms {
                self.enc.uint(tag::RECV_WINDOW, u64::from(ms));
            }
        }
        body(&mut self.enc);
        self.enc.finish(out)?;
        self.next_out = seq.wrapping_add(1);
        self.last_sent = now;
        Ok(seq)
    }

    /// Writes an application message; returns its `MsgSeqNum`.
    pub fn send_app(
        &mut self,
        now: DateTime<Utc>,
        mt: &[u8],
        body: impl FnOnce(&mut Encoder),
        out: &mut Vec<u8>,
    ) -> Result<u32, SessionError> {
        if self.state != SessionState::Active {
            return Err(SessionError::WrongState(self.state));
        }
        self.send(now, mt, true, body, out)
    }

    /// Starts a clean logout.
    pub fn logout(&mut self, now: DateTime<Utc>, text: Option<&str>, out: &mut Vec<u8>) -> Result<(), SessionError> {
        if self.state != SessionState::Active {
            return Err(SessionError::WrongState(self.state));
        }
        self.write_logout(now, text, out)?;
        self.set_state(SessionState::AwaitingLogout, now);
        Ok(())
    }

    fn write_logout(&mut self, now: DateTime<Utc>, text: Option<&str>, out: &mut Vec<u8>) -> Result<u32, SessionError> {
        self.send(
            now,
            msg_type::LOGOUT,
            false,
            |enc| {
                if let Some(t) = text {
                    enc.str(tag::TEXT, t);
                }
            },
            out,
        )
    }

    /// The transport dropped: the session is over without a logout.
    pub fn on_transport_closed(&mut self, now: DateTime<Utc>) {
        self.set_state(SessionState::Disconnected, now);
        self.test_request = None;
        self.resend = None;
    }

    fn end<'a>(&mut self, now: DateTime<Utc>, reason: EndReason, text: Option<&'a str>) -> Inbound<'a> {
        self.set_state(SessionState::Disconnected, now);
        Inbound { notice: Some(Notice::Ended { reason, text }), ..Inbound::default() }
    }

    /// Ends the session for a protocol violation (a `Logout` is written first).
    fn abort<'a>(&mut self, now: DateTime<Utc>, why: &'static str, out: &mut Vec<u8>) -> Inbound<'a> {
        let _ = self.write_logout(now, Some(why), out);
        self.end(now, EndReason::Protocol(why), None)
    }

    /// Handles one decoded inbound frame.
    pub fn on_message<'a>(&mut self, now: DateTime<Utc>, msg: &FixMessage<'a>, out: &mut Vec<u8>) -> Inbound<'a> {
        if self.state == SessionState::Disconnected {
            return Inbound::default();
        }
        self.last_recv = now;
        let comp_ok = msg.get(tag::SENDER_COMP_ID) == Some(self.cfg.target_comp_id.as_bytes())
            && msg.get(tag::TARGET_COMP_ID) == Some(self.cfg.sender_comp_id.as_bytes());
        if !comp_ok {
            return self.abort(now, "CompID mismatch", out);
        }
        let Ok(seq) = msg.seq_num() else {
            return self.abort(now, "bad MsgSeqNum", out);
        };
        let mt = msg.msg_type();
        if self.state == SessionState::AwaitingLogon {
            return self.on_logon_answer(now, msg, seq);
        }
        if mt == msg_type::LOGOUT {
            return self.on_logout(now, msg, out);
        }
        if mt == msg_type::SEQUENCE_RESET && msg.get(tag::GAP_FILL_FLAG) != Some(b"Y") {
            return self.on_sequence_reset(now, msg, out);
        }
        let mut inbound = Inbound::default();
        let in_window = self.resend.is_some_and(|w| w.contains(seq));
        if let Some(w) = self.resend.filter(|_| in_window) {
            self.advance_resend(w, seq.wrapping_add(1));
        } else {
            match seq_order(seq, self.expected_in) {
                SeqOrder::InOrder => self.expected_in = seq.wrapping_add(1),
                SeqOrder::Behind if msg.poss_dup() => return inbound,
                SeqOrder::Behind => {
                    let expected = self.expected_in;
                    let _ = self.write_logout(now, Some("MsgSeqNum too low"), out);
                    return self.end(now, EndReason::SequenceTooLow { expected, received: seq }, None);
                }
                SeqOrder::Ahead => inbound.gap = Some(self.on_gap(now, seq, out)),
            }
        }
        self.dispatch(now, msg, in_window, out, inbound)
    }

    fn on_logon_answer<'a>(&mut self, now: DateTime<Utc>, msg: &FixMessage<'a>, seq: u32) -> Inbound<'a> {
        match msg.msg_type() {
            msg_type::LOGON => {
                self.expected_in = seq.wrapping_add(1);
                self.server_uuid = msg.get_str(tag::UUID).map(str::to_string);
                self.set_state(SessionState::Active, now);
                Inbound { notice: Some(Notice::LoggedOn), ..Inbound::default() }
            }
            msg_type::LOGOUT | msg_type::REJECT => self.end(now, EndReason::LogonRefused, msg.get_str(tag::TEXT)),
            _ => self.end(now, EndReason::Protocol("first answer is not Logon"), None),
        }
    }

    fn on_logout<'a>(&mut self, now: DateTime<Utc>, msg: &FixMessage<'a>, out: &mut Vec<u8>) -> Inbound<'a> {
        let text = msg.get_str(tag::TEXT);
        if self.state == SessionState::AwaitingLogout {
            return self.end(now, EndReason::LogoutComplete, text);
        }
        let _ = self.write_logout(now, None, out);
        self.end(now, EndReason::PeerLogout, text)
    }

    fn on_sequence_reset<'a>(&mut self, now: DateTime<Utc>, msg: &FixMessage<'a>, out: &mut Vec<u8>) -> Inbound<'a> {
        let new = msg.get_u64(tag::NEW_SEQ_NO).ok().flatten().and_then(|n| u32::try_from(n).ok());
        let Some(new) = new else {
            return self.abort(now, "SequenceReset without NewSeqNo", out);
        };
        if seq_order(new, self.expected_in) == SeqOrder::Behind {
            return self.abort(now, "SequenceReset to a lower MsgSeqNum", out);
        }
        self.expected_in = new;
        if let Some(w) = self.resend {
            self.advance_resend(w, new);
        }
        Inbound::default()
    }

    fn advance_resend(&mut self, w: ResendWindow, next: u32) {
        let done = seq_order(next, w.end) == SeqOrder::Ahead;
        self.resend = if done { None } else { Some(ResendWindow { next, end: w.end }) };
    }

    fn on_gap(&mut self, now: DateTime<Utc>, seq: u32, out: &mut Vec<u8>) -> Gap {
        let gap = Gap { expected: self.expected_in, received: seq };
        self.expected_in = seq.wrapping_add(1);
        match self.cfg.gap_policy {
            GapPolicy::RequestResend => {
                // Every gap asks for its own range; one still being resent stays part of the window.
                let begin = u64::from(gap.expected);
                let _ = self.send(
                    now,
                    msg_type::RESEND_REQUEST,
                    false,
                    |enc| {
                        enc.uint(tag::BEGIN_SEQ_NO, begin).uint(tag::END_SEQ_NO, 0);
                    },
                    out,
                );
                let next = self.resend.map_or(gap.expected, |w| w.next);
                self.resend = Some(ResendWindow { next, end: seq.wrapping_sub(1) });
            }
            GapPolicy::Reconnect => {
                if self.state == SessionState::Active {
                    let _ = self.write_logout(now, Some("MsgSeqNum gap"), out);
                    self.set_state(SessionState::AwaitingLogout, now);
                }
            }
        }
        gap
    }

    fn dispatch<'a>(
        &mut self,
        now: DateTime<Utc>,
        msg: &FixMessage<'a>,
        in_window: bool,
        out: &mut Vec<u8>,
        mut inbound: Inbound<'a>,
    ) -> Inbound<'a> {
        match msg.msg_type() {
            msg_type::HEARTBEAT => {
                let id = msg.get(tag::TEST_REQ_ID).and_then(parse_u64);
                if self.test_request.is_some_and(|(want, _)| Some(want) == id) {
                    self.test_request = None;
                }
            }
            msg_type::TEST_REQUEST => {
                let id = msg.get(tag::TEST_REQ_ID);
                let r = self.send(
                    now,
                    msg_type::HEARTBEAT,
                    false,
                    |enc| {
                        if let Some(id) = id {
                            enc.str(tag::TEST_REQ_ID, std::str::from_utf8(id).unwrap_or("?"));
                        }
                    },
                    out,
                );
                if r.is_err() {
                    return self.abort(now, "unanswerable TestReqID", out);
                }
            }
            msg_type::RESEND_REQUEST => self.answer_resend_request(now, msg, out),
            msg_type::SEQUENCE_RESET => {
                // Gap-fill mode (reset mode returned earlier): skip to NewSeqNo.
                if let Some(new) = msg.get_u64(tag::NEW_SEQ_NO).ok().flatten().and_then(|n| u32::try_from(n).ok()) {
                    if let Some(w) = self.resend.filter(|w| in_window && seq_order(new, w.next) == SeqOrder::Ahead) {
                        self.advance_resend(w, new);
                    }
                    if seq_order(new, self.expected_in) == SeqOrder::Ahead {
                        self.expected_in = new;
                    }
                }
            }
            msg_type::REJECT => {
                inbound.notice = Some(Notice::Rejected(SessionReject::parse(msg).unwrap_or_default()));
            }
            msg_type::NEWS => {
                inbound.notice = Some(Notice::Maintenance(msg.get_str(tag::HEADLINE).unwrap_or("")));
            }
            msg_type::LOGON => return self.abort(now, "second Logon in session", out),
            _ => inbound.app = Some(*msg),
        }
        inbound
    }

    /// Answers a peer `ResendRequest` with one `SequenceReset-GapFill` over
    /// the whole range: nothing is re-sent.
    fn answer_resend_request(&mut self, now: DateTime<Utc>, msg: &FixMessage<'_>, out: &mut Vec<u8>) {
        let Some(begin) = msg.get_u64(tag::BEGIN_SEQ_NO).ok().flatten().and_then(|n| u32::try_from(n).ok()) else {
            return;
        };
        if begin == 0 || seq_order(begin, self.next_out) != SeqOrder::Behind {
            return;
        }
        let new = u64::from(self.next_out);
        self.header(msg_type::SEQUENCE_RESET, begin, now, true);
        self.enc.bool(tag::GAP_FILL_FLAG, true).uint(tag::NEW_SEQ_NO, new);
        if self.enc.finish(out).is_ok() {
            self.last_sent = now;
        }
    }

    /// Runs the timers. Returns the reason when the session ended.
    pub fn poll(&mut self, now: DateTime<Utc>, out: &mut Vec<u8>) -> Option<EndReason> {
        let hb = self.cfg.heartbeat();
        let ended = match self.state {
            SessionState::Disconnected => return None,
            SessionState::AwaitingLogon => (now - self.state_since >= self.cfg.logon_timeout).then_some(EndReason::LogonTimeout),
            SessionState::AwaitingLogout => {
                (now - self.state_since >= self.cfg.logout_timeout).then_some(EndReason::LogoutTimeout)
            }
            SessionState::Active => {
                if let Some((_, sent)) = self.test_request {
                    (now - sent >= hb).then_some(EndReason::TestRequestTimeout)
                } else {
                    if now - self.last_recv >= hb {
                        self.test_request_counter += 1;
                        let id = self.test_request_counter;
                        let _ = self.send(
                            now,
                            msg_type::TEST_REQUEST,
                            false,
                            |enc| {
                                enc.uint(tag::TEST_REQ_ID, id);
                            },
                            out,
                        );
                        self.test_request = Some((id, now));
                    }
                    None
                }
            }
        };
        if let Some(reason) = ended {
            self.set_state(SessionState::Disconnected, now);
            return Some(reason);
        }
        if self.state == SessionState::Active && now - self.last_sent >= hb {
            let _ = self.send(now, msg_type::HEARTBEAT, false, |_| {}, out);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::super::codec::{decode, frame_len, wire};
    use super::super::signer::test_signers::{FixedSigner, TestSigner};
    use super::*;
    use chrono::TimeZone;

    fn at(ms: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2024, 6, 11, 9, 44, 0).unwrap() + TimeDelta::milliseconds(ms)
    }

    /// Splits `out` into decoded frames as `(MsgType, raw)`.
    fn frames(out: &[u8]) -> Vec<(String, Vec<u8>)> {
        let mut v = Vec::new();
        let mut pos = 0;
        while let Ok(Some(n)) = frame_len(&out[pos..]) {
            let raw = out[pos..pos + n].to_vec();
            let mt = String::from_utf8(decode(&raw).unwrap().msg_type().to_vec()).unwrap();
            v.push((mt, raw));
            pos += n;
        }
        assert_eq!(pos, out.len(), "out holds whole frames only");
        v
    }

    /// An acceptor-side message to `sender`.
    fn server(mt: &str, seq: u32, sender: &str, extra: &[(u32, &str)]) -> Vec<u8> {
        let mut enc = Encoder::new();
        enc.begin(mt.as_bytes()).uint(34, u64::from(seq)).str(49, "SPOT").str(52, "20240611-09:44:25.544001").str(56, sender);
        for (t, v) in extra {
            enc.str(*t, v);
        }
        let mut out = Vec::new();
        enc.finish(&mut out).unwrap();
        out
    }

    fn active(sender: &str, policy: GapPolicy) -> Session {
        let mut cfg = SessionConfig::binance(sender);
        cfg.gap_policy = policy;
        let mut s = Session::new(cfg).unwrap();
        let mut out = Vec::new();
        s.logon(at(0), &TestSigner::new("k"), &mut out).unwrap();
        let ack = server("A", 1, sender, &[(98, "0"), (108, "30")]);
        let r = s.on_message(at(1), &decode(&ack).unwrap(), &mut out);
        assert_eq!(r.notice, Some(Notice::LoggedOn));
        s
    }

    #[test]
    fn logon_matches_doc_sample_byte_for_byte() {
        let mut cfg = SessionConfig::binance("EXAMPLE");
        cfg.message_handling = MessageHandling::Sequential;
        let mut s = Session::new(cfg).unwrap();
        let signer = FixedSigner {
            username: "sBRXrJx2DsOraMXOaUovEhgVRcjOvCtQwnWj8VxkOh1xqboS02SPGfKi2h8spZJb".into(),
            signature: "4MHXelVVcpkdwuLbl6n73HQUXUf1dse2PCgT1DYqW9w8AVZ1RACFGM+5UdlGPrQHrgtS3CvsRURC1oj73j8gCA==".into(),
            payloads: std::cell::RefCell::default(),
        };
        let now = Utc.with_ymd_and_hms(2024, 6, 27, 11, 17, 25).unwrap() + TimeDelta::milliseconds(223);
        let mut out = Vec::new();
        s.logon(now, &signer, &mut out).unwrap();
        let doc = "8=FIX.4.4|9=247|35=A|34=1|49=EXAMPLE|52=20240627-11:17:25.223|56=SPOT|95=88|96=4MHXelVVcpkdwuLbl6n73HQUXUf1dse2PCgT1DYqW9w8AVZ1RACFGM+5UdlGPrQHrgtS3CvsRURC1oj73j8gCA==|98=0|108=30|141=Y|553=sBRXrJx2DsOraMXOaUovEhgVRcjOvCtQwnWj8VxkOh1xqboS02SPGfKi2h8spZJb|25035=2|10=227|";
        assert_eq!(String::from_utf8_lossy(&out), String::from_utf8_lossy(&wire(doc)));
        // The documented signature payload, in the documented field order.
        assert_eq!(signer.payloads.borrow().as_slice(), [wire("A|EXAMPLE|SPOT|1|20240627-11:17:25.223")]);
        assert_eq!(s.state(), SessionState::AwaitingLogon);
        assert_eq!(s.next_out_seq(), 2);
    }

    #[test]
    fn logon_ack_logout_and_its_ack_follow_the_doc_samples() {
        let mut s = active("GhQHzrLR", GapPolicy::Reconnect);
        let mut out = Vec::new();
        s.send_app(at(10), b"D", |_| {}, &mut out).unwrap(); // seq 2
        for seq in 2..=3 {
            let hb = server("0", seq, "GhQHzrLR", &[]);
            assert!(s.on_message(at(11), &decode(&hb).unwrap(), &mut out).notice.is_none());
        }
        out.clear();
        let t = Utc.with_ymd_and_hms(2024, 6, 11, 9, 44, 25).unwrap() + TimeDelta::milliseconds(543);
        s.logout(t, None, &mut out).unwrap();
        let doc = "8=FIX.4.4|9=55|35=5|34=3|49=GhQHzrLR|52=20240611-09:44:25.543|56=SPOT|10=249|";
        assert_eq!(out, wire(doc));
        assert_eq!(s.state(), SessionState::AwaitingLogout);
        let ack = wire("8=FIX.4.4|9=84|35=5|34=4|49=SPOT|52=20240611-09:44:25.544001|56=GhQHzrLR|58=Logout acknowledgment.|10=212|");
        let r = s.on_message(t, &decode(&ack).unwrap(), &mut out);
        assert_eq!(r.notice, Some(Notice::Ended { reason: EndReason::LogoutComplete, text: Some("Logout acknowledgment.") }));
        assert_eq!(s.state(), SessionState::Disconnected);
    }

    #[test]
    fn logon_answer_doc_sample_activates_and_keeps_uuid() {
        let mut s = Session::new(SessionConfig::binance("5JQmUOsm")).unwrap();
        let mut out = Vec::new();
        s.logon(at(0), &TestSigner::new("k"), &mut out).unwrap();
        let ack = wire("8=FIX.4.4|9=113|35=A|34=1|49=SPOT|52=20240612-08:52:21.636837|56=5JQmUOsm|98=0|108=30|25037=4392a152-3481-4499-921a-6d42c50702e2|10=051|");
        assert_eq!(s.on_message(at(5), &decode(&ack).unwrap(), &mut out).notice, Some(Notice::LoggedOn));
        assert_eq!(s.state(), SessionState::Active);
        assert_eq!(s.server_uuid(), Some("4392a152-3481-4499-921a-6d42c50702e2"));
        assert_eq!(s.expected_in_seq(), 2);
    }

    #[test]
    fn config_is_validated() {
        for bad in ["", "TOOLONG99", "a b", "x|y"] {
            assert!(Session::new(SessionConfig::binance(bad)).is_err(), "{bad:?}");
        }
        let mut cfg = SessionConfig::binance("ok");
        cfg.heartbeat_secs = 4;
        assert!(Session::new(cfg.clone()).is_err());
        cfg.heartbeat_secs = 61;
        assert!(Session::new(cfg.clone()).is_err());
        cfg.heartbeat_secs = 60;
        cfg.recv_window_ms = Some(60_001);
        assert!(Session::new(cfg).is_err());
    }

    #[test]
    fn heartbeat_and_test_request_timers_follow_the_injected_clock() {
        let mut s = active("C1", GapPolicy::Reconnect);
        let mut out = Vec::new();
        assert_eq!(s.poll(at(29_000), &mut out), None);
        assert!(out.is_empty(), "nothing before HeartBtInt");
        // 30 s without traffic either way: TestRequest (which also counts as sent).
        assert_eq!(s.poll(at(30_001), &mut out), None);
        let f = frames(&out);
        assert_eq!(f.iter().map(|(m, _)| m.as_str()).collect::<Vec<_>>(), ["1"]);
        assert_eq!(decode(&f[0].1).unwrap().get(112), Some(&b"1"[..]));
        out.clear();
        // The answer clears it.
        let hb = server("0", 2, "C1", &[(112, "1")]);
        s.on_message(at(31_000), &decode(&hb).unwrap(), &mut out);
        // Our side has been quiet for 30 s since the TestRequest: Heartbeat.
        assert_eq!(s.poll(at(60_001), &mut out), None);
        assert_eq!(frames(&out).iter().map(|(m, _)| m.as_str()).collect::<Vec<_>>(), ["0"]);
        out.clear();
        // Silence again: TestRequest 2, then no answer within HeartBtInt ends it.
        assert_eq!(s.poll(at(61_001), &mut out), None);
        assert_eq!(frames(&out)[0].0, "1");
        assert_eq!(s.poll(at(91_000), &mut out), None);
        assert_eq!(s.poll(at(91_001), &mut out), Some(EndReason::TestRequestTimeout));
        assert_eq!(s.state(), SessionState::Disconnected);
    }

    #[test]
    fn a_wrong_test_req_id_does_not_count_as_an_answer() {
        let mut s = active("C1", GapPolicy::Reconnect);
        let mut out = Vec::new();
        s.poll(at(30_001), &mut out);
        let hb = server("0", 2, "C1", &[(112, "999")]);
        s.on_message(at(31_000), &decode(&hb).unwrap(), &mut out);
        assert_eq!(s.poll(at(60_001), &mut out), Some(EndReason::TestRequestTimeout));
    }

    #[test]
    fn peer_test_request_is_answered_with_its_id() {
        let mut s = active("C1", GapPolicy::Reconnect);
        let mut out = Vec::new();
        let tr = server("1", 2, "C1", &[(112, "ping-7")]);
        s.on_message(at(5), &decode(&tr).unwrap(), &mut out);
        let f = frames(&out);
        assert_eq!(f.len(), 1);
        let hb = decode(&f[0].1).unwrap();
        assert_eq!(hb.msg_type(), b"0");
        assert_eq!(hb.get(112), Some(&b"ping-7"[..]));
    }

    #[test]
    fn logon_timeout_and_refusal() {
        let mut s = Session::new(SessionConfig::binance("C1")).unwrap();
        let mut out = Vec::new();
        s.logon(at(0), &TestSigner::new("k"), &mut out).unwrap();
        assert!(s.logon(at(0), &TestSigner::new("k"), &mut out).is_err(), "one logon per connection");
        assert_eq!(s.poll(at(9_999), &mut out), None);
        assert_eq!(s.poll(at(10_000), &mut out), Some(EndReason::LogonTimeout));
        s.logon(at(20_000), &TestSigner::new("k"), &mut out).unwrap();
        let refuse = server("5", 1, "C1", &[(58, "Invalid signature")]);
        let r = s.on_message(at(20_001), &decode(&refuse).unwrap(), &mut out);
        assert_eq!(r.notice, Some(Notice::Ended { reason: EndReason::LogonRefused, text: Some("Invalid signature") }));
        let mut failing = TestSigner::new("k");
        failing.fail = true;
        out.clear();
        assert!(matches!(s.logon(at(30_000), &failing, &mut out), Err(SessionError::Sign(_))));
        assert!(out.is_empty(), "nothing is sent when signing fails");
    }

    #[test]
    fn gap_with_reconnect_policy_delivers_then_logs_out() {
        let mut s = active("C1", GapPolicy::Reconnect);
        let mut out = Vec::new();
        let er = server("8", 4, "C1", &[(150, "0")]);
        let r = s.on_message(at(5), &decode(&er).unwrap(), &mut out);
        assert!(r.app.is_some(), "the message after the gap is still valid");
        assert_eq!(r.gap, Some(Gap { expected: 2, received: 4 }));
        assert_eq!(frames(&out)[0].0, "5");
        assert_eq!(s.state(), SessionState::AwaitingLogout);
        assert_eq!(s.poll(at(5_005), &mut out), Some(EndReason::LogoutTimeout));
    }

    #[test]
    fn gap_with_resend_policy_requests_and_accepts_the_range() {
        let mut s = active("C1", GapPolicy::RequestResend);
        let mut out = Vec::new();
        let er = server("8", 5, "C1", &[]);
        let r = s.on_message(at(5), &decode(&er).unwrap(), &mut out);
        assert_eq!(r.gap, Some(Gap { expected: 2, received: 5 }));
        let f = frames(&out);
        assert_eq!(f[0].0, "2");
        let rr = decode(&f[0].1).unwrap();
        assert_eq!((rr.get(7), rr.get(16)), (Some(&b"2"[..]), Some(&b"0"[..])));
        assert_eq!(s.state(), SessionState::Active);
        // Resent 2 (PossDup), then a gap fill 3 -> 5 closes the window.
        let resent = server("8", 2, "C1", &[(43, "Y")]);
        assert!(s.on_message(at(6), &decode(&resent).unwrap(), &mut out).app.is_some());
        let fill = server("4", 3, "C1", &[(36, "5"), (123, "Y")]);
        assert!(s.on_message(at(7), &decode(&fill).unwrap(), &mut out).app.is_none());
        assert!(s.resend.is_none());
        assert_eq!(s.expected_in_seq(), 6);
        // A late duplicate is dropped quietly.
        let dup = server("8", 3, "C1", &[(43, "Y")]);
        let r = s.on_message(at(8), &decode(&dup).unwrap(), &mut out);
        assert!(r.app.is_none() && r.notice.is_none());
    }

    #[test]
    fn a_second_gap_keeps_the_first_range_and_requests_its_own() {
        let mut s = active("C1", GapPolicy::RequestResend);
        let mut out = Vec::new();
        s.on_message(at(5), &decode(&server("8", 4, "C1", &[])).unwrap(), &mut out); // 2..=3 missing
        s.on_message(at(6), &decode(&server("8", 7, "C1", &[])).unwrap(), &mut out); // 5..=6 missing too
        let begins: Vec<_> = frames(&out)
            .iter()
            .map(|(mt, raw)| (mt.clone(), decode(raw).unwrap().get_str(7).unwrap().to_string()))
            .collect();
        assert_eq!(begins, [("2".to_string(), "2".to_string()), ("2".to_string(), "5".to_string())]);
        // Every missing message is delivered when it is resent.
        for seq in [2, 3, 5, 6] {
            let m = server("8", seq, "C1", &[(43, "Y")]);
            assert!(s.on_message(at(7), &decode(&m).unwrap(), &mut out).app.is_some(), "seq {seq} dropped");
        }
        assert!(s.resend.is_none());
        assert_eq!(s.expected_in_seq(), 8);
    }

    #[test]
    fn too_low_without_poss_dup_ends_the_session() {
        let mut s = active("C1", GapPolicy::Reconnect);
        let mut out = Vec::new();
        let m = server("0", 2, "C1", &[]);
        s.on_message(at(1), &decode(&m).unwrap(), &mut out);
        let r = s.on_message(at(2), &decode(&m).unwrap(), &mut out);
        assert_eq!(
            r.notice,
            Some(Notice::Ended { reason: EndReason::SequenceTooLow { expected: 3, received: 2 }, text: None })
        );
        assert_eq!(frames(&out).last().unwrap().0, "5");
    }

    #[test]
    fn peer_resend_request_gets_a_gap_fill_never_a_replay() {
        let mut s = active("C1", GapPolicy::Reconnect);
        let mut out = Vec::new();
        for _ in 0..3 {
            s.send_app(at(1), b"D", |enc| {
                enc.str(11, "x");
            }, &mut out)
            .unwrap();
        }
        out.clear();
        let rr = server("2", 2, "C1", &[(7, "2"), (16, "0")]);
        s.on_message(at(2), &decode(&rr).unwrap(), &mut out);
        let f = frames(&out);
        assert_eq!(f.len(), 1, "one SequenceReset, no NewOrderSingle");
        let m = decode(&f[0].1).unwrap();
        assert_eq!(m.msg_type(), b"4");
        assert_eq!(m.seq_num(), Ok(2));
        assert_eq!((m.get(123), m.get(36), m.get(43)), (Some(&b"Y"[..]), Some(&b"5"[..]), Some(&b"Y"[..])));
        assert!(m.get(122).is_some(), "OrigSendingTime accompanies PossDupFlag");
        assert_eq!(s.next_out_seq(), 5, "a gap fill does not consume a sequence number");
        // A request for numbers we have not sent yet is ignored.
        out.clear();
        let rr = server("2", 3, "C1", &[(7, "9"), (16, "0")]);
        s.on_message(at(3), &decode(&rr).unwrap(), &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn sequence_reset_mode_moves_expected_forward_only() {
        let mut s = active("C1", GapPolicy::Reconnect);
        let mut out = Vec::new();
        let reset = server("4", 99, "C1", &[(36, "50")]);
        s.on_message(at(1), &decode(&reset).unwrap(), &mut out);
        assert_eq!(s.expected_in_seq(), 50);
        let back = server("4", 50, "C1", &[(36, "10")]);
        let r = s.on_message(at(2), &decode(&back).unwrap(), &mut out);
        assert!(matches!(r.notice, Some(Notice::Ended { reason: EndReason::Protocol(_), .. })));
    }

    #[test]
    fn comp_id_mismatch_and_second_logon_abort() {
        let mut s = active("C1", GapPolicy::Reconnect);
        let mut out = Vec::new();
        let wrong = server("0", 2, "OTHER", &[]);
        let r = s.on_message(at(1), &decode(&wrong).unwrap(), &mut out);
        assert!(matches!(r.notice, Some(Notice::Ended { reason: EndReason::Protocol("CompID mismatch"), .. })));
        let mut s = active("C1", GapPolicy::Reconnect);
        let again = server("A", 2, "C1", &[(108, "30")]);
        let r = s.on_message(at(1), &decode(&again).unwrap(), &mut out);
        assert!(matches!(r.notice, Some(Notice::Ended { reason: EndReason::Protocol(_), .. })));
    }

    #[test]
    fn news_reject_and_peer_logout_notices() {
        let mut s = active("OE", GapPolicy::Reconnect);
        let mut out = Vec::new();
        let news = wire("8=FIX.4.4|9=0000113|35=B|49=SPOT|56=OE|34=4|52=20240924-21:07:35.773537|148=Your connection is about to be closed. Please reconnect.|10=165|");
        let r = s.on_message(at(1), &decode(&news).unwrap(), &mut out);
        assert_eq!(r.notice, Some(Notice::Maintenance("Your connection is about to be closed. Please reconnect.")));
        assert_eq!(r.gap, Some(Gap { expected: 2, received: 4 }));
        let mut s = active("C1", GapPolicy::Reconnect);
        let rej = server("3", 2, "C1", &[(45, "2"), (372, "D"), (58, "bad")]);
        match s.on_message(at(1), &decode(&rej).unwrap(), &mut out).notice {
            Some(Notice::Rejected(r)) => assert_eq!((r.ref_seq_num, r.text), (Some(2), Some("bad"))),
            other => panic!("{other:?}"),
        }
        out.clear();
        let bye = server("5", 3, "C1", &[(58, "maintenance")]);
        let r = s.on_message(at(2), &decode(&bye).unwrap(), &mut out);
        assert_eq!(r.notice, Some(Notice::Ended { reason: EndReason::PeerLogout, text: Some("maintenance") }));
        assert_eq!(frames(&out)[0].0, "5", "a peer logout is acknowledged");
    }

    #[test]
    fn sequence_numbers_roll_over_to_zero() {
        assert_eq!(seq_order(0, u32::MAX), SeqOrder::Ahead);
        assert_eq!(seq_order(u32::MAX, 0), SeqOrder::Behind);
        assert_eq!(seq_order(5, 5), SeqOrder::InOrder);
        let mut s = active("C1", GapPolicy::Reconnect);
        s.expected_in = u32::MAX;
        s.next_out = u32::MAX;
        let mut out = Vec::new();
        let m = server("0", u32::MAX, "C1", &[]);
        s.on_message(at(1), &decode(&m).unwrap(), &mut out);
        assert_eq!(s.expected_in_seq(), 0);
        s.send_app(at(1), b"D", |_| {}, &mut out).unwrap();
        assert_eq!(s.next_out_seq(), 0);
    }

    #[test]
    fn app_messages_need_an_active_session() {
        let mut s = Session::new(SessionConfig::binance("C1")).unwrap();
        let mut out = Vec::new();
        assert!(matches!(s.send_app(at(0), b"D", |_| {}, &mut out), Err(SessionError::WrongState(_))));
        assert!(s.logout(at(0), None, &mut out).is_err());
        let mut s = active("C1", GapPolicy::Reconnect);
        s.on_transport_closed(at(2));
        assert_eq!(s.state(), SessionState::Disconnected);
        let m = server("8", 2, "C1", &[]);
        assert!(s.on_message(at(3), &decode(&m).unwrap(), &mut out).app.is_none(), "ignored once closed");
    }

    #[test]
    fn recv_window_goes_on_application_messages_only() {
        let mut cfg = SessionConfig::binance("C1");
        cfg.recv_window_ms = Some(5000);
        let mut s = Session::new(cfg).unwrap();
        let mut out = Vec::new();
        s.logon(at(0), &TestSigner::new("k"), &mut out).unwrap();
        assert!(decode(&out).unwrap().get(25000).is_none());
        let ack = server("A", 1, "C1", &[(108, "30")]);
        s.on_message(at(1), &decode(&ack).unwrap(), &mut out);
        out.clear();
        s.send_app(at(2), b"D", |_| {}, &mut out).unwrap();
        assert_eq!(decode(&out).unwrap().get(25000), Some(&b"5000"[..]));
    }
}
