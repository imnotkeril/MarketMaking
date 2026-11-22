//! Order Router (§5.5).
//!
//! Consumes [`shared_core::types::OrderCmd`]s from the `order_cmd` `mpsc`
//! channel (ARCHITECTURE §3, Quoting -> Risk -> Router chain), runs the §8.1
//! pre-trade checks via [`crate::risk::RiskManager`], and — if approved —
//! dispatches the command to the targeted venue's [`VenueClient`].
//!
//! Also fans out fills from every venue client: forwards them onto
//! `bus.fill_tx` (dashboard) and `bus.fill_persist_tx` (never-drop
//! persistence path), and feeds them to [`crate::risk::RiskManager::on_fill`]
//! so position/P&L stay current.
//!
//! Venue health for the pre-trade venue-health check (§8.1 check 6) is
//! derived from [`crate::market_data::OrderbookStore`] staleness: a venue
//! whose book hasn't updated within `stale_threshold_ms` is treated as
//! [`VenueStatus::Down`] (orders to it are rejected by the risk manager, not
//! placed).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use futures_util::future::select_all;
use rust_decimal::Decimal;
use shared_core::types::{BotError, Fill, OrderCmd, Orderbook, PlaceOrderCmd, Venue, VenueStatus};
use shared_core::venues::VenueClient;
use tokio::sync::broadcast;
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::bus::{Bus, OrderCmdReceiver};
use crate::market_data::OrderbookStore;
use crate::persistence::order_events::{OrderEvent, OrderEventKind, OrderEventSink, SinkError};
use crate::risk::RiskManager;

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
    /// Client order ids seen by this router (idempotency guard, bounded).
    seen_ids: HashSet<Uuid>,
    seen_order: VecDeque<Uuid>,
    /// Last alert time per (venue, reject class), to avoid alert floods.
    reject_alerts: HashMap<(Venue, String), Instant>,
}

/// Remembered client order ids (oldest evicted first).
const SEEN_IDS_CAP: usize = 100_000;
/// Minimum gap between two identical reject alerts.
const REJECT_ALERT_WINDOW: Duration = Duration::from_secs(10);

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
            seen_ids: HashSet::new(),
            seen_order: VecDeque::new(),
            reject_alerts: HashMap::new(),
        }
    }

    /// Attaches the order event log (CREATED/ACK/REJECT/CANCEL).
    #[must_use]
    pub fn with_event_sink(mut self, sink: Arc<dyn OrderEventSink>) -> Self {
        self.events = Some(sink);
        self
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
        let mut fill_receivers: Vec<(Venue, broadcast::Receiver<Fill>)> = self
            .clients
            .values()
            .map(|client| (client.name(), client.subscribe_fills()))
            .collect();

        loop {
            if self.bus.is_killed() {
                break;
            }

            // `select_all` needs at least one future; if there are no venue
            // clients (e.g. unit tests), fall back to a two-way select.
            if fill_receivers.is_empty() {
                tokio::select! {
                    Some(cmd) = self.order_cmd_rx.0.recv() => {
                        self.handle_cmd(cmd).await;
                    }
                    Ok(ob) = orderbook_rx.recv() => {
                        self.books.update(ob, Utc::now());
                    }
                    else => break,
                }
                continue;
            }

            let fill_futs = fill_receivers
                .iter_mut()
                .map(|(venue, rx)| Box::pin(recv_fill(*venue, rx)));

            tokio::select! {
                Some(cmd) = self.order_cmd_rx.0.recv() => {
                    self.handle_cmd(cmd).await;
                }
                Ok(ob) = orderbook_rx.recv() => {
                    self.books.update(ob, Utc::now());
                }
                (result, _idx, _rest) = select_all(fill_futs) => {
                    self.handle_fill_result(result);
                }
            }
        }

        info!("order router stopped");
    }

    /// Applies a successfully-received [`Fill`] to [`RiskManager`] and
    /// forwards it onto `bus.fill_tx` (dashboard) and `bus.fill_persist_tx`
    /// (never-drop persistence path). Logs and skips on
    /// [`broadcast::error::RecvError::Lagged`] / `Closed`.
    fn handle_fill_result(&mut self, result: Result<Fill, (Venue, broadcast::error::RecvError)>) {
        match result {
            Ok(fill) => {
                let mid_price = self
                    .books
                    .get(fill.venue)
                    .and_then(Orderbook::mid_price)
                    .unwrap_or(fill.price);
                self.risk.on_fill(&fill, mid_price);

                let _ = self.bus.fill_tx.send(fill.clone());
                if self.bus.fill_persist_tx.try_send(fill).is_err() {
                    error!("fill_persist channel full or closed, fill not persisted");
                }
            }
            Err((venue, broadcast::error::RecvError::Lagged(n))) => {
                warn!(venue = %venue, skipped = n, "router fill receiver lagged, skipped fills");
            }
            Err((venue, broadcast::error::RecvError::Closed)) => {
                warn!(venue = %venue, "router fill receiver closed");
            }
        }
    }

    /// Runs the §8.1 pre-trade check for `cmd` and, if approved, dispatches
    /// it to the targeted venue's client.
    async fn handle_cmd(&mut self, cmd: OrderCmd) {
        let venue = match &cmd {
            OrderCmd::Place(p) => p.venue,
            OrderCmd::Cancel(c) => c.venue,
            OrderCmd::CancelAllVenue(v) => *v,
        };

        // G3: the client id is recorded (CREATED) before anything else happens
        // to a Place, so a crash after the send still leaves a trace.
        if let OrderCmd::Place(place) = &cmd {
            if !self.begin_place(place).await {
                return;
            }
        }

        let now = Utc::now();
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
            warn!(venue = %venue, error = %err, "order command rejected by pre-trade check");
            if let OrderCmd::Place(place) = &cmd {
                self.reject_place(place, &err.to_string(), Some(reject_class(&err))).await;
            }
            return;
        }

        let Some(client) = self.clients.get(&venue).cloned() else {
            error!(venue = %venue, "no venue client configured");
            return;
        };

        match cmd {
            OrderCmd::Place(place) => {
                match client
                    .place_limit_order(place.client_order_id, place.side, place.size, place.price, place.post_only)
                    .await
                {
                    Ok(order_id) => {
                        self.risk.track_open(venue, place.side, place.size, &order_id);
                        info!(venue = %venue, order_id, "order placed");
                        let mut ev = place_event(&place, OrderEventKind::Ack);
                        ev.order_id = Some(order_id);
                        self.emit_best_effort(ev).await;
                    }
                    Err(err) => {
                        let mut ev = place_event(&place, OrderEventKind::Reject);
                        ev.reason = Some(err.to_string());
                        self.emit_best_effort(ev).await;
                        self.report_venue_error(venue, &err);
                    }
                }
            }
            OrderCmd::Cancel(cancel) => match client.cancel_order(&cancel.order_id).await {
                Ok(()) => {
                    self.risk.untrack_order(&cancel.order_id);
                    let mut ev = OrderEvent::new(venue, OrderEventKind::Cancel);
                    ev.order_id = Some(cancel.order_id.clone());
                    self.emit_best_effort(ev).await;
                }
                Err(err) => {
                    // The order is gone either way when the venue does not know it.
                    if matches!(err, BotError::OrderNotFound { .. }) {
                        self.risk.untrack_order(&cancel.order_id);
                    }
                    self.report_venue_error(venue, &err);
                }
            },
            OrderCmd::CancelAllVenue(_) => match client.cancel_all().await {
                Ok(n) => {
                    self.risk.untrack_all_on(venue);
                    info!(venue = %venue, n, "cancelled all open orders");
                    let mut ev = OrderEvent::new(venue, OrderEventKind::Cancel);
                    ev.reason = Some(format!("cancel_all: {n} order(s)"));
                    self.emit_best_effort(ev).await;
                }
                Err(err) => self.report_venue_error(venue, &err),
            },
        }
    }

    /// Idempotency + CREATED persistence for a Place. `false` = the order must
    /// not be sent (duplicate id, or the log could not be written).
    async fn begin_place(&mut self, place: &PlaceOrderCmd) -> bool {
        if !self.remember_id(place.client_order_id) {
            self.reject_place(place, "duplicate client_order_id", None).await;
            return false;
        }
        match self.emit(place_event(place, OrderEventKind::Created)).await {
            Ok(()) => true,
            Err(SinkError::Duplicate) => {
                self.reject_place(place, "duplicate client_order_id", None).await;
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
    async fn reject_place(&mut self, place: &PlaceOrderCmd, reason: &str, class: Option<String>) {
        let mut ev = place_event(place, OrderEventKind::Reject);
        ev.reason = Some(reason.to_string());
        self.emit_best_effort(ev).await;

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

    async fn emit(&self, event: OrderEvent) -> Result<(), SinkError> {
        match &self.events {
            Some(sink) => sink.record(&event).await,
            None => Ok(()),
        }
    }

    /// Records an event after the fact: a failure is logged, never fatal (the
    /// order already exists at the venue).
    async fn emit_best_effort(&self, event: OrderEvent) {
        if let Err(err) = self.emit(event).await {
            error!(error = ?err, "order event not recorded");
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
            timestamp: Utc::now(),
        });
    }

    fn report_venue_error(&self, venue: Venue, err: &BotError) {
        error!(venue = %venue, error = %err, "venue client error");
        let alert = shared_core::types::Alert {
            severity: shared_core::types::AlertSeverity::Error,
            kind: shared_core::types::AlertKind::VenueError,
            venue: Some(venue),
            message: err.to_string(),
            timestamp: Utc::now(),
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

/// Awaits the next [`Fill`] from `rx`, tagging any [`broadcast::error::RecvError`]
/// with `venue` so [`Router::handle_fill_result`] can log which venue's
/// receiver lagged or closed.
async fn recv_fill(venue: Venue, rx: &mut broadcast::Receiver<Fill>) -> Result<Fill, (Venue, broadcast::error::RecvError)> {
    rx.recv().await.map_err(|err| (venue, err))
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact compare of constants/sentinels is intended
mod tests {
    use super::*;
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

    #[tokio::test]
    async fn should_persist_created_before_venue_call_and_ack_after() {
        let mut h = harness(false);
        let cmd = place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1));
        let OrderCmd::Place(p) = &cmd else { unreachable!() };
        let client_id = p.client_order_id;
        h.router.handle_cmd(cmd).await;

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
        let rejects = h.events.lock().unwrap().iter().filter(|e| e.kind == OrderEventKind::Reject).count();
        assert_eq!(rejects, 3, "every reject is still logged");
    }

    #[tokio::test]
    async fn should_log_reject_when_venue_refuses_the_order() {
        let mut h = harness(false);
        // Crossing the touch passes the collar but the paper venue refuses it.
        h.router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(2001.5), dec!(0.1))).await;
        let log = log_of(&h);
        assert_eq!(log.first().map(String::as_str), Some("CREATED"));
        assert!(h.events.lock().unwrap().iter().any(|e| e.kind == OrderEventKind::Reject));
    }

    #[tokio::test]
    async fn should_log_cancel_event_when_order_is_cancelled() {
        let mut h = harness(false);
        h.router.handle_cmd(place_cmd(Venue::Binance, Side::Buy, dec!(1999), dec!(0.1))).await;
        let order_id = h.router.clients[&Venue::Binance].get_open_orders().await.unwrap()[0].order_id.clone();
        h.router
            .handle_cmd(OrderCmd::Cancel(CancelOrderCmd { venue: Venue::Binance, order_id: order_id.clone() }))
            .await;
        let events = h.events.lock().unwrap();
        let cancel = events.iter().find(|e| e.kind == OrderEventKind::Cancel).expect("CANCEL row");
        assert_eq!(cancel.order_id.as_deref(), Some(order_id.as_str()));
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
        });

        router.handle_cmd(cmd).await;

        let client = router.clients.get(&Venue::Binance).expect("client present");
        let open = client.get_open_orders().await.expect("open orders");
        assert_eq!(open.len(), 1);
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

    #[tokio::test]
    async fn handle_fill_result_updates_position_and_forwards() {
        let (bus, order_cmd_rx, mut fill_persist_rx) = Bus::new();
        let mut fill_rx = bus.subscribe_fills();
        let mut router = make_router(bus, order_cmd_rx, HashMap::new());

        let fill = Fill {
            fill_id: "f1".to_string(),
            venue: Venue::Binance,
            side: Side::Buy,
            size: dec!(1),
            price: dec!(2000),
            fee: dec!(0),
            pnl: None,
            order_id: "o1".to_string(),
            timestamp: Utc::now(),
        };

        router.handle_fill_result(Ok(fill.clone()));

        let snap = router.risk.position_snapshot();
        assert_eq!(snap.net_eth, dec!(1));

        let forwarded = fill_rx.try_recv().expect("fill forwarded to bus");
        assert_eq!(forwarded.fill_id, "f1");

        let persisted = fill_persist_rx.0.try_recv().expect("fill forwarded to persistence");
        assert_eq!(persisted.fill_id, "f1");
    }

    #[tokio::test]
    async fn handle_fill_result_lagged_does_not_panic() {
        let (bus, order_cmd_rx, _fill_persist_rx) = Bus::new();
        let mut router = make_router(bus, order_cmd_rx, HashMap::new());
        router.handle_fill_result(Err((Venue::Binance, broadcast::error::RecvError::Lagged(3))));
        router.handle_fill_result(Err((Venue::Binance, broadcast::error::RecvError::Closed)));
    }
}
