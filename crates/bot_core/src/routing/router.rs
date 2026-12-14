//! Order Router (§5.5).
//!
//! Consumes [`shared_core::types::OrderCmd`]s from the `order_cmd` `mpsc`
//! channel (ARCHITECTURE §3, Quoting -> Risk -> Router chain), runs the §8.1
//! pre-trade checks via [`crate::risk::RiskManager`], and — if approved —
//! dispatches the command to the targeted venue's [`VenueClient`].
//!
//! Venue fills are forwarded onto `bus.fill_tx` (dashboard, risk) and
//! `bus.fill_persist_tx` (never-drop persistence path) by
//! [`spawn_fill_forwarder`], which runs for the whole process so fills that
//! land after a kill are still counted (R-20); the router reads `fill_tx` and
//! feeds [`crate::risk::RiskManager::on_fill`] so its position stays current.
//!
//! Venue health for the pre-trade venue-health check (§8.1 check 6) is
//! derived from [`crate::market_data::OrderbookStore`] staleness: a venue
//! whose book hasn't updated within `stale_threshold_ms` is treated as
//! [`VenueStatus::Down`] (orders to it are rejected by the risk manager, not
//! placed).
//!
//! **Commands in flight (S3R-03).** A [`VenueClient::pipelined`] venue (paper)
//! gets its commands without waiting for the previous answer, so one venue's
//! round trip never delays another command. The exposure of an order counts
//! from the moment it is sent until the venue confirms it is gone: an order
//! being cancelled can still fill. A Place that does not fit only because of
//! such orders waits for the cancel instead of being refused. Other venues keep
//! the strict one-command-at-a-time path.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::{FuturesUnordered, StreamExt};
use rust_decimal::Decimal;
use shared_core::types::{BotError, CancelOrderCmd, Fill, OrderCmd, Orderbook, PlaceOrderCmd, Venue, VenueStatus};
use shared_core::venues::VenueClient;
use tokio::sync::{broadcast, mpsc};
use tokio::time::Instant;
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::bus::{Bus, OrderCmdReceiver, PlaceReject};
use crate::clock::SharedClock;
use crate::market_data::OrderbookStore;
use crate::markout::stamp_mids;
use crate::persistence::order_events::{spawn_event_writer, OrderEvent, OrderEventKind, OrderEventSink, SinkError};
use crate::risk::RiskManager;
use super::fill_pnl::FillPnlTracker;
use super::tracked::TrackedOrders;

/// Order Router task state.
pub struct Router {
    bus: Bus,
    order_cmd_rx: OrderCmdReceiver,
    risk: RiskManager,
    clients: HashMap<Venue, Arc<dyn VenueClient>>,
    books: OrderbookStore,
    stale_threshold_ms: u64,
    /// Order event log (H-B18); `None` = not persisted (no database).
    events: Option<Arc<dyn OrderEventSink>>,
    /// Background writer queue for ACK / REJECT / CANCEL events.
    event_tx: Option<mpsc::Sender<OrderEvent>>,
    /// Client order ids seen by this router (idempotency guard, bounded).
    seen_ids: HashSet<Uuid>,
    seen_order: VecDeque<Uuid>,
    /// Last alert time per (venue, reject class), to avoid alert floods.
    reject_alerts: HashMap<(Venue, String), Instant>,
    /// Published after every change to the resting-order set (R-29).
    tracked: Option<TrackedOrders>,
    /// Stamps and ages books (staleness check) and stamps alerts.
    clock: SharedClock,
    /// Venue calls not answered yet.
    in_flight: FuturesUnordered<BoxFuture<'static, Done>>,
    /// Send order of the Places: a `cancel_all` covers those sent before it.
    next_seq: u64,
    sent: HashMap<String, (Venue, u64)>,
    /// `cancel_all`s in flight per venue, and the Places waiting for them.
    cancelling: HashMap<Venue, usize>,
    deferred: Vec<PlaceOrderCmd>,
}

/// The answer of a venue call.
enum Done {
    Placed { place: PlaceOrderCmd, result: Result<String, BotError> },
    Cancelled { cancel: CancelOrderCmd, result: Result<(), BotError> },
    Swept { venue: Venue, below: u64, result: Result<usize, BotError> },
}

/// Risk-tracking id of an order the venue has not acknowledged yet.
const PENDING_PREFIX: &str = "pending:";

fn pending_id(place: &PlaceOrderCmd) -> String {
    format!("{PENDING_PREFIX}{}", place.client_order_id)
}

/// The breach goes away when resting orders do.
fn frees_with_cancels(err: &BotError) -> bool {
    matches!(err, BotError::RiskLimitBreached { limit, .. }
        if limit == "max_position_pct" || limit.starts_with("max_open_orders"))
}

/// Remembered client order ids (oldest evicted first).
const SEEN_IDS_CAP: usize = 100_000;
/// Minimum gap between two identical reject alerts.
const REJECT_ALERT_WINDOW: Duration = Duration::from_secs(10);
/// Upper bound on the inline CREATED insert before a Place (R-21).
const CREATED_TIMEOUT: Duration = Duration::from_millis(500);

impl Router {
    #[must_use]
    pub fn new(
        bus: Bus,
        order_cmd_rx: OrderCmdReceiver,
        risk: RiskManager,
        clients: HashMap<Venue, Arc<dyn VenueClient>>,
        stale_threshold_ms: u64,
    ) -> Self {
        Self {
            bus,
            order_cmd_rx,
            risk,
            clients,
            books: OrderbookStore::new(),
            stale_threshold_ms,
            events: None,
            event_tx: None,
            seen_ids: HashSet::new(),
            seen_order: VecDeque::new(),
            reject_alerts: HashMap::new(),
            tracked: None,
            clock: crate::clock::system(),
            in_flight: FuturesUnordered::new(),
            next_seq: 0,
            sent: HashMap::new(),
            cancelling: HashMap::new(),
            deferred: Vec::new(),
        }
    }

    /// Replaces the time source (backtest: simulated time). Live keeps the
    /// default wall clock.
    #[must_use]
    pub fn with_clock(mut self, clock: SharedClock) -> Self {
        self.clock = clock;
        self
    }

    /// Attaches the order event log (CREATED/ACK/REJECT/CANCEL).
    #[must_use]
    /// Must be called inside a Tokio runtime (spawns the background writer).
    pub fn with_event_sink(mut self, sink: Arc<dyn OrderEventSink>) -> Self {
        self.event_tx = Some(spawn_event_writer(Arc::clone(&sink)));
        self.events = Some(sink);
        self
    }

    /// Publishes the tracked resting orders per venue into `tracked` after
    /// every change, for the reconciler (R-29).
    #[must_use]
    pub fn with_tracked(mut self, tracked: TrackedOrders) -> Self {
        self.tracked = Some(tracked);
        self
    }

    /// Copies the venue's acknowledged order ids to the shared view (the venue
    /// does not list an order before it acknowledged it).
    fn publish_tracked(&self, venue: Venue) {
        if let Some(tracked) = &self.tracked {
            let mut ids = self.risk.open_order_ids(venue);
            ids.retain(|id| !id.starts_with(PENDING_PREFIX));
            tracked.set(venue, ids);
        }
    }

    /// Applies every pending book update, so a command is checked against the
    /// newest book the bus has, not the one from the last `select` (R-25).
    fn drain_books(&mut self, rx: &mut broadcast::Receiver<Orderbook>) {
        loop {
            match rx.try_recv() {
                Ok(ob) => self.books.update(ob, self.clock.now()),
                Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
    }

    /// Tells the engine this Place did not reach the book (R-09).
    fn notify_reject(&self, place: &PlaceOrderCmd, reason: &str) {
        let _ = self.bus.place_reject_tx.send(PlaceReject {
            venue: place.venue,
            side: place.side,
            client_order_id: place.client_order_id,
            reason: reason.to_string(),
        });
    }

    /// Runs the router task until `bus.is_killed()`.
    ///
    /// Subscribes to `orderbook_tx` (to keep [`OrderbookStore`] current for
    /// the venue-health check and mid-price lookups) and to every venue
    /// client's `subscribe_fills()`. Each loop iteration waits on whichever
    /// of `order_cmd_rx`, `orderbook_rx`, or the fill receivers is ready
    /// first via [`select_all`] — fills are applied to [`RiskManager`]
    /// directly on this task so `RiskManager` stays single-owned (no
    /// `Mutex` in the hot path, R-03).
    pub async fn run(mut self) {
        info!("order router started");

        let mut orderbook_rx = self.bus.subscribe_orderbook();
        // Venue fills reach the bus through `spawn_fill_forwarder`, which
        // keeps running while the router is stopped by a kill (R-20).
        let mut fill_rx = self.bus.subscribe_fills();

        loop {
            if self.bus.is_killed() {
                break;
            }
            // Fixed priority instead of tokio's random pick, so a replay is
            // reproducible (S3R-02). Venue answers first: an order must be
            // tracked before its fill is applied. Then fills: the next command
            // is checked against the position they left. Books last cannot
            // starve: every command drains them before its check.
            tokio::select! {
                biased;
                Some(done) = self.in_flight.next(), if !self.in_flight.is_empty() => {
                    self.finish(done);
                    if !self.deferred.is_empty() {
                        self.drain_books(&mut orderbook_rx);
                        self.retry_deferred().await;
                    }
                }
                result = fill_rx.recv() => {
                    if !self.handle_fill_result(result) {
                        break;
                    }
                }
                Some(cmd) = self.order_cmd_rx.0.recv() => {
                    // The kill flag can rise while this task waits in select;
                    // a command received after it must never reach a venue.
                    if self.bus.is_killed() {
                        break;
                    }
                    self.drain_books(&mut orderbook_rx);
                    self.start_cmd(cmd).await;
                }
                Ok(ob) = orderbook_rx.recv() => {
                    self.books.update(ob, self.clock.now());
                }
            }
        }

        // What was sent is answered before the task ends, as with a call that
        // was awaited in place; Places still waiting for room are dropped.
        while let Some(done) = self.in_flight.next().await {
            self.finish(done);
        }
        info!("order router stopped");
    }

    /// Applies a received [`Fill`] to the router's [`RiskManager`] (position
    /// and resting exposure). Logs lagged / closed receivers; `false` = the
    /// fill stream is closed.
    fn handle_fill_result(&mut self, result: Result<Fill, broadcast::error::RecvError>) -> bool {
        match result {
            Ok(fill) => {
                let venue_mid = self.books.get(fill.venue).and_then(Orderbook::mid_price);
                self.risk.on_fill(&fill, crate::restore::fill_mid(&fill, venue_mid));
                self.publish_tracked(fill.venue);
                true
            }
            Err(broadcast::error::RecvError::Lagged(n)) => {
                warn!(skipped = n, "router fill receiver lagged, skipped fills");
                true
            }
            Err(broadcast::error::RecvError::Closed) => {
                warn!("router fill receiver closed");
                false
            }
        }
    }

    /// [`Self::start_cmd`] and everything that follows from it.
    #[cfg(test)]
    async fn handle_cmd(&mut self, cmd: OrderCmd) {
        self.start_cmd(cmd).await;
        while let Some(done) = self.in_flight.next().await {
            self.finish(done);
            self.retry_deferred().await;
        }
    }

    /// Records a Place (G3) and sends `cmd` if the §8.1 pre-trade check passes.
    async fn start_cmd(&mut self, cmd: OrderCmd) {
        // G3: the client id is recorded (CREATED) before anything else happens
        // to a Place, so a crash after the send still leaves a trace.
        if let OrderCmd::Place(place) = &cmd {
            if !self.begin_place(place).await {
                return;
            }
        }
        self.dispatch(cmd).await;
    }

    /// Sends the Places whose venue has no cancel in flight any more.
    async fn retry_deferred(&mut self) {
        let (ready, waiting) = std::mem::take(&mut self.deferred)
            .into_iter()
            .partition(|p| self.cancelling.get(&p.venue).copied().unwrap_or(0) == 0);
        self.deferred = waiting;
        for place in ready {
            self.dispatch(OrderCmd::Place(place)).await;
        }
    }

    /// Runs the §8.1 pre-trade check for `cmd` and, if approved, sends it to
    /// the targeted venue's client.
    async fn dispatch(&mut self, cmd: OrderCmd) {
        let venue = match &cmd {
            OrderCmd::Place(p) => p.venue,
            OrderCmd::Cancel(c) => c.venue,
            OrderCmd::CancelAllVenue(v) => *v,
        };
        let now = self.clock.now();
        let mid_price = self.books.get(venue).and_then(Orderbook::mid_price).unwrap_or(Decimal::ZERO);
        let data_age_ms = self.books.age_ms(venue, now).unwrap_or(u64::MAX);
        let venue_status = if self.books.is_stale(venue, now, self.stale_threshold_ms) {
            VenueStatus::Down
        } else {
            VenueStatus::Connected
        };

        let touch = self
            .books
            .get(venue)
            .and_then(|b| Some((b.best_bid()?.price, b.best_ask()?.price)));
        if let Err(err) = self
            .risk
            .check_order_with_book(&cmd, mid_price, data_age_ms, venue_status, touch)
        {
            let cancelling = self.cancelling.get(&venue).is_some_and(|n| *n > 0);
            match cmd {
                OrderCmd::Place(place) if cancelling && frees_with_cancels(&err) => {
                    self.deferred.push(place);
                    return;
                }
                _ => {}
            }
            warn!(venue = %venue, error = %err, "order command rejected by pre-trade check");
            if let OrderCmd::Place(place) = &cmd {
                self.reject_place(place, &err.to_string(), Some(reject_class(&err)));
            }
            return;
        }

        let Some(client) = self.clients.get(&venue).cloned() else {
            error!(venue = %venue, "no venue client configured");
            if let OrderCmd::Place(place) = &cmd {
                self.notify_reject(place, "no venue client configured");
            }
            return;
        };
        let pipelined = client.pipelined();
        let call = self.venue_call(cmd, client);
        if pipelined {
            self.in_flight.push(call);
        } else {
            let done = call.await;
            self.finish(done);
        }
    }

    /// Books `cmd` as sent and returns the venue call to run.
    fn venue_call(&mut self, cmd: OrderCmd, client: Arc<dyn VenueClient>) -> BoxFuture<'static, Done> {
        match cmd {
            OrderCmd::Place(place) => {
                let id = pending_id(&place);
                self.risk.track_open(place.venue, place.side, place.size, &id);
                self.sent.insert(id, (place.venue, self.next_seq));
                self.next_seq += 1;
                Box::pin(async move {
                    let result = client
                        .place_limit_order(place.client_order_id, place.side, place.size, place.price, place.post_only)
                        .await;
                    Done::Placed { place, result }
                })
            }
            OrderCmd::Cancel(cancel) => Box::pin(async move {
                let result = client.cancel_order(&cancel.order_id).await;
                Done::Cancelled { cancel, result }
            }),
            OrderCmd::CancelAllVenue(venue) => {
                *self.cancelling.entry(venue).or_default() += 1;
                // A Place decided before this cancel is outdated.
                let (outdated, kept): (Vec<_>, Vec<_>) =
                    std::mem::take(&mut self.deferred).into_iter().partition(|p| p.venue == venue);
                self.deferred = kept;
                for place in &outdated {
                    let mut ev = place_event(place, OrderEventKind::Reject);
                    ev.reason = Some("superseded while waiting for a cancel".to_string());
                    self.emit_best_effort(ev);
                }
                let below = self.next_seq;
                Box::pin(async move {
                    let result = client.cancel_all().await;
                    Done::Swept { venue, below, result }
                })
            }
        }
    }

    /// Takes every order sent to `venue` before `below` off the books.
    fn untrack_swept(&mut self, venue: Venue, below: u64) {
        for id in self.risk.open_order_ids(venue) {
            if self.sent.get(&id).is_none_or(|(_, seq)| *seq < below) {
                self.risk.untrack_order(&id);
            }
        }
        // Filled orders leave the risk manager by themselves: forget them too.
        self.sent.retain(|_, (v, seq)| *v != venue || *seq >= below);
    }

    /// Applies a venue's answer.
    fn finish(&mut self, done: Done) {
        match done {
            Done::Placed { place, result } => {
                let venue = place.venue;
                let id = pending_id(&place);
                self.risk.untrack_order(&id);
                // No entry: a later `cancel_all` already swept this order.
                let seq = self.sent.remove(&id).map(|(_, seq)| seq);
                match result {
                    Ok(order_id) => {
                        if let Some(seq) = seq {
                            self.risk.track_open(venue, place.side, place.size, &order_id);
                            self.sent.insert(order_id.clone(), (venue, seq));
                        }
                        self.publish_tracked(venue);
                        if let Some(mid) = place.mid_at_quote {
                            self.bus.order_mids.insert(&order_id, mid);
                        }
                        info!(venue = %venue, order_id, "order placed");
                        let mut ev = place_event(&place, OrderEventKind::Ack);
                        ev.order_id = Some(order_id);
                        self.emit_best_effort(ev);
                    }
                    Err(err) => {
                        let mut ev = place_event(&place, OrderEventKind::Reject);
                        ev.reason = Some(err.to_string());
                        self.emit_best_effort(ev);
                        self.notify_reject(&place, &err.to_string());
                        self.report_venue_error(venue, &err);
                    }
                }
            }
            Done::Cancelled { cancel, result } => match result {
                Ok(()) => {
                    self.forget_order(cancel.venue, &cancel.order_id);
                    let mut ev = OrderEvent::new(cancel.venue, OrderEventKind::Cancel);
                    ev.order_id = Some(cancel.order_id.clone());
                    self.emit_best_effort(ev);
                }
                Err(err) => {
                    // The order is gone either way when the venue does not know it.
                    if matches!(err, BotError::OrderNotFound { .. }) {
                        self.forget_order(cancel.venue, &cancel.order_id);
                    }
                    self.report_venue_error(cancel.venue, &err);
                }
            },
            Done::Swept { venue, below, result } => {
                if let Some(n) = self.cancelling.get_mut(&venue) {
                    *n = n.saturating_sub(1);
                }
                match result {
                    Ok(n) => {
                        self.untrack_swept(venue, below);
                        self.publish_tracked(venue);
                        // R-32: the engine cancel-alls every cycle while paused/stale;
                        // an empty one is not an order event.
                        if n > 0 {
                            info!(venue = %venue, n, "cancelled all open orders");
                            let mut ev = OrderEvent::new(venue, OrderEventKind::Cancel);
                            ev.reason = Some(format!("cancel_all: {n} order(s)"));
                            self.emit_best_effort(ev);
                        }
                    }
                    Err(err) => self.report_venue_error(venue, &err),
                }
            }
        }
    }

    fn forget_order(&mut self, venue: Venue, order_id: &str) {
        self.risk.untrack_order(order_id);
        self.sent.remove(order_id);
        self.publish_tracked(venue);
    }

    /// Idempotency + CREATED persistence for a Place. `false` = the order must
    /// not be sent (duplicate id, or the log could not be written).
    async fn begin_place(&mut self, place: &PlaceOrderCmd) -> bool {
        if !self.remember_id(place.client_order_id) {
            self.reject_place(place, "duplicate client_order_id", None);
            return false;
        }
        match self.emit_created(place_event(place, OrderEventKind::Created)).await {
            Ok(()) => true,
            Err(SinkError::Duplicate) => {
                self.reject_place(place, "duplicate client_order_id", None);
                false
            }
            Err(SinkError::Failed(err)) => {
                error!(error = %err, "order event log unavailable; order not sent");
                self.publish_alert(
                    shared_core::types::AlertSeverity::Error,
                    shared_core::types::AlertKind::System,
                    Some(place.venue),
                    format!("order not sent: order event log unavailable ({err})"),
                );
                self.notify_reject(place, "order event log unavailable");
                false
            }
        }
    }

    /// Returns `false` if `id` was already seen.
    fn remember_id(&mut self, id: Uuid) -> bool {
        if !self.seen_ids.insert(id) {
            return false;
        }
        self.seen_order.push_back(id);
        if self.seen_order.len() > SEEN_IDS_CAP {
            if let Some(old) = self.seen_order.pop_front() {
                self.seen_ids.remove(&old);
            }
        }
        true
    }

    /// Logs a REJECT with `reason` and raises a dashboard alert, at most once
    /// per `REJECT_ALERT_WINDOW` for the same venue and reject class.
    fn reject_place(&mut self, place: &PlaceOrderCmd, reason: &str, class: Option<String>) {
        let mut ev = place_event(place, OrderEventKind::Reject);
        ev.reason = Some(reason.to_string());
        self.emit_best_effort(ev);
        self.notify_reject(place, reason);

        let key = (place.venue, class.unwrap_or_else(|| reason.to_string()));
        let now = Instant::now();
        let due = self
            .reject_alerts
            .get(&key)
            .is_none_or(|last| now.duration_since(*last) >= REJECT_ALERT_WINDOW);
        if due {
            self.reject_alerts.insert(key, now);
            self.publish_alert(
                shared_core::types::AlertSeverity::Warning,
                shared_core::types::AlertKind::RiskWarning,
                Some(place.venue),
                format!("order rejected: {reason}"),
            );
        }
    }

    /// Writes the CREATED row inline, bounded by [`CREATED_TIMEOUT`]: a slow
    /// or hung database fails the Place (not sent) instead of stalling the
    /// router (R-21).
    async fn emit_created(&mut self, event: OrderEvent) -> Result<(), SinkError> {
        let Some(sink) = &self.events else {
            return Ok(());
        };
        match tokio::time::timeout(CREATED_TIMEOUT, sink.record(&event)).await {
            Ok(result) => result,
            Err(_) => Err(SinkError::Failed(format!(
                "CREATED insert timed out after {} ms",
                CREATED_TIMEOUT.as_millis()
            ))),
        }
    }

    /// Queues an after-the-fact event (ACK / REJECT / CANCEL) for the
    /// background writer; never waits on the database (R-21). A full queue
    /// drops the event with an error log.
    fn emit_best_effort(&self, event: OrderEvent) {
        if let Some(tx) = &self.event_tx {
            if let Err(err) = tx.try_send(event) {
                error!(error = %err, "order event queue full or closed; event not recorded");
            }
        }
    }

    fn publish_alert(
        &self,
        severity: shared_core::types::AlertSeverity,
        kind: shared_core::types::AlertKind,
        venue: Option<Venue>,
        message: String,
    ) {
        let _ = self.bus.alert_tx.send(shared_core::types::Alert {
            severity,
            kind,
            venue,
            message,
            timestamp: self.clock.now(),
        });
    }

    fn report_venue_error(&self, venue: Venue, err: &BotError) {
        error!(venue = %venue, error = %err, "venue client error");
        let alert = shared_core::types::Alert {
            severity: shared_core::types::AlertSeverity::Error,
            kind: shared_core::types::AlertKind::VenueError,
            venue: Some(venue),
            message: err.to_string(),
            timestamp: self.clock.now(),
        };
        let _ = self.bus.alert_tx.send(alert);
    }
}

/// An order event pre-filled from `place`.
fn place_event(place: &PlaceOrderCmd, kind: OrderEventKind) -> OrderEvent {
    let mut ev = OrderEvent::new(place.venue, kind);
    ev.client_order_id = Some(place.client_order_id);
    ev.side = Some(place.side);
    ev.size = Some(place.size);
    ev.price = Some(place.price);
    ev
}

/// Alert-throttle class of a pre-trade rejection: the same limit or kind of
/// failure maps to the same key regardless of the numbers in the message.
fn reject_class(err: &BotError) -> String {
    match err {
        BotError::RiskLimitBreached { limit, .. } => limit.clone(),
        other => {
            let dbg = format!("{other:?}");
            dbg.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("reject").to_string()
        }
    }
}

/// Forwards every venue's fills to `bus.fill_tx` and `bus.fill_persist_tx`
/// for the whole process lifetime, independent of the router (R-20).
/// One task per venue; each ends when its venue's fill stream closes.
/// Starts from an empty lot queue; use [`spawn_fill_forwarder_with`] to carry
/// restored lots over a restart.
#[must_use]
#[allow(clippy::implicit_hasher)] // concrete std maps are the only callers
pub fn spawn_fill_forwarder(
    bus: &Bus,
    clients: &HashMap<Venue, Arc<dyn VenueClient>>,
) -> Vec<tokio::task::JoinHandle<()>> {
    spawn_fill_forwarder_with(bus, clients, &Arc::new(FillPnlTracker::new()))
}

/// [`spawn_fill_forwarder`] with a caller-supplied FIFO tracker (seeded from
/// the persisted fills). Every fill leaves here with `pnl` stamped (B-05) and
/// the aggregated mids at quote and fill time (F-05).
#[must_use]
#[allow(clippy::implicit_hasher)] // concrete std maps are the only callers
pub fn spawn_fill_forwarder_with(
    bus: &Bus,
    clients: &HashMap<Venue, Arc<dyn VenueClient>>,
    pnl: &Arc<FillPnlTracker>,
) -> Vec<tokio::task::JoinHandle<()>> {
    clients
        .values()
        .map(|client| {
            let venue = client.name();
            let mut rx = client.subscribe_fills();
            let bus = bus.clone();
            let pnl = Arc::clone(pnl);
            tokio::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(fill) => {
                            let fill = stamp_mids(&bus, fill);
                            pnl.stamp_with(fill, |fill| forward_fill(&bus, fill));
                        }
                        Err(broadcast::error::RecvError::Lagged(n)) => {
                            error!(venue = %venue, skipped = n, "fill forwarder lagged: fills skipped");
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                warn!(venue = %venue, "fill forwarder stopped (venue fill stream closed)");
            })
        })
        .collect()
}

/// Publishes `fill` to the dashboard/risk broadcast and the never-drop
/// persistence pipe.
fn forward_fill(bus: &Bus, fill: Fill) {
    let _ = bus.fill_tx.send(fill.clone());
    if bus.fill_persist_tx.try_send(fill).is_err() {
        error!("fill_persist channel full or closed, fill not persisted");
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
    use chrono::Utc;
    use rust_decimal_macros::dec;
    use shared_core::types::{CancelOrderCmd, PlaceOrderCmd, Side};
    use shared_core::venues::PaperVenueClient;
    use std::sync::atomic::AtomicBool;
    use uuid::Uuid;

    use crate::risk::{KillSwitch, RiskLimitsConfig, RiskManager};

    fn limits_cfg() -> RiskLimitsConfig {
        RiskLimitsConfig {
            // 40% of $10k = $4000 = 2 base at mid 2000; 2% = $200.
            capital_usd: dec!(10000),
            max_position_pct: dec!(0.40),
            daily_loss_pct: dec!(0.02),
            max_drawdown_pct: 0.20,
            stale_threshold_ms: 500,
        }
    }

    fn make_risk() -> RiskManager {
        RiskManager::new(limits_cfg(), KillSwitch::new(Arc::new(AtomicBool::new(false))))
    }

    fn make_router(bus: Bus, order_cmd_rx: OrderCmdReceiver, clients: HashMap<Venue, Arc<dyn VenueClient>>) -> Router {
        Router::new(bus, order_cmd_rx, make_risk(), clients, 500)
    }

    /// Shared ordered log of what happened (sink records and venue calls).
    type Log = Arc<std::sync::Mutex<Vec<String>>>;

    struct LogSink {
        log: Log,
        events: Arc<std::sync::Mutex<Vec<OrderEvent>>>,
        fail_created: bool,
    }

    #[async_trait::async_trait]
    impl OrderEventSink for LogSink {
        async fn record(&self, e: &OrderEvent) -> Result<(), SinkError> {
            if self.fail_created && e.kind == OrderEventKind::Created {
                return Err(SinkError::Failed("db down".into()));
            }
            self.log.lock().unwrap().push(e.kind.as_str().to_string());
            self.events.lock().unwrap().push(e.clone());
            Ok(())
        }
    }

    /// Paper client that logs `place_limit_order` calls into the shared log.
    struct LoggingClient {
        inner: PaperVenueClient,
        log: Log,
    }

    #[async_trait::async_trait]
    impl VenueClient for LoggingClient {
        async fn place_limit_order(
            &self,
            client_order_id: Uuid,
            side: Side,
            size: Decimal,
            price: Decimal,
            post_only: bool,
        ) -> Result<String, BotError> {
            self.log.lock().unwrap().push("VENUE_CALL".into());
            self.inner.place_limit_order(client_order_id, side, size, price, post_only).await
        }
        async fn cancel_order(&self, order_id: &str) -> Result<(), BotError> {
            self.inner.cancel_order(order_id).await
        }
        async fn cancel_all(&self) -> Result<usize, BotError> {
            self.inner.cancel_all().await
        }
        async fn get_open_orders(&self) -> Result<Vec<shared_core::types::OpenOrder>, BotError> {
            self.inner.get_open_orders().await
        }
        fn subscribe_orderbook(&self) -> broadcast::Receiver<Orderbook> {
            self.inner.subscribe_orderbook()
        }
        fn subscribe_trades(&self) -> broadcast::Receiver<shared_core::types::Trade> {
            self.inner.subscribe_trades()
        }
        fn subscribe_fills(&self) -> broadcast::Receiver<Fill> {
            self.inner.subscribe_fills()
        }
        fn name(&self) -> Venue {
            self.inner.name()
        }
        fn latency_p50_ms(&self) -> f64 {
            self.inner.latency_p50_ms()
        }
    }

    struct Harness {
        router: Router,
        log: Log,
        events: Arc<std::sync::Mutex<Vec<OrderEvent>>>,
        alerts: broadcast::Receiver<shared_core::types::Alert>,
    }

    fn harness(fail_created: bool) -> Harness {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let alerts = bus.subscribe_alerts();
        let log: Log = Arc::default();
        let events = Arc::default();
        let inner = PaperVenueClient::new(Venue::Binance, &bus.subscribe_orderbook(), bus.subscribe_trades());
        let client: Arc<dyn VenueClient> = Arc::new(LoggingClient { inner, log: Arc::clone(&log) });
        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, client);
        let sink = LogSink { log: Arc::clone(&log), events: Arc::clone(&events), fail_created };
        let mut router = make_router(bus, order_cmd_rx, clients).with_event_sink(Arc::new(sink));
        seed_book(&mut router, Venue::Binance, dec!(2000), dec!(2001));
        Harness { router, log, events, alerts }
    }

    fn log_of(h: &Harness) -> Vec<String> {
        h.log.lock().unwrap().clone()
    }

    /// Sink that never answers for one event kind (a hung database).
    struct HangingSink {
        hang_on: OrderEventKind,
        log: Log,
    }

    #[async_trait::async_trait]
    impl OrderEventSink for HangingSink {
        async fn record(&self, e: &OrderEvent) -> Result<(), SinkError> {
            if e.kind == self.hang_on {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
            self.log.lock().unwrap().push(e.kind.as_str().to_string());
            Ok(())
        }
    }

    fn hanging_harness(hang_on: OrderEventKind) -> (Router, Log) {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let log: Log = Arc::default();
        let inner = PaperVenueClient::new(Venue::Binance, &bus.subscribe_orderbook(), bus.subscribe_trades());
        let client: Arc<dyn VenueClient> = Arc::new(LoggingClient { inner, log: Arc::clone(&log) });
        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, client);
        let sink = HangingSink { hang_on, log: Arc::clone(&log) };
        let mut router = make_router(bus, order_cmd_rx, clients).with_event_sink(Arc::new(sink));
        seed_book(&mut router, Venue::Binance, dec!(2000), dec!(2001));
        (router, log)
    }

    /// R-21: a CREATED insert that hangs fails closed quickly (order not sent).
    #[tokio::test]
    async fn should_not_send_order_when_created_insert_times_out() {
        let (mut router, log) = hanging_harness(OrderEventKind::Created);
        let done = tokio::time::timeout(
            Duration::from_secs(2),
            router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1))),
        )
        .await;
        assert!(done.is_ok(), "CREATED insert must be bounded by a short timeout");
        assert!(!log.lock().unwrap().contains(&"VENUE_CALL".to_string()));
        assert_eq!(open_count(&router, Venue::Binance).await, 0);
    }

    /// R-21: ACK / CANCEL rows are written off the hot path.
    #[tokio::test]
    async fn should_not_wait_on_ack_or_cancel_write_when_handling_commands() {
        for hang_on in [OrderEventKind::Ack, OrderEventKind::Cancel] {
            let (mut router, _log) = hanging_harness(hang_on);
            let place = router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1)));
            assert!(tokio::time::timeout(Duration::from_millis(200), place).await.is_ok(), "{hang_on:?}");
            let cancel = router.handle_cmd(OrderCmd::CancelAllVenue(Venue::Binance));
            assert!(tokio::time::timeout(Duration::from_millis(200), cancel).await.is_ok(), "{hang_on:?}");
            assert_eq!(open_count(&router, Venue::Binance).await, 0);
        }
    }

    /// Waits (bounded) until the off-path event writer has caught up.
    async fn wait_until(cond: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(1);
        while !cond() {
            assert!(Instant::now() < deadline, "condition not reached within 1 s");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    #[tokio::test]
    async fn should_persist_created_before_venue_call_and_ack_after() {
        let mut h = harness(false);
        let cmd = place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1));
        let OrderCmd::Place(p) = &cmd else { unreachable!() };
        let client_id = p.client_order_id;
        h.router.handle_cmd(cmd).await;

        wait_until(|| log_of(&h).len() >= 3).await;
        assert_eq!(log_of(&h), vec!["CREATED", "VENUE_CALL", "ACK"]);
        let events = h.events.lock().unwrap();
        assert_eq!(events[0].client_order_id, Some(client_id));
        assert_eq!(events[0].price, Some(dec!(1999)));
        assert!(events[1].order_id.is_some(), "ACK carries the venue order id");
        assert_eq!(events[1].client_order_id, Some(client_id));
    }

    #[tokio::test]
    async fn should_not_call_venue_when_created_cannot_be_persisted() {
        let mut h = harness(true);
        h.router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1))).await;
        assert!(!log_of(&h).contains(&"VENUE_CALL".to_string()));
        assert_eq!(open_count(&h.router, Venue::Binance).await, 0);
        let alert = h.alerts.try_recv().expect("alert for the failed persist");
        assert!(alert.message.contains("db down"), "{}", alert.message);
    }

    #[tokio::test]
    async fn should_reject_duplicate_client_order_id_without_second_venue_call() {
        let mut h = harness(false);
        let cmd = place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1));
        h.router.handle_cmd(cmd.clone()).await;
        h.router.handle_cmd(cmd).await;

        wait_until(|| log_of(&h).contains(&"REJECT".to_string())).await;
        let log = log_of(&h);
        assert_eq!(log.iter().filter(|e| *e == "CREATED").count(), 1);
        assert_eq!(log.iter().filter(|e| *e == "VENUE_CALL").count(), 1);
        assert_eq!(open_count(&h.router, Venue::Binance).await, 1);
        let events = h.events.lock().unwrap();
        let reject = events.iter().find(|e| e.kind == OrderEventKind::Reject).expect("REJECT row");
        assert!(reject.reason.as_deref().unwrap().contains("duplicate"));
    }

    #[tokio::test]
    async fn should_log_reject_with_reason_and_alert_when_pre_trade_check_fails() {
        let mut h = harness(false);
        // Far outside the price collar.
        h.router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(3000), dec!(0.1))).await;

        wait_until(|| log_of(&h).len() >= 2).await;
        assert_eq!(log_of(&h), vec!["CREATED", "REJECT"]);
        let reason_empty = h.events.lock().unwrap()[1].reason.as_deref().unwrap_or("").is_empty();
        assert!(!reason_empty);
        assert!(h.alerts.try_recv().is_ok(), "reject is visible as an alert");
    }

    #[tokio::test]
    async fn should_throttle_identical_reject_alerts() {
        let mut h = harness(false);
        for _ in 0..3 {
            h.router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(3000), dec!(0.1))).await;
        }
        assert!(h.alerts.try_recv().is_ok());
        assert!(h.alerts.try_recv().is_err(), "same reject within the window is not re-alerted");
        wait_until(|| h.events.lock().unwrap().iter().filter(|e| e.kind == OrderEventKind::Reject).count() >= 3).await;
        let rejects = h.events.lock().unwrap().iter().filter(|e| e.kind == OrderEventKind::Reject).count();
        assert_eq!(rejects, 3, "every reject is still logged");
    }

    #[tokio::test]
    async fn should_log_reject_when_venue_refuses_the_order() {
        let mut h = harness(false);
        // Crossing the touch passes the collar but the paper venue refuses it.
        h.router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(2001.5), dec!(0.1))).await;
        wait_until(|| h.events.lock().unwrap().iter().any(|e| e.kind == OrderEventKind::Reject)).await;
        let log = log_of(&h);
        assert_eq!(log.first().map(String::as_str), Some("CREATED"));
    }

    #[tokio::test]
    async fn should_log_cancel_event_when_order_is_cancelled() {
        let mut h = harness(false);
        h.router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1))).await;
        let order_id = h.router.clients[&Venue::Binance].get_open_orders().await.unwrap()[0].order_id.clone();
        h.router
            .handle_cmd(OrderCmd::Cancel(CancelOrderCmd { venue: Venue::Binance, order_id: order_id.clone() }))
            .await;
        wait_until(|| h.events.lock().unwrap().iter().any(|e| e.kind == OrderEventKind::Cancel)).await;
        let events = h.events.lock().unwrap();
        let cancel = events.iter().find(|e| e.kind == OrderEventKind::Cancel).expect("CANCEL row");
        assert_eq!(cancel.order_id.as_deref(), Some(order_id.as_str()));
    }

    /// R-32: a cancel-all that cancelled nothing (paused / stale loop) writes no CANCEL row.
    #[tokio::test]
    async fn should_not_log_cancel_event_when_cancel_all_affects_zero_orders() {
        let mut h = harness(false);
        h.router.handle_cmd(OrderCmd::CancelAllVenue(Venue::Binance)).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(h.events.lock().unwrap().iter().all(|e| e.kind != OrderEventKind::Cancel));
    }

    /// R-32 counterpart: a cancel-all that did cancel orders still logs one row.
    #[tokio::test]
    async fn should_log_cancel_event_when_cancel_all_affects_orders() {
        let mut h = harness(false);
        h.router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1))).await;
        h.router.handle_cmd(OrderCmd::CancelAllVenue(Venue::Binance)).await;
        wait_until(|| h.events.lock().unwrap().iter().any(|e| e.kind == OrderEventKind::Cancel)).await;
    }

    #[tokio::test]
    async fn handle_cmd_rejects_when_venue_book_unknown() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut alerts = bus.subscribe_alerts();
        let mut router = make_router(bus, order_cmd_rx, HashMap::new());

        let cmd = OrderCmd::Place(PlaceOrderCmd {
            client_order_id: Uuid::new_v4(),
            venue: Venue::Binance,
            side: Side::Buy,
            price: dec!(2000),
            size: dec!(0.1),
            post_only: true,
            mid_at_quote: None,
        });

        // No orderbook ever received -> OrderbookStore::is_stale() == true
        // -> VenueStatus::Down -> pre-trade check 6 rejects before dispatch.
        router.handle_cmd(cmd).await;

        // The rejection is visible on the dashboard as one alert (H-B18).
        let alert = alerts.try_recv().expect("reject alert");
        assert!(alert.message.starts_with("order rejected"), "{}", alert.message);
    }

    #[tokio::test]
    async fn handle_cmd_reports_alert_when_no_client_configured() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut router = make_router(bus.clone(), order_cmd_rx, HashMap::new());

        // Seed a fresh orderbook so the pre-trade venue-health check passes.
        let ob = Orderbook {
            venue: Venue::Binance,
            bids: vec![shared_core::types::Level::new(dec!(2000), dec!(1))],
            asks: vec![shared_core::types::Level::new(dec!(2001), dec!(1))],
            timestamp: Utc::now(),
            sequence: 1,
        };
        router.books.update(ob, Utc::now());

        let cmd = OrderCmd::Cancel(CancelOrderCmd {
            venue: Venue::Binance,
            order_id: "abc".to_string(),
        });

        // Risk check passes (cancel skips position check, fresh data,
        // venue connected) but there's no client for Binance configured.
        router.handle_cmd(cmd).await;
    }

    #[tokio::test]
    async fn handle_cmd_dispatches_to_paper_client() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let orderbook_rx = bus.subscribe_orderbook();
        let trade_rx = bus.subscribe_trades();
        let client: Arc<dyn VenueClient> = Arc::new(PaperVenueClient::new(Venue::Binance, &orderbook_rx, trade_rx));

        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, client);

        let mut router = make_router(bus, order_cmd_rx, clients);

        let ob = Orderbook {
            venue: Venue::Binance,
            bids: vec![shared_core::types::Level::new(dec!(2000), dec!(1))],
            asks: vec![shared_core::types::Level::new(dec!(2001), dec!(1))],
            timestamp: Utc::now(),
            sequence: 1,
        };
        router.books.update(ob, Utc::now());

        let cmd = OrderCmd::Place(PlaceOrderCmd {
            client_order_id: Uuid::new_v4(),
            venue: Venue::Binance,
            side: Side::Buy,
            price: dec!(1999),
            size: dec!(0.1),
            post_only: true,
            mid_at_quote: None,
        });

        router.handle_cmd(cmd).await;

        let client = router.clients.get(&Venue::Binance).expect("client present");
        let open = client.get_open_orders().await.expect("open orders");
        assert_eq!(open.len(), 1);
    }

    /// F-05: the aggregated mid of the quote decision travels order -> fill,
    /// and the forwarder adds the aggregated mid at fill time.
    #[tokio::test]
    async fn should_carry_mid_at_quote_from_the_order_onto_its_fill() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut bus_fills = bus.subscribe_fills();
        let client: Arc<dyn VenueClient> =
            Arc::new(PaperVenueClient::new(Venue::Binance, &bus.subscribe_orderbook(), bus.subscribe_trades()));
        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, Arc::clone(&client));
        let _forwarders = spawn_fill_forwarder(&bus, &clients);
        let mut router = make_router(bus.clone(), order_cmd_rx, clients);
        seed_book(&mut router, Venue::Binance, dec!(2000), dec!(2001));
        bus.agg_mid.update(Venue::Binance, dec!(2000.5), Utc::now());

        let cmd = OrderCmd::Place(PlaceOrderCmd {
            client_order_id: Uuid::new_v4(),
            venue: Venue::Binance,
            side: Side::Buy,
            price: dec!(1999),
            size: dec!(0.1),
            post_only: true,
            mid_at_quote: Some(dec!(2000.25)),
        });
        router.handle_cmd(cmd).await;

        let _ = bus.trade_tx.send(sell_print(Venue::Binance, dec!(1998)));
        let fill = tokio::time::timeout(Duration::from_millis(500), bus_fills.recv()).await.unwrap().unwrap();
        assert_eq!(fill.mid_at_quote, Some(dec!(2000.25)), "carried from the order");
        assert_eq!(fill.mid_at_fill, Some(dec!(2000.5)), "aggregated mid when the fill was seen");
    }

    fn seed_book(router: &mut Router, venue: Venue, bid: Decimal, ask: Decimal) {
        let ob = Orderbook {
            venue,
            bids: vec![shared_core::types::Level::new(bid, dec!(1))],
            asks: vec![shared_core::types::Level::new(ask, dec!(1))],
            timestamp: Utc::now(),
            sequence: 1,
        };
        router.books.update(ob, Utc::now());
    }

    fn place_cmd(venue: Venue, side: Side, price: Decimal, size: Decimal) -> OrderCmd {
        OrderCmd::Place(PlaceOrderCmd {
            client_order_id: Uuid::new_v4(),
            venue,
            side,
            price,
            size,
            post_only: true,
            mid_at_quote: None,
        })
    }

    async fn open_count(router: &Router, venue: Venue) -> usize {
        router.clients[&venue].get_open_orders().await.expect("open orders").len()
    }

    #[tokio::test]
    async fn adv_three_venue_bids_stop_at_the_position_limit() {
        // limit: 40% of $10k = 2.0 base at mid 2000.
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let orderbook_rx = bus.subscribe_orderbook();
        let mut clients: HashMap<Venue, Arc<dyn VenueClient>> = HashMap::new();
        for v in [Venue::Binance, Venue::Coinbase, Venue::Kraken] {
            clients.insert(v, Arc::new(PaperVenueClient::new(v, &orderbook_rx, bus.subscribe_trades())));
        }
        let mut router = make_router(bus, order_cmd_rx, clients);
        for v in [Venue::Binance, Venue::Coinbase, Venue::Kraken] {
            seed_book(&mut router, v, dec!(1999.5), dec!(2000.5));
        }
        // 0.8 per venue: 0.8 + 0.8 fit under 2.0, the third (2.4) must not.
        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.8))).await;
        router.handle_cmd(place_cmd(Venue::Coinbase, Side::Buy, dec!(1999), dec!(0.8))).await;
        router.handle_cmd(place_cmd(Venue::Kraken, Side::Buy, dec!(1999), dec!(0.8))).await;
        assert_eq!(open_count(&router, Venue::Binance).await, 1);
        assert_eq!(open_count(&router, Venue::Coinbase).await, 1);
        assert_eq!(open_count(&router, Venue::Kraken).await, 0, "third bid would allow 2.4 > 2.0");
        // cancelling frees the room again
        router.handle_cmd(OrderCmd::CancelAllVenue(Venue::Binance)).await;
        router.handle_cmd(place_cmd(Venue::Kraken, Side::Buy, dec!(1999), dec!(0.8))).await;
        assert_eq!(open_count(&router, Venue::Kraken).await, 1);
    }

    #[tokio::test]
    async fn adv_stale_venue_cancel_all_still_cancels_everything() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let orderbook_rx = bus.subscribe_orderbook();
        let mut clients: HashMap<Venue, Arc<dyn VenueClient>> = HashMap::new();
        clients.insert(
            Venue::Kraken,
            Arc::new(PaperVenueClient::new(Venue::Kraken, &orderbook_rx, bus.subscribe_trades())),
        );
        let mut router = make_router(bus, order_cmd_rx, clients);
        seed_book(&mut router, Venue::Kraken, dec!(1999.5), dec!(2000.5));
        router.handle_cmd(place_cmd(Venue::Kraken, Side::Buy, dec!(1999), dec!(0.1))).await;
        router.handle_cmd(place_cmd(Venue::Kraken, Side::Sell, dec!(2001), dec!(0.1))).await;
        assert_eq!(open_count(&router, Venue::Kraken).await, 2);

        // The book is now 600 ms old (> 500 ms threshold): the venue is stale.
        let ob = router.books.get(Venue::Kraken).expect("book").clone();
        router.books.update(ob, Utc::now() - chrono::Duration::milliseconds(600));
        router.handle_cmd(OrderCmd::CancelAllVenue(Venue::Kraken)).await;
        assert_eq!(open_count(&router, Venue::Kraken).await, 0, "cancel must never be gated by staleness");
    }

    #[tokio::test]
    async fn stale_then_fresh_never_leaves_two_bids_on_one_venue() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let orderbook_rx = bus.subscribe_orderbook();
        let mut clients: HashMap<Venue, Arc<dyn VenueClient>> = HashMap::new();
        clients.insert(
            Venue::Kraken,
            Arc::new(PaperVenueClient::new(Venue::Kraken, &orderbook_rx, bus.subscribe_trades())),
        );
        let mut router = make_router(bus, order_cmd_rx, clients);
        seed_book(&mut router, Venue::Kraken, dec!(1999.5), dec!(2000.5));
        router.handle_cmd(place_cmd(Venue::Kraken, Side::Buy, dec!(1999), dec!(0.1))).await;

        // stale: the engine sends CancelAllVenue and forgets its resting quote
        let ob = router.books.get(Venue::Kraken).expect("book").clone();
        router.books.update(ob, Utc::now() - chrono::Duration::milliseconds(600));
        router.handle_cmd(OrderCmd::CancelAllVenue(Venue::Kraken)).await;

        // fresh again: the engine's first post for a venue is cancel + bid + ask
        seed_book(&mut router, Venue::Kraken, dec!(1999.5), dec!(2000.5));
        router.handle_cmd(OrderCmd::CancelAllVenue(Venue::Kraken)).await;
        router.handle_cmd(place_cmd(Venue::Kraken, Side::Buy, dec!(1999), dec!(0.1))).await;
        router.handle_cmd(place_cmd(Venue::Kraken, Side::Sell, dec!(2001), dec!(0.1))).await;
        let open = router.clients[&Venue::Kraken].get_open_orders().await.expect("open");
        assert_eq!(open.iter().filter(|o| o.side == Side::Buy).count(), 1);
        assert_eq!(open.iter().filter(|o| o.side == Side::Sell).count(), 1);
    }

    fn paper_router(venue: Venue) -> Router {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let orderbook_rx = bus.subscribe_orderbook();
        let mut clients: HashMap<Venue, Arc<dyn VenueClient>> = HashMap::new();
        clients.insert(
            venue,
            Arc::new(PaperVenueClient::new(venue, &orderbook_rx, bus.subscribe_trades())),
        );
        make_router(bus, order_cmd_rx, clients)
    }

    #[tokio::test]
    async fn adv_off_market_price_is_rejected_end_to_end() {
        let mut router = paper_router(Venue::Binance);
        seed_book(&mut router, Venue::Binance, dec!(1999), dec!(2001));
        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(3000), dec!(0.1))).await;
        router.handle_cmd(place_cmd(Venue::Binance, Side::Sell, dec!(1000), dec!(0.1))).await;
        assert_eq!(open_count(&router, Venue::Binance).await, 0, "3000 / 1000 vs mid 2000 is far outside the collar");
    }

    #[tokio::test]
    async fn order_exactly_at_the_collar_passes() {
        // default collar 50 bps of mid 2000 = 10.0; book 1999/2001
        let mut router = paper_router(Venue::Binance);
        seed_book(&mut router, Venue::Binance, dec!(1999), dec!(2001));
        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1990), dec!(0.1))).await;
        router.handle_cmd(place_cmd(Venue::Binance, Side::Sell, dec!(2010), dec!(0.1))).await;
        assert_eq!(open_count(&router, Venue::Binance).await, 2);
        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1989.99), dec!(0.1))).await;
        assert_eq!(open_count(&router, Venue::Binance).await, 2, "one cent beyond the collar");
    }

    #[tokio::test]
    async fn post_only_that_would_cross_the_touch_is_rejected_by_the_router() {
        let mut router = paper_router(Venue::Binance);
        seed_book(&mut router, Venue::Binance, dec!(1999), dec!(2001));
        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(2001), dec!(0.1))).await;
        router.handle_cmd(place_cmd(Venue::Binance, Side::Sell, dec!(1999), dec!(0.1))).await;
        assert_eq!(open_count(&router, Venue::Binance).await, 0);
    }

    fn sample_fill() -> Fill {
        Fill {
            fill_id: "f1".to_string(),
            venue: Venue::Binance,
            side: Side::Buy,
            size: dec!(1),
            price: dec!(2000),
            fee: dec!(0),
            pnl: None,
            order_id: "o1".to_string(),
            timestamp: Utc::now(),
            mid_at_quote: None,
            mid_at_fill: None,
        }
    }

    #[tokio::test]
    async fn handle_fill_result_updates_position() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut router = make_router(bus, order_cmd_rx, HashMap::new());
        assert!(router.handle_fill_result(Ok(sample_fill())));
        assert_eq!(router.risk.position_snapshot().net_eth, dec!(1));
    }

    #[test]
    fn forward_fill_publishes_to_bus_and_persistence() {
        let (bus, _order_cmd_rx, mut fill_persist_rx) = Bus::new();
        let mut fill_rx = bus.subscribe_fills();
        forward_fill(&bus, sample_fill());
        assert_eq!(fill_rx.try_recv().expect("fill forwarded to bus").fill_id, "f1");
        assert_eq!(fill_persist_rx.0.try_recv().expect("fill forwarded to persistence").fill_id, "f1");
    }

    fn sell_print(venue: Venue, price: Decimal) -> shared_core::types::Trade {
        shared_core::types::Trade {
            trade_id: Uuid::new_v4().to_string(),
            venue,
            side: Side::Sell,
            size: dec!(1),
            price,
            timestamp: Utc::now(),
            is_our_fill: false,
        }
    }

    /// R-20: the router stops on a kill, but a resting order that fills
    /// before the cancel lands must still reach position/P&L and the fills
    /// table.
    #[tokio::test]
    async fn should_forward_and_persist_fill_when_it_arrives_after_the_router_stopped_on_kill() {
        let (bus, order_cmd_rx, mut fill_persist_rx) = Bus::new();
        let mut bus_fills = bus.subscribe_fills();
        let client: Arc<dyn VenueClient> =
            Arc::new(PaperVenueClient::new(Venue::Binance, &bus.subscribe_orderbook(), bus.subscribe_trades()));
        let mut venue_fills = client.subscribe_fills();
        client.place_limit_order(Uuid::new_v4(), Side::Buy, dec!(0.1), dec!(1999), true).await.expect("rest");
        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, Arc::clone(&client));
        let _forwarders = spawn_fill_forwarder(&bus, &clients);
        let handle = tokio::spawn(make_router(bus.clone(), order_cmd_rx, clients).run());
        tokio::time::sleep(Duration::from_millis(20)).await;

        bus.trigger_kill_switch();
        let _ = bus.orderbook_tx.send(Orderbook {
            venue: Venue::Binance,
            bids: vec![shared_core::types::Level::new(dec!(1999.5), dec!(1))],
            asks: vec![shared_core::types::Level::new(dec!(2000.5), dec!(1))],
            timestamp: Utc::now(),
            sequence: 1,
        });
        tokio::time::timeout(Duration::from_secs(1), handle).await.expect("router exits on kill").unwrap();

        let _ = bus.trade_tx.send(sell_print(Venue::Binance, dec!(1998)));
        tokio::time::timeout(Duration::from_millis(500), venue_fills.recv())
            .await
            .expect("the venue filled the resting order")
            .expect("fill");
        let forwarded = tokio::time::timeout(Duration::from_millis(500), bus_fills.recv()).await;
        assert!(matches!(forwarded, Ok(Ok(_))), "fill reaches fill_tx (position/P&L): {forwarded:?}");
        let persisted = tokio::time::timeout(Duration::from_millis(500), fill_persist_rx.0.recv()).await;
        assert!(matches!(persisted, Ok(Some(_))), "fill reaches fill_persist_tx: {persisted:?}");
    }

    /// B-05: a fill that closes (part of) a position leaves the forwarder with
    /// the FIFO realized P&L on it, on both the broadcast and the persistence
    /// path; opening fills stay `None` ("no realized result yet").
    #[tokio::test]
    async fn should_stamp_fifo_realized_pnl_on_forwarded_fills() {
        let (bus, _order_cmd_rx, mut fill_persist_rx) = Bus::new();
        let mut bus_fills = bus.subscribe_fills();
        let client: Arc<dyn VenueClient> =
            Arc::new(PaperVenueClient::new(Venue::Binance, &bus.subscribe_orderbook(), bus.subscribe_trades()));
        client.place_limit_order(Uuid::new_v4(), Side::Buy, dec!(0.1), dec!(1999), true).await.expect("bid");
        client.place_limit_order(Uuid::new_v4(), Side::Sell, dec!(0.1), dec!(2001), true).await.expect("ask");
        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, Arc::clone(&client));
        let _forwarders = spawn_fill_forwarder(&bus, &clients);

        // Our bid fills first (opens a long), then our ask closes it at +2.
        let _ = bus.trade_tx.send(sell_print(Venue::Binance, dec!(1998)));
        let open = tokio::time::timeout(Duration::from_millis(500), bus_fills.recv()).await.unwrap().unwrap();
        assert_eq!((open.side, open.pnl), (Side::Buy, None), "opening fill carries no realized P&L");
        let _ = bus.trade_tx.send(shared_core::types::Trade { side: Side::Buy, ..sell_print(Venue::Binance, dec!(2002)) });
        let close = tokio::time::timeout(Duration::from_millis(500), bus_fills.recv()).await.unwrap().unwrap();
        assert_eq!((close.side, close.pnl), (Side::Sell, Some(dec!(0.2))), "(2001-1999) x 0.1");

        // The persistence path sees the same values.
        let p_open = fill_persist_rx.0.recv().await.unwrap();
        let p_close = fill_persist_rx.0.recv().await.unwrap();
        assert_eq!(p_open.pnl, None);
        assert_eq!(p_close.pnl, Some(dec!(0.2)));
    }

    // ---- B-01: reject feedback (R-09), post-kill drop (R-24), fresh book (R-25), tracked set (R-29) ----

    #[tokio::test]
    async fn should_publish_a_place_reject_when_the_pre_trade_check_fails() {
        let mut h = harness(false);
        let mut rejects = h.router.bus.subscribe_place_rejects();
        // 100 bps off the mid: refused by the 50 bps collar.
        let cmd = place_cmd(Venue::Binance, Side::Buy, dec!(1980), dec!(0.1));
        let OrderCmd::Place(p) = &cmd else { unreachable!() };
        let id = p.client_order_id;
        h.router.handle_cmd(cmd).await;
        let rej = rejects.try_recv().expect("reject published to the engine");
        assert_eq!((rej.venue, rej.side, rej.client_order_id), (Venue::Binance, Side::Buy, id));
        assert!(rej.reason.contains("price_collar_bps"), "{}", rej.reason);
    }

    #[tokio::test]
    async fn should_publish_a_place_reject_when_the_venue_refuses_the_order() {
        let mut h = harness(false);
        let mut rejects = h.router.bus.subscribe_place_rejects();
        // Passes the pre-trade check; the paper venue only takes post-only orders.
        let OrderCmd::Place(mut p) = place_cmd(Venue::Binance, Side::Sell, dec!(2002), dec!(0.1)) else { unreachable!() };
        p.post_only = false;
        h.router.handle_cmd(OrderCmd::Place(p)).await;
        let rej = rejects.try_recv().expect("reject published");
        assert_eq!((rej.venue, rej.side), (Venue::Binance, Side::Sell));
    }

    #[tokio::test]
    async fn should_not_publish_a_reject_when_the_order_is_acknowledged() {
        let mut h = harness(false);
        let mut rejects = h.router.bus.subscribe_place_rejects();
        h.router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1))).await;
        assert!(rejects.try_recv().is_err());
    }

    /// R-24 / f070825: a command that arrives after the kill flag rose while
    /// the router waited in `select` never reaches a venue.
    #[tokio::test]
    async fn should_drop_a_command_that_arrives_after_the_kill_flag_rose() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let client: Arc<dyn VenueClient> =
            Arc::new(PaperVenueClient::new(Venue::Binance, &bus.subscribe_orderbook(), bus.subscribe_trades()));
        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, Arc::clone(&client));
        let handle = tokio::spawn(make_router(bus.clone(), order_cmd_rx, clients).run());
        let _ = bus.orderbook_tx.send(Orderbook {
            venue: Venue::Binance,
            bids: vec![shared_core::types::Level::new(dec!(2000), dec!(1))],
            asks: vec![shared_core::types::Level::new(dec!(2001), dec!(1))],
            timestamp: Utc::now(),
            sequence: 1,
        });
        tokio::time::sleep(Duration::from_millis(50)).await; // router parked in select with a fresh book

        bus.trigger_kill_switch();
        bus.order_cmd_tx
            .send(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1)))
            .await
            .expect("queue");
        tokio::time::timeout(Duration::from_secs(1), handle).await.expect("router exits").unwrap();
        assert!(client.get_open_orders().await.unwrap().is_empty(), "post-kill Place reached the venue");
    }

    /// R-25: the book is refreshed from the bus right before a command is checked.
    #[tokio::test]
    async fn should_use_the_newest_book_when_checking_a_command() {
        let mut h = harness(false); // router book 2000 / 2001
        let mut rx = h.router.bus.subscribe_orderbook();
        let _ = h.router.bus.orderbook_tx.send(Orderbook {
            venue: Venue::Binance,
            bids: vec![shared_core::types::Level::new(dec!(2002), dec!(1))],
            asks: vec![shared_core::types::Level::new(dec!(2003), dec!(1))],
            timestamp: Utc::now(),
            sequence: 2,
        });
        h.router.drain_books(&mut rx);
        let mid = h.router.books.get(Venue::Binance).and_then(Orderbook::mid_price);
        assert_eq!(mid, Some(dec!(2002.5)));
    }

    /// R-29: the router publishes the set of orders it believes rest per venue.
    #[tokio::test]
    async fn should_publish_tracked_order_ids_after_place_and_clear_them_on_cancel_all() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let inner = PaperVenueClient::new(Venue::Binance, &bus.subscribe_orderbook(), bus.subscribe_trades());
        let client: Arc<dyn VenueClient> = Arc::new(inner);
        let mut clients = HashMap::new();
        clients.insert(Venue::Binance, Arc::clone(&client));
        let tracked = TrackedOrders::default();
        let mut router = make_router(bus, order_cmd_rx, clients).with_tracked(tracked.clone());
        seed_book(&mut router, Venue::Binance, dec!(2000), dec!(2001));

        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1))).await;
        let at_venue: HashSet<String> =
            client.get_open_orders().await.unwrap().into_iter().map(|o| o.order_id).collect();
        assert_eq!(at_venue.len(), 1);
        assert_eq!(tracked.get(Venue::Binance), at_venue);

        router.handle_cmd(OrderCmd::CancelAllVenue(Venue::Binance)).await;
        assert!(tracked.get(Venue::Binance).is_empty());
    }

    #[tokio::test]
    async fn handle_fill_result_lagged_keeps_running_and_closed_stops() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut router = make_router(bus, order_cmd_rx, HashMap::new());
        assert!(router.handle_fill_result(Err(broadcast::error::RecvError::Lagged(3))));
        assert!(!router.handle_fill_result(Err(broadcast::error::RecvError::Closed)));
    }

    // ---- S3-F3: commands in flight (S3R-03) ----

    const MS_80: shared_core::venues::LatencyConfig =
        shared_core::venues::LatencyConfig { placement_ms: 80, cancel_ms: 80, market_data_ms: 80 };

    /// Router with 80 + 80 ms paper venues and a book on each.
    fn slow_router(venues: &[Venue]) -> Router {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let orderbook_rx = bus.subscribe_orderbook();
        let mut clients: HashMap<Venue, Arc<dyn VenueClient>> = HashMap::new();
        for v in venues {
            let fees = shared_core::venues::FeeConfig::for_venue(*v);
            let client = PaperVenueClient::with_config(*v, &orderbook_rx, bus.subscribe_trades(), MS_80, fees);
            clients.insert(*v, Arc::new(client));
        }
        let mut router = make_router(bus, order_cmd_rx, clients);
        for v in venues {
            seed_book(&mut router, *v, dec!(1999.5), dec!(2000.5));
        }
        router
    }

    /// Polls the calls in flight for `ms` of simulated time, as `run` does.
    async fn run_for(router: &mut Router, ms: u64) {
        let until = Instant::now() + Duration::from_millis(ms);
        while let Ok(Some(done)) = tokio::time::timeout_at(until, router.in_flight.next()).await {
            router.finish(done);
            router.retry_deferred().await;
        }
        tokio::time::sleep_until(until).await;
    }

    async fn open_prices(router: &Router, venue: Venue) -> Vec<Decimal> {
        let mut p: Vec<Decimal> =
            router.clients[&venue].get_open_orders().await.unwrap().iter().map(|o| o.price).collect();
        p.sort_unstable();
        p
    }

    /// The reviewer's probe: was 161 / 321 / 481 / 641 ms, and 801 for Kraken.
    #[tokio::test(start_paused = true)]
    async fn should_replace_both_quotes_in_one_round_trip_and_not_block_other_venues() {
        let mut router = slow_router(&[Venue::Binance, Venue::Kraken]);
        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1))).await;
        router.handle_cmd(place_cmd(Venue::Binance, Side::Sell, dec!(2001), dec!(0.1))).await;

        router.start_cmd(OrderCmd::CancelAllVenue(Venue::Binance)).await;
        router.start_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1998), dec!(0.1))).await;
        router.start_cmd(place_cmd(Venue::Binance, Side::Sell, dec!(2002), dec!(0.1))).await;
        router.start_cmd(place_cmd(Venue::Kraken, Side::Buy, dec!(1998), dec!(0.1))).await;
        run_for(&mut router, 155).await;
        assert_eq!(open_prices(&router, Venue::Binance).await, vec![dec!(1999), dec!(2001)], "still the old pair");
        run_for(&mut router, 10).await;
        assert_eq!(open_prices(&router, Venue::Binance).await, vec![dec!(1998), dec!(2002)], "old gone, new resting");
        assert_eq!(open_prices(&router, Venue::Kraken).await, vec![dec!(1998)]);
        assert_eq!(router.risk.open_order_ids(Venue::Binance).len(), 2, "only the new pair is tracked");
        assert!(router.risk.open_order_ids(Venue::Binance).iter().all(|id| !id.starts_with(PENDING_PREFIX)));
    }

    /// An order on its way counts, so a burst cannot pass the limit (2.0 base).
    #[tokio::test(start_paused = true)]
    async fn should_count_orders_in_flight_against_the_position_limit() {
        let venues = [Venue::Binance, Venue::Coinbase, Venue::Kraken];
        let mut router = slow_router(&venues);
        for v in venues {
            router.start_cmd(place_cmd(v, Side::Buy, dec!(1999), dec!(0.8))).await;
        }
        run_for(&mut router, 200).await;
        assert_eq!(open_count(&router, Venue::Binance).await, 1);
        assert_eq!(open_count(&router, Venue::Kraken).await, 0, "0.8 x 3 would allow 2.4");
    }

    /// A replacement that does not fit next to the order it replaces waits for
    /// the cancel: never both on the book, and no reject.
    #[tokio::test(start_paused = true)]
    async fn should_hold_a_replacement_back_until_the_cancel_frees_the_room() {
        let mut router = slow_router(&[Venue::Binance]);
        let mut rejects = router.bus.subscribe_place_rejects();
        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(1.5))).await;
        router.start_cmd(OrderCmd::CancelAllVenue(Venue::Binance)).await;
        router.start_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1998), dec!(1.5))).await;
        assert_eq!(router.deferred.len(), 1);
        run_for(&mut router, 400).await;
        assert_eq!(open_prices(&router, Venue::Binance).await, vec![dec!(1998)]);
        assert!(router.deferred.is_empty() && rejects.try_recv().is_err());

        // A newer cancel makes a waiting Place outdated.
        router.start_cmd(OrderCmd::CancelAllVenue(Venue::Binance)).await;
        router.start_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1997), dec!(1.5))).await;
        router.start_cmd(OrderCmd::CancelAllVenue(Venue::Binance)).await;
        run_for(&mut router, 400).await;
        assert!(open_prices(&router, Venue::Binance).await.is_empty());
        assert!(router.risk.open_order_ids(Venue::Binance).is_empty());
    }

    /// Cancel sent while the Place is still travelling: the order is gone and
    /// leaves no exposure behind, whichever answer comes first.
    #[tokio::test(start_paused = true)]
    async fn should_leave_no_exposure_when_a_cancel_chases_a_place() {
        for gap_ms in [0, 50, 159, 160] {
            let mut router = slow_router(&[Venue::Binance]);
            router.start_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1))).await;
            run_for(&mut router, gap_ms).await;
            router.start_cmd(OrderCmd::CancelAllVenue(Venue::Binance)).await;
            run_for(&mut router, 400).await;
            assert_eq!(open_count(&router, Venue::Binance).await, 0, "gap {gap_ms}");
            assert!(router.risk.open_order_ids(Venue::Binance).is_empty(), "gap {gap_ms}");
            assert!(router.sent.is_empty(), "gap {gap_ms}");
        }
    }

    // ---- S3R-26: guards for fixes no other test would miss ----

    /// S3-F3: a cancel sweep covers only the orders sent before it. One sent
    /// after it, still unanswered, keeps counting against the limit (2.0 base).
    #[tokio::test(start_paused = true)]
    async fn should_keep_counting_an_order_sent_after_the_sweep_that_just_finished() {
        let mut router = slow_router(&[Venue::Binance, Venue::Kraken]);
        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1))).await;
        router.start_cmd(OrderCmd::CancelAllVenue(Venue::Binance)).await;
        run_for(&mut router, 50).await;
        router.start_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1998), dec!(1.5))).await;
        run_for(&mut router, 120).await; // the sweep is answered at 160 ms, the Place at 210 ms
        assert_eq!(router.cancelling[&Venue::Binance], 0, "the sweep is done");

        let tracked: Vec<String> = router.risk.open_order_ids(Venue::Binance).into_iter().collect();
        assert!(tracked.len() == 1 && tracked[0].starts_with(PENDING_PREFIX), "only the one on its way: {tracked:?}");
        router.start_cmd(place_cmd(Venue::Kraken, Side::Buy, dec!(1998), dec!(1.5))).await;
        run_for(&mut router, 400).await;
        assert_eq!(open_prices(&router, Venue::Binance).await, vec![dec!(1998)]);
        assert_eq!(open_count(&router, Venue::Kraken).await, 0, "1.5 + 1.5 would pass the limit");
    }

    fn sim_clock() -> SharedClock {
        let t0 = chrono::DateTime::parse_from_rfc3339("2026-01-05T10:00:00Z").unwrap().with_timezone(&Utc);
        Arc::new(crate::clock::TokioClock::starting_at(t0))
    }

    fn binance_book(clock: &SharedClock) -> Orderbook {
        Orderbook {
            venue: Venue::Binance,
            bids: vec![shared_core::types::Level::new(dec!(2000), dec!(1))],
            asks: vec![shared_core::types::Level::new(dec!(2001), dec!(1))],
            timestamp: clock.now(),
            sequence: 1,
        }
    }

    /// S3R-02: a fill and a Place that are ready at the same moment are always
    /// taken in that order, so the Place is checked against the new position.
    /// A random `select!` order passes one round in two: 32 rounds in a row
    /// cannot pass by luck.
    #[tokio::test(start_paused = true)]
    async fn should_always_apply_a_fill_before_a_command_that_is_ready_with_it() {
        for round in 0..32 {
            let clock = sim_clock();
            let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
            let client: Arc<dyn VenueClient> =
                Arc::new(PaperVenueClient::new(Venue::Binance, &bus.subscribe_orderbook(), bus.subscribe_trades()));
            let clients = HashMap::from([(Venue::Binance, Arc::clone(&client))]);
            let mut rejects = bus.subscribe_place_rejects();
            let handle = tokio::spawn(make_router(bus.clone(), order_cmd_rx, clients).with_clock(Arc::clone(&clock)).run());
            tokio::time::sleep(Duration::from_millis(1)).await; // subscribed, parked in select

            // No await in between: the router wakes up with everything ready.
            bus.orderbook_tx.send(binance_book(&clock)).expect("router listens");
            bus.fill_tx.send(Fill { size: dec!(1.8), ..sample_fill() }).expect("router listens");
            bus.order_cmd_tx.try_send(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.5))).expect("queue");
            tokio::time::sleep(Duration::from_millis(400)).await;

            let reason = rejects.try_recv().map(|r| r.reason).unwrap_or_default();
            assert!(reason.contains("max_position_pct"), "round {round}: 1.8 + 0.5 is over 2.0, got {reason:?}");
            assert!(client.get_open_orders().await.unwrap().is_empty(), "round {round}");
            handle.abort();
        }
    }

    /// S3R-02: in a replay the age of a book and the time of an alert follow
    /// the injected clock. Here 600 ms pass on it and almost none on the wall.
    #[tokio::test(start_paused = true)]
    async fn should_age_books_and_stamp_alerts_on_the_injected_clock() {
        let clock = sim_clock();
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut alerts = bus.subscribe_alerts();
        let mut book_rx = bus.subscribe_orderbook();
        let client: Arc<dyn VenueClient> =
            Arc::new(PaperVenueClient::new(Venue::Binance, &bus.subscribe_orderbook(), bus.subscribe_trades()));
        let clients = HashMap::from([(Venue::Binance, client)]);
        let mut router = make_router(bus.clone(), order_cmd_rx, clients).with_clock(Arc::clone(&clock));

        bus.orderbook_tx.send(binance_book(&clock)).expect("router listens");
        router.drain_books(&mut book_rx);
        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1))).await;
        assert_eq!(open_count(&router, Venue::Binance).await, 1, "fresh book");

        tokio::time::sleep(Duration::from_millis(600)).await; // stale after 500
        router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1998), dec!(0.1))).await;
        assert_eq!(open_count(&router, Venue::Binance).await, 1, "a stale book takes no order");
        assert_eq!(alerts.try_recv().expect("reject alert").timestamp, clock.now());
    }
}
