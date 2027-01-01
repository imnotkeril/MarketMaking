//! FIX order client: places, cancels and replaces orders through a
//! [`Session`] over a [`FixTransport`], and turns `ExecutionReport <8>` into the
//! runtime's [`ExecEvent`]s (`shared_core::market::exec`, the same events the
//! paper engine emits).
//!
//! Safety properties (trading-live gates):
//! - G3: the caller's `client_id` is the `ClOrdID`; a reused id is refused and
//!   nothing is ever re-sent on its own.
//! - G4: when the connection or the session drops, every non-terminal order
//!   becomes *unknown* (fills during the outage are not replayed by the
//!   exchange); the next report for the order makes it known again, unless its
//!   `CumQty` shows fills this client never saw.
//! - The same holds for an answer that leaves the outcome open (`-1006`,
//!   `-1007`: "execution status unknown") and for a report that cannot be read.
//! - Construction needs a [`FixPermit`], which paper mode never gets.

use std::collections::HashMap;
use std::fmt;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::fees::Role;
use shared_core::market::{ExecEvent, ExecKind, FillInfo, InstrumentId, OrderKind, OrderRequest, OrderStatus, OrderView, Tif};
use shared_core::types::Side;

use super::codec::{decode, frame_len, msg_type, tag, DecodeError, FixMessage};
use super::gate::FixPermit;
use super::messages::{
    CancelPart, CancelReject, CancelRequest, ExecReport, ExecType, MiscFees, NewOrder, OrdStatus, OrdType,
    SessionReject, TimeInForce, Trigger, TriggerDirection,
};
use super::session::{EndReason, Inbound, Notice, Session, SessionConfig, SessionError, SessionState};
use super::signer::LogonSigner;
use super::transport::{FixTransport, TransportError};

/// One tradable symbol and its assets (for fee conversion).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixInstrument {
    pub id: InstrumentId,
    /// Venue symbol, e.g. `BTCUSDT`.
    pub symbol: String,
    pub base_asset: String,
    pub quote_asset: String,
}

/// Client parameters.
#[derive(Debug, Clone)]
pub struct FixClientConfig {
    pub session: SessionConfig,
    pub instruments: Vec<FixInstrument>,
    /// Prefix of the `ClOrdID`s this client gives its cancel requests
    /// (1..=8 of `[A-Za-z0-9_-]`); order ids may not start with it.
    pub cancel_id_prefix: String,
}

/// Why the client lost its session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisconnectCause {
    Session(EndReason),
    Transport(TransportError),
    /// The inbound stream is not FIX.
    Corrupt(DecodeError),
}

/// What the client reports from [`FixOrderClient::poll`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FixEvent {
    LoggedOn,
    /// An order event in the runtime's vocabulary.
    Exec(ExecEvent),
    /// `OrderCancelReject <9>`: the order is unchanged.
    CancelRejected { client_id: String, code: Option<i64>, reason: String },
    /// `Reject <3>` of one of our messages (`client_id` when it was ours).
    SessionReject { client_id: Option<String>, code: Option<i64>, reason: String },
    /// `News <B>`: maintenance, reconnect soon.
    Maintenance(String),
    /// An inbound sequence gap: reports may be lost.
    Gap { expected: u32, received: u32 },
    /// The state of this order is unknown while the session lives on:
    /// reconcile it (see [`FixOrderClient::unknown_orders`]).
    Unknown { client_id: String, reason: String },
    /// The session is over; `unknown` lists the orders whose state is now
    /// unknown (sorted).
    Disconnected { cause: DisconnectCause, unknown: Vec<String> },
}

/// Refused requests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientError {
    NotLoggedOn,
    /// Not connected, or already connected.
    WrongConnectionState,
    UnknownInstrument,
    UnknownOrder,
    DuplicateClientId,
    /// `client_id` must match `^[a-zA-Z0-9-_]{1,36}$` and not use the cancel prefix.
    InvalidClientId,
    Invalid(&'static str),
    Unsupported(&'static str),
    OrderTerminal,
    /// A cancel or replace of this order is already in flight.
    RequestPending,
    Session(SessionError),
    Transport(TransportError),
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(why) | Self::Unsupported(why) => f.write_str(why),
            Self::Session(e) => e.fmt(f),
            Self::Transport(e) => e.fmt(f),
            other => write!(f, "{other:?}"),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<SessionError> for ClientError {
    fn from(e: SessionError) -> Self {
        Self::Session(e)
    }
}

/// Request of ours that the venue has not answered yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pending {
    New,
    Cancel { cancel_id: String },
    Replace { cancel_id: String, new_id: String },
}

/// What the client knows about one order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixOrder {
    pub req: OrderRequest,
    pub status: OrderStatus,
    /// `OrderID (37)`.
    pub venue_order_id: Option<u64>,
    pub filled_qty: Decimal,
    /// Quote units traded (`CumQuoteQty`).
    pub cum_quote: Decimal,
    /// Fees converted to quote units.
    pub fees_quote: Decimal,
    /// Fees in neither the base nor the quote asset (e.g. BNB), as reported.
    pub other_fees: Vec<(String, Decimal)>,
    /// Quantity whose fill reports never arrived (`CumQty` jumped).
    pub missed_fill_qty: Decimal,
    /// The `(from, to]` ranges of `CumQty` behind `missed_fill_qty`.
    missed: Vec<(Decimal, Decimal)>,
    pub pending: Option<Pending>,
    /// G4: the outcome of something about this order is unknown.
    pub unknown: bool,
    /// `MsgSeqNum` of the unanswered request that creates the order.
    new_seq: Option<u32>,
    /// `MsgSeqNum` of the unanswered cancel or replace of the order.
    cancel_seq: Option<u32>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl FixOrder {
    /// The runtime's view of this order.
    #[must_use]
    pub fn view(&self) -> OrderView {
        OrderView {
            req: self.req.clone(),
            status: self.status,
            filled_qty: self.filled_qty,
            avg_price: (!self.filled_qty.is_zero()).then(|| self.cum_quote / self.filled_qty),
            queue_ahead: None,
            triggered: false,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }

    /// Takes over a report's `CumQty` that is ahead of ours: the fills between
    /// `from` and `to` were never reported to us.
    fn miss(&mut self, from: Decimal, to: Decimal) {
        if to > from {
            self.missed.push((from, to));
            self.missed_fill_qty += to - from;
        }
    }

    /// `true` when `(from, to]` was missing and is now accounted for.
    fn recover(&mut self, from: Decimal, to: Decimal) -> bool {
        let Some(i) = self.missed.iter().position(|&(a, b)| a <= from && to <= b) else { return false };
        let (a, b) = self.missed.swap_remove(i);
        self.missed.extend([(a, from), (to, b)].into_iter().filter(|(x, y)| y > x));
        self.missed_fill_qty -= to - from;
        true
    }
}

/// Counters of things the client dropped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClientStats {
    /// Reports for orders this client does not know (other sessions).
    pub foreign_reports: u64,
    /// Repeated reports ignored.
    pub duplicates: u64,
    /// Frames or reports that did not decode.
    pub garbled: u64,
    /// Application messages of other types.
    pub unhandled: u64,
}

#[derive(Debug, Clone)]
enum SentRef {
    New(String),
    Cancel { target: String, cancel_id: String },
    Replace { old: String, new: String, cancel_id: String },
}

/// What a cancel request in flight is about. It outlives the target's own end:
/// a fill can beat the cancel, and the refusal still has to settle `new`.
#[derive(Debug, Clone)]
struct CancelRef {
    target: String,
    /// The new half of a cancel-replace.
    new: Option<String>,
}

/// FIX order-entry client. Sans-IO above the transport: every call takes
/// `now`, and nothing happens between calls.
pub struct FixOrderClient<T: FixTransport> {
    _permit: FixPermit,
    instruments: Vec<FixInstrument>,
    cancel_prefix: String,
    session: Session,
    transport: T,
    signer: Box<dyn LogonSigner>,
    connected: bool,
    orders: HashMap<String, FixOrder>,
    /// `ClOrdID` of an unanswered cancel or replace request -> its orders.
    cancel_ids: HashMap<String, CancelRef>,
    /// `MsgSeqNum` of an unanswered request -> the orders it concerns.
    sent: HashMap<u32, SentRef>,
    cancel_counter: u64,
    inbuf: Vec<u8>,
    outbuf: Vec<u8>,
    deferred: Vec<FixEvent>,
    stats: ClientStats,
}

impl<T: FixTransport> fmt::Debug for FixOrderClient<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FixOrderClient")
            .field("session", &self.session.state())
            .field("connected", &self.connected)
            .field("orders", &self.orders.len())
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

fn valid_id(id: &str, max: usize) -> bool {
    (1..=max).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn find<'a>(instruments: &'a [FixInstrument], id: &InstrumentId) -> Result<&'a FixInstrument, ClientError> {
    instruments.iter().find(|i| &i.id == id).ok_or(ClientError::UnknownInstrument)
}

/// Maps a runtime order onto Binance spot order fields.
fn new_order<'a>(req: &'a OrderRequest, symbol: &'a str) -> Result<NewOrder<'a>, ClientError> {
    if req.reduce_only {
        return Err(ClientError::Unsupported("reduce_only: spot has no position to reduce"));
    }
    if req.qty <= Decimal::ZERO {
        return Err(ClientError::Invalid("quantity must be positive"));
    }
    let mut o = NewOrder {
        cl_ord_id: &req.client_id,
        symbol,
        side: req.side,
        ord_type: OrdType::Limit,
        qty: req.qty,
        price: None,
        tif: None,
        post_only: false,
        max_floor: None,
        trigger: None,
    };
    match (req.kind, req.tif) {
        (OrderKind::Limit { price }, tif) => {
            if price <= Decimal::ZERO {
                return Err(ClientError::Invalid("limit price must be positive"));
            }
            o.price = Some(price);
            match tif {
                Tif::Gtc => o.tif = Some(TimeInForce::Gtc),
                Tif::Ioc => o.tif = Some(TimeInForce::Ioc),
                Tif::Fok => o.tif = Some(TimeInForce::Fok),
                // LIMIT_MAKER: 40=2|18=6, no TimeInForce.
                Tif::PostOnly => o.post_only = true,
            }
        }
        (OrderKind::Market | OrderKind::StopMarket { .. }, Tif::PostOnly) => {
            return Err(ClientError::Invalid("post-only needs a limit price"));
        }
        (OrderKind::Market | OrderKind::StopMarket { .. }, Tif::Fok) => {
            return Err(ClientError::Invalid("fill-or-kill needs a limit price"));
        }
        // Only the paper engine of the manual terminal has it (TERM-03).
        (OrderKind::StopLimit { .. }, _) => return Err(ClientError::Invalid("stop-limit orders are not supported")),
        (OrderKind::Market, _) => o.ord_type = OrdType::Market,
        (OrderKind::StopMarket { trigger }, _) => {
            if trigger <= Decimal::ZERO {
                return Err(ClientError::Invalid("trigger must be positive"));
            }
            o.ord_type = OrdType::Stop;
            // Buy stops fire on a rise, sell stops on a fall.
            let direction = match req.side {
                Side::Buy => TriggerDirection::Up,
                Side::Sell => TriggerDirection::Down,
            };
            o.trigger = Some(Trigger { price: trigger, direction });
        }
    }
    Ok(o)
}

fn fee_in_quote(fees: &MiscFees<'_>, inst: &FixInstrument, px: Decimal, other: &mut Vec<(String, Decimal)>) -> Decimal {
    let mut quote = Decimal::ZERO;
    for fee in fees.entries() {
        if fee.currency == inst.quote_asset {
            quote += fee.amount;
        } else if fee.currency == inst.base_asset {
            quote += fee.amount * px;
        } else {
            other.push((fee.currency.to_string(), fee.amount));
        }
    }
    quote
}

impl<T: FixTransport> FixOrderClient<T> {
    /// Builds a client; it does nothing until [`Self::connect`].
    pub fn new(
        permit: FixPermit,
        cfg: FixClientConfig,
        transport: T,
        signer: Box<dyn LogonSigner>,
    ) -> Result<Self, ClientError> {
        if !valid_id(&cfg.cancel_id_prefix, 8) {
            return Err(ClientError::Invalid("cancel_id_prefix must be 1..=8 of [A-Za-z0-9_-]"));
        }
        let session = Session::new(cfg.session)?;
        Ok(Self {
            _permit: permit,
            instruments: cfg.instruments,
            cancel_prefix: cfg.cancel_id_prefix,
            session,
            transport,
            signer,
            connected: false,
            orders: HashMap::new(),
            cancel_ids: HashMap::new(),
            sent: HashMap::new(),
            cancel_counter: 0,
            inbuf: Vec::with_capacity(4096),
            outbuf: Vec::with_capacity(1024),
            deferred: Vec::new(),
            stats: ClientStats::default(),
        })
    }

    #[must_use]
    pub const fn session(&self) -> &Session {
        &self.session
    }

    #[must_use]
    pub const fn stats(&self) -> ClientStats {
        self.stats
    }

    #[must_use]
    pub const fn is_connected(&self) -> bool {
        self.connected
    }

    /// The transport (tests drive the mock acceptor through it).
    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    #[must_use]
    pub fn order(&self, client_id: &str) -> Option<&FixOrder> {
        self.orders.get(client_id)
    }

    /// Orders that are not terminal, by client id.
    #[must_use]
    pub fn open_orders(&self) -> Vec<OrderView> {
        let mut v: Vec<OrderView> =
            self.orders.values().filter(|o| !o.status.is_terminal()).map(FixOrder::view).collect();
        v.sort_by(|a, b| a.req.client_id.cmp(&b.req.client_id));
        v
    }

    /// Orders whose state must be reconciled through another channel (sorted).
    #[must_use]
    pub fn unknown_orders(&self) -> Vec<String> {
        let mut v: Vec<String> = self.orders.values().filter(|o| o.unknown).map(|o| o.req.client_id.clone()).collect();
        v.sort();
        v
    }

    /// Forgets terminal orders with nothing in flight.
    pub fn prune_terminal(&mut self) {
        self.orders.retain(|_, o| !(o.status.is_terminal() && o.pending.is_none() && !o.unknown));
    }

    /// Opens a connection and sends `Logon <A>`; answer arrives via [`Self::poll`].
    pub fn connect(&mut self, now: DateTime<Utc>) -> Result<(), ClientError> {
        if self.connected {
            return Err(ClientError::WrongConnectionState);
        }
        self.transport.connect().map_err(ClientError::Transport)?;
        self.connected = true;
        self.inbuf.clear();
        self.outbuf.clear();
        if let Err(e) = self.session.logon(now, self.signer.as_ref(), &mut self.outbuf) {
            self.transport.close();
            self.connected = false;
            return Err(e.into());
        }
        self.send_now(now);
        Ok(())
    }

    /// Starts a clean logout.
    pub fn logout(&mut self, now: DateTime<Utc>) -> Result<(), ClientError> {
        self.session.logout(now, None, &mut self.outbuf)?;
        self.send_now(now);
        Ok(())
    }

    fn require_active(&self) -> Result<(), ClientError> {
        if self.connected && self.session.state() == SessionState::Active {
            Ok(())
        } else {
            Err(ClientError::NotLoggedOn)
        }
    }

    fn check_new_id(&self, id: &str) -> Result<(), ClientError> {
        if !valid_id(id, 36) || id.starts_with(self.cancel_prefix.as_str()) {
            return Err(ClientError::InvalidClientId);
        }
        if self.orders.contains_key(id) {
            return Err(ClientError::DuplicateClientId);
        }
        Ok(())
    }

    fn insert_new(&mut self, req: OrderRequest, seq: u32, now: DateTime<Utc>) {
        let order = FixOrder {
            req,
            status: OrderStatus::Pending,
            venue_order_id: None,
            filled_qty: Decimal::ZERO,
            cum_quote: Decimal::ZERO,
            fees_quote: Decimal::ZERO,
            other_fees: Vec::new(),
            missed_fill_qty: Decimal::ZERO,
            missed: Vec::new(),
            pending: Some(Pending::New),
            unknown: false,
            new_seq: Some(seq),
            cancel_seq: None,
            created_at: now,
            updated_at: now,
        };
        self.orders.insert(order.req.client_id.clone(), order);
    }

    /// Sends `NewOrderSingle <D>`. The order is `Pending` until a report.
    pub fn place(&mut self, req: OrderRequest, now: DateTime<Utc>) -> Result<(), ClientError> {
        self.require_active()?;
        self.check_new_id(&req.client_id)?;
        let inst = find(&self.instruments, &req.instrument)?;
        let fields = new_order(&req, &inst.symbol)?;
        let seq = self.session.send_app(now, msg_type::NEW_ORDER_SINGLE, |enc| fields.write(enc), &mut self.outbuf)?;
        self.sent.insert(seq, SentRef::New(req.client_id.clone()));
        self.insert_new(req, seq, now);
        self.send_now(now);
        Ok(())
    }

    fn next_cancel_id(&mut self) -> String {
        self.cancel_counter += 1;
        format!("{}{}", self.cancel_prefix, self.cancel_counter)
    }

    fn cancellable(&self, client_id: &str) -> Result<&FixOrder, ClientError> {
        let order = self.orders.get(client_id).ok_or(ClientError::UnknownOrder)?;
        if order.status.is_terminal() {
            return Err(ClientError::OrderTerminal);
        }
        if matches!(order.pending, Some(Pending::Cancel { .. } | Pending::Replace { .. })) {
            return Err(ClientError::RequestPending);
        }
        Ok(order)
    }

    /// Sends `OrderCancelRequest <F>` (by `OrderID` when known: the faster path).
    pub fn cancel(&mut self, client_id: &str, now: DateTime<Utc>) -> Result<(), ClientError> {
        self.require_active()?;
        let cancel_id = self.next_cancel_id();
        let order = self.cancellable(client_id)?;
        let inst = find(&self.instruments, &order.req.instrument)?;
        let venue_id = order.venue_order_id;
        let req = CancelRequest {
            cl_ord_id: &cancel_id,
            order_id: venue_id,
            orig_cl_ord_id: venue_id.is_none().then_some(client_id),
            symbol: &inst.symbol,
        };
        let seq = self.session.send_app(now, msg_type::ORDER_CANCEL_REQUEST, |enc| req.write(enc), &mut self.outbuf)?;
        let target = client_id.to_string();
        self.cancel_ids.insert(cancel_id.clone(), CancelRef { target: target.clone(), new: None });
        self.sent.insert(seq, SentRef::Cancel { target, cancel_id: cancel_id.clone() });
        if let Some(o) = self.orders.get_mut(client_id) {
            o.pending = Some(Pending::Cancel { cancel_id });
            o.cancel_seq = Some(seq);
        }
        self.send_now(now);
        Ok(())
    }

    /// Sends `OrderCancelRequestAndNewOrderSingle <XCN>` in `STOP_ON_FAILURE`
    /// mode: if the cancel fails, the new order is not attempted.
    pub fn cancel_replace(&mut self, client_id: &str, new: OrderRequest, now: DateTime<Utc>) -> Result<(), ClientError> {
        self.require_active()?;
        self.check_new_id(&new.client_id)?;
        let cancel_id = self.next_cancel_id();
        let order = self.cancellable(client_id)?;
        if order.req.instrument != new.instrument {
            return Err(ClientError::Invalid("cancel-replace keeps the instrument"));
        }
        let inst = find(&self.instruments, &order.req.instrument)?;
        let venue_id = order.venue_order_id;
        let fields = new_order(&new, &inst.symbol)?;
        let cancel = CancelPart {
            order_id: venue_id,
            orig_cl_ord_id: venue_id.is_none().then_some(client_id),
            cancel_cl_ord_id: Some(&cancel_id),
            stop_on_failure: true,
        };
        let seq = self.session.send_app(
            now,
            msg_type::CANCEL_REPLACE,
            |enc| fields.write_cancel_replace(enc, &cancel),
            &mut self.outbuf,
        )?;
        let new_id = new.client_id.clone();
        let old = client_id.to_string();
        self.cancel_ids.insert(cancel_id.clone(), CancelRef { target: old.clone(), new: Some(new_id.clone()) });
        self.sent.insert(seq, SentRef::Replace { old, new: new_id.clone(), cancel_id: cancel_id.clone() });
        if let Some(o) = self.orders.get_mut(client_id) {
            o.pending = Some(Pending::Replace { cancel_id, new_id });
            o.cancel_seq = Some(seq);
        }
        self.insert_new(new, seq, now);
        self.send_now(now);
        Ok(())
    }

    /// Reads the transport, handles every complete frame, runs the session
    /// timers and sends what they produced. Appends what happened to `events`.
    pub fn poll(&mut self, now: DateTime<Utc>, events: &mut Vec<FixEvent>) {
        events.append(&mut self.deferred);
        if self.connected {
            match self.transport.recv(&mut self.inbuf) {
                Ok(_) => self.process_inbound(now, events),
                Err(e) => self.lost(now, DisconnectCause::Transport(e), events),
            }
        }
        if self.connected {
            if let Some(reason) = self.session.poll(now, &mut self.outbuf) {
                self.lost(now, DisconnectCause::Session(reason), events);
            }
        }
        self.send_now(now);
        events.append(&mut self.deferred);
    }

    fn send_now(&mut self, now: DateTime<Utc>) {
        if self.outbuf.is_empty() {
            return;
        }
        if !self.connected {
            self.outbuf.clear();
            return;
        }
        let r = self.transport.send(&self.outbuf);
        self.outbuf.clear();
        if let Err(e) = r {
            let mut events = std::mem::take(&mut self.deferred);
            self.lost(now, DisconnectCause::Transport(e), &mut events);
            self.deferred = events;
        }
    }

    fn process_inbound(&mut self, now: DateTime<Utc>, events: &mut Vec<FixEvent>) {
        let mut inbuf = std::mem::take(&mut self.inbuf);
        let mut pos = 0;
        let mut ended = None;
        while pos < inbuf.len() && ended.is_none() {
            match frame_len(&inbuf[pos..]) {
                Ok(None) => break,
                Err(e) => {
                    ended = Some(DisconnectCause::Corrupt(e));
                    pos = inbuf.len();
                }
                Ok(Some(n)) => {
                    let frame = &inbuf[pos..pos + n];
                    pos += n;
                    // A frame that does not decode (bad checksum, bad field)
                    // is dropped; the next message then shows a sequence gap.
                    let Ok(msg) = decode(frame) else {
                        self.stats.garbled += 1;
                        continue;
                    };
                    let inbound = self.session.on_message(now, &msg, &mut self.outbuf);
                    ended = self.handle_inbound(now, inbound, events).map(DisconnectCause::Session);
                }
            }
        }
        if ended.is_some() {
            pos = inbuf.len();
        }
        inbuf.drain(..pos);
        self.inbuf = inbuf;
        if let Some(cause) = ended {
            self.send_now(now);
            self.lost(now, cause, events);
        }
    }

    fn handle_inbound(&mut self, now: DateTime<Utc>, inbound: Inbound<'_>, events: &mut Vec<FixEvent>) -> Option<EndReason> {
        if let Some(gap) = inbound.gap {
            events.push(FixEvent::Gap { expected: gap.expected, received: gap.received });
        }
        if let Some(app) = inbound.app {
            match app.msg_type() {
                msg_type::EXECUTION_REPORT => match ExecReport::parse(&app) {
                    Ok(er) => self.on_exec_report(now, &er, events),
                    Err(e) => self.on_unreadable_report(now, &app, e, events),
                },
                msg_type::ORDER_CANCEL_REJECT => match CancelReject::parse(&app) {
                    Ok(r) => self.on_cancel_reject(now, &r, events),
                    Err(_) => self.stats.garbled += 1,
                },
                _ => self.stats.unhandled += 1,
            }
        }
        match inbound.notice {
            Some(Notice::LoggedOn) => events.push(FixEvent::LoggedOn),
            Some(Notice::Rejected(r)) => self.on_session_reject(now, &r, events),
            Some(Notice::Maintenance(h)) => events.push(FixEvent::Maintenance(h.to_string())),
            Some(Notice::Ended { reason, .. }) => return Some(reason),
            None => {}
        }
        None
    }

    /// The session is gone: every non-terminal order is now unknown (G4).
    fn lost(&mut self, now: DateTime<Utc>, cause: DisconnectCause, events: &mut Vec<FixEvent>) {
        if !self.connected {
            return;
        }
        self.connected = false;
        self.transport.close();
        if self.session.state() != SessionState::Disconnected {
            self.session.on_transport_closed(now);
        }
        self.inbuf.clear();
        self.outbuf.clear();
        self.sent.clear();
        self.cancel_ids.clear();
        let mut unknown = Vec::new();
        for o in self.orders.values_mut() {
            o.new_seq = None;
            o.cancel_seq = None;
            o.pending = None;
            if !o.status.is_terminal() {
                o.unknown = true;
                o.updated_at = now;
            }
            if o.unknown {
                unknown.push(o.req.client_id.clone());
            }
        }
        unknown.sort();
        events.push(FixEvent::Disconnected { cause, unknown });
    }

    /// Finds the order a report is about: its own `ClOrdID`, then the original
    /// order of a cancel. A cancel request's id counts only in a report that
    /// names no original order: other sessions of the account use the same ids.
    fn route(&self, cl: Option<&str>, orig: Option<&str>) -> Option<String> {
        cl.filter(|c| self.orders.contains_key(*c))
            .or_else(|| orig.filter(|o| self.orders.contains_key(*o)))
            .map(str::to_string)
            .or_else(|| cl.filter(|_| orig.is_none()).and_then(|c| self.cancel_ids.get(c)).map(|r| r.target.clone()))
    }

    /// The request that created the order was answered.
    fn answered_new(&mut self, client_id: &str) {
        if let Some(seq) = self.orders.get_mut(client_id).and_then(|o| o.new_seq.take()) {
            // A cancel-replace is one message for two orders: the old one's answer is tracked by `cancel_seq`.
            if matches!(self.sent.get(&seq), Some(SentRef::New(_))) {
                self.sent.remove(&seq);
            }
        }
    }

    /// The cancel or replace of the order was answered.
    fn answered_cancel(&mut self, client_id: &str) {
        if let Some(seq) = self.orders.get_mut(client_id).and_then(|o| o.cancel_seq.take()) {
            self.sent.remove(&seq);
        }
    }

    /// Flags an order whose state must be reconciled; the session goes on.
    fn mark_unknown(&mut self, id: &str, now: DateTime<Utc>, why: &str, events: &mut Vec<FixEvent>) {
        let Some(o) = self.orders.get_mut(id) else { return };
        o.unknown = true;
        o.updated_at = now;
        events.push(FixEvent::Unknown { client_id: id.to_string(), reason: why.to_string() });
    }

    /// An `ExecutionReport` that does not parse: no sequence gap will show, so
    /// the order it names is flagged here.
    fn on_unreadable_report(&mut self, now: DateTime<Utc>, msg: &FixMessage<'_>, e: DecodeError, events: &mut Vec<FixEvent>) {
        self.stats.garbled += 1;
        if let Some(id) = self.route(msg.get_str(tag::CL_ORD_ID), msg.get_str(tag::ORIG_CL_ORD_ID)) {
            self.mark_unknown(&id, now, &format!("unreadable execution report: {e}"), events);
        }
    }

    fn on_exec_report(&mut self, now: DateTime<Utc>, er: &ExecReport<'_>, events: &mut Vec<FixEvent>) {
        let Some(id) = self.route(er.cl_ord_id, er.orig_cl_ord_id) else {
            self.stats.foreign_reports += 1;
            return;
        };
        self.answered_new(&id);
        if er.exec_type == ExecType::Rejected && outcome_unknown(er.error_code) {
            if let Some(o) = self.orders.get_mut(&id) {
                o.pending = None;
            }
            self.mark_unknown(&id, now, &reason(er.error_code, er.text.unwrap_or_default(), "outcome unknown"), events);
            return;
        }
        if er.exec_type == ExecType::Canceled {
            // Our own cancel's answer; any other cancel leaves ours in flight.
            if er.cl_ord_id.is_some_and(|c| self.cancel_ids.remove(c).is_some()) {
                self.answered_cancel(&id);
            }
        }
        let Some(order) = self.orders.get_mut(&id) else { return };
        let ts = er.transact_time.unwrap_or(now);
        if order.venue_order_id.is_none() {
            order.venue_order_id = er.order_id;
        }
        order.updated_at = now;
        let missed_before = order.missed_fill_qty;
        let kind = match er.exec_type {
            ExecType::New | ExecType::Replaced => {
                order.unknown = !order.missed.is_empty();
                if order.status != OrderStatus::Pending {
                    self.stats.duplicates += 1;
                    return;
                }
                order.status = OrderStatus::Open;
                if order.pending == Some(Pending::New) {
                    order.pending = None;
                }
                ExecKind::Ack
            }
            ExecType::Trade => {
                let Ok(inst) = find(&self.instruments, &order.req.instrument) else { return };
                let fill = if er.cum_qty > order.filled_qty {
                    apply_fill(order, er, inst)
                } else if order.recover(er.cum_qty - er.last_qty, er.cum_qty) {
                    recovered_fill(order, er, inst)
                } else {
                    self.stats.duplicates += 1;
                    None
                };
                order.unknown = !order.missed.is_empty();
                match fill {
                    Some(fill) => ExecKind::Fill(fill),
                    None => return,
                }
            }
            ExecType::Canceled | ExecType::Expired | ExecType::Rejected => {
                // The final `CumQty` tells of fills whose own reports never came.
                order.miss(order.filled_qty, er.cum_qty);
                if er.cum_qty > order.filled_qty {
                    order.filled_qty = er.cum_qty;
                    order.cum_quote = er.cum_quote_qty.unwrap_or(order.cum_quote);
                }
                order.unknown = !order.missed.is_empty();
                if order.status.is_terminal() {
                    self.stats.duplicates += 1;
                    return;
                }
                order.pending = None;
                let text = er.text.unwrap_or_default();
                if er.exec_type == ExecType::Rejected {
                    order.status = OrderStatus::Rejected;
                    ExecKind::Reject { reason: reason(er.error_code, text, "rejected") }
                } else {
                    order.status = OrderStatus::Cancelled;
                    let what = if er.exec_type == ExecType::Expired { "expired" } else { "canceled" };
                    ExecKind::Cancelled { reason: reason(er.error_code, text, what) }
                }
            }
            ExecType::Other(_) => {
                self.stats.unhandled += 1;
                return;
            }
        };
        let missed = order.missed_fill_qty - missed_before;
        let event =
            ExecEvent { ts, client_id: id.clone(), instrument: order.req.instrument.clone(), side: order.req.side, kind };
        events.push(FixEvent::Exec(event));
        if missed > Decimal::ZERO {
            events.push(FixEvent::Unknown { client_id: id, reason: format!("fills of {missed} were never reported") });
        }
    }

    fn on_cancel_reject(&mut self, now: DateTime<Utc>, r: &CancelReject<'_>, events: &mut Vec<FixEvent>) {
        let Some(CancelRef { target: id, new }) = self.cancel_ids.remove(r.cl_ord_id) else {
            self.stats.foreign_reports += 1;
            return;
        };
        self.answered_cancel(&id);
        let text = reason(r.error_code, r.text.unwrap_or_default(), "cancel rejected");
        if let Some(o) = self.orders.get_mut(&id) {
            o.updated_at = now;
            o.pending = None;
        }
        self.cancel_failed(&id, new.as_deref(), r.error_code, now, &format!("not attempted: {text}"), events);
        events.push(FixEvent::CancelRejected { client_id: id, code: r.error_code, reason: text });
    }

    /// Settles both sides of a refused cancel or cancel-replace.
    /// `STOP_ON_FAILURE`: the new order was not attempted, unless the venue
    /// says it does not know what happened.
    fn cancel_failed(
        &mut self,
        target: &str,
        new: Option<&str>,
        code: Option<i64>,
        now: DateTime<Utc>,
        why: &str,
        events: &mut Vec<FixEvent>,
    ) {
        if outcome_unknown(code) {
            for id in [Some(target), new].into_iter().flatten() {
                if self.orders.get(id).is_some_and(|o| !o.status.is_terminal()) {
                    self.mark_unknown(id, now, why, events);
                }
            }
        } else if let Some(new) = new {
            self.reject_pending(new, now, why.to_string(), events);
        }
    }

    fn on_session_reject(&mut self, now: DateTime<Utc>, r: &SessionReject<'_>, events: &mut Vec<FixEvent>) {
        let text = reason(r.error_code, r.text.unwrap_or_default(), "session reject");
        let target = r.ref_seq_num.and_then(|s| u32::try_from(s).ok()).and_then(|s| self.sent.remove(&s));
        let client_id = match target {
            Some(SentRef::New(id)) => {
                if outcome_unknown(r.error_code) {
                    self.mark_unknown(&id, now, &text, events);
                } else {
                    self.reject_pending(&id, now, text.clone(), events);
                }
                Some(id)
            }
            Some(SentRef::Cancel { target, cancel_id }) => {
                self.request_refused(&target, &cancel_id);
                self.cancel_failed(&target, None, r.error_code, now, &text, events);
                Some(target)
            }
            Some(SentRef::Replace { old, new, cancel_id }) => {
                self.request_refused(&old, &cancel_id);
                self.cancel_failed(&old, Some(&new), r.error_code, now, &text, events);
                Some(old)
            }
            None => None,
        };
        events.push(FixEvent::SessionReject { client_id, code: r.error_code, reason: text });
    }

    /// The cancel or replace `cancel_id` of an order was refused as a message.
    fn request_refused(&mut self, target: &str, cancel_id: &str) {
        self.cancel_ids.remove(cancel_id);
        if let Some(o) = self.orders.get_mut(target) {
            o.pending = None;
            o.cancel_seq = None;
        }
    }

    /// Rejects an order that never reached the matching engine.
    fn reject_pending(&mut self, id: &str, now: DateTime<Utc>, why: String, events: &mut Vec<FixEvent>) {
        let Some(o) = self.orders.get_mut(id) else { return };
        if o.status != OrderStatus::Pending {
            return;
        }
        o.status = OrderStatus::Rejected;
        o.pending = None;
        o.new_seq = None;
        o.updated_at = now;
        let event = ExecEvent {
            ts: now,
            client_id: id.to_string(),
            instrument: o.req.instrument.clone(),
            side: o.req.side,
            kind: ExecKind::Reject { reason: why },
        };
        events.push(FixEvent::Exec(event));
    }
}

/// `-1006 UNEXPECTED_RESP` and `-1007 TIMEOUT`: "execution status unknown", the
/// request may well have been executed.
const fn outcome_unknown(code: Option<i64>) -> bool {
    matches!(code, Some(-1006 | -1007))
}

fn reason(code: Option<i64>, text: &str, fallback: &str) -> String {
    match (code, text.is_empty()) {
        (Some(c), false) => format!("{c}: {text}"),
        (Some(c), true) => format!("{c}: {fallback}"),
        (None, false) => text.to_string(),
        (None, true) => fallback.to_string(),
    }
}

/// Applies a `TRADE` report; `None` when it carries no usable price.
fn apply_fill(order: &mut FixOrder, er: &ExecReport<'_>, inst: &FixInstrument) -> Option<FillInfo> {
    let qty = er.last_qty;
    let price = if let Some(px) = er.last_px {
        px
    } else {
        let quote = er.cum_quote_qty? - order.cum_quote;
        if qty.is_zero() {
            return None;
        }
        quote / qty
    };
    order.miss(order.filled_qty, er.cum_qty - qty);
    let fee = fee_in_quote(&er.fees, inst, price, &mut order.other_fees);
    order.cum_quote = er.cum_quote_qty.unwrap_or(order.cum_quote + qty * price);
    order.filled_qty = er.cum_qty;
    order.fees_quote += fee;
    order.status = if er.ord_status == OrdStatus::Filled { OrderStatus::Filled } else { OrderStatus::PartiallyFilled };
    if order.status == OrderStatus::Filled {
        order.pending = None;
    }
    let remaining = er.leaves_qty.unwrap_or(order.req.qty - er.cum_qty).max(Decimal::ZERO);
    Some(FillInfo { price, qty, role: role(order, er), fee, remaining })
}

/// A resent `TRADE` report of a fill `CumQty` already told us about: quantity,
/// quote and status are in the order, only the fee is new.
fn recovered_fill(order: &mut FixOrder, er: &ExecReport<'_>, inst: &FixInstrument) -> Option<FillInfo> {
    let price = er.last_px?;
    let fee = fee_in_quote(&er.fees, inst, price, &mut order.other_fees);
    order.fees_quote += fee;
    let remaining = (order.req.qty - order.filled_qty).max(Decimal::ZERO);
    Some(FillInfo { price, qty: er.last_qty, role: role(order, er), fee, remaining })
}

fn role(order: &FixOrder, er: &ExecReport<'_>) -> Role {
    match er.aggressor {
        Some(true) => Role::Taker,
        None if matches!(order.req.kind, OrderKind::Market | OrderKind::StopMarket { .. }) => Role::Taker,
        Some(false) | None => Role::Maker,
    }
}
