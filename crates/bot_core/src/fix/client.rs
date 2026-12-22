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
//!   exchange); the next report for the order makes it known again.
//! - Construction needs a [`FixPermit`], which paper mode never gets.

use std::collections::HashMap;
use std::fmt;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use shared_core::fees::Role;
use shared_core::market::{ExecEvent, ExecKind, FillInfo, InstrumentId, OrderKind, OrderRequest, OrderStatus, OrderView, Tif};
use shared_core::types::Side;

use super::codec::{decode, frame_len, msg_type, DecodeError};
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
    pub pending: Option<Pending>,
    /// G4: the outcome of something about this order is unknown.
    pub unknown: bool,
    sent_seq: Option<u32>,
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
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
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
    Cancel(String),
    Replace { old: String, new: String },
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
    /// `ClOrdID` of a cancel or replace request -> the order it targets.
    cancel_ids: HashMap<String, String>,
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
                // LIMIT_MAKER: 40=2|18=6, no TimeInForce.
                Tif::PostOnly => o.post_only = true,
            }
        }
        (OrderKind::Market | OrderKind::StopMarket { .. }, Tif::PostOnly) => {
            return Err(ClientError::Invalid("post-only needs a limit price"));
        }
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
            pending: Some(Pending::New),
            unknown: false,
            sent_seq: Some(seq),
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
        self.cancel_ids.insert(cancel_id.clone(), client_id.to_string());
        self.sent.insert(seq, SentRef::Cancel(client_id.to_string()));
        if let Some(o) = self.orders.get_mut(client_id) {
            o.pending = Some(Pending::Cancel { cancel_id });
            o.sent_seq = Some(seq);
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
        self.cancel_ids.insert(cancel_id.clone(), client_id.to_string());
        self.sent.insert(seq, SentRef::Replace { old: client_id.to_string(), new: new_id.clone() });
        if let Some(o) = self.orders.get_mut(client_id) {
            o.pending = Some(Pending::Replace { cancel_id, new_id });
            o.sent_seq = Some(seq);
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
                    Err(_) => self.stats.garbled += 1,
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
            o.sent_seq = None;
            o.pending = None;
            if !o.status.is_terminal() {
                o.unknown = true;
                o.updated_at = now;
                unknown.push(o.req.client_id.clone());
            }
        }
        unknown.sort();
        events.push(FixEvent::Disconnected { cause, unknown });
    }

    /// Finds the order a report is about: its own `ClOrdID`, then the
    /// original order of a cancel, then a cancel request's id.
    fn route(&self, cl: Option<&str>, orig: Option<&str>) -> Option<String> {
        cl.filter(|c| self.orders.contains_key(*c))
            .or_else(|| orig.filter(|o| self.orders.contains_key(*o)))
            .map(str::to_string)
            .or_else(|| cl.and_then(|c| self.cancel_ids.get(c)).cloned())
    }

    fn answered(&mut self, client_id: &str) {
        if let Some(seq) = self.orders.get_mut(client_id).and_then(|o| o.sent_seq.take()) {
            self.sent.remove(&seq);
        }
    }

    fn on_exec_report(&mut self, now: DateTime<Utc>, er: &ExecReport<'_>, events: &mut Vec<FixEvent>) {
        let Some(id) = self.route(er.cl_ord_id, er.orig_cl_ord_id) else {
            self.stats.foreign_reports += 1;
            return;
        };
        self.answered(&id);
        let Some(order) = self.orders.get_mut(&id) else { return };
        let ts = er.transact_time.unwrap_or(now);
        if order.venue_order_id.is_none() {
            order.venue_order_id = er.order_id;
        }
        order.unknown = false;
        order.updated_at = now;
        let kind = match er.exec_type {
            ExecType::New | ExecType::Replaced => {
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
                if er.cum_qty <= order.filled_qty {
                    self.stats.duplicates += 1;
                    return;
                }
                let Ok(inst) = find(&self.instruments, &order.req.instrument) else { return };
                match apply_fill(order, er, inst) {
                    Some(fill) => ExecKind::Fill(fill),
                    None => return,
                }
            }
            ExecType::Canceled | ExecType::Expired | ExecType::Rejected => {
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
        if order.status.is_terminal() {
            self.cancel_ids.retain(|_, target| target != &id);
        }
        let event = ExecEvent { ts, client_id: id, instrument: order.req.instrument.clone(), side: order.req.side, kind };
        events.push(FixEvent::Exec(event));
    }

    fn on_cancel_reject(&mut self, now: DateTime<Utc>, r: &CancelReject<'_>, events: &mut Vec<FixEvent>) {
        let Some(id) = self.route(Some(r.cl_ord_id), r.orig_cl_ord_id) else {
            self.stats.foreign_reports += 1;
            return;
        };
        self.answered(&id);
        self.cancel_ids.remove(r.cl_ord_id);
        let text = reason(r.error_code, r.text.unwrap_or_default(), "cancel rejected");
        let pending = self.orders.get_mut(&id).and_then(|o| {
            o.updated_at = now;
            o.pending.take()
        });
        if let Some(Pending::Replace { new_id, .. }) = pending {
            // STOP_ON_FAILURE: the new order was not attempted.
            self.reject_pending(&new_id, now, format!("not attempted: {text}"), events);
        }
        events.push(FixEvent::CancelRejected { client_id: id, code: r.error_code, reason: text });
    }

    fn on_session_reject(&mut self, now: DateTime<Utc>, r: &SessionReject<'_>, events: &mut Vec<FixEvent>) {
        let text = reason(r.error_code, r.text.unwrap_or_default(), "session reject");
        let target = r.ref_seq_num.and_then(|s| u32::try_from(s).ok()).and_then(|s| self.sent.remove(&s));
        let client_id = match target {
            Some(SentRef::New(id)) => {
                self.reject_pending(&id, now, text.clone(), events);
                Some(id)
            }
            Some(SentRef::Cancel(id)) => {
                if let Some(o) = self.orders.get_mut(&id) {
                    o.pending = None;
                    o.sent_seq = None;
                }
                Some(id)
            }
            Some(SentRef::Replace { old, new }) => {
                if let Some(o) = self.orders.get_mut(&old) {
                    o.pending = None;
                    o.sent_seq = None;
                }
                self.reject_pending(&new, now, text.clone(), events);
                Some(old)
            }
            None => None,
        };
        events.push(FixEvent::SessionReject { client_id, code: r.error_code, reason: text });
    }

    /// Rejects an order that never reached the matching engine.
    fn reject_pending(&mut self, id: &str, now: DateTime<Utc>, why: String, events: &mut Vec<FixEvent>) {
        let Some(o) = self.orders.get_mut(id) else { return };
        if o.status != OrderStatus::Pending {
            return;
        }
        o.status = OrderStatus::Rejected;
        o.pending = None;
        o.sent_seq = None;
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
    let delta = er.cum_qty - order.filled_qty;
    let price = match er.last_px {
        Some(px) => px,
        None => {
            let quote = er.cum_quote_qty? - order.cum_quote;
            if qty.is_zero() {
                return None;
            }
            quote / qty
        }
    };
    if delta != qty {
        order.missed_fill_qty += (delta - qty).max(Decimal::ZERO);
    }
    let fee = fee_in_quote(&er.fees, inst, price, &mut order.other_fees);
    order.cum_quote = er.cum_quote_qty.unwrap_or(order.cum_quote + qty * price);
    order.filled_qty = er.cum_qty;
    order.fees_quote += fee;
    order.status = if er.ord_status == OrdStatus::Filled { OrderStatus::Filled } else { OrderStatus::PartiallyFilled };
    if order.status == OrderStatus::Filled {
        order.pending = None;
    }
    let role = match er.aggressor {
        Some(true) => Role::Taker,
        Some(false) => Role::Maker,
        None if matches!(order.req.kind, OrderKind::Market | OrderKind::StopMarket { .. }) => Role::Taker,
        None => Role::Maker,
    };
    let remaining = er.leaves_qty.unwrap_or(order.req.qty - er.cum_qty).max(Decimal::ZERO);
    Some(FillInfo { price, qty, role, fee, remaining })
}
